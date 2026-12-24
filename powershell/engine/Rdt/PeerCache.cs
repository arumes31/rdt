// Peer caching: PCs that deploy at the same time fetch the pieces of large files from each other.
// Compiled by PeerCache.ps1. One thread per connection: there are only a few of them.
//
// What a PC offers is named by a number made from the SHA-256 the server recorded, never by a path, and only content
// this deployment registered is offered. That SHA-256 is on the share only: it signs every request and encrypts every
// answer, so a PC that cannot read the share learns nothing. Every piece is checked against its own hash before it is
// written, wherever it came from.
using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using Microsoft.Win32.SafeHandles;

public sealed class RdtPeerContent {
    public readonly string Id;
    public readonly long Size;
    public readonly int PieceSize;
    internal readonly byte[] Secret, Number;
    internal readonly byte[][] Hashes;
    internal readonly string[] Paths;
    internal readonly long[] Starts, Modified;
    internal string Local;
    // One byte per piece: 1 is there and checked, 2 comes from the share right now, so that no other PC reads it there too.
    internal byte[] Have;

    public RdtPeerContent(string sha256, long size, int pieceSize, string[] hashes, string[] paths, long[] sizes, long[] modified) {
        Secret = Convert.FromHexString(sha256);
        if (Secret.Length != 32 || size <= 0 || pieceSize < 1 || pieceSize > 64 * 1024 * 1024) throw new InvalidDataException("the list of pieces is damaged");
        Number = SHA256.HashData(Encoding.ASCII.GetBytes("rdt peer " + sha256.ToLowerInvariant()));
        Id = Convert.ToHexString(Number).Substring(0, 16).ToLowerInvariant();
        Size = size; PieceSize = pieceSize;
        Hashes = hashes.Select(Convert.FromHexString).ToArray();
        if (Hashes.Length != (size + pieceSize - 1) / pieceSize || Hashes.Any(h => h.Length != 32)) throw new InvalidDataException("the list of pieces is not complete");
        Paths = paths; Modified = modified; Starts = new long[paths.Length + 1];
        for (int i = 0; i < paths.Length; i++) {
            string path = paths[i];
            if (path.Length == 0 || Path.IsPathRooted(path) || path.Contains(':') || path.Split('\\', '/').Any(p => p.Length == 0 || p.Trim('.', ' ').Length == 0)) throw new InvalidDataException("'" + path + "' is no path in the folder");
            Starts[i + 1] = Starts[i] + sizes[i];
        }
        if (Starts[paths.Length] != size) throw new InvalidDataException("the sizes in the list do not add up");
        Have = new byte[Hashes.Length];
    }

    public int Pieces { get { return Hashes.Length; } }
    internal int Length(int piece) { return (int)Math.Min(PieceSize, Size - (long)piece * PieceSize); }
    public string File(int index) { return Path.Combine(Local, Paths[index]); }

    // The files are one after the other: a piece can lie in several of them.
    void Each(int piece, Action<int, long, int, int> part) {
        long at = (long)piece * PieceSize; int length = Length(piece), done = 0;
        int file = Array.BinarySearch(Starts, at);
        if (file < 0) file = ~file - 1;
        while (done < length) {
            while (Starts[file + 1] <= at + done) file++;
            int count = (int)Math.Min(length - done, Starts[file + 1] - (at + done));
            part(file, at + done - Starts[file], done, count);
            done += count;
        }
    }

    internal byte[] Read(string root, int piece) {
        var bytes = new byte[Length(piece)];
        Each(piece, (file, offset, at, count) => {
            using (var stream = new FileStream(Path.Combine(root, Paths[file]), FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete, 1)) {
                stream.Position = offset;
                stream.ReadExactly(bytes, at, count);
            }
        });
        return bytes;
    }

    internal void Write(int piece, byte[] bytes) {
        Each(piece, (file, offset, at, count) => {
            using (var stream = new FileStream(File(file), FileMode.Open, FileAccess.Write, FileShare.ReadWrite, 1)) {
                stream.Position = offset;
                stream.Write(bytes, at, count);
            }
        });
    }

    internal bool Fits(int piece, byte[] bytes) { return SHA256.HashData(bytes).AsSpan().SequenceEqual(Hashes[piece]); }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool DeviceIoControl(SafeFileHandle file, uint code, IntPtr input, uint inputSize, IntPtr output, uint outputSize, out uint returned, IntPtr overlapped);

