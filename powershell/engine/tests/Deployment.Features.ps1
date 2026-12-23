# Fresh-start log folder and the end of a failed full OS phase. Never touches the host's tasks or C:\RDT.
$deployModule = Get-Module Rdt
$deployDir = New-TempDir
$oldTemp = $env:TEMP
try {
    $env:TEMP = $deployDir
    $rulesLogs = Join-Path $deployDir 'rules-logs'
    $logShare = Join-Path $deployDir 'share'
    Write-TestFile (Join-Path $logShare 'Control\CustomSettings.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nSkipWizard=YES`r`nTaskSequenceID=Logs`r`nLOGPATH=$rulesLogs"
    Write-TestFile (Join-Path $logShare 'Task Sequences\Logs\Logs.xml') '<sequence version="3.00" name="Logs"><step type="SMS_TaskSequence_SetVariableAction" name="One"><defaultVarList><variable name="VariableName">ONE</variable><variable name="VariableValue">1</variable></defaultVarList><action>legacy</action></step></sequence>'
    $ruled = Start-RdtDeployment -Share $logShare -SkipGather -Simulate
    Assert-Equal (Join-Path $rulesLogs 'RDT.log') $ruled.LogPath 'a fresh start logs to the LOGPATH of the rules'
    Assert-Equal (Join-Path $deployDir 'RDT\RDT-state.json') $ruled.StatePath 'the state stays in the local folder when the rules move the log'
    $explicit = Join-Path $deployDir 'explicit\rdt.log'
    Assert-Equal $explicit (Start-RdtDeployment -Share $logShare -SkipGather -Simulate -LogPath $explicit).LogPath '-LogPath wins over the LOGPATH of the rules'

    $failedEnd = & $deployModule {
        param($root)
        $tasks = [Collections.Generic.List[string]]::new()
        function schtasks.exe { $tasks.Add($args -join ' ') }
        function Remove-RdtStateSecrets { }
        $state = Join-Path $root 'RDT\state'
        New-Item -ItemType Directory -Path $state -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $state 'handoff.json') -Value '{}'
        $oldDrive = $env:SystemDrive
        try {
            $env:SystemDrive = $root
            $null = Complete-RdtPhase -Result @{ Variables = @{}; Completed = @(); ExitCode = 1; RebootRequired = $false } -Phase FullOS -TaskSequence 'fixture' -DeployRoot $root
        } finally { $env:SystemDrive = $oldDrive }
        "$($tasks -join ';')|$(Find-RdtHandoffState -Roots @($root))|$(Test-Path -LiteralPath (Join-Path $state 'handoff.failed.json'))"
    } $deployDir
    Assert-Equal '/Delete /TN RDT\Resume /F||True' $failedEnd 'a failed full OS phase removes the resume task and keeps its state where no start resumes it'
} finally {
    $env:TEMP = $oldTemp
    Remove-Item -LiteralPath $deployDir -Recurse -Force
}

