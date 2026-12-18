# Tests for handoff, preflight and event boundaries. No system tasks or network.
$reviewModule = Get-Module Rdt
$reviewDir = New-TempDir
try {
    $sequence = Join-Path $reviewDir 'Task Sequences\Legacy\Legacy.xml'
    $log = Join-Path $reviewDir 'review.log'
    Write-TestFile $sequence '<sequence name="Legacy"><globalVarList><variable name="PHASE">PREINSTALL</variable></globalVarList><step type="SMS_TaskSequence_RebootAction" name="Restart" /></sequence>'
    $body = & $reviewModule { param($root) Resolve-RdtSequenceFile $root 'Legacy' } $reviewDir
    Assert-Equal $sequence $body 'engine and wizard find a legacy sequence body'
    $state = [pscustomobject]@{
        TaskSequence = $sequence; Completed = @(); NextPhaseNumber = 3
        Variables = [pscustomobject]@{ PHASE = 'INSTALL'; OSDDiskIndex = '0' }
    }
    $resumed = Invoke-RdtTaskSequence -Path $sequence -LogPath $log -Phase FullOS -ResumeState $state -Simulate
    Assert-Equal 'INSTALL' $resumed.Variables['PHASE'] 'resumed variables take precedence over initialization globals'
    Assert-True (!$resumed.Variables.ContainsKey('OSDTargetDiskIndex')) 'a legacy disk default never becomes an explicit target'
    $fresh = Invoke-RdtTaskSequence -Path $sequence -LogPath $log -Variables @{ OSDTargetDiskIndex = '0' } -Simulate
    Assert-Equal 'PREINSTALL' $fresh.Variables['PHASE'] 'fresh run applies global variables'
    Assert-Equal '0' $fresh.Variables['OSDTargetDiskIndex'] 'an explicit disk zero remains valid'

    $preview = & $reviewModule {
        $items = @{
            a = [pscustomobject]@{ Value = 'a'; Label = 'Parent'; Dependencies = @('b'); Bundle = $false; Enabled = $true; Hidden = $false; Winget = $false }
            b = [pscustomobject]@{ Value = 'b'; Label = 'Dependency'; Dependencies = @(); Bundle = $false; Enabled = $true; Hidden = $false; Winget = $false }
        }
        Get-RdtProfileApplicationNames -Bundle @{ Value = 'bundle'; Dependencies = @('a','b') } -Catalog $items
    }
    Assert-Equal 'Dependency,Parent' ($preview -join ',') 'an installer with dependencies is shown after them exactly once'
    $stopped = & $reviewModule {
        param($ts,$path)
        $reports = [Collections.Generic.List[int]]::new()
        function Send-RdtMonitorEvent { param($MessageId,$Message,$Severity,$Context) $reports.Add($MessageId) }
        function Invoke-RdtSequencePhases { throw 'safety stop' }
        try { $null = Invoke-RdtTaskSequence -Path $ts -LogPath $path -Simulate } catch { $_.Exception.Message }
        $reports
    } $sequence $log
    Assert-Equal 'safety stop,41014' ($stopped -join ',') 'a thrown guard reports a terminal failure and propagates the original error'
    $rejected = & $reviewModule {
        param($path)
        function Invoke-UnexpectedReport { throw 'report sent' }
        Set-Alias -Name Invoke-WebRequest -Value Invoke-UnexpectedReport -Scope Local
        $ctx = @{ Variables = @{EventToken = 'fixture'; EventService = 'http://remote.invalid'}; LogPath = $path; Simulate = $false }
        Send-RdtMonitorEvent -Context $ctx -MessageId 41001
        Get-Content -LiteralPath $path -Raw
    } $log
    Assert-Contains $rejected 'EventToken requires HTTPS' 'cleartext remote reporting is refused before a request is attempted'

    foreach ($failAt in '/Create','/Query') {
        $failure = & $reviewModule {
            param($stage,$root)
            function Start-RdtPhaseHandoff { @{ ResumeTaskFile = 'fixture.xml' } }
            function schtasks.exe { Set-Variable -Name LASTEXITCODE -Scope 1 -Value ([int]($args[0] -eq $stage)) }
            function Send-RdtMonitorEvent { param($MessageId,$Message,$Severity,$Context) $MessageId }
            try {
                Complete-RdtPhase -Result @{ Variables = @{}; Completed = @(); RebootRequired = $true } -Phase FullOS -TaskSequence 'fixture' -DeployRoot $root
            } catch { $_.Exception.Message }
        } $failAt $reviewDir
        Assert-Contains ($failure -join ',') '41014,Resume task' "a failed resume task $failAt stops a full OS reboot"
    }
} finally { Remove-Item -LiteralPath $reviewDir -Recurse -Force }