    // Without it, the first piece near the end makes Windows write zeros over everything before it. Where it does not work, that is all that happens.
    static void Sparse(FileStream stream) { uint returned; if (OperatingSystem.IsWindows()) DeviceIoControl(stream.SafeFileHandle, 0x000900C4, IntPtr.Zero, 0, IntPtr.Zero, 0, out returned, IntPtr.Zero); }

    // Files of their full size, so that pieces can be written in any order.
    internal void Prepare(string local) {
        Local = local;
        for (int i = 0; i < Paths.Length; i++) {
            Directory.CreateDirectory(Path.GetDirectoryName(File(i)));
            using (var stream = new FileStream(File(i), FileMode.Create, FileAccess.Write, FileShare.ReadWrite)) { Sparse(stream); stream.SetLength(Starts[i + 1] - Starts[i]); }
        }
    }

    internal void Finish() {
        for (int i = 0; i < Paths.Length; i++) System.IO.File.SetLastWriteTimeUtc(File(i), DateTime.UnixEpoch.AddMilliseconds(Modified[i]));
    }

    public bool Has(string sha256) { return Secret.AsSpan().SequenceEqual(Convert.FromHexString(sha256)); }

    // The first file in `root` that is not as the server listed it, or "". whole: one that is not in the list counts too.
    // times: false at a site, where the agent gives its files the time of the download.
    // The server leaves its own files (.rdt-*) and the list itself out (apps/content.rs).
    public string Changed(string root, bool whole, bool times) {
        for (int i = 0; i < Paths.Length; i++) {
            var file = new FileInfo(Path.Combine(root, Paths[i]));
            // A file server can keep less exact times.
            if (!file.Exists || file.Length != Starts[i + 1] - Starts[i] || times && Math.Abs((file.LastWriteTimeUtc - DateTime.UnixEpoch).TotalMilliseconds - Modified[i]) >= 2000) return Paths[i];
        }
        return whole ? Unlisted(new DirectoryInfo(root), "", new HashSet<string>(Paths, StringComparer.OrdinalIgnoreCase)) : "";
    }

    static string Unlisted(DirectoryInfo folder, string prefix, HashSet<string> listed) {
        foreach (var entry in folder.EnumerateFileSystemInfos()) {
            string path = prefix + entry.Name;
            if (entry.Name.StartsWith(".rdt-", StringComparison.Ordinal) || path == "rdt-files.json") continue;
            string found = entry is DirectoryInfo below ? Unlisted(below, path + "\\", listed) : listed.Contains(path) ? "" : path;
            if (found != "") return found;
        }
        return "";
    }

    // Content of an earlier boot. Only the sizes are looked at: whoever fetches a piece checks it anyway.
    public bool Reuse(string local) {
        Local = local;
        for (int i = 0; i < Paths.Length; i++) { var file = new FileInfo(File(i)); if (!file.Exists || file.Length != Starts[i + 1] - Starts[i]) return false; }
        Array.Fill(Have, (byte)1);
        return true;
    }
}

public sealed class RdtPeerResult {
    public long FromPeers, FromShare;
    public int Peers;
    public double Seconds;
    public string Error = "";
}

public sealed class RdtPeerNode : IDisposable {
    const byte AskHave = 1, AskPiece = 2, No = 0, Yes = 1, Busy = 2;
    const int RequestSize = 4 + 1 + 32 + 4 + 16 + 32;
    static readonly byte[] Magic = Encoding.ASCII.GetBytes("RDT1");

    sealed class Peer { public IPEndPoint Address; public byte[] Have = Array.Empty<byte>(); public int Failures; public bool Working; public TcpClient Client; public long Since; }

    readonly ConcurrentDictionary<string, RdtPeerContent> contents = new ConcurrentDictionary<string, RdtPeerContent>();
    readonly ConcurrentDictionary<string, ConcurrentDictionary<string, Peer>> peers = new ConcurrentDictionary<string, ConcurrentDictionary<string, Peer>>();
    // Number of the content and address: a PC that cannot deliver one content may be fine for the others.
    readonly ConcurrentDictionary<string, bool> banned = new ConcurrentDictionary<string, bool>();
    readonly ConcurrentDictionary<TcpClient, bool> open = new ConcurrentDictionary<TcpClient, bool>();
    readonly byte[] self = RandomNumberGenerator.GetBytes(8);
    readonly TcpListener listener;
    readonly UdpClient udp;
    readonly IPEndPoint[] targets;
    readonly SemaphoreSlim uploads;
    readonly long rate;
    readonly object gate = new object();
    long due;
    volatile bool stopped;
    // Milliseconds before each piece from the share. The tests set it: there the share is a local folder, much faster than the network.
    internal static int ShareDelay = 0;
    // The most time one request may take, in milliseconds, and what the others deliver in two seconds at least before the share helps.
    internal static int RequestLimit = 30000;
    const long SlowBytes = 8 * 1024 * 1024;

