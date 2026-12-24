# Logging, step checkpoint saving and progress screen publishing. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Write-RdtLog {
    param(
        [Parameter(Mandatory)][string]$Message,
        [ValidateSet('INFO', 'WARN', 'ERROR', 'DEBUG')][string]$Level = 'INFO',
        [string]$Path
    )

    $line = '{0} [{1}] {2}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Level, (Hide-RdtSecrets $Message)
    if ($Path) {
        try {
            $dir = Split-Path -Parent $Path
            if ($dir -and -not (Test-Path -LiteralPath $dir)) {
                New-Item -ItemType Directory -Path $dir -Force | Out-Null
            }
            Add-Content -LiteralPath $Path -Value $line -Encoding utf8
        } catch {
            Write-Warning "cannot write log ${Path}: $_"
        }
    }
    Write-Host $line
}

function Save-RdtState {
    param([string]$Path, [string]$TaskSequence, $Completed, $Variables)

    if (-not $Path) { return }
    $Path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    $map = ConvertTo-RdtStateVariables -Variables $Variables -Dir (Split-Path -Parent $Path)
    $state = [ordered]@{}
    # A resume saves its steps into the handoff file: keep what only the handoff carries (Phase, DeployRoot,
    # EngineRoot), or a retry after a failure in this phase cannot read it.
    $previous = Read-RdtCheckpoint $Path
    if ($previous) { foreach ($p in $previous.PSObject.Properties) { $state[$p.Name] = $p.Value } }
    $state['TaskSequence'] = $TaskSequence
    $state['Completed'] = @($Completed)
    $state['Variables'] = $map
    $state['PhaseNumber'] = Get-RdtPhaseNumber $Variables
    $state['NextPhaseNumber'] = if (Test-RdtYes $Variables 'RdtRebootPending') { (Get-RdtPhaseNumber $Variables) + 1 } else { $null }
    $state['Updated'] = (Get-Date).ToString('o')
    Write-RdtCheckpoint $Path $state
}

