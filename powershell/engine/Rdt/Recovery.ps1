# What happens when a step fails: automatic retries, then the choice on the failure screen (retry, skip, stop).
# Part of the Rdt module: dot-sourced by Rdt.psm1.
#
# While the choice is open, the deployment state and its key stay as they are during a deployment, so that the
# deployment can go on, also after a restart. "Stop", or no answer in time, ends it like any failure: the key goes,
# and with it every saved password.

$script:RdtFailureVariables = 'RdtFailedStep', 'RdtFailedUntil', 'RdtFailedMessage', 'RdtFailedExit', 'RdtFailedSource', 'RdtFailedCode'

function Get-RdtChoiceMinutes {
    <# FailureChoiceMinutes, 60 by default. 0 (or no screen to ask on: Start-Rdt sets RDT_RETRY when it started one) turns the choice off. #>
    param($Variables, [string]$LogPath)
    if ($env:RDT_RETRY -ne '1') { return 0 }
    $minutes = 60
    $rule = Get-RdtVariable $Variables 'FailureChoiceMinutes'
    if ($rule -and -not ([int]::TryParse($rule, [ref]$minutes) -and $minutes -ge 0 -and $minutes -le 10080)) {
        Write-RdtLog -Message "FailureChoiceMinutes '$rule' is not a number from 0 to 10080, using 60" -Level WARN -Path $LogPath
        $minutes = 60
    }
    $minutes
}

function Invoke-RdtStepWithRecovery {
    <# Runs one step; when it fails, again after a pause (retryCount), and then as the technician decides. #>
    param($Step, [string]$Key, [hashtable]$Context, [bool]$GroupContinueOnError)

    $v = $Context.Variables
    $name = $Step.GetAttribute('name')
    if (-not $Context.Simulate -and (Get-RdtVariable $v 'RdtFailedStep') -eq $Key -and -not $Context.Completed.Contains($Key)) {
        # The PC restarted while the choice was open: ask again instead of running the step.
        $Context.StepNumber = Get-RdtStepPosition -Step $Step
        $Context.StepError = if (Get-RdtVariable $v 'RdtFailedCode') { [ordered]@{ Source = [string]$v['RdtFailedSource']; Code = [string]$v['RdtFailedCode'] } }
        $exit = 1; [void][int]::TryParse((Get-RdtVariable $v 'RdtFailedExit'), [ref]$exit)
        $Context.Failure = Get-RdtStepFailure -Context $Context -ExitCode $exit
        $message = Get-RdtVariable $v 'RdtFailedMessage' "$name failed"
        $answer = Wait-RdtFailureDecision -Context $Context -Step $Step -Key $Key -Message $message -ExitCode $exit
        if ($answer -eq 'skip') { Complete-RdtSkippedStep -Context $Context -Name $name -Key $Key -ExitCode $exit; return }
        if ($answer -ne 'retry') {
            $Context.ExitCode = if ($exit) { $exit } else { 1 }
            $Context.Stop = $true
            Set-RdtStepResult -Variables $v -Key $Key -ExitCode $Context.ExitCode -Stopped
            Write-RdtProgress -Context $Context -Key $Key -Status failed -State failed -Message $message
            return
        }
        $Context.Failure = $null
    }

    $limits = if ($Context.Simulate) { [pscustomobject]@{ Retries = 0; PauseSeconds = 0; LimitMinutes = 0 } } else { Get-RdtStepLimits -Step $Step -Variables $v -LogPath $Context.LogPath }
    $Context.StepLimits = $limits
    $left = $limits.Retries
    while ($true) {
        $Context.StepRetriesLeft = $left
        $Context.StepRetryCode = $null
        $Context.StepError = $null
        $thrown = $null
        try { Invoke-RdtStep -Step $Step -Key $Key -Context $Context -GroupContinueOnError $GroupContinueOnError }
        catch { $thrown = $_ }
        finally { [void](Stop-RdtStepWatch -Context $Context -Name $name) }
        if (-not $thrown -and $null -eq $Context.StepRetryCode -and $Context.ExitCode -eq 0) { $Context.Failure = $null; return }
        # The step itself was done: what failed is the restart after it.
        if ($thrown -and ($Context.Simulate -or $Context.Completed.Contains($Key))) { throw $thrown }
        if ($Context.Simulate) { return }

        $exit = $Context.StepRetryCode ?? $Context.ExitCode
        $message = if ($thrown) { $thrown.Exception.Message } else { "$name exited $exit" }
        if ($thrown) {
            Write-RdtLog -Message "failed: $name`: $message" -Level ERROR -Path $Context.LogPath
            $why = $thrown.Exception.GetBaseException().HResult
            if (-not $Context.StepError -and ($why -band 0xFFFF0000) -eq 0x80070000) { Set-RdtStepError -Context $Context -Source windows -Code $why }
        }
        if ($left -gt 0) {
            Write-RdtLog -Message "$name failed, trying again in $($limits.PauseSeconds) s (try $($limits.Retries - $left + 2) of $($limits.Retries + 1))" -Level WARN -Path $Context.LogPath
            $left--
            Start-Sleep -Seconds $limits.PauseSeconds
            continue
        }

        $Context.Failure = Get-RdtStepFailure -Context $Context -ExitCode $exit
        $answer = Wait-RdtFailureDecision -Context $Context -Step $Step -Key $Key -Message $message -ExitCode $(if ($exit) { $exit } else { 1 })
        if ($answer -eq 'stop') {
            Set-RdtStepResult -Variables $v -Key $Key -ExitCode $(if ($exit) { $exit } else { 1 }) -Stopped
            # What is thrown reaches the end without the variables: it reads them from the saved state.
            if ($thrown -and $Context.Phase -eq 'FullOS') { Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence -Completed $Context.Completed -Variables $v }
            Write-RdtProgress -Context $Context -Key $Key -Status failed -State failed -Message $message
            if ($thrown) { throw $thrown }
            return
        }
        $Context.ExitCode = 0
        $Context.Stop = $false
        $Context.Failure = $null
        if ($answer -eq 'skip') { Complete-RdtSkippedStep -Context $Context -Name $name -Key $Key -ExitCode $exit; return }
        $left = $limits.Retries
    }
}