    public long Uploaded;
    public int Port { get { return ((IPEndPoint)listener.LocalEndpoint).Port; } }

    // targets: where questions go, the broadcast addresses of the networks. bytesPerSecond 0: no limit.
    public RdtPeerNode(IPAddress address, int port, IPEndPoint[] targets, int maxUploads, long bytesPerSecond) {
        this.targets = targets; rate = bytesPerSecond; uploads = new SemaphoreSlim(maxUploads);
        for (int tries = 0; ; tries++) {
            // Port 0, for the tests: a random one, free for TCP and UDP. Windows reserves whole blocks of either, so the next number is no better.
            int number = port != 0 ? port : RandomNumberGenerator.GetInt32(20000, 65000);
            listener = new TcpListener(address, number) { ExclusiveAddressUse = true };
            try { listener.Start(16); udp = new UdpClient(new IPEndPoint(address, number)) { EnableBroadcast = true }; break; }
            catch (SocketException) { listener.Stop(); if (port != 0 || tries > 100) throw; }
        }
        if (OperatingSystem.IsWindows()) udp.Client.IOControl(unchecked((int)0x9800000C), new byte[4], null); // SIO_UDP_CONNRESET: an unreachable PC is no error here.
        Run(Accept); Run(Answer);
    }

    static void Run(Action work) { new Thread(() => { try { work(); } catch (Exception e) { Trace.WriteLine(e); } }) { IsBackground = true }.Start(); }

    public void Offer(RdtPeerContent content) { contents[content.Id] = content; }
    public void Withdraw(string id) { RdtPeerContent gone; contents.TryRemove(id, out gone); }

    public void Dispose() {
        stopped = true;
        listener.Stop(); udp.Dispose(); contents.Clear();
        foreach (var client in open.Keys) client.Dispose();
    }

    // ----- questions: who has this content ------------------------------------------------------------------------

    // Question or answer: magic, '?' or '!', number of the content, own port, own mark. The port of the asker makes it known as a peer too.
    byte[] Packet(char kind, byte[] number) {
        var bytes = new byte[47];
        Magic.CopyTo(bytes, 0); bytes[4] = (byte)kind; number.CopyTo(bytes, 5);
        bytes[37] = (byte)(Port >> 8); bytes[38] = (byte)Port; self.CopyTo(bytes, 39);
        return bytes;
    }

    void Ask(RdtPeerContent content) {
        var question = Packet('?', content.Number);
        foreach (var target in targets) try { udp.Send(question, question.Length, target); } catch (SocketException) { } catch (ObjectDisposedException) { }
    }

    void Answer() {
        while (!stopped) {
            var from = new IPEndPoint(IPAddress.Any, 0);
            byte[] bytes;
            try { bytes = udp.Receive(ref from); } catch (SocketException) { if (stopped) return; Thread.Sleep(50); continue; } catch (ObjectDisposedException) { return; }
            if (bytes.Length != 47 || !bytes.AsSpan(0, 4).SequenceEqual(Magic) || bytes.AsSpan(39, 8).SequenceEqual(self)) continue;
            var number = bytes.AsSpan(5, 32).ToArray();
            RdtPeerContent content;
            string id = Convert.ToHexString(number).Substring(0, 16).ToLowerInvariant();
            if (!contents.TryGetValue(id, out content) || !content.Number.AsSpan().SequenceEqual(number)) continue;
            Meet(id, new IPEndPoint(from.Address, bytes[37] << 8 | bytes[38]));
            if (bytes[4] == '?') { var answer = Packet('!', number); try { udp.Send(answer, answer.Length, from); } catch (SocketException) { } catch (ObjectDisposedException) { return; } }
        }
    }

    void Meet(string id, IPEndPoint address) {
        var known = peers.GetOrAdd(id, _ => new ConcurrentDictionary<string, Peer>());
        string name = address.ToString();
        if (address.Port != 0 && known.Count < 64 && !banned.ContainsKey(id + " " + name)) known.TryAdd(name, new Peer { Address = address });
    }

    // ----- offering -----------------------------------------------------------------------------------------------