function Write-RdtProgress {
    <# Publish step progress for the client progress screen (Show-RdtProgress.ps1).
       Best effort: a progress write never fails a deployment. #>
    param(
        [Parameter(Mandatory)][hashtable]$Context,
        [string]$Key,
        [string]$Status,
        [string]$State = 'running',
        [string]$Message,
        [object[]]$Items,
        [Nullable[int]]$StepPercent = $null,
        [Nullable[int]]$RebootSeconds = $null
    )
    try {
        # Each phase's starter sets RDT_PROGRESS; a resumed context may still carry WinPE's path.
        $Context.ProgressPath = if ($env:RDT_PROGRESS) { $env:RDT_PROGRESS }
            elseif ($Context.LogPath) { Join-Path (Split-Path -Parent $Context.LogPath) 'RDTProgress.json' } else { '' }
        # Skipped steps also count as completed: the saved variables keep them apart for the screen after a restart.
        $skipped = @(([string]$Context.Variables['RDTSkippedSteps']).Split(' ', [StringSplitOptions]::RemoveEmptyEntries))
        if (-not $Context.ContainsKey('ProgressSteps')) {
            $steps = [System.Collections.Generic.List[object]]::new()
            $walk = {
                param($Parent, [string]$Path, [string]$Group)
                $i = 0
                foreach ($n in @(Get-RdtChildElements $Parent | Where-Object { $_.LocalName -in @('group', 'step') })) {
                    $i++
                    $k = if ($Path) { "$Path/$i" } else { [string]$i }
                    if ($n.GetAttribute('disable') -eq 'true') { continue }  # never runs: not shown
                    if ($n.LocalName -eq 'group') { & $walk $n $k $n.GetAttribute('name') }
                    else { $steps.Add([ordered]@{ Key = $k; Name = $n.GetAttribute('name'); Group = $Group
                            Kind = Get-RdtNativeHandler -Type $n.GetAttribute('type') -Action ([string]$n.SelectSingleNode('action')?.InnerText)
                            Status = if ($k -in $skipped) { 'skipped' }
                            elseif ($Context.Completed.Contains($k)) { 'done' } else { 'pending' } }) }
                }
            }
            $doc = if ($Context.ContainsKey('SequenceDoc') -and $Context.SequenceDoc) { $Context.SequenceDoc }
                else { Import-RdtTaskSequence -Path $Context.TaskSequence }
            & $walk $doc.DocumentElement '' ''
            $Context.ProgressSteps = $steps
            $Context.ProgressName = $doc.DocumentElement.GetAttribute('name')
        }
        # Only steps: a skipped group is evaluated again in the next phase (State Restore runs after WinPE).
        if ($Status -eq 'skipped' -and $Key -notin $skipped -and ($Context.ProgressSteps | Where-Object { $_.Key -eq $Key })) {
            $Context.Variables['RDTSkippedSteps'] = @($skipped + $Key) -join ' '
        } elseif ($Status -ne 'skipped' -and $Key -in $skipped) {
            # Skipped in an earlier phase, runs now: it must not show as skipped after the next restart.
            $Context.Variables['RDTSkippedSteps'] = @($skipped | Where-Object { $_ -ne $Key }) -join ' '
        }
        if ($Key -or $PSBoundParameters.ContainsKey('Items')) {
            Update-RdtFinishRecord -Context $Context -Key $Key -Status $Status -Items $Items
        }
        $current = -1
        $stepDurations = ConvertFrom-RdtStepSeconds (Get-RdtVariable $Context.Variables 'RdtStepSeconds')
        # Updates turned off (WindowsUpdate=NO): their steps install nothing, so they are skipped from the start, not counted as work ahead.
        $updatesOff = (Get-RdtVariable $Context.Variables 'WindowsUpdate') -ieq 'NO'
        for ($i = 0; $i -lt $Context.ProgressSteps.Count; $i++) {
            $s = $Context.ProgressSteps[$i]
            # A group key marks every step beneath it (skipped group). After a restart the groups of earlier
            # phases no longer match their condition: what already ran in them stays done.
            $ranBefore = $Status -eq 'skipped' -and $s.Status -in 'done', 'failed'
            if ($Key -and -not $ranBefore -and ($s.Key -eq $Key -or $s.Key.StartsWith("$Key/"))) {
                $s.Status = $Status
                if ($Status -in 'done', 'failed', 'skipped') { [void]$s.Remove('Percent') }
                $current = $i
            }
            if ($stepDurations.Contains([string]$s.Key)) { $s.Seconds = [int]$stepDurations[[string]$s.Key] }
            if ($updatesOff -and $s.Kind -eq 'windowsupdate' -and $s.Status -in 'pending', 'running') { $s.Status = 'skipped' }
        }
        if ($current -ge 0) { $Context.ProgressCurrent = $current }
        if ($null -ne $StepPercent -and $Context.ContainsKey('ProgressCurrent')) {
            $Context.ProgressSteps[$Context.ProgressCurrent].Percent = [Math]::Clamp([int]$StepPercent, 0, 100)
        }
        # Substeps (the applications) belong to the running step.
        if ($PSBoundParameters.ContainsKey('Items') -and $Context.ContainsKey('ProgressCurrent')) { $Context.ProgressSteps[$Context.ProgressCurrent].Items = @($Items) }
        $v = $Context.Variables
        # Time spent deploying, summed over every boot: the clocks of WinPE and Windows can disagree.
        if (-not $Context.ContainsKey('ProgressClock')) {
            $Context.ProgressClock = [Diagnostics.Stopwatch]::StartNew()
            $Context.ProgressBase = [double](Get-RdtVariable $v 'RdtActiveSeconds' '0')
        }
        $active = [int]($Context.ProgressBase + $Context.ProgressClock.Elapsed.TotalSeconds)
        $v['RdtActiveSeconds'] = [string]$active
        # The finish summary reads the steps above; only the file needs a path.
        if (-not $Context.ProgressPath) { return }
        if (-not $Context.ContainsKey('LogCountCache')) { $Context.LogCountCache = @{} }
        $counts = Get-RdtProgressLogCounts -Path $Context.LogPath -Cache $Context.LogCountCache
        $data = [ordered]@{
            TaskSequence = if ($v['TaskSequenceName']) { $v['TaskSequenceName'] } else { $Context.ProgressName }
            ComputerName = Get-RdtVariable $v 'OSDComputerName' $env:COMPUTERNAME
            Phase        = $Context.Phase
            PhaseNumber  = Get-RdtPhaseNumber $v
            ApplicationSeconds = Get-RdtVariable $v 'RdtEstimatedApplicationSeconds'
            ActiveSeconds = $active
            Started      = Get-RdtVariable $v 'RdtStarted'
            StartedClock = Get-RdtVariable $v 'RdtStartedClock'
            Warnings     = [int]$counts.Warnings
            Errors       = [int]$counts.Errors
            State        = $State
            Message      = Hide-RdtSecrets $Message
            LogPath      = $Context.LogPath
            Current      = if ($Context.ContainsKey('ProgressCurrent')) { $Context.ProgressCurrent } else { -1 }
            Close        = (Get-RdtVariable $v 'ProgressUI') -eq 'NO'
            Steps        = @($Context.ProgressSteps)
        }
        # At a site, an administrator can look at this screen from the server.
        if (-not $Context.ContainsKey('ScreenAccess')) { $Context.ScreenAccess = Get-RdtScreenAccess -Variables $v }
        if ($Context.ScreenAccess) { $data.Screen = $Context.ScreenAccess }
        if ($State -eq 'failed') {
            if ($Context['Failure']) { $data.Failure = $Context.Failure }
            if ($Context['FailureChoice']) { $data.Choice = $Context.FailureChoice }
            $data.Later = Test-RdtCanFinish -Variables $v -Phase $Context.Phase
        }
        if ($Context['OpenSteps']) { $data.OpenSteps = $Context.OpenSteps }
        $data.RecordUrl = Get-RdtRecordUrl -Variables $v
        if ($script:RdtLook) { $data.Look = $script:RdtLook }
        if ($State -eq 'rebooting' -and $null -ne $RebootSeconds) { $data.RebootSeconds = [int]$RebootSeconds }
        # The share done only grows, also across a restart: a finished application step no longer carries its
        # applications then and would weigh less.
        $visible = @($Context.ProgressSteps | Where-Object { $_.Status -ne 'skipped' } | ForEach-Object { [pscustomobject]$_ })
        $share = (Get-RdtProgressEstimate -Steps $visible -ActiveSeconds $active -State $State).Percent
        $floor = [Math]::Max([Math]::Min(99, $share), [int](Get-RdtVariable $v 'RdtProgressPercent' '0'))
        $v['RdtProgressPercent'] = [string]$floor
        $data.PercentFloor = $floor
        $tmp = "$($Context.ProgressPath).tmp"
        $data | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $tmp -Encoding utf8
        # The progress screen may be reading the file this instant: retry the replace briefly.
        for ($try = 1; ; $try++) {
            try { Move-Item -LiteralPath $tmp -Destination $Context.ProgressPath -Force -ErrorAction Stop; break }
            catch { if ($try -ge 10) { throw }; Start-Sleep -Milliseconds 100 }
        }
    } catch {
        Write-RdtLog -Message "progress: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    }
}
