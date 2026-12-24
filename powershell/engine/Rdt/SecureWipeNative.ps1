# What secure wipe asks of a disk: erase commands of the disk itself, overwriting, and the samples that prove it.
# Part of the Rdt module: dot-sourced by Rdt.psm1. Nothing here chooses a disk: see SecureWipe.ps1.

function Initialize-RdtWipeApi {
    if ('RdtWipeApi' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32.SafeHandles;

public static class RdtWipeApi {
    public const int Piece = 4096;
    const int Block = 1 << 20;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr security, uint mode, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool DeviceIoControl(SafeFileHandle device, uint code, byte[] input, int inputSize, byte[] output, int outputSize, out int returned, IntPtr overlapped);

    static SafeFileHandle Handle(int disk) {
        // Read and write, shared as the system wants it, and written through.
        var handle = CreateFileW(@"\\.\PhysicalDrive" + disk, 0xC0000000, 3, IntPtr.Zero, 3, 0x80000000, IntPtr.Zero);
        if (handle.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
        return handle;
    }

    // What Windows can really read and write. Win32_DiskDrive rounds down to whole cylinders and misses the end.
    public static long Length(int disk) {
        using (var handle = Handle(disk)) {
            var output = new byte[8];
            int returned;
            if (!DeviceIoControl(handle, 0x7405C, null, 0, output, output.Length, out returned, IntPtr.Zero)) throw new Win32Exception(Marshal.GetLastWin32Error());
            return BitConverter.ToInt64(output, 0);
        }
    }

    public static Stream Open(int disk) { return new FileStream(Handle(disk), FileAccess.ReadWrite, 0); }

    // ----- samples: the same for a disk and for a file ---------------------------------

    // The start, the end, and random places between them.
    public static long[] Places(long size, int count) {
        var places = new SortedSet<long>();
        long last = size / Piece - 1;
        if (last < 0) return new long[0];
        places.Add(0);
        places.Add(last * Piece);
        for (int i = 0; places.Count < count && i < count * 4; i++) places.Add((long)(RandomNumberGenerator.GetInt32(int.MaxValue) / (double)int.MaxValue * last) * Piece);
        var result = new long[places.Count];
        places.CopyTo(result);
        return result;
    }

    static byte[] Read(Stream disk, long place) {
        var data = new byte[Piece];
        disk.Position = place;
        for (int done = 0; done < Piece;) {
            int n = disk.Read(data, done, Piece - done);
            if (n <= 0) throw new EndOfStreamException("the disk ends at " + (place + done));
            done += n;
        }
        return data;
    }

    // A mark no erased disk can show, also when the disk was empty before.
    public static byte[] Mark(Stream disk, long[] places) {
        var mark = RandomNumberGenerator.GetBytes(Piece);
        foreach (long place in places) { disk.Position = place; disk.Write(mark, 0, Piece); }
        disk.Flush();
        foreach (long place in places) if (!Read(disk, place).AsSpan().SequenceEqual(mark)) throw new IOException("the disk does not keep what is written to it");
        return mark;
    }

    // How many samples still show the mark, or anything but zeros when only zeros may be left.
    public static int Left(Stream disk, long[] places, byte[] mark, bool zeros) {
        int left = 0;
        foreach (long place in places) {
            var data = Read(disk, place);
            if (zeros ? data.AsSpan().IndexOfAnyExcept((byte)0) >= 0 : data.AsSpan().SequenceEqual(mark)) left++;
        }
        return left;
    }

    public static void Overwrite(Stream disk, long size, Action<int> progress) {
        var zeros = new byte[Block];
        int shown = -1;
        disk.Position = 0;
        for (long at = 0; at < size;) {
            int n = (int)Math.Min(Block, size - at);
            disk.Write(zeros, 0, n);
            at += n;
            int percent = (int)(at * 100 / size);
            if (percent != shown) { shown = percent; if (progress != null) progress(percent); }
        }
        disk.Flush();
    }

    // ----- erase commands of the disk ------------------------------------------------------

    // IOCTL_STORAGE_REINITIALIZE_MEDIA: Windows sends the NVMe drive a sanitize or format command. 1 erases the blocks, 2 the key.
    public static byte[] SanitizeRequest(int method, int seconds) {
        var request = new byte[16];
        BitConverter.GetBytes(1).CopyTo(request, 0);
        BitConverter.GetBytes(16).CopyTo(request, 4);
        BitConverter.GetBytes(seconds).CopyTo(request, 8);
        BitConverter.GetBytes(method & 15).CopyTo(request, 12);
        return request;
    }

    public static string Sanitize(int disk, int method, int seconds) {
        using (var handle = Handle(disk)) {
            int returned;
            var request = SanitizeRequest(method, seconds);
            return DeviceIoControl(handle, 0x2D9640, request, request.Length, null, 0, out returned, IntPtr.Zero) ? "" : new Win32Exception(Marshal.GetLastWin32Error()).Message;
        }
    }

    // ATA_PASS_THROUGH_EX (64 bit) and 512 bytes of data behind it.
    public static byte[] AtaRequest(byte command, ushort flags, int seconds, byte[] data) {
        const int head = 48;
        bool moves = (flags & 6) != 0;
        var request = new byte[head + (moves ? 512 : 0)];
        BitConverter.GetBytes((ushort)head).CopyTo(request, 0);
        BitConverter.GetBytes((ushort)(flags | 1)).CopyTo(request, 2);
        BitConverter.GetBytes(moves ? 512 : 0).CopyTo(request, 8);
        BitConverter.GetBytes(seconds).CopyTo(request, 12);
        BitConverter.GetBytes(moves ? (long)head : 0L).CopyTo(request, 24);
        request[41] = (byte)(moves ? 1 : 0);
        request[45] = 0xA0;
        request[46] = command;
        if (data != null) data.CopyTo(request, head);
        return request;
    }

    static string Ata(SafeFileHandle handle, byte command, ushort flags, int seconds, byte[] data, out byte[] answer) {
        var request = AtaRequest(command, flags, seconds, data);
        answer = new byte[512];
        int returned;
        if (!DeviceIoControl(handle, 0x4D02C, request, request.Length, request, request.Length, out returned, IntPtr.Zero)) return new Win32Exception(Marshal.GetLastWin32Error()).Message;
        if ((request[46] & 0x21) != 0) return "the disk refused command " + command.ToString("X2") + "h (error " + request[40].ToString("X2") + "h)";
        if ((flags & 2) != 0) Array.Copy(request, 48, answer, 0, 512);
        return "";
    }

    // Why the disk cannot erase itself, or "". Word 128 of its identity tells its security state.
    public static string AtaState(byte[] identity) {
        int state = BitConverter.ToUInt16(identity, 256);
        if ((state & 1) == 0) return "the disk has no secure erase";
        if ((state & 2) != 0) return "the disk is locked with a password somebody set before";
        if ((state & 8) != 0) return "the firmware of the PC froze the disk's security";
        return "";
    }
    public static bool AtaEnhanced(byte[] identity) { return (BitConverter.ToUInt16(identity, 256) & 32) != 0; }

    // The disk's own estimate in minutes is given in steps of two. Without one, or for the longest one, wait half a day.
    public static int AtaSeconds(byte[] identity, bool enhanced) {
        int steps = BitConverter.ToUInt16(identity, enhanced ? 180 : 178) & 0xFF;
        return steps == 0 || steps == 255 ? 12 * 3600 : steps * 2 * 60 * 2 + 600;
    }

    public static string AtaErase(int disk, out bool enhanced) {
        enhanced = false;
        if (IntPtr.Size != 8) return "needs 64-bit WinPE";
        byte[] none, identity;
        using (var handle = Handle(disk)) {
            string why = Ata(handle, 0xEC, 2, 15, null, out identity);
            if (why.Length == 0) why = AtaState(identity);
            if (why.Length != 0) return why;
            enhanced = AtaEnhanced(identity);
            // The disk only erases itself with a password, and drops it when it is done.
            var password = new byte[512];
            Encoding.ASCII.GetBytes("RDT").CopyTo(password, 2);
            why = Ata(handle, 0xF1, 4, 15, password, out none);
            if (why.Length != 0) return why;
            why = Ata(handle, 0xF3, 0, 15, null, out none);
            if (why.Length == 0) {
                var erase = (byte[])password.Clone();
                erase[0] = (byte)(enhanced ? 2 : 0);
                why = Ata(handle, 0xF4, 4, AtaSeconds(identity, enhanced), erase, out none);
            }
            if (why.Length != 0) {
                // Never leave a disk behind that only this password opens.
                string open = Ata(handle, 0xF6, 4, 15, password, out none);
                if (open.Length != 0) why += ". The disk may now be locked with the password RDT";
            }
            return why;
        }
    }
}
'@
}