    void Accept() {
        while (!stopped) {
            TcpClient client;
            try { client = listener.AcceptTcpClient(); } catch (SocketException) { if (stopped) return; continue; } catch (ObjectDisposedException) { return; } catch (InvalidOperationException) { return; }
            if (open.Count >= 64) { client.Dispose(); continue; }
            open[client] = true;
            Run(() => { bool gone; try { using (client) Serve(client); } catch (IOException) { } catch (SocketException) { } catch (ObjectDisposedException) { } finally { open.TryRemove(client, out gone); } });
        }
    }

    static byte[] Sign(byte[] secret, ReadOnlySpan<byte> data) { return HMACSHA256.HashData(secret, data); }

    void Serve(TcpClient client) {
        client.NoDelay = true; client.ReceiveTimeout = 30000; client.SendTimeout = 30000;
        var stream = client.GetStream();
        var request = new byte[RequestSize];
        while (!stopped) {
            stream.ReadExactly(request);
            if (!request.AsSpan(0, 4).SequenceEqual(Magic)) return;
            RdtPeerContent content;
            string id = Convert.ToHexString(request.AsSpan(5, 8)).ToLowerInvariant();
            // Somebody who does not know the hash gets no answer at all.
            if (!contents.TryGetValue(id, out content) || !CryptographicOperations.FixedTimeEquals(Sign(content.Secret, request.AsSpan(0, RequestSize - 32)), request.AsSpan(RequestSize - 32))) return;
            int piece = BitConverter.ToInt32(request, 37);
            if (request[4] == AskHave) { Send(stream, content, request, content.Have, false); continue; }
            if (piece < 0 || piece >= content.Pieces || Volatile.Read(ref content.Have[piece]) != 1) { stream.WriteByte(No); continue; }
            if (!uploads.Wait(0)) { stream.WriteByte(Busy); continue; }
            try { Send(stream, content, request, content.Read(content.Local, piece), true); } finally { uploads.Release(); }
        }
    }

    void Send(NetworkStream stream, RdtPeerContent content, byte[] request, byte[] bytes, bool counted) {
        var head = new byte[1 + 4 + 12 + 16];
        head[0] = Yes; BitConverter.TryWriteBytes(head.AsSpan(1), bytes.Length);
        RandomNumberGenerator.Fill(head.AsSpan(5, 12));
        var sealedBytes = new byte[bytes.Length];
        using (var aes = new AesGcm(Sign(content.Secret, request.AsSpan(41, 16)), 16)) aes.Encrypt(head.AsSpan(5, 12), bytes, sealedBytes, head.AsSpan(17, 16), request);
        stream.Write(head);
        for (int at = 0; at < sealedBytes.Length; at += 65536) {
            int count = Math.Min(65536, sealedBytes.Length - at);
            if (counted) Slow(count);
            stream.Write(sealedBytes, at, count);
        }
        if (counted) Interlocked.Add(ref Uploaded, bytes.Length);
    }

    // Spreads all uploads together over the time their limit allows.
    void Slow(int count) {
        if (rate <= 0) return;
        long wait;
        lock (gate) { long now = Stopwatch.GetTimestamp(); due = Math.Max(due, now) + count * Stopwatch.Frequency / rate; wait = due - now; }
        if (wait > 0) Thread.Sleep((int)Math.Min(5000, wait * 1000 / Stopwatch.Frequency));
    }

    // ----- fetching -----------------------------------------------------------------------------------------------

    // null: the peer has no time or not this piece. An answer that cannot be read throws.
    static byte[] Request(NetworkStream stream, RdtPeerContent content, byte kind, int piece, int expected) {
        var request = new byte[RequestSize];
        Magic.CopyTo(request, 0); request[4] = kind; content.Number.CopyTo(request, 5);
        BitConverter.TryWriteBytes(request.AsSpan(37), piece);
        RandomNumberGenerator.Fill(request.AsSpan(41, 16));
        Sign(content.Secret, request.AsSpan(0, RequestSize - 32)).CopyTo(request, RequestSize - 32);
        stream.Write(request);
        int status = stream.ReadByte();
        if (status == No || status == Busy) return null;
        if (status != Yes) throw new IOException("the connection was closed");
        var head = new byte[32]; stream.ReadExactly(head);
        if (BitConverter.ToInt32(head, 0) != expected) throw new InvalidDataException("an answer of the wrong size");
        var sealedBytes = new byte[expected]; stream.ReadExactly(sealedBytes);
        var bytes = new byte[expected];
        using (var aes = new AesGcm(Sign(content.Secret, request.AsSpan(41, 16)), 16)) aes.Decrypt(head.AsSpan(4, 12), sealedBytes, head.AsSpan(16, 16), bytes, request);
        return bytes;
    }

