# Tests for handoff, preflight and event boundaries. No system tasks or network.
$reviewModule = Get-Module Rdt
$reviewDir = New-TempDir
try {
    $sequence = Join-Path $reviewDir 'Task Sequences\Legacy\Legacy.xml'
    $log = Join-Path $reviewDir 'review.log'
    $drivers = Join-Path $reviewDir 'drivers.xml'
    Write-TestFile $drivers '<sequence name="Drivers"><step type="BDD_InjectDrivers" name="Vendor update" /></sequence>'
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
    $diskSequence = Join-Path $reviewDir 'disk.xml'
    Write-TestFile $diskSequence '<sequence name="Disk"><globalVarList><variable name="OSDTargetDiskIndex">1</variable></globalVarList><step type="SMS_TaskSequence_RebootAction" name="Restart" /></sequence>'
    $confirmed = Invoke-RdtTaskSequence -Path $diskSequence -LogPath $log -Variables @{ OSDTargetDiskIndex = '0'; OSDTargetDiskIdentity = 'PCI\DISK0' } -Simulate
    Assert-Equal '0' $confirmed.Variables['OSDTargetDiskIndex'] 'the disk confirmed in the wizard wins over the sequence default'
    $noIdentity = Invoke-RdtTaskSequence -Path $diskSequence -LogPath $log -Variables @{ OSDTargetDiskIndex = '0'; OSDTargetDiskIdentity = '' } -Simulate
    Assert-Equal '0' $noIdentity.Variables['OSDTargetDiskIndex'] 'a confirmed disk without a reported identity also wins over the sequence default'
    $unconfirmed = Invoke-RdtTaskSequence -Path $diskSequence -LogPath $log -Simulate
    Assert-Equal '1' $unconfirmed.Variables['OSDTargetDiskIndex'] 'without a confirmed disk the sequence default applies'
    Assert-Equal '0' $fresh.Variables['OSDTargetDiskIndex'] 'an explicit disk zero remains valid'

    $preview = & $reviewModule {
        $items = @{
            a = [pscustomobject]@{ Value = 'a'; Label = 'Parent'; Dependencies = @('b'); Bundle = $false; Enabled = $true; Hidden = $false; Winget = $false }
            b = [pscustomobject]@{ Value = 'b'; Label = 'Dependency'; Dependencies = @(); Bundle = $false; Enabled = $true; Hidden = $false; Winget = $false }
        }
        Get-RdtProfileApplicationNames -Bundle @{ Value = 'bundle'; Dependencies = @('a','b') } -Catalog $items
    }
    Assert-Equal 'Dependency,Parent' ($preview -join ',') 'an installer with dependencies is shown after them exactly once'
    $members = & $reviewModule {
        $items = @{
            a = [pscustomobject]@{ Value = 'a'; Label = 'Parent'; Dependencies = @('b'); Bundle = $false; Enabled = $true; Hidden = $false; Winget = $true }
            b = [pscustomobject]@{ Value = 'b'; Label = 'Dependency'; Dependencies = @(); Bundle = $false; Enabled = $true; Hidden = $false; Winget = $false }
        }
        Get-RdtProfileApplicationNames -Bundle @{ Value = 'bundle'; Dependencies = @('a','b','gone') } -Catalog $items -Ids
    }
    Assert-Equal 'b,a,gone' ($members -join ',') 'a profile lists its application IDs without preview markers'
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
            function Set-RdtRestartPending { 'marked' }
            function schtasks.exe { Set-Variable -Name LASTEXITCODE -Scope 1 -Value ([int]($args[0] -eq $stage)) }
            function Send-RdtMonitorEvent { param($MessageId,$Message,$Severity,$Context) $MessageId }
            try {
                Complete-RdtPhase -Result @{ Variables = @{}; Completed = @(); RebootRequired = $true } -Phase FullOS -TaskSequence 'fixture' -DeployRoot $root
            } catch { $_.Exception.Message }
        } $failAt $reviewDir
        Assert-Contains ($failure -join ',') 'marked,41014,Resume task' "a failed resume task $failAt stops a full OS reboot after marking the restart as pending"
    }
    $unmarked = & $reviewModule {
        param($root)
        $script:saved = $false
        function Start-RdtPhaseHandoff { $script:saved = $true; @{ ResumeTaskFile = 'fixture.xml' } }
        function Set-RdtRestartPending { throw 'cannot mark the pending restart' }
        function Get-RdtCurrentPhase { 'WinPE' }
        $message = try {
            Complete-RdtPhase -Result @{ Variables = @{}; Completed = @(); RebootRequired = $true } -Phase WinPE -TaskSequence 'fixture' -DeployRoot $root -TargetRoot $root
            ''
        } catch { $_.Exception.Message }
        "$message|$script:saved"
    } $reviewDir
    Assert-Equal 'cannot mark the pending restart|False' $unmarked 'a WinPE handoff marks its restart first and saves no state when it cannot'
    $early = & $reviewModule {
        param($ts,$path,$resume)
        function Test-RdtRestartPending { $true }
        try { $null = Invoke-RdtTaskSequence -Path $ts -LogPath $path -Phase FullOS -ResumeState $resume; '' } catch { $_.Exception.Message }
    } $sequence $log $state
    Assert-Contains $early 'has not restarted' 'a saved handoff does not resume before the restart it asked for'

    $failedRestart = & $reviewModule {
        param($ts,$path)
        function Invoke-RdtNativeStep { param($Handler,$Context) $Context.Variables['SMSTSRebootRequested'] = 'true'; 1 }
        Invoke-RdtTaskSequence -Path $ts -LogPath $path -Simulate
    } $drivers $log
    Assert-True ($failedRestart.ExitCode -eq 1 -and !$failedRestart.RebootRequired -and $failedRestart.Completed -notcontains '1') 'a failed step that asks for a restart fails, it is not recorded as done'
    Assert-Equal 'true' $failedRestart.Variables['SMSTSRebootRequested'] 'the failed step keeps its restart request'

    $progressCtx = @{ Completed = [Collections.Generic.HashSet[string]]::new(); Variables = @{ RDTSkippedSteps = '1 2' }; TaskSequence = $sequence; LogPath = $log }
    & $reviewModule { param($c) Write-RdtProgress -Context $c -Key '1' -Status running } $progressCtx
    Assert-Equal '2' $progressCtx.Variables['RDTSkippedSteps'] 'a step skipped in an earlier phase loses its skipped mark once it runs'

    $edited = [pscustomobject]@{ TaskSequence = $sequence; Completed = @(); Variables = [pscustomobject]@{ RdtSequenceHash = 'BEFORE' } }
    $changed = try { $null = Invoke-RdtTaskSequence -Path $sequence -LogPath $log -Phase FullOS -ResumeState $edited -Simulate; '' } catch { $_.Exception.Message }
    Assert-Contains $changed 'changed since this deployment started' 'a deployment does not resume against an edited sequence'
    Assert-Equal (Get-FileHash -LiteralPath $sequence).Hash $fresh.Variables['RdtSequenceHash'] 'a fresh run records the sequence it started with'

    $shredded = & $reviewModule {
        param($ts,$path,$dir,$resume)
        $removed = [Collections.Generic.List[string]]::new()
        function Send-RdtMonitorEvent { }
        function Invoke-RdtSequencePhases { throw 'stopped' }
        function Remove-RdtStateSecrets { param([string[]]$Dirs) $removed.AddRange($Dirs) }
        try { $null = Invoke-RdtTaskSequence -Path $ts -LogPath $path -StatePath (Join-Path $dir 'handoff.json') -Phase FullOS -ResumeState $resume } catch { $_.Exception.Message }
        $removed
    } $sequence $log $reviewDir $state
    Assert-Equal "stopped,$reviewDir" ($shredded -join ',') 'a stopped resumed run removes its state key and keeps the original error'
} finally { Remove-Item -LiteralPath $reviewDir -Recurse -Force }
