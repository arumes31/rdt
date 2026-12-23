# Repeats and time limit of a step: the attributes retryCount, retryPauseSeconds and timeLimitMinutes in TS.xml.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

# The running step's clock, or $null. Long loops inside the engine ask it (Assert-RdtStepTime).
$script:RdtStepWatch = $null

function Get-RdtStepNumber {
    <# A whole number from an attribute of the step, limited to $Minimum..$Maximum. A wrong value is named in the log and ignored: $null. #>
    param($Step, [string]$Name, [int]$Minimum, [int]$Maximum, [string]$LogPath)
    $raw = $Step.GetAttribute($Name).Trim()
    if (-not $raw) { return $null }
    $value = 0
    if ([int]::TryParse($raw, [Globalization.NumberStyles]::None, [cultureinfo]::InvariantCulture, [ref]$value) -and $value -ge $Minimum -and $value -le $Maximum) { return $value }
    Write-RdtLog -Message "$($Step.GetAttribute('name')): $Name='$raw' is not a number from $Minimum to $Maximum and is ignored" -Level WARN -Path $LogPath
    $null
}

function Get-RdtStepSafety {
    <#
        What may happen to a step that failed. Erases: running it again deletes data, so that is never done without
        asking. CanSkip: the PC still works without it. Steps that prepare the disk, the image, the start of Windows
        or the answer file, save the user's data or check the PC cannot be left out; allowSkip="false" says so for any other step.
    #>
    param($Step)
    $action = [string]$Step.SelectSingleNode('action')?.InnerText
    $handler = Get-RdtNativeHandler -Type $Step.GetAttribute('type') -Action $action
    $erases = $handler -in 'partition', 'wipedisk', 'apply' -or
        $action -match '(?i)\bdiskpart\b|\bformat(\.com)?["'']?\s+[a-z]:|\b(Clear-Disk|Initialize-Disk|Format-Volume|Remove-Partition)\b|/Apply-(Image|Ffu)\b'
    # 'exit 1' is a guard: a step that only runs, and fails, when a check did not hold.
    $needed = $handler -in 'capture', 'validate', 'bioscheck', 'bootpe', 'bootpe-stage', 'bootpe-bcd', 'sysprep', 'configure', 'gather',
        'nextphase', 'vhdcreate', 'securewipe', 'userstate-capture', 'userstate-restore' -or $action -match '(?i)\bexit(\s+/b)?\s+[1-9]' -or
        $action -match '(?i)\b(bcdboot|bcdedit|bootsect)\b'
    [pscustomobject]@{ Handler = $handler; Erases = [bool]$erases
        CanSkip = -not $erases -and -not $needed -and $Step.GetAttribute('allowSkip') -ine 'false' }
}

function Get-RdtStepLimits {
    <# Retries after a failure, the pause between them and the time limit of one try. AutomaticStepRetries is the default for steps that name no count. #>
    param($Step, $Variables, [string]$LogPath)
    $name = $Step.GetAttribute('name')
    $safety = Get-RdtStepSafety $Step
    $retries = Get-RdtStepNumber $Step 'retryCount' 0 20 $LogPath
    $named = $null -ne $retries
    if (-not $named) {
        $retries = 0
        $rule = Get-RdtVariable $Variables 'AutomaticStepRetries'
        if ($rule -and -not ([int]::TryParse($rule, [ref]$retries) -and $retries -ge 0 -and $retries -le 20)) {
            Write-RdtLog -Message "AutomaticStepRetries '$rule' is not a number from 0 to 20 and is ignored" -Level WARN -Path $LogPath
            $retries = 0
        }
    }
    # A wipe needs the approval of somebody at the PC, for each try.
    if ($retries -and ($safety.Erases -or $safety.Handler -eq 'securewipe')) {
        if ($named) { Write-RdtLog -Message "${name}: retryCount is ignored, a step that erases data is never repeated without asking" -Level WARN -Path $LogPath }
        $retries = 0
    }
    $minutes = Get-RdtStepNumber $Step 'timeLimitMinutes' 1 10080 $LogPath
    if ($minutes -and $safety.Handler -eq 'firmware') {
        Write-RdtLog -Message "${name}: timeLimitMinutes is ignored, ending a firmware update could damage the PC" -Level WARN -Path $LogPath
        $minutes = $null
    }
    [pscustomobject]@{ Retries = $retries; PauseSeconds = (Get-RdtStepNumber $Step 'retryPauseSeconds' 0 3600 $LogPath) ?? 30; LimitMinutes = $minutes ?? 0 }
}

