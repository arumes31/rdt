# Task-sequence phase numbering and simulation across reboot boundaries.

function Get-RdtPhaseNumber {
    param($Variables)

    $number = 0
    if ([int]::TryParse((Get-RdtVariable $Variables 'RdtPhaseNumber'), [ref]$number) -and $number -gt 0) { return $number }
    return 1
}

function Get-RdtNextBootPhase {
    param([string]$Phase, $Variables)

    if ($Phase -eq 'FullOS' -and (Get-RdtVariable $Variables 'BootPE') -eq 'True') { return 'WinPE' }
    return 'FullOS'
}

function Enter-RdtResumedPhase {
    param($Variables, [string]$Phase, [int]$NextNumber)

    $Variables['RdtPhaseNumber'] = [string]$(if ($NextNumber -gt 0) { $NextNumber } else { Get-RdtPhaseNumber $Variables })
    $Variables['RdtRebootPending'] = ''
    if ($Phase -eq 'WinPE') {
        $Variables['OSVersion'] = 'WinPE'
        $Variables['BootPE'] = ''
        # The Windows that comes next is a new one.
        $Variables['RdtSignedIn'] = ''
        $Variables['RdtInstalledWindows'] = ''; $Variables['RdtWinPESteps'] = ''
    } elseif ($Variables['OSVersion'] -eq 'WinPE') {
        $Variables['OSVersion'] = [Environment]::OSVersion.Version.ToString()
    }
}

function Request-RdtPhaseReboot {
    param([hashtable]$Context, [string]$StepName)

    $vars = $Context.Variables
    $next = Get-RdtNextBootPhase -Phase $Context.Phase -Variables $vars
    $number = Get-RdtPhaseNumber $vars
    $Context.Reboots.Add([pscustomobject]@{
        Phase = $Context.Phase; PhaseNumber = $number; NextPhase = $next; NextPhaseNumber = $number + 1; Step = $StepName
    })
    $message = "reboot after phase $number ($($Context.Phase)); phase $($number + 1) will run in $next"
    if (Test-RdtYes $vars 'RdtApplicationRebootPending') {
        $message += '; includes pending application restart requests'
        $vars['RdtApplicationRebootPending'] = ''
    }
    Write-RdtLog -Message $message -Path $Context.LogPath
    Send-RdtMonitorEvent -Context $Context -MessageId 41016 -Message $message -StepName $StepName
    $Context.RebootRequired = $true
    $Context.Stop = $true
    $vars['RdtRebootPending'] = 'YES'
    if ($Context.ContainsKey('StepStarted')) {
        foreach ($k in @($Context.StepStarted.Keys)) { Update-RdtFinishRecord -Context $Context -Key $k -Status rebooting }
    }
    if (-not $Context.Simulate) {
        # At the end nobody may be signed in any more.
        if ($Context.Phase -eq 'FullOS' -and (Test-RdtSignedIn $vars)) { $vars['RdtSignedIn'] = 'YES' }
        # A retry may open this checkpoint before the launcher has installed the handoff.
        if ($Context.MarkRestart) { Set-RdtRestartPending }
        Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence -Completed $Context.Completed -Variables $vars
    }
}

function Invoke-RdtSequencePhases {
    param($Nodes, [hashtable]$Context, [switch]$SimulateReboots)

    $vars = $Context.Variables
    $vars['RdtPhaseNumber'] = [string](Get-RdtPhaseNumber $vars)
    if ($Context.Simulate -and $Context.Phase -eq 'WinPE') { $vars['OSVersion'] = 'WinPE' }
    $Context.Reboots = [System.Collections.Generic.List[object]]::new()
    $stalled = 0
    do {
        $completed = $Context.Completed.Count
        Write-RdtLog -Message "deployment phase $(Get-RdtPhaseNumber $vars): $($Context.Phase)" -Path $Context.LogPath
        Invoke-RdtNodes -Nodes $Nodes -Path '' -Context $Context
        if ($Context.ExitCode -ne 0) { break }
        if (-not $Context.RebootRequired) {
            if (-not (Test-RdtYes $vars 'RdtOptionalApplicationsOffered')) { Complete-RdtOptionalApplications -Context $Context }
            if (Test-RdtYes $vars 'RdtApplicationRebootPending') { Request-RdtPhaseReboot -Context $Context -StepName 'Applications' }
        }
        if (-not $SimulateReboots -or -not $Context.RebootRequired) { break }

        # A retrying step may reboot without completing. Bound that case while
        # permitting any number of reboots that complete distinct steps.
        $stalled = if ($completed -eq $Context.Completed.Count) { $stalled + 1 } else { 0 }
        if ($stalled -ge 8) { throw 'Simulation stopped after eight reboots without a completed step' }
        $boundary = $Context.Reboots[$Context.Reboots.Count - 1]
        Write-RdtProgress -Context $Context -State rebooting -RebootSeconds $(if ($Context.Phase -eq 'WinPE') { 5 } else { 3 })
        $Context.Phase = $boundary.NextPhase
        Enter-RdtResumedPhase -Variables $vars -Phase $Context.Phase -NextNumber $boundary.NextPhaseNumber
        $Context.Stop = $false
        $Context.RebootRequired = $false
        [void]$Context.Remove('ProgressSteps')
        [void]$Context.Remove('ProgressCurrent')
    } while ($true)
}
