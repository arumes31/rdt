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