    sealed class Work {
        public RdtPeerContent Content; public string Share; public int[] State; public int Left;
        public ConcurrentDictionary<string, Peer> Peers; public RdtPeerResult Result = new RdtPeerResult(); public volatile bool Over;
        public HashSet<string> Helped = new HashSet<string>();
        // The other PCs deliver too little: the share does not wait for them.
        public volatile bool Slow;
        // Who fetches a piece, and since when. The share may take one over that a PC does not deliver.
        readonly object[] owners; readonly long[] since;
        readonly Random random = new Random();
        public Work(int pieces) { State = new int[pieces]; Left = pieces; owners = new object[pieces]; since = new long[pieces]; }
        // A random piece nobody fetches yet: PCs that start together then fetch different ones from the share.
        public int Take(object owner, Func<int, bool> wanted) {
            lock (State) {
                int from = random.Next(State.Length);
                for (int i = 0; i < State.Length; i++) { int piece = (from + i) % State.Length; if (State[piece] == 0 && wanted(piece)) return Own(piece, owner); }
                return -1;
            }
        }
        // A piece without an owner comes from the share, and no other PC reads it there too. For the share: a piece that a PC has not delivered for `after` milliseconds.
        public int TakeOver(int after) {
            lock (State) {
                for (int piece = 0; piece < State.Length; piece++) if (State[piece] == 1 && owners[piece] is Peer && Environment.TickCount64 - since[piece] > after) return Own(piece, null);
                return -1;
            }
        }
        int Own(int piece, object owner) { State[piece] = 1; owners[piece] = owner; since[piece] = Environment.TickCount64; if (owner == null) Volatile.Write(ref Content.Have[piece], 2); return piece; }
        // Not when somebody else took it over.
        public void Back(int piece, object owner) { lock (State) if (State[piece] == 1 && owners[piece] == owner) { State[piece] = 0; Volatile.Write(ref Content.Have[piece], 0); } }
        public void Done(int piece, byte[] bytes, string peer) {
            lock (State) if (State[piece] == 2) return;
            Content.Write(piece, bytes);
            lock (State) { if (State[piece] == 2) return; State[piece] = 2; Volatile.Write(ref Content.Have[piece], 1); Left--; if (peer != null) { Result.FromPeers += bytes.Length; Helped.Add(peer); } else Result.FromShare += bytes.Length; if (Left == 0) Over = true; }
        }
        public void Fail(string why) { lock (State) { if (Result.Error == "") Result.Error = why; Over = true; } }
    }

    // Fetches the content into `local`. The calling thread only waits and reports, so that both callbacks may be script.
    // Error is empty when everything is there and checked.
    public RdtPeerResult Fetch(RdtPeerContent content, string share, string local, int shareReaders, Action<long, long> progress, Func<bool> cancelled) {
        var clock = Stopwatch.StartNew();
        content.Prepare(local);
        var work = new Work(content.Pieces) { Content = content, Share = share, Peers = peers.GetOrAdd(content.Id, _ => new ConcurrentDictionary<string, Peer>()) };
        Offer(content);
        Ask(content);
        // The first answers come within this time. Without them the share would serve pieces the others have.
        Thread.Sleep(300);
        var threads = new List<Thread>();
        for (int i = 0; i < shareReaders; i++) threads.Add(Start(() => FromShare(work)));
        long asked = clock.ElapsedMilliseconds, looked = asked, before = 0;
        while (!work.Over) {
            foreach (var peer in work.Peers.Values) {
                if (peer.Working || banned.ContainsKey(content.Id + " " + peer.Address) || work.Peers.Values.Count(p => p.Working) >= 6) continue;
                peer.Working = true;
                threads.Add(Start(() => { try { FromPeer(work, peer); } finally { peer.Working = false; } }));
            }
            // The time limits of a socket are for each read: a PC that sends a byte now and then would never reach them.
            foreach (var peer in work.Peers.Values) { long since = Volatile.Read(ref peer.Since); if (since != 0 && Environment.TickCount64 - since > RequestLimit) Close(peer); }
            if (clock.ElapsedMilliseconds - looked > 2000) {
                long got; lock (work.State) got = work.Result.FromPeers;
                work.Slow = got - before < SlowBytes; before = got; looked = clock.ElapsedMilliseconds;
            }
            if (clock.ElapsedMilliseconds - asked > 3000) { asked = clock.ElapsedMilliseconds; Ask(content); }
            try {
                if (progress != null) { long done; lock (work.State) done = work.Result.FromPeers + work.Result.FromShare; progress(done, content.Size); }
                if (stopped || cancelled != null && cancelled()) work.Fail("cancelled");
            } catch { work.Fail("cancelled"); End(work, threads); throw; }
            Thread.Sleep(200);
        }
        End(work, threads);
        if (work.Result.Error == "") content.Finish(); else Withdraw(content.Id);
        work.Result.Peers = work.Helped.Count; work.Result.Seconds = clock.Elapsed.TotalSeconds;
        return work.Result;
    }