function Complete-RdtSkippedStep {
    <# The technician goes on without the failed step. Log, summary and monitoring keep it: the PC is not what the sequence describes. #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Name, [string]$Key, [int]$ExitCode)
    $v = $Context.Variables
    Set-RdtStepResult -Variables $v -Key $Key -ExitCode $(if ($ExitCode) { $ExitCode } else { 1 })
    Write-RdtLog -Message "skipped after an error, by the technician: $Name" -Level WARN -Path $Context.LogPath
    $v['RdtSkippedAfterError'] = @((Get-RdtVariable $v 'RdtSkippedAfterError') -split "`n" | Where-Object { $_ }; $Name) -join "`n"
    [void]$Context.Completed.Add($Key)
    # A step that failed keeps that mark otherwise: a skipped group must not turn finished steps into skipped ones.
    foreach ($s in $Context['ProgressSteps']) { if ($s.Key -eq $Key) { $s.Status = 'pending' } }
    Write-RdtProgress -Context $Context -Key $Key -Status skipped
    Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message "Skipped after an error: $Name" -StepName $Name
    Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence -Completed $Context.Completed -Variables $v
}

function Save-RdtFailureHandoff {
    <#
        Windows PE keeps the state on its RAM disk. Once Windows is on the disk, a copy goes there while the choice is
        open: a restart into Windows PE then asks again instead of starting over. It names no step to continue with in
        the installed Windows. Returns the state file, or ''.
    #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $v = $Context.Variables
    $osDisk = Get-RdtVariable $v 'OSDisk'
    if ($Context.Phase -ne 'WinPE' -or $osDisk -notmatch '\A[A-Za-z]:\\?\z' -or -not $Context.TaskSequence) { return '' }
    $paths = Get-RdtHandoffPaths -TargetRoot $osDisk
    if ($Context.StatePath -ieq $paths.StateFile) { return '' }
    if (-not (Test-Path -LiteralPath "$($paths.TargetRoot)\Windows\System32\config\SYSTEM" -PathType Leaf)) { return '' }
    try {
        [void][IO.Directory]::CreateDirectory($paths.StateDir)
        Copy-Item -LiteralPath $Context.TaskSequence -Destination "$($paths.StateDir)\TS.xml" -Force -ErrorAction Stop
        Write-RdtCheckpoint $paths.StateFile ([ordered]@{
                Phase = 'WinPE'; NextPhase = 'WinPE'
                # The same phase goes on.
                PhaseNumber = Get-RdtPhaseNumber $v; NextPhaseNumber = Get-RdtPhaseNumber $v
                TaskSequence = "$($paths.StateDir)\TS.xml"; DeployRoot = Get-RdtVariable $v 'DEPLOYROOT'; EngineRoot = ''
                Completed = @($Context.Completed); Variables = ConvertTo-RdtStateVariables -Variables $v -Dir $paths.StateDir -PlainKey
                Updated = (Get-Date).ToString('o')
            })
        return $paths.StateFile
    } catch {
        Write-RdtLog -Message "the failed step cannot be continued after a restart: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
        Remove-RdtFailureHandoff $paths.StateFile
        return ''
    }
}

