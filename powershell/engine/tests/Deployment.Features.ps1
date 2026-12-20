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