    static void Close(Peer peer) { var client = Volatile.Read(ref peer.Client); if (client != null) client.Dispose(); }

    // Nobody waits for an answer that is no longer needed. Only a read from the share cannot be ended.
    static void End(Work work, List<Thread> threads) {
        var clock = Stopwatch.StartNew();
        foreach (var thread in threads) {
            while (!thread.Join(50) && clock.ElapsedMilliseconds < 35000) foreach (var peer in work.Peers.Values) Close(peer);
        }
    }

    static Thread Start(Action work) { var thread = new Thread(() => { try { work(); } catch (Exception e) { Trace.WriteLine(e); } }) { IsBackground = true }; thread.Start(); return thread; }

    void FromShare(Work work) {
        while (!work.Over && !stopped) {
            // First what no other PC has. A piece that others have comes from here only when they are slow.
            int piece = work.Take(null, p => !work.Peers.Values.Any(peer => peer.Failures < 3 && p < peer.Have.Length && peer.Have[p] != 0));
            if (piece < 0 && work.Slow) piece = work.Take(null, p => true);
            if (piece < 0) piece = work.TakeOver(5000);
            if (piece < 0) { Thread.Sleep(100); continue; }
            if (ShareDelay > 0) Thread.Sleep(ShareDelay);
            try {
                var bytes = work.Content.Read(work.Share, piece);
                if (!work.Content.Fits(piece, bytes)) { work.Fail("the share has other content than the server recorded: run the job 'Hashes for peer caching' again"); return; }
                work.Done(piece, bytes, null);
            } catch (Exception e) { work.Back(piece, null); work.Fail(e.Message); return; }
        }
    }

    static byte[] Timed(Peer peer, Func<byte[]> request) {
        Volatile.Write(ref peer.Since, Environment.TickCount64);
        try { return request(); } finally { Volatile.Write(ref peer.Since, 0); }
    }

    void FromPeer(Work work, Peer peer) {
        string name = peer.Address.ToString(); int piece = -1;
        try {
            using (var client = new TcpClient { NoDelay = true, ReceiveTimeout = 30000, SendTimeout = 30000 }) {
                Volatile.Write(ref peer.Client, client);
                if (!client.ConnectAsync(peer.Address.Address, peer.Address.Port).Wait(3000)) throw new IOException("no connection");
                var stream = client.GetStream();
                long asked = -10000;
                while (!work.Over && !stopped) {
                    if (Environment.TickCount64 - asked > 250) { peer.Have = Timed(peer, () => Request(stream, work.Content, AskHave, 0, work.Content.Pieces)) ?? peer.Have; asked = Environment.TickCount64; }
                    piece = work.Take(peer, p => peer.Have[p] == 1);
                    if (piece < 0) { Thread.Sleep(100); continue; }
                    var bytes = Timed(peer, () => Request(stream, work.Content, AskPiece, piece, work.Content.Length(piece)));
                    if (bytes == null) { work.Back(piece, peer); piece = -1; Thread.Sleep(200); continue; }
                    if (!work.Content.Fits(piece, bytes)) throw new InvalidDataException("a piece that is not the recorded one");
                    work.Done(piece, bytes, name); piece = -1; peer.Failures = 0;
                }
            }
        } catch (Exception e) {
            if (piece >= 0) work.Back(piece, peer);
            // Closed by End: no fault of the other PC.
            if (work.Over) return;
            peer.Have = Array.Empty<byte>();
            // A damaged or forged answer: nothing more from this PC. A lost connection: a few more tries.
            if (e is InvalidDataException || e is CryptographicException || ++peer.Failures >= 5) { banned[work.Content.Id + " " + name] = true; Peer gone; work.Peers.TryRemove(name, out gone); }
            else Thread.Sleep(1000);
        }
    }
}