function Remove-RdtFailureHandoff {
    param([string]$StateFile)
    if (-not $StateFile) { return }
    $dir = Split-Path -Parent $StateFile
    Remove-Item -LiteralPath $StateFile, "$dir\TS.xml", "$dir\rdt.key" -Force -ErrorAction SilentlyContinue
}

function Wait-RdtFailureDecision {
    <# Asks on the failure screen and returns 'retry', 'skip' or 'stop'. 'stop' also when nobody can be asked or nobody answers in time. #>
    param([Parameter(Mandatory)][hashtable]$Context, $Step, [string]$Key, [string]$Message, [int]$ExitCode)
    $v = $Context.Variables
    $name = $Step.GetAttribute('name')
    $minutes = Get-RdtChoiceMinutes -Variables $v -LogPath $Context.LogPath
    $progress = if ($env:RDT_PROGRESS) { $env:RDT_PROGRESS } else { [string]$Context['ProgressPath'] }
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    # The time left goes on across a restart. A clock that went back cannot make it longer than the whole time.
    $until = $now + 60 * $minutes
    $saved = 0L
    $resumed = (Get-RdtVariable $v 'RdtFailedStep') -eq $Key
    if ($resumed -and [long]::TryParse((Get-RdtVariable $v 'RdtFailedUntil'), [ref]$saved)) { $until = [Math]::Min($until, $saved) }
    # A wipe has used up its approval, and it is never "done" without the disks: there is nothing to choose.
    if ((Get-RdtStepSafety $Step).Handler -eq 'securewipe') { $minutes = 0 }
    if ($minutes -le 0 -or -not $progress -or $until -le $now) {
        if ($resumed -and $minutes -gt 0) { Write-RdtLog -Message "nobody decided about `"$name`" in time, the deployment stops" -Level ERROR -Path $Context.LogPath }
        Clear-RdtFailureState -Context $Context -Stop
        return 'stop'
    }

    $safety = Get-RdtStepSafety $Step
    $id = [guid]::NewGuid().ToString('N')
    $v['RdtFailedStep'] = $Key
    $v['RdtFailedUntil'] = "$until"
    $v['RdtFailedMessage'] = Hide-RdtSecrets $Message
    $v['RdtFailedExit'] = "$ExitCode"
    $v['RdtFailedSource'] = [string]$Context['StepError']?.Source
    $v['RdtFailedCode'] = [string]$Context['StepError']?.Code
    Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence -Completed $Context.Completed -Variables $v
    $handoff = Save-RdtFailureHandoff -Context $Context

    $answerPath = Get-RdtAnswerPath $progress
    $choice = [ordered]@{ Id = $id; Step = $name; CanSkip = $safety.CanSkip; Erases = $safety.Erases; Until = $until; Later = Test-RdtCanFinish -Variables $v -Phase $Context.Phase }
    $answer = ''
    try {
        try {
            [IO.File]::WriteAllText($answerPath, '')
            # As SYSTEM the engine shares the PC with a signed-in user who answers, possibly without administrator rights.
            if ($Context.Phase -eq 'FullOS' -and [Security.Principal.WindowsIdentity]::GetCurrent().IsSystem) { & icacls.exe $answerPath /grant '*S-1-5-32-545:M' *> $null }
        } catch { Write-RdtLog -Message "the failure screen may not be able to answer: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
        $Context.FailureChoice = $choice
        Write-RdtProgress -Context $Context -Key $Key -Status failed -State failed -Message $Message
        $offered = @('retry'; if ($safety.CanSkip) { 'skip' }; 'stop') -join ', '
        Write-RdtLog -Message "waiting up to $([int][Math]::Ceiling(($until - $now) / 60)) min for a decision on the failure screen: $offered" -Level WARN -Path $Context.LogPath
        Send-RdtMonitorEvent -Context $Context -MessageId 41019 -Severity 3 -Message "$Message. Waiting for a decision at the PC" -StepName $name
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $wait = $until - $now
        $told = 0.0
        while (-not $answer -and $clock.Elapsed.TotalSeconds -lt $wait) {
            Start-Sleep -Milliseconds 500
            $answer = Read-RdtFailureAnswer -Path $answerPath -Id $id -Choice $choice
            if (-not $answer -and $clock.Elapsed.TotalSeconds - $told -ge 300) {
                # Monitoring would report a silent PC otherwise.
                $told = $clock.Elapsed.TotalSeconds
                Send-RdtMonitorEvent -Context $Context -MessageId 41019 -Message "Still waiting for a decision at the PC, $([int][Math]::Ceiling(($wait - $told) / 60)) min left" -StepName $name
            }
        }
    } finally {
        $Context.FailureChoice = $null
        Remove-Item -LiteralPath $answerPath -Force -ErrorAction SilentlyContinue
        Remove-RdtFailureHandoff $handoff
    }
    Write-RdtLog -Message $(switch ($answer) {
            'retry' { "the technician repeats the step: $name" }
            'skip' { "the technician skips the step: $name" }
            'stop' { 'the technician stops the deployment' }
            default { "nobody decided about `"$name`" in time, the deployment stops" }
        }) -Level WARN -Path $Context.LogPath
    if (-not $answer) { $answer = 'stop' }
    Clear-RdtFailureState -Context $Context -Stop:($answer -eq 'stop')
    $answer
}

function Clear-RdtFailureState {
    <# The question is answered: a later start must not ask it again. #>
    param([Parameter(Mandatory)][hashtable]$Context, [switch]$Stop)
    $asked = Get-RdtVariable $Context.Variables 'RdtFailedStep'
    foreach ($name in $script:RdtFailureVariables) { [void]$Context.Variables.Remove($name) }
    if (-not $asked) { return }
    if (-not $Stop) {
        Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence -Completed $Context.Completed -Variables $Context.Variables
    } elseif ($Context.Phase -eq 'WinPE' -and $Context.StatePath -match '\\RDT\\state\\handoff\.json\z') {
        # The next start of Windows PE does not go on with it. (The full OS moves its file away itself: Complete-RdtPhase.)
        [void](Stop-RdtHandoff $Context.StatePath)
    }
}
