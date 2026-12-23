# Live CPU, memory and disk load telemetry without WMI or PerformanceCounter.
# Part of the Rdt module and dot-sourced by Show-RdtProgress.ps1.

$script:RdtCpuDetailCache = $null

function Initialize-RdtSystemLoadNative {
    if ('RdtSystemLoadNative' -as [type]) { return $true }
    try {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class RdtSystemLoadNative {
    [StructLayout(LayoutKind.Sequential)]
    public struct FILETIME64 {
        public uint Low;
        public uint High;
        public ulong Value { get { return ((ulong)High << 32) | Low; } }
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MEMORYSTATUSEX {
        public uint dwLength;
        public uint dwMemoryLoad;
        public ulong ullTotalPhys;
        public ulong ullAvailPhys;
        public ulong ullTotalPageFile;
        public ulong ullAvailPageFile;
        public ulong ullTotalVirtual;
        public ulong ullAvailVirtual;
        public ulong ullAvailExtendedVirtual;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool GetSystemTimes(out FILETIME64 idle, out FILETIME64 kernel, out FILETIME64 user);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool GlobalMemoryStatusEx(ref MEMORYSTATUSEX lpBuffer);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sec, uint creation, uint flags, IntPtr template);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool DeviceIoControl(IntPtr handle, uint code, IntPtr inBuf, uint inSize, byte[] outBuf, uint outSize, out uint bytesReturned, IntPtr overlapped);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool CloseHandle(IntPtr handle);

    [DllImport("ntdll.dll")]
    public static extern int NtQuerySystemInformation(int infoClass, byte[] info, uint length, out uint returnLength);

    public static bool TryGetDiskPerf(out long totalBytes, out long idleTicks, out long queryTicks, out int diskMask) {
        totalBytes = 0;
        idleTicks = 0;
        queryTicks = 0;
        diskMask = 0;
        int hits = 0;
        byte[] buf = new byte[256];
        IntPtr invalid = new IntPtr(-1);
        for (int i = 0; i < 4; i++) {
            IntPtr h = CreateFileW(@"\\.\PhysicalDrive" + i, 0, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
            if (h == invalid || h == IntPtr.Zero) continue;
            try {
                uint ret = 0;
                if (DeviceIoControl(h, 0x00070020u, IntPtr.Zero, 0, buf, (uint)buf.Length, out ret, IntPtr.Zero) && ret >= 64) {
                    long bytesRead = BitConverter.ToInt64(buf, 0);
                    long bytesWritten = BitConverter.ToInt64(buf, 8);
                    long idle = BitConverter.ToInt64(buf, 32);
                    long query = BitConverter.ToInt64(buf, 56);
                    if (query > 0 || bytesRead > 0 || bytesWritten > 0) {
                        totalBytes += bytesRead + bytesWritten;
                        idleTicks += idle;
                        queryTicks += query;
                        diskMask |= (1 << i);
                        hits++;
                    }
                }
            } finally {
                CloseHandle(h);
            }
        }
        return hits > 0 && queryTicks > 0;
    }

    public static bool TryGetNtIoBytes(out long totalBytes) {
        totalBytes = 0;
        byte[] buf = new byte[512];
        uint ret = 0;
        if (NtQuerySystemInformation(2, buf, (uint)buf.Length, out ret) == 0 && ret >= 24) {
            long readBytes = BitConverter.ToInt64(buf, 8);
            long writeBytes = BitConverter.ToInt64(buf, 16);
            totalBytes = readBytes + writeBytes;
            return totalBytes >= 0;
        }
        return false;
    }
}
'@
        return $true
    } catch {
        return $false
    }
}

function Get-RdtCpuDetailLabel {
    if ($null -ne $script:RdtCpuDetailCache) { return $script:RdtCpuDetailCache }
    $detail = "$([Environment]::ProcessorCount) cores"
    try {
        $mhz = Get-ItemPropertyValue -LiteralPath 'HKLM:\HARDWARE\DESCRIPTION\System\CentralProcessor\0' -Name '~MHz' -ErrorAction Stop
        if ([double]$mhz -gt 0) {
            $detail = [string]::Format([Globalization.CultureInfo]::InvariantCulture, '{0:0.0} GHz', ([double]$mhz / 1000.0))
        }
    } catch {
        Write-Verbose "CPU clock speed unavailable: $($_.Exception.Message)"
    }
    $script:RdtCpuDetailCache = $detail
    return $detail
}

function Get-RdtSystemLoadRaw {
    if (-not $IsWindows -or -not (Initialize-RdtSystemLoadNative)) { return $null }
    $now = [datetime]::UtcNow
    $idle = New-Object RdtSystemLoadNative+FILETIME64
    $kernel = New-Object RdtSystemLoadNative+FILETIME64
    $user = New-Object RdtSystemLoadNative+FILETIME64
    $cpuOk = [RdtSystemLoadNative]::GetSystemTimes([ref]$idle, [ref]$kernel, [ref]$user)

    $mem = New-Object RdtSystemLoadNative+MEMORYSTATUSEX
    $mem.dwLength = [uint32][Runtime.InteropServices.Marshal]::SizeOf([type][RdtSystemLoadNative+MEMORYSTATUSEX])
    $memOk = [RdtSystemLoadNative]::GlobalMemoryStatusEx([ref]$mem)

    [long]$diskBytes = 0; [long]$diskIdle = 0; [long]$diskQuery = 0; [int]$diskMask = 0
    $diskSource = 'none'
    if ([RdtSystemLoadNative]::TryGetDiskPerf([ref]$diskBytes, [ref]$diskIdle, [ref]$diskQuery, [ref]$diskMask)) {
        $diskSource = 'diskperf'
    } elseif ([RdtSystemLoadNative]::TryGetNtIoBytes([ref]$diskBytes)) {
        $diskSource = 'ntsysinfo'
    }

    [pscustomobject]@{
        TimestampUtc  = $now
        CpuOk         = [bool]$cpuOk
        CpuIdle       = [uint64]$idle.Value
        CpuKernel     = [uint64]$kernel.Value
        CpuUser       = [uint64]$user.Value
        CpuDetail     = Get-RdtCpuDetailLabel
        MemOk         = [bool]$memOk
        MemLoad       = [int]$mem.dwMemoryLoad
        MemTotalBytes = [uint64]$mem.ullTotalPhys
        MemAvailBytes = [uint64]$mem.ullAvailPhys
        DiskBytes     = [int64]$diskBytes
        DiskIdle      = [int64]$diskIdle
        DiskQuery     = [int64]$diskQuery
        DiskMask      = [int]$diskMask
        DiskSource    = $diskSource
    }
}

function ConvertFrom-RdtSystemLoadSample {
    param($Previous = $null, [Parameter(Mandatory)]$Current)

    $cpuPct = $null
    if ($Previous -and $Current.CpuOk -and $Previous.CpuOk) {
        $total = ([double]$Current.CpuKernel - [double]$Previous.CpuKernel) + ([double]$Current.CpuUser - [double]$Previous.CpuUser)
        $idleDelta = [double]$Current.CpuIdle - [double]$Previous.CpuIdle
        if ($total -gt 0 -and $idleDelta -ge 0) {
            $busy = ($total - $idleDelta) / $total * 100.0
            $cpuPct = [int][Math]::Max(0, [Math]::Min(100, [Math]::Round($busy)))
        }
    }

    $memPct = $null; $memUsed = [uint64]0; $memTotal = [uint64]0
    if ($Current.MemOk -and $Current.MemTotalBytes -gt 0) {
        $memTotal = [uint64]$Current.MemTotalBytes
        $avail = [uint64][Math]::Min([double]$memTotal, [double]$Current.MemAvailBytes)
        $memUsed = [uint64]($memTotal - $avail)
        $memPct = [int][Math]::Max(0, [Math]::Min(100, [int]$Current.MemLoad))
    }

    $diskPct = $null; $diskMbps = $null
    # The first sample has nothing to compare with: it must still come back as the baseline of the next one.
    $sameDisks = $Previous -and (($Current.DiskSource -ne 'diskperf') -or
        [int]($Previous.PSObject.Properties['DiskMask']?.Value ?? 0) -eq [int]($Current.PSObject.Properties['DiskMask']?.Value ?? 0)
    )
    if ($Previous -and $Current.DiskSource -in 'diskperf', 'ntsysinfo' -and $Previous.DiskSource -eq $Current.DiskSource -and $sameDisks) {
        $elapsed = ([datetime]$Current.TimestampUtc - [datetime]$Previous.TimestampUtc).TotalSeconds
        if ($elapsed -gt 0.05) {
            $bytesDelta = [Math]::Max(0.0, ([double]$Current.DiskBytes - [double]$Previous.DiskBytes))
            $diskMbps = $bytesDelta / 1MB / $elapsed
            if ($Current.DiskSource -eq 'diskperf') {
                $queryDelta = [double]$Current.DiskQuery - [double]$Previous.DiskQuery
                $idleDelta = [double]$Current.DiskIdle - [double]$Previous.DiskIdle
                if ($queryDelta -gt 0) {
                    $busy = 1.0 - ($idleDelta / $queryDelta)
                    $diskPct = [int][Math]::Max(0, [Math]::Min(100, [Math]::Round($busy * 100.0)))
                }
            }
            if ($null -eq $diskPct -or ($diskPct -eq 0 -and $diskMbps -gt 0.5)) {
                $diskPct = [int][Math]::Max(0, [Math]::Min(100, [Math]::Round($diskMbps / 500.0 * 100.0)))
            }
        }
    }

    [pscustomobject]@{
        CpuPercent       = $cpuPct
        CpuDetail        = [string]$Current.CpuDetail
        MemoryPercent    = $memPct
        MemoryUsedBytes  = $memUsed
        MemoryTotalBytes = $memTotal
        DiskPercent      = $diskPct
        DiskMBps         = $diskMbps
        DiskSource       = [string]$Current.DiskSource
        Sample           = $Current
    }
}

function Get-RdtSystemLoad {
    param($Previous = $null)
    try {
        $raw = Get-RdtSystemLoadRaw
        if (-not $raw) { throw 'unavailable' }
        return ConvertFrom-RdtSystemLoadSample -Previous $Previous -Current $raw
    } catch {
        return [pscustomobject]@{
            CpuPercent       = $null
            CpuDetail        = ''
            MemoryPercent    = $null
            MemoryUsedBytes  = [uint64]0
            MemoryTotalBytes = [uint64]0
            DiskPercent      = $null
            DiskMBps         = $null
            DiskSource       = 'none'
            Sample           = $Previous
        }
    }
}

function Format-RdtSystemLoad {
    param($Load = $null)
    $inv = [Globalization.CultureInfo]::InvariantCulture
    $cpuPct = if ($Load -and $null -ne $Load.CpuPercent) { [int][Math]::Max(0, [Math]::Min(100, $Load.CpuPercent)) } else { $null }
    $memPct = if ($Load -and $null -ne $Load.MemoryPercent) { [int][Math]::Max(0, [Math]::Min(100, $Load.MemoryPercent)) } else { $null }
    $diskPct = if ($Load -and $null -ne $Load.DiskPercent) { [int][Math]::Max(0, [Math]::Min(100, $Load.DiskPercent)) } else { $null }

    $memDetail = if ($Load -and $Load.MemoryTotalBytes -gt 0) {
        $usedGb = [double]$Load.MemoryUsedBytes / 1GB
        $totalGb = [double]$Load.MemoryTotalBytes / 1GB
        $fmtTotal = if ([Math]::Abs($totalGb - [Math]::Round($totalGb)) -lt 0.05) { '{1:0}' } else { '{1:0.0}' }
        [string]::Format($inv, "{0:0.0} / $fmtTotal GB", $usedGb, $totalGb)
    } else { '' }

    $diskDetail = if ($Load -and $null -ne $Load.DiskMBps) {
        [string]::Format($inv, '{0:0} MB/s', [Math]::Max(0.0, [double]$Load.DiskMBps))
    } else { '' }

    @(
        [pscustomobject]@{ Label = 'CPU';  Detail = $(if ($Load) { [string]$Load.CpuDetail } else { '' }); Value = $(if ($null -ne $cpuPct) { "$cpuPct%" } else { 'n/a' }); Percent = $(if ($null -ne $cpuPct) { $cpuPct } else { 0 }); Color = '#4CB8FF' }
        [pscustomobject]@{ Label = 'MEM';  Detail = $memDetail;  Value = $(if ($null -ne $memPct) { "$memPct%" } else { 'n/a' }); Percent = $(if ($null -ne $memPct) { $memPct } else { 0 }); Color = '#6CCB5F' }
        [pscustomobject]@{ Label = 'DISK'; Detail = $diskDetail; Value = $(if ($null -ne $diskPct) { "$diskPct%" } else { 'n/a' }); Percent = $(if ($null -ne $diskPct) { $diskPct } else { 0 }); Color = '#FFB454' }
    )
}