function Initialize-RdtStepWatch {
    if ('RdtStepWatch' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

// Follows every process that starts below this one, also when its parent has ended by then. Once the limit has passed
// it ends them, again and again until the step returns: a step may start its next program when the first one ends.
public sealed class RdtStepWatch : IDisposable {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct Entry {
        public uint Size, Usage, Id; public IntPtr Heap; public uint Module, Threads, Parent; public int Priority; public uint Flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string File;
    }
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint id);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr snapshot, ref Entry entry);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr snapshot, ref Entry entry);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);

    readonly DateTime since = DateTime.Now;
    readonly Stopwatch clock = Stopwatch.StartNew();
    readonly TimeSpan limit;
    readonly ManualResetEvent done = new ManualResetEvent(false);
    readonly Dictionary<int, DateTime> family = new Dictionary<int, DateTime>();
    readonly Thread worker;
    volatile bool expired;

    public RdtStepWatch(TimeSpan limit) {
        this.limit = limit;
        worker = new Thread(Run) { IsBackground = true, Name = "RDT step limit" };
        worker.Start();
    }

    public bool Expired { get { return expired; } }

    void Run() {
        do {
            try {
                Look();
                if (clock.Elapsed >= limit) { expired = true; End(); }
            } catch (Exception) { if (clock.Elapsed >= limit) expired = true; }
        } while (!done.WaitOne(500));
    }

    void Look() {
        var parents = new Dictionary<int, int>();
        IntPtr snapshot = CreateToolhelp32Snapshot(2, 0);
        if (snapshot == new IntPtr(-1)) return;
        try {
            var entry = new Entry { Size = (uint)Marshal.SizeOf(typeof(Entry)) };
            for (bool more = Process32FirstW(snapshot, ref entry); more; more = Process32NextW(snapshot, ref entry)) parents[(int)entry.Id] = (int)entry.Parent;
        } finally { CloseHandle(snapshot); }
        int self = Process.GetCurrentProcess().Id;
        for (bool found = true; found; ) {
            found = false;
            foreach (var pair in parents) {
                if (pair.Key == self || family.ContainsKey(pair.Key) || (pair.Value != self && !family.ContainsKey(pair.Value))) continue;
                try {
                    using (var process = Process.GetProcessById(pair.Key)) {
                        // Older ones are not of this step (the progress screen), or carry the number of a process that has ended.
                        DateTime started = process.StartTime;
                        if (started < since || (pair.Value != self && started < family[pair.Value])) continue;
                        family[pair.Key] = started; found = true;
                    }
                } catch (Exception) { }
            }
        }
    }

    void End() {
        foreach (var member in family) {
            try { using (var process = Process.GetProcessById(member.Key)) { if (process.StartTime == member.Value) process.Kill(); } } catch (Exception) { }
        }
    }

    public void Dispose() { done.Set(); worker.Join(5000); }
}
'@
}

function Start-RdtStepWatch {
    param([Parameter(Mandatory)][hashtable]$Context)
    $limit = [double]($Context['StepLimits']?.LimitMinutes)
    if ($Context.Simulate -or $limit -le 0 -or -not $IsWindows) { return }
    Initialize-RdtStepWatch
    $script:RdtStepWatch = [RdtStepWatch]::new([timespan]::FromMinutes($limit))
}

function Stop-RdtStepWatch {
    <# Ends the clock of the step; $true when the step went over its limit. #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Name)
    $watch = $script:RdtStepWatch
    if (-not $watch) { return $false }
    $script:RdtStepWatch = $null
    $watch.Dispose()
    if (-not $watch.Expired) { return $false }
    Write-RdtLog -Message "$Name did not finish within its limit of $($Context['StepLimits']?.LimitMinutes) min: stopped it and every process it started" -Level ERROR -Path $Context.LogPath
    $Context.StepError = [ordered]@{ Source = 'rdt'; Code = '1460' }
    $true
}

function Assert-RdtStepTime {
    <# For loops that wait without a process of their own, and between the parts of a step: no part starts after the limit. #>
    if ($script:RdtStepWatch -and $script:RdtStepWatch.Expired) { throw [TimeoutException]::new('the step reached its time limit') }
}

function Invoke-RdtStepInTime {
    <# A native step, where reaching the time limit is an ordinary failure (1460), so that continueOnError and the retries count for it. #>
    param([string]$Handler, [hashtable]$Context, [Xml.XmlElement]$Step)
    try { return Invoke-RdtNativeStep -Handler $Handler -Context $Context -Step $Step }
    catch {
        if (-not ($script:RdtStepWatch -and $script:RdtStepWatch.Expired)) { throw }
        return 1460
    }
}
