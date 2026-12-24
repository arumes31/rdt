# Tests for the progress file, telemetry, diagnostics and Material 3 dock screen. No window is shown.
Write-Host "`n-- Progress screen --"
$progressModule = Get-Module Rdt
$progressTemp = New-TempDir
$savedProgress = $env:RDT_PROGRESS
try {
    $env:RDT_PROGRESS = $null
    . (Join-Path (Split-Path -Parent $PSScriptRoot) 'Show-RdtProgress.ps1')
    $sequence = Join-Path $progressTemp 'ts.xml'
    Write-TestFile $sequence '<sequence version="3.00" name="W"><step type="SMS_TaskSequence_RunCommandLineAction" name="Prepare"><action>cmd.exe /c echo a</action></step><step type="SMS_TaskSequence_RunCommandLineAction" name="Windows Update"><action>cscript.exe "%SCRIPTROOT%\ZTIWindowsUpdate.wsf"</action></step><step type="SMS_TaskSequence_RunCommandLineAction" name="Finish"><action>cmd.exe /c echo b</action></step></sequence>'
    $context = @{ Completed = [System.Collections.Generic.HashSet[string]]::new(); Variables = @{ WindowsUpdate = 'NO'; RdtStarted = '2026-12-21 14:00:00Z' }; TaskSequence = $sequence
        LogPath = (Join-Path $progressTemp 'rdt.log'); Phase = 'FullOS' }
    $write = { param($key, $status, [Nullable[int]]$pct = $null, [string]$state = 'running', [Nullable[int]]$reboot = $null)
        & $progressModule { param($c, $k, $s, $p, $st, $rb) Write-RdtProgress -Context $c -Key $k -Status $s -StepPercent $p -State $st -RebootSeconds $rb } $context $key $status $pct $state $reboot
        $data = Get-Content -LiteralPath (Join-Path $progressTemp 'RDTProgress.json') -Raw | ConvertFrom-Json
        [pscustomobject]@{ Data = $data; View = ConvertTo-RdtProgressView -Data $data -Now ([datetime]::new(2026, 12, 21, 14, 23, 0)) } }
    $first = & $write '1' running
    Assert-Equal 'running,skipped,pending' (@($first.Data.Steps.Status) -join ',') 'progress: Windows Update turned off is skipped from the first write'
    Assert-Equal 'Step 1 of 2' $first.View.Counter 'progress: the step count leaves out updates turned off from the start'
    Assert-Contains $first.View.DoneText '1 skipped' 'progress: done text reports skipped step count'
    $null = & $write '1' done
    $update = & $write '2' running
    Assert-Equal 'done,skipped,pending' (@($update.Data.Steps.Status) -join ',') 'progress: the update step stays skipped while it runs'
    Assert-Equal 50 $update.View.Percent 'progress: updates turned off weigh nothing in the share done'
    Assert-Equal 'Step 2 of 2' $update.View.Counter 'progress: a hidden running step counts as the next visible step'
    Assert-Equal 'Finish' $update.View.Current 'progress: a hidden running step names the next visible step'
    $null = & $write '2' skipped
    $last = & $write '3' running 64
    Assert-Equal 'Step 2 of 2' $last.View.Counter 'progress: the next step keeps its number'
    Assert-Equal 64 $last.Data.Steps[2].Percent 'progress: non-app step publishes substep percent'
    $hiddenLast = $last.Data | ConvertTo-Json -Depth 6 | ConvertFrom-Json; $hiddenLast.Steps[2].Status = 'skipped'; $hiddenLast.Current = 2
    Assert-Equal 'Step 1 of 1' (ConvertTo-RdtProgressView -Data $hiddenLast).Counter 'progress: a hidden last step points at the last visible one'
    $rb = & $write '3' running $null 'rebooting' 10
    Assert-Equal 10 $rb.View.RebootSeconds 'progress: rebooting state exposes countdown seconds'

    # A restart: the Preinstall group no longer matches its phase, and a new process reads the saved state.
    $phased = Join-Path $progressTemp 'phased.xml'
    Write-TestFile $phased '<sequence version="3.00" name="P"><group name="Preinstall"><step type="BDD_InstallOS" name="Install Windows"><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action></step><step type="SMS_TaskSequence_RunCommandLineAction" name="Never ran"><action>cmd.exe /c echo a</action></step></group><group name="State Restore"><step type="BDD_InstallApplication" name="Applications"><action>cscript.exe "%SCRIPTROOT%\ZTIApplications.wsf"</action></step><step type="SMS_TaskSequence_RunCommandLineAction" name="Finish"><action>cmd.exe /c echo b</action></step></group></sequence>'
    $savedVariables = @{ RdtStarted = '2026-12-21 14:00:00Z' }
    $savedSteps = [System.Collections.Generic.HashSet[string]]::new()
    $boot = { @{ Completed = $savedSteps; Variables = $savedVariables; TaskSequence = $phased; LogPath = (Join-Path $progressTemp 'rdt.log'); Phase = 'FullOS' } }
    $context = & $boot
    $null = & $write '1/1' running
    [void]$savedSteps.Add('1/1')
    $beforeRestart = & $write '1/1' done
    $context = & $boot
    $afterRestart = & $write '1' skipped
    Assert-Equal 'done,skipped,pending,pending' (@($afterRestart.Data.Steps.Status) -join ',') 'progress: a group skipped after a restart keeps the steps that ran'
    Assert-True ($beforeRestart.View.Percent -gt 50 -and $afterRestart.View.Percent -ge $beforeRestart.View.Percent) "progress: the share done survives a restart [$($beforeRestart.View.Percent) -> $($afterRestart.View.Percent)]"
    $null = & $write '2/1' running
    & $progressModule { param($c) Write-RdtProgress -Context $c -Items @(1..10 | ForEach-Object { [pscustomobject]@{ Name = "App $_"; Status = 'done' } }) } $context
    [void]$savedSteps.Add('2/1')
    $appsDone = & $write '2/1' done
    $context = & $boot
    $resumedApps = & $write '2/2' running
    Assert-True ($resumedApps.View.Percent -ge $appsDone.View.Percent) "progress: a restart after the applications does not lower the share [$($appsDone.View.Percent) -> $($resumedApps.View.Percent)]"

    # Close policy including the 5s success hold.
    $cleaning = [pscustomobject]@{ State = 'succeeded'; Close = $false; Steps = @([pscustomobject]@{ Key = 'cleanup'; Status = 'running' }) }
    $working = [pscustomobject]@{ State = 'running'; Close = $false; Steps = @([pscustomobject]@{ Key = '1'; Status = 'running' }) }
    $doneRun = [pscustomobject]@{ State = 'succeeded'; Close = $false; Steps = @() }
    $failedRun = [pscustomobject]@{ State = 'failed'; Close = $false; Steps = @() }
    Assert-True (Test-RdtProgressClose -Data $cleaning -EngineGone $false -FileGone $true) 'progress: the screen steps aside once the cleanup removed its file, before the finish page opens'
    Assert-True (-not (Test-RdtProgressClose -Data $doneRun -EngineGone $true -FileGone $false -HoldElapsedSeconds 2)) 'progress: success holds briefly before closing'
    Assert-True (Test-RdtProgressClose -Data $doneRun -EngineGone $true -FileGone $false -HoldElapsedSeconds 6) 'progress: success closes after hold period'
    Assert-True (-not (Test-RdtProgressClose -Data $working -EngineGone $false -FileGone $true)) 'progress: a missing file during the deployment keeps the screen'
    Assert-True (-not (Test-RdtProgressClose -Data $failedRun -EngineGone $true -FileGone $false)) 'progress: a failed deployment keeps its screen'
    Assert-True (Test-RdtProgressClose -Data $working -EngineGone $true -FileGone $false) 'progress: the screen closes when the engine ends without a failure'
    Assert-True (-not (Test-RdtProgressClose -Data $null -EngineGone $false -FileGone $true)) 'progress: no file read yet keeps the screen'

    # Non-app substep percent, ETA clock time, stall detector, pinned failed app and "and N more".
    $est = Get-RdtProgressEstimate -Steps @(
        [pscustomobject]@{ Kind = 'apply'; Status = 'running'; Percent = 50; Items = @() }
        [pscustomobject]@{ Kind = 'other'; Status = 'pending'; Items = @() }
    ) -ActiveSeconds 180 -State running -StepSeconds 180 -Now ([datetime]::new(2026, 12, 21, 14, 23, 0))
    Assert-Equal 48 $est.Percent 'progress estimate: apply substep percent moves overall share'
    Assert-Equal '14:26' $est.EtaClock 'progress estimate: computes clock time ETA'
    Assert-Contains (Test-RdtProgressStall -State 'running' -SinceWriteSeconds 360) '6 min' 'stall detector: warns after threshold'
    Assert-Equal '' (Test-RdtProgressStall -State 'running' -SinceWriteSeconds 60) 'stall detector: silent before threshold'
    Assert-Equal '' (Test-RdtProgressStall -State 'succeeded' -SinceWriteSeconds 600) 'stall detector: silent when finished'

    $manyApps = @(foreach ($i in 1..12) { [pscustomobject]@{ Name = "App $i"; Status = $(if ($i -eq 1) { 'failed' } elseif ($i -lt 8) { 'done' } elseif ($i -eq 8) { 'running' } else { 'pending' }) } })
    $disp = @(Get-RdtProgressDisplayRows -Rows @([pscustomobject]@{ Name = 'Apps'; Status = 'running'; Group = 'State Restore'; Items = $manyApps }) -IncludeMore)
    Assert-True ([bool]($disp | Where-Object { $_.Name -eq '1. App 1' -and $_.Status -eq 'failed' })) 'progress rows: failed app stays pinned in view'
    Assert-True ([bool]($disp | Where-Object { $_.Name -like 'and * more' })) 'progress rows: summary row shows elided app count'

    # Network degradation helper.
    Assert-True (Test-RdtNetworkDegraded -Status @()) 'network: empty status is degraded'
    Assert-True (Test-RdtNetworkDegraded -Status @([pscustomobject]@{ Address = '169.254.1.2'; Gateway = '10.0.0.1' })) 'network: APIPA is degraded'
    Assert-True (Test-RdtNetworkDegraded -Status @([pscustomobject]@{ Address = '10.0.0.5'; Gateway = '' })) 'network: missing gateway is degraded'
    Assert-True (-not (Test-RdtNetworkDegraded -Status @([pscustomobject]@{ Address = '10.0.0.5'; Gateway = '10.0.0.1' }))) 'network: routable address is healthy'

    # SystemLoad deterministic math + formatting + live smoke.
    $t0 = [datetime]::new(2026, 12, 21, 14, 0, 0, [DateTimeKind]::Utc)
    $s0 = [pscustomobject]@{ TimestampUtc = $t0; CpuOk = $true; CpuIdle = [uint64]100; CpuKernel = [uint64]200; CpuUser = [uint64]100; CpuDetail = '3.4 GHz'; MemOk = $true; MemLoad = 52; MemTotalBytes = [uint64](16 * 1GB); MemAvailBytes = [uint64](8 * 1GB); DiskBytes = [int64]0; DiskIdle = [int64]0; DiskQuery = [int64]0; DiskMask = 1; DiskSource = 'diskperf' }
    $s1 = [pscustomobject]@{ TimestampUtc = $t0.AddSeconds(1); CpuOk = $true; CpuIdle = [uint64]125; CpuKernel = [uint64]250; CpuUser = [uint64]150; CpuDetail = '3.4 GHz'; MemOk = $true; MemLoad = 52; MemTotalBytes = [uint64](16 * 1GB); MemAvailBytes = [uint64](8 * 1GB); DiskBytes = [int64](250 * 1MB); DiskIdle = [int64]250; DiskQuery = [int64]1000; DiskMask = 1; DiskSource = 'diskperf' }
    $load = ConvertFrom-RdtSystemLoadSample -Previous $s0 -Current $s1
    Assert-Equal 75 $load.CpuPercent 'system load: CPU delta percent'
    Assert-Equal 52 $load.MemoryPercent 'system load: memory percent'
    Assert-Equal 75 $load.DiskPercent 'system load: diskperf busy percent'
    $firstLoad = ConvertFrom-RdtSystemLoadSample -Current $s0
    Assert-Equal '52|True' "$($firstLoad.MemoryPercent)|$([object]::ReferenceEquals($firstLoad.Sample, $s0))" 'system load: a first disk performance sample shows memory and becomes the baseline'
    $sPlug = $s1.PSObject.Copy(); $sPlug.DiskMask = 3
    Assert-Equal $null (ConvertFrom-RdtSystemLoadSample -Previous $s0 -Current $sPlug).DiskPercent 'system load: disk membership change resets disk baseline'
    $rows = @(Format-RdtSystemLoad -Load $load)
    Assert-Equal 'CPU,MEM,DISK' (@($rows.Label) -join ',') 'system load: formats CPU/MEM/DISK rows'
    Assert-Equal '8.0 / 16 GB' $rows[1].Detail 'system load: invariant memory detail'
    Assert-Equal '250 MB/s' $rows[2].Detail 'system load: disk throughput detail'
    $nt0 = $s0.PSObject.Copy(); $nt0.DiskSource = 'ntsysinfo'
    $nt1 = $s1.PSObject.Copy(); $nt1.DiskSource = 'ntsysinfo'; $nt1.DiskBytes = [int64](125 * 1MB)
    Assert-Equal 25 (ConvertFrom-RdtSystemLoadSample -Previous $nt0 -Current $nt1).DiskPercent 'system load: ntsysinfo fallback scales throughput'
    $zero = ConvertFrom-RdtSystemLoadSample -Previous $s0 -Current $s0
    Assert-Equal $null $zero.CpuPercent 'system load: zero delta CPU is unavailable'
    Assert-Equal 'n/a' (Format-RdtSystemLoad -Load $null)[0].Value 'system load: null load formats as n/a'
    $live0 = Get-RdtSystemLoad
    $live1 = Get-RdtSystemLoad -Previous $live0.Sample
    Assert-Equal 3 @(Format-RdtSystemLoad -Load $live1).Count 'system load: live smoke returns 3 rows'

    $clock = [pscustomobject]@{ State = 'running'; Steps = @(); Current = -1; Phase = 'FullOS'; TaskSequence = ''; ComputerName = ''; Message = ''; LogPath = ''; Close = $false; Started = '2026-12-21 14:00:00Z'; StartedClock = '07:15' }
    Assert-Equal 'Started 07:15' (ConvertTo-RdtProgressView -Data $clock).StartedText 'the start time stays the same after a restart into another time zone'

    # Log tail masking, error lines, incremental counts, removable media fallback.
    $log = Join-Path $progressTemp 'secrets.log'
    foreach ($line in 'run setup.exe -p s3cret /quiet', 'run tool -pw s3cret', 'run tool --password s3cret', 'run tool /password:s3cret', 'run tool /p:s3cret') {
        & $progressModule { param($m, $p) Write-RdtLog -Message $m -Path $p 6>$null } $line $log
        $shown = (Get-RdtProgressLogTail -Path $log).Text
        Assert-True (-not $shown.Contains('s3cret') -and $shown.Contains('********')) "progress: the log line hides the password of '$line'"
    }
    $dism = Join-Path $progressTemp 'dism.log'
    Set-Content -LiteralPath $dism -Encoding utf8 -Value @(
        '2026-12-24 10:00:00 [WARN] no driver pack', '2026-12-24 10:00:01 [INFO] [Apply image] [==                         3.0%                           ]'
        '2026-12-24 10:00:02 [INFO] [Apply image] Applying image', '2026-12-24 10:00:03 [INFO] [Apply image] [==========================97.0%=============             ]')
    $recent = @(Get-RdtProgressLogTail -Path $dism -Count 6)
    Assert-Equal 'no driver pack|[Apply image] Applying image|Apply image' ($recent.Text -join '|') 'live box: only the newest bar of a program stays, without its characters'
    Assert-Equal 'True||97' "$($recent[0].Warn)|$($recent[1].Percent)|$($recent[2].Percent)" 'live box: a warning is marked, and the bar becomes a percentage'
    Assert-Equal "50% $([char]0x00B7) about 2:00 left,97%,100%" ((Format-RdtLivePercent 50 120), (Format-RdtLivePercent 97.4 5), (Format-RdtLivePercent 100 300) -join ',') 'live box: the time left comes from the pace of the step'
    foreach ($line in 'mkdir -path C:\Temp', 'msiexec /passive /qn', 'Install-Thing -PassThru') {
        Assert-Equal $line (& $progressModule { param($m) Hide-RdtSecrets $m } $line) "secrets: '$line' is left as it is"
    }
    $nested = & $progressModule { Add-RdtSecret 'Kx9q'; Add-RdtSecret 'Kx9qZ7mw'; Hide-RdtSecrets 'join with Kx9qZ7mw' }
    Assert-Equal 'join with ********' $nested 'secrets: a secret containing a shorter one is masked whole'

    $diagLog = Join-Path $progressTemp 'diag.log'
    Write-TestFile $diagLog "2026-12-21 14:00:00 [INFO] ok`n2026-12-21 14:00:01 [WARN] slow share`n2026-12-21 14:00:02 [ERROR] disk failed"
    $cache = @{}
    $c1 = Get-RdtProgressLogCounts -Path $diagLog -Cache $cache
    Assert-Equal '1/1' "$($c1.Warnings)/$($c1.Errors)" 'log counts: counts WARN and ERROR lines'
    Add-Content -LiteralPath $diagLog -Value '2026-12-21 14:00:03 [WARN] retry' -Encoding utf8
    $c2 = Get-RdtProgressLogCounts -Path $diagLog -Cache $cache
    Assert-Equal '2/1' "$($c2.Warnings)/$($c2.Errors)" 'log counts: incremental update sees appended WARN'
    Assert-Equal 3 @(Get-RdtProgressLogErrors -Path $diagLog).Count 'log errors: returns WARN and ERROR lines'
    Assert-True (-not (Copy-RdtLogToRemovableMedia -LogPath (Join-Path $progressTemp 'missing.log')).Ok) 'copy log: missing log fails gracefully'

    # Off-screen bitmap paint tests at both 1400x1080 and 1024x768, including animation partial repaints.
    $screen = (Get-Content -LiteralPath (Join-Path (Split-Path -Parent $PSScriptRoot) 'Show-RdtProgress.ps1') -Raw).Replace('$PSScriptRoot', "'$(Split-Path -Parent $PSScriptRoot)'")
    $screen = $screen -replace '(?m)^\[void\]\$form\.ShowDialog\(\)\s*$', ''
    foreach ($sz in @(@(1400, 1080), @(1024, 768))) {
        $painted = & {
            . ([scriptblock]::Create($screen)) -ProgressPath (Join-Path $progressTemp 'RDTProgress.json') -EnginePid 0
            $form.ClientSize = [Drawing.Size]::new($sz[0], $sz[1])
            $left.Width = [int][Math]::Max(320, [Math]::Min(580, $sz[0] * 0.292))
            $left.Height = $sz[1]; $right.Size = [Drawing.Size]::new($sz[0] - $left.Width, $sz[1])
            $script:k = [Math]::Max(0.6, [Math]::Min(1.4, $sz[1] / 1080))
            $script:view = $first.View; $script:network = @('IP 10.0.0.5/24 · DHCP', '1 Gbit/s · gateway 10.0.0.1')
            $script:loadRows = @(Format-RdtSystemLoad -Load $load); $script:live = $recent
            $onPaint = [Windows.Forms.Control].GetMethod('OnPaint', [Reflection.BindingFlags]'NonPublic, Instance')
            $bitmap = [Drawing.Bitmap]::new($sz[0], $sz[1]); $g = [Drawing.Graphics]::FromImage($bitmap)
            try {
                [void]$onPaint.Invoke($left, @([Windows.Forms.PaintEventArgs]::new($g, [Drawing.Rectangle]::new(0, 0, $left.Width, $left.Height))))
                [void]$onPaint.Invoke($right, @([Windows.Forms.PaintEventArgs]::new($g, [Drawing.Rectangle]::new(0, 0, $right.Width, $right.Height))))
                [void]$onPaint.Invoke($left, @([Windows.Forms.PaintEventArgs]::new($g, $script:barRect)))
                if ($script:dotRect) { [void]$onPaint.Invoke($left, @([Windows.Forms.PaintEventArgs]::new($g, $script:dotRect))) }
                if ($script:loadRect) { [void]$onPaint.Invoke($left, @([Windows.Forms.PaintEventArgs]::new($g, $script:loadRect))) }
                if ($script:spinRect) { [void]$onPaint.Invoke($right, @([Windows.Forms.PaintEventArgs]::new($g, $script:spinRect))) }
                if ($script:barRect -and $script:dotRect -and $script:loadRect -and $script:spinRect) { 'painted' }
                else { "missing rects: bar=$($null -ne $script:barRect) dot=$($null -ne $script:dotRect) load=$($null -ne $script:loadRect) spin=$($null -ne $script:spinRect)" }
            } catch { "failed: $($_.Exception.InnerException.Message)" } finally { $g.Dispose(); $bitmap.Dispose(); $form.Dispose() }
        }
        Assert-Equal 'painted' $painted "progress screen ($($sz[0])x$($sz[1])): both panels and all animation rects paint without errors"
    }
} finally {
    $env:RDT_PROGRESS = $savedProgress
    Remove-Item -LiteralPath $progressTemp -Recurse -Force -ErrorAction SilentlyContinue
}
