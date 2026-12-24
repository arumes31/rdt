Write-Host "`n-- Deployment runtime reliability --"
$runtimeModule = Get-Module Rdt
$runtimeTemp = New-TempDir
try {
    $runtimeShare = Join-Path $runtimeTemp 'share'
    $runtimeLog = Join-Path $runtimeTemp 'runtime.log'
    $appsXml = Join-Path $runtimeShare 'Control\Applications.xml'
    Write-TestFile $appsXml @'
<applications>
  <application guid="{dependency}"><Name>Dependency</Name><CommandLine>dep.exe</CommandLine><EstimatedInstallSeconds>40</EstimatedInstallSeconds></application>
  <application guid="{first}"><Name>First package</Name><CommandLine>first.exe</CommandLine><Dependency>{dependency}</Dependency></application>
  <application guid="{second}"><Name>Second package</Name><CommandLine>second.exe</CommandLine><Dependency>{dependency}</Dependency><EstimatedInstallSeconds>70</EstimatedInstallSeconds></application>
  <application guid="{disabled}" enable="False"><Name>Disabled</Name><CommandLine>disabled.exe</CommandLine></application>
  <application guid="{bundle}"><Name>Bundle</Name><Dependency>{missing}</Dependency></application>
  <application guid="{suite}"><Name>Office suite</Name><Dependency>{second}</Dependency></application>
</applications>
'@
    $runtimeTs = Join-Path $runtimeShare 'Control\RUNTIME\TS.xml'
    Write-TestFile $runtimeTs @'
<sequence name="Runtime">
  <step type="SMS_TaskSequence_RunCommandLineAction" name="Before apps"><action>echo marker</action></step>
  <step type="BDD_InstallApplication" name="Install apps"><action>cscript.exe ZTIApplications.wsf</action></step>
</sequence>
'@
    foreach ($mandatory in '{missing}', '{disabled}', '{bundle}') {
        $blocked = try {
            $null = Invoke-RdtTaskSequence -Path $runtimeTs -Variables @{ DeployRoot = $runtimeShare; MandatoryApplications001 = $mandatory } -LogPath $runtimeLog -Simulate
            ''
        } catch { $_.Exception.Message }
        Assert-Contains $blocked "Mandatory application $mandatory is unavailable" "unavailable mandatory selection $mandatory blocks the sequence"
    }
    $stepTs = Join-Path $runtimeShare 'Control\STEP\TS.xml'
    $stepDefaults = '<defaultVarList><variable property="MandatoryApplications001">{missing}</variable></defaultVarList>'
    Write-TestFile $stepTs ((Get-Content $runtimeTs -Raw).Replace('name="Install apps">', ('name="Install apps">' + $stepDefaults)))
    $blocked = try {
        $null = Invoke-RdtTaskSequence -Path $stepTs -Variables @{ DeployRoot = $runtimeShare } -LogPath $runtimeLog -Simulate
        ''
    } catch { $_.Exception.Message }
    Assert-Contains $blocked 'Mandatory application {missing} is unavailable' 'step defaults are checked at preflight'
    $lateFailure = & $runtimeModule {
        param($root,$log)
        Invoke-RdtInstallApplication -Context @{ Variables = @{ DeployRoot = $root; MandatoryApplications001 = '{bundle}' }; LogPath = $log }
    } $runtimeShare $runtimeLog
    Assert-Equal 1 $lateFailure 'missing mandatory dependency still fails at installation after resume'
    Assert-True (-not ((Get-Content $runtimeLog -Raw) -match 'simulate: echo marker')) 'mandatory validation runs before the first action'
    $estimated = Invoke-RdtTaskSequence -Path $runtimeTs -Variables @{
        DeployRoot = $runtimeShare; Applications001 = '{first}'; Applications002 = '{second}'; Applications003 = '{missing}'
    } -LogPath $runtimeLog -Simulate
    Assert-Equal 0 $estimated.ExitCode 'a missing optional application does not fail the sequence'
    Assert-Equal '230' $estimated.Variables['RdtEstimatedApplicationSeconds'] 'total estimate counts shared dependencies once and fills an unknown duration'

    $appRun = & $runtimeModule {
        param($ts, $root, $log)
        $calls = [System.Collections.Generic.List[string]]::new()
        $runtimeStub = @{ attempts = 0 }
        function Install-RdtApplication {
            param($Guid, $Context)
            $calls.Add($Guid)
            if ($Guid -eq '{first}') {
                $runtimeStub.attempts++
                if ($runtimeStub.attempts -eq 1) { return 1 }
            }
            return 3010
        }
        $result = Invoke-RdtTaskSequence -Path $ts -Phase FullOS -Variables @{
            DeployRoot = $root; Applications001 = '{first}'; Applications002 = '{second}'; RetryOptionalApplications = 'YES'
        } -LogPath $log
        @{ Result = $result; Calls = @($calls) }
    } $runtimeTs $runtimeShare $runtimeLog
    Assert-Equal '{dependency},{first},{second},{first}' ($appRun.Calls -join ',') 'optional failures are retried together after the original queue finishes'
    $substepsOf = {
        param($root, $log, $pick)
        $seen = [System.Collections.Generic.List[string]]::new()
        function Install-RdtApplication { param($Guid, $Context) 0 }
        function Write-RdtProgress { param($Context, $Items) $seen.Add((@($Items | ForEach-Object { "$($_.Name)=$($_.Status)" }) -join ',')) }
        $null = Invoke-RdtInstallApplication -Context @{ Variables = @{ DeployRoot = $root; Applications001 = $pick }; LogPath = $log }
        $seen[-1]
    }
    Assert-Equal 'Dependency=done,Second package=done' (& $runtimeModule $substepsOf $runtimeShare $runtimeLog '{suite}') 'a bundle installs nothing itself and has no substep, its applications do'
    Assert-Equal 'Dependency=done,Second package=done' (& $runtimeModule $substepsOf $runtimeShare $runtimeLog '{SUITE}') 'substeps find applications whose GUID differs in case from the catalog'
    Assert-Equal 1 $appRun.Result.Reboots.Count 'restart requests from all installers use one reboot boundary'
    Assert-Equal '' $appRun.Result.Variables['RdtOptionalApplicationFailures001'] 'successful optional retry clears the persisted failure'

    $installer = Join-Path $runtimeTemp 'install-output.ps1'
    Write-TestFile $installer @'
[Console]::Out.Write(('o' * 8MB) + 'STDOUT-END')
[Console]::Error.Write(('e' * 8MB) + 'STDERR-END')
exit 42
'@
    $drainTest = {
        param($engine, $installer)
        Import-Module $engine -Force
        & (Get-Module Rdt) {
            param($file)
            $psi = [Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
            foreach ($arg in '-NoProfile', '-File', $file) { $psi.ArgumentList.Add($arg) }
            $psi.UseShellExecute = $false
            $psi.RedirectStandardOutput = $true
            $psi.RedirectStandardError = $true
            $result = Invoke-RdtInstallerProcess -StartInfo $psi
            [pscustomobject]@{
                ExitCode = $result.ExitCode
                Stdout = $result.StandardOutput.Length -le 8192 -and $result.StandardOutput.EndsWith('STDOUT-END')
                Stderr = $result.StandardError.Length -le 8192 -and $result.StandardError.EndsWith('STDERR-END')
            }
        } $installer
    }
    $job = Start-Job -ArgumentList $runtimeModule.Path, $installer -ScriptBlock $drainTest
    try {
        $done = Wait-Job -Job $job -Timeout 45
        Assert-True ($null -ne $done) 'two 8 MiB installer streams drain before the deadline'
        if ($done) {
            $drained = Receive-Job -Job $job -ErrorAction Stop
            Assert-Equal 42 $drained.ExitCode 'installer exit code survives stream capture'
            Assert-True ($drained.Stdout -and $drained.Stderr) 'installer stream capture retains both final markers'
        }
    } finally { Remove-Job -Job $job -Force }

    # Windows PowerShell behind cmd.exe loads its own modules, not those of the PowerShell 7 that runs RDT.
    $ownModules = '-NoProfile -Command "if ($null -ne (Get-AuthenticodeSignature $env:ComSpec) -and (Test-Path Cert:\LocalMachine)) { exit 7 }; exit 1"'
    $viaCmd = & (Get-Module Rdt) {
        param($arguments)
        $psi = [Diagnostics.ProcessStartInfo]@{ FileName = $env:ComSpec; Arguments = "/d /c powershell.exe $arguments"; UseShellExecute = $false; RedirectStandardOutput = $true; RedirectStandardError = $true }
        Invoke-RdtInstallerProcess -StartInfo $psi -TimeoutSeconds 60
    } $ownModules
    Assert-Equal 7 $viaCmd.ExitCode 'an installer script in Windows PowerShell can use its own modules'
    $modulesBefore = $env:PSModulePath
    $moduleSequence = Join-Path $runtimeTemp 'modules.xml'
    Write-TestFile $moduleSequence "<sequence name=`"M`"><step type=`"SMS_TaskSequence_RunCommandLineAction`" name=`"Own modules`" successCodeList=`"7`"><action>powershell.exe $([Security.SecurityElement]::Escape($ownModules))</action></step></sequence>"
    $moduleRun = Invoke-RdtTaskSequence -Path $moduleSequence -LogPath (Join-Path $runtimeTemp 'modules.log')
    Assert-True ($moduleRun.Completed -contains '1') 'a command step in Windows PowerShell can use its own modules'
    Assert-Equal $modulesBefore $env:PSModulePath 'the engine keeps its own module folders after a command step'

    # A stalled installer (a prompt nobody answers) is ended with the processes it started.
    $stalledInstaller = Join-Path $runtimeTemp 'install-stalls.ps1'
    $grandchildFile = Join-Path $runtimeTemp 'grandchild.pid'
    Write-TestFile $stalledInstaller @"
`$child = Start-Process -FilePath '$((Get-Process -Id $PID).Path)' -ArgumentList '-NoProfile', '-Command', 'Start-Sleep 120' -NoNewWindow -PassThru
Set-Content -LiteralPath '$grandchildFile' -Value `$child.Id
Start-Sleep 120
"@
    $stallTest = {
        param($engine, $installer)
        Import-Module $engine -Force
        & (Get-Module Rdt) {
            param($file)
            $psi = [Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
            foreach ($arg in '-NoProfile', '-File', $file) { $psi.ArgumentList.Add($arg) }
            $psi.UseShellExecute = $false
            $psi.RedirectStandardOutput = $true
            $psi.RedirectStandardError = $true
            Invoke-RdtInstallerProcess -StartInfo $psi -TimeoutSeconds 5
        } $installer
    }
    $job = Start-Job -ArgumentList $runtimeModule.Path, $stalledInstaller -ScriptBlock $stallTest
    try {
        $done = Wait-Job -Job $job -Timeout 60
        Assert-True ($null -ne $done) 'a stalled installer returns once its time limit passes'
        if ($done) {
            $stalled = Receive-Job -Job $job -ErrorAction Stop
            Assert-True ([bool]$stalled.TimedOut) 'a stalled installer is reported as timed out'
            $grandchild = if (Test-Path -LiteralPath $grandchildFile) { [int](Get-Content -LiteralPath $grandchildFile -Raw) }
            Assert-True ($grandchild -and -not (Get-Process -Id $grandchild -ErrorAction SilentlyContinue)) 'the processes a stalled installer started are ended with it'
        }
    } finally { Remove-Job -Job $job -Force }

    $simRuntimeTs = Join-Path $runtimeTemp 'phase.xml'
    Write-TestFile $simRuntimeTs @'
<sequence name="Simulation phases">
  <step type="SMS_TaskSequence_SetVariableAction" name="Full OS only" runIn="FullOS">
    <defaultVarList><variable name="VariableName">AFTER_WINPE</variable><variable name="VariableValue">yes</variable></defaultVarList>
  </step>
  <step type="SMS_TaskSequence_RebootAction" name="Leave WinPE" runIn="WinPE" />
  <step type="SMS_TaskSequence_RebootAction" name="Restart full OS" runIn="FullOS" />
  <step type="SMS_TaskSequence_SetVariableAction" name="After both reboots" runIn="FullOS">
    <defaultVarList><variable name="VariableName">FINAL_PHASE</variable><variable name="VariableValue">%RdtPhaseNumber%</variable></defaultVarList>
  </step>
</sequence>
'@
    $target = Join-Path $runtimeTemp 'unused-target'
    $sim = Start-RdtDeployment -Share $runtimeShare -TaskSequencePath $simRuntimeTs -Phase WinPE -TargetRoot $target -SkipGather -Simulate -LogPath $runtimeLog
    Assert-Equal 'WinPE,FullOS' ($sim.Reboots.Phase -join ',') 'simulation crosses both reboot boundaries'
    Assert-Equal '2,3' ($sim.Reboots.NextPhaseNumber -join ',') 'phase handoff numbers increase on every simulated reboot'
    Assert-Equal 'yes' $sim.Variables['AFTER_WINPE'] 'an early step that waited for FullOS runs after the transition'
    Assert-Equal '3' $sim.Variables['FINAL_PHASE'] 'simulation continues after the full OS restarts'
    Assert-True (-not $sim.RebootRequired -and -not (Test-Path $target) -and -not (Test-Path $sim.StatePath)) 'simulation creates neither target artifacts nor deployment state'

    $rulesPath = Join-Path $runtimeShare 'Control\CustomSettings.ini'
    Write-TestFile $rulesPath '[Settings]'
    $probe = & $runtimeModule { param($path) Test-RdtDeployControlRead -Path $path } $rulesPath
    Assert-True $probe 'SMB probe opens and reads the required settings file'
    $smb = & $runtimeModule {
        $faked = @{ Waits = @(); Reads = 0; Connections = 0; Reloads = 0; Code = 1219; Readable = $false }
        function Wait-RdtNetwork {
            param([int]$TimeoutSeconds, [switch]$Reinitialize)
            $faked.Waits += [bool]$Reinitialize
            return ($faked.Waits.Count -gt 1)
        }
        function Import-RdtWinPENetworkDriver { param($Path) $faked.Reloads++ }
        function Test-RdtDeployControlRead {
            param($Path)
            $faked.Reads++
            return ($faked.Readable -and $faked.Reads -eq 2)
        }
        function Invoke-RdtSmbConnection { param($Share, $User, $Settings) $faked.Connections++; $faked.Code }
        function Stop-UnexpectedRetry { throw 'an SMB authentication failure was retried' }
        Set-Alias -Scope Local -Name Start-Sleep -Value Stop-UnexpectedRetry
        $settings = @{ WinPENetworkDriverPath = 'C:\NIC' }
        $failedConnect = try { Connect-RdtDeployRoot -Root '\\localhost\share' -Settings $settings; '' } catch { $_.Exception.Message }
        $reinit = $faked.Waits -join ','
        $faked.Reads = 0
        $faked.Readable = $true
        Connect-RdtDeployRoot -Root '\\localhost\share' -Settings $settings
        $faked.Code = 1326
        $faked.Reads = 0
        $faked.Readable = $false
        $auth = try { Connect-RdtDeployRoot -Root '\\localhost\share' -Settings $settings; '' } catch { $_.Exception.Message }
        @{ FailedConnect = $failedConnect; Reinit = $reinit; Auth = $auth; State = $faked }
    }
    Assert-Contains $smb.FailedConnect 'existing session cannot read' '1219 aborts when the existing session cannot read settings'
    Assert-Equal 3 $smb.State.Connections '1219 with readable settings continues, and bad credentials fail on the first attempt'
    Assert-Equal 'False,True' $smb.Reinit 'WinPE reinitializes networking after loading a local NIC driver'
    Assert-Equal 1 $smb.State.Reloads 'network driver fallback loads once before reinitializing'
    Assert-Contains $smb.Auth 'SMB authentication' 'authentication has its own diagnostic'

    $package = Join-Path $runtimeShare 'Tools\VendorUpdate\Dell\installer.msi'
    Write-TestFile $package ''
    $local = & $runtimeModule {
        param($root)
        Get-RdtVendorInstaller -Variables @{ DeployRoot = $root } -Make Dell
    } $runtimeShare
    Assert-Equal $package $local.Path 'vendor tool finds the local default package'
    Assert-Contains $local.Arguments '/qn /norestart' 'local vendor MSI runs silently with reboot deferred'

    $wu = & $runtimeModule {
        param($log)
        $state = @{ Installs = 0; Events = @(); ThirdRound = $false }
        $vars = @{}
        $bad = [pscustomobject]@{ Title = 'Persistent broken update'; Identity = [pscustomobject]@{ UpdateID = 'wu-bad' } }
        $good = [pscustomobject]@{ Title = 'Working update'; Identity = [pscustomobject]@{ UpdateID = 'wu-good' } }
        function Send-RdtMonitorEvent {
            param($Context, $MessageId, $Message, $StepName)
            $state.Events += "$MessageId $Message"
        }
        $api = @{
            RebootPending = { $false }
            Search = { if ($state.Installs -eq 2) { $state.ThirdRound = $true; $bad } else { $bad; $good } }
            Install = { param($updates, $progress)
                $state.Installs++
                & $progress $good 54
                & $progress $good 40 'install' 2 2
                @{
                    RebootRequired = $false
                    Updates = @(
                        @{ Id = 'wu-bad'; Title = $bad.Title; ResultCode = 4; HResult = -1; Stage = 'install' }
                        @{ Id = 'wu-good'; Title = $good.Title; ResultCode = 2; HResult = 0; Stage = 'install' }
                    )
                }
            }
        }
        $code = Invoke-RdtWindowsUpdate -Context @{ Variables = $vars; LogPath = $log; Simulate = $false } -Api $api
        @{ Code = $code; State = $state; Failures = $vars['WindowsUpdateFailures'] }
    } $runtimeLog
    Assert-Equal 0 $wu.Code 'a persistently failing Windows update finishes with a warning'
    Assert-True ($wu.State.Installs -eq 2 -and $wu.State.ThirdRound) 'only the failed UpdateID is excluded on the next search'
    Assert-Contains $wu.Failures '"wu-bad":2' 'update failure count survives in the deployment variables'
    Assert-Contains ($wu.State.Events -join '|') '41017 Windows Update wu-good download 54%' 'update download progress includes its own ID and percentage'
    Assert-Contains ($wu.State.Events -join '|') '41017 Windows Update wu-good install 40%' 'installing reports its own progress'
    Assert-Contains (Get-Content $runtimeLog -Raw) 'installing 2 of 2 (40%): Working update' 'the live line names the update that is installing'
    Assert-Contains (Get-Content $runtimeLog -Raw) 'download and installation took' 'the log keeps how long a round took'
    Assert-Contains (Get-Content $runtimeLog -Raw) 'skipping repeatedly failed update wu-bad (Persistent broken update)' 'the warning identifies the update by ID and title'

    $wuGiveUp = & $runtimeModule {
        param($log)
        function Send-RdtMonitorEvent { }
        $vars = @{ WindowsUpdateRound = '8'; WindowsUpdateFailures = '{"wu-bad":2}' }
        $code = Invoke-RdtWindowsUpdate -Context @{ Variables = $vars; LogPath = $log; Simulate = $false } -Api @{}
        @{ Code = $code; Vars = $vars }
    } $runtimeLog
    Assert-True ($wuGiveUp.Code -eq 0 -and -not $wuGiveUp.Vars['WindowsUpdateRound']) 'giving up after 8 rounds ends the rounds'
    Assert-Equal '{"wu-bad":2}' $wuGiveUp.Vars['WindowsUpdateFailures'] 'giving up keeps the failed updates excluded for a later update step'
    $wuEmpty = & $runtimeModule {
        param($log)
        $vars = @{ WindowsUpdateRound = '3'; WindowsUpdateFailures = '{"wu-bad":2}' }
        $code = Invoke-RdtWindowsUpdate -Context @{ Variables = $vars; LogPath = $log; Simulate = $false } -Api @{ RebootPending = { $false }; Search = { @() } }
        @{ Code = $code; Vars = $vars }
    } $runtimeLog
    Assert-True ($wuEmpty.Code -eq 0 -and -not $wuEmpty.Vars['WindowsUpdateRound']) 'an empty search ends the rounds'
    Assert-Equal '{"wu-bad":2}' $wuEmpty.Vars['WindowsUpdateFailures'] 'an empty search keeps the failed updates excluded for a later update step'

    $download = & $runtimeModule {
        $calls = [System.Collections.Generic.List[string]]::new()
        $newJob = { param([bool]$done)
            $job = [pscustomobject]@{ IsCompleted = $done; Calls = $calls }
            $job | Add-Member ScriptMethod RequestAbort { $this.Calls.Add('abort') }
            $job | Add-Member ScriptMethod CleanUp { $this.Calls.Add('cleanup') }
            $job | Add-Member ScriptMethod GetProgress { [pscustomobject]@{ CurrentUpdateIndex = -1; CurrentUpdatePercentComplete = 0 } }
            $job }
        $downloader = { param($job)
            $d = [pscustomobject]@{ Job = $job }
            $d | Add-Member ScriptMethod BeginDownload { param($a, $b, $c) $this.Job }
            $d | Add-Member ScriptMethod EndDownload { param($j) 'result' }
            $d }
        $timeout = try { Invoke-RdtUpdateDownload -Downloader (& $downloader (& $newJob $false)) -Updates @() -Progress {} -Timeout ([timespan]::Zero) } catch { "$_" }
        $hung = $calls -join ','
        $calls.Clear()
        $result = Invoke-RdtUpdateDownload -Downloader (& $downloader (& $newJob $true)) -Updates @() -Progress {}
        $done = $calls -join ','
        $polls = @{ Count = 0 }
        $busy = & $newJob $false
        $busy | Add-Member ScriptProperty IsCompleted { $this.Polls.Count -ge 1 } -Force
        $busy | Add-Member NoteProperty Polls $polls
        $busy | Add-Member ScriptMethod GetProgress { $this.Polls.Count++; throw 'agent busy' } -Force
        $survived = try { Invoke-RdtUpdateDownload -Downloader (& $downloader $busy) -Updates @() -Progress {} } catch { "$_" }
        @{ Timeout = $timeout; Hung = $hung; Result = $result; Done = $done; Busy = $survived }
    }
    $install = & $runtimeModule {
        $reports = [System.Collections.Generic.List[string]]::new()
        $updates = [pscustomobject]@{ Count = 2 }
        $updates | Add-Member ScriptMethod Item { param($i) "update$i" }
        $state = @{ Polls = 0 }
        $job = [pscustomobject]@{ State = $state }
        $job | Add-Member ScriptProperty IsCompleted { $this.State.Polls -ge 4 }
        $job | Add-Member ScriptMethod GetProgress {
            $this.State.Polls++
            if ($this.State.Polls -eq 3) { throw 'agent busy' }
            [pscustomobject]@{ CurrentUpdateIndex = [int]($this.State.Polls -eq 4); CurrentUpdatePercentComplete = 10 * $this.State.Polls - 7 }
        }
        $job | Add-Member ScriptMethod CleanUp { }
        $report = { param($u, $percent, $stage, $number, $count) $reports.Add("$u $stage $percent $number/$count") }
        $result = Invoke-RdtWuaJob -Label 'install' -Timeout ([timespan]::FromMinutes(1)) -Start { $job } -Finish { 'installed' } `
            -OnWait (Get-RdtInstallProgressReporter -Updates $updates -Progress $report)
        $quiet = Get-RdtInstallProgressReporter -Updates $updates -Progress $report -Quiet ([timespan]::Zero)
        $steady = [pscustomobject]@{}
        $steady | Add-Member ScriptMethod GetProgress { [pscustomobject]@{ CurrentUpdateIndex = 0; CurrentUpdatePercentComplete = 60 } }
        $before = $reports.Count
        & $quiet $steady; & $quiet $steady
        @{ Result = $result; Reports = @($reports)[0..($before - 1)] -join '|'; Quiet = $reports.Count - $before }
    }
    Assert-Equal 'installed' $install.Result 'an install goes on when its progress cannot be read'
    Assert-Equal 'update0 install 3 1/2|update0 install 13 1/2|update1 install 33 2/2' $install.Reports 'install progress names each update with its percentage and number'
    Assert-Equal 2 $install.Quiet 'an update that stays at one percentage still reports'
    Assert-Equal 'result' $download.Busy 'a download goes on when its progress cannot be read'
    Assert-Contains $download.Timeout 'timed out' 'an unfinished download times out at its deadline'
    Assert-Equal 'abort' $download.Hung 'a timed out download is aborted without waiting for CleanUp'
    Assert-True ($download.Result -eq 'result' -and $download.Done -eq 'cleanup') 'a finished download is cleaned up'
} finally {
    Remove-Item -LiteralPath $runtimeTemp -Recurse -Force -ErrorAction SilentlyContinue
}