# Full OS phase: RDT\Resume is planted before the steps run, so an unplanned restart continues the deployment,
# and removed when it finishes or stops. Stubbed schtasks; never touches the host's tasks or C:\RDT.
$resumeRoot = New-TempDir
try {
    $resumeCases = & $deployModule {
        param($root)
        $tasks = [Collections.Generic.List[string]]::new()
        function schtasks.exe {
            if ($args[0] -eq '/Create') { $tasks.Add("/Create $(([xml](Get-Content -LiteralPath $args[2] -Raw)).Task.Actions.Exec.Arguments)") }
            else { $tasks.Add($args -join ' ') }
            $global:LASTEXITCODE = 0
        }
        $stateDir = Join-Path $root 'RDT\state'
        $statePath = Join-Path $stateDir 'handoff.json'
        $plant = {
            New-Item -ItemType Directory -Path $stateDir -Force | Out-Null
            '<sequence version="3.00" name="R"><step type="SMS_TaskSequence_SetVariableAction" name="A"><defaultVarList><variable name="VariableName">A</variable><variable name="VariableValue">1</variable></defaultVarList><action>legacy</action></step><step type="SMS_TaskSequence_SetVariableAction" name="B"><defaultVarList><variable name="VariableName">B</variable><variable name="VariableValue">1</variable></defaultVarList><action>legacy</action></step></sequence>' |
                Set-Content -LiteralPath (Join-Path $stateDir 'TS.xml') -Encoding utf8
            @{ Phase = 'WinPE'; NextPhase = 'FullOS'; TaskSequence = (Join-Path $stateDir 'TS.xml'); DeployRoot = $root; Completed = @('1'); Variables = @{} } |
                ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding utf8
            $tasks.Clear()
        }
        $run = { try { $r = Resume-RdtDeployment -StatePath $statePath -Phase FullOS -LogPath (Join-Path $root 'logs\rdt.log'); "exit $($r.ExitCode) B=$($r.Variables['B'])" } catch { "threw $($_.Exception.Message)" } }
        $oldDrive = $env:SystemDrive
        try {
            $env:SystemDrive = $root
            & $plant
            $finished = "$(& $run)|$($tasks -join ';')"
            & $plant
            function Invoke-RdtTaskSequence { throw 'stopped' }
            $stopped = "$(& $run)|$($tasks -join ';')"
            & $plant
            function Test-RdtRestartPending { $true }
            $pending = "$(& $run)|$($tasks -join ';')"
        } finally { $env:SystemDrive = $oldDrive }
        $finished, $stopped, $pending
    } $resumeRoot
    $created = "/Create -NoLogo -NoProfile -ExecutionPolicy Bypass -File `"$resumeRoot\RDT\Engine\Start-Rdt.ps1`" -Share `"$resumeRoot`" -StatePath `"$resumeRoot\RDT\state\handoff.json`" -Phase FullOS"
    Assert-Equal "exit 0 B=1|$created;/Delete /TN RDT\Resume /F" $resumeCases[0] 'full OS phase: the resume task runs this engine on this state, the interrupted step runs, the finish removes the task'
    Assert-Equal "threw stopped|$created;/Delete /TN RDT\Resume /F" $resumeCases[1] 'full OS phase: a stopped deployment removes its resume task'
    Assert-Equal "threw stopped|$created" $resumeCases[2] 'full OS phase: a stop before a requested restart keeps the task that restart resumes with'
} finally { Remove-Item -LiteralPath $resumeRoot -Recurse -Force }

# WinPE clock: set from an HTTPS EventService's Date header when it is more than two minutes off, in the target's zone.
$clock = & (Get-Module Rdt) {
    param($dir)
    $log = Join-Path $dir 'clock.log'
    $calls = [Collections.Generic.List[string]]::new()
    $vars = @{ EventService = 'https://rdt.lab:9443/'; TimeZoneName = 'W. Europe Standard Time' }
    $zone = { param($Id) $calls.Add("zone $Id") }.GetNewClosure()
    $set = { param($Time) $calls.Add('set') }.GetNewClosure()
    Sync-RdtClock -Variables $vars -LogPath $log -SetZone $zone -SetClock $set -ServerDate { param($Uri) [DateTimeOffset]::UtcNow.AddHours(-8) }
    Sync-RdtClock -Variables $vars -LogPath $log -SetZone $zone -SetClock $set -ServerDate { param($Uri) [DateTimeOffset]::UtcNow.AddSeconds(30) }
    Sync-RdtClock -Variables $vars -LogPath $log -SetZone $zone -SetClock $set -ServerDate { param($Uri) throw 'refused' }
    Sync-RdtClock -Variables @{ EventService = 'http://rdt.lab:9800' } -LogPath $log -SetZone $zone -SetClock $set -ServerDate { param($Uri) throw 'never asked' }
    "$($calls -join ';')|$((Get-Content -LiteralPath $log | Where-Object { $_ -match 'clock:' }).Count)|$([bool](Select-String -LiteralPath $log -Pattern 'it was 480 min off' -Quiet))"
    Remove-Item -LiteralPath $dir -Recurse -Force
} (New-TempDir)
Assert-Equal 'zone W. Europe Standard Time;set;zone W. Europe Standard Time;zone W. Europe Standard Time|2|True' $clock 'WinPE clock: an hours-off clock is set in the target zone, a close one is left, a failure only logs, plain HTTP is not asked'
