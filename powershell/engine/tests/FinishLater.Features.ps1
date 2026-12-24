# Finish a deployment later: the record, the choice of steps and the run. Everything is in temporary folders. Tasks, shortcuts,
# the restart mark and the registry of this PC are replaced; the window is built, never shown.
Write-Host "`n-- Finish later --"
$laterModule = Get-Module Rdt
$laterDir = New-TempDir
$laterRetry = $env:RDT_RETRY; $env:RDT_RETRY = ''
$laterKeep = $env:RDT_PROGRESS; $env:RDT_PROGRESS = $null
$quiet = @{ RdtInstalledWindows = 'YES'; DefenderStagingExclusions = 'NO'; HighPerformancePowerPlan = 'NO'; SkipWizard = 'YES'; WindowsUpdate = 'YES' }
try {
    $share = Join-Path $laterDir 'share'
    $set = { param($name) "<step name=`"Set $name`" type=`"SMS_TaskSequence_SetVariableAction`"><defaultVarList><variable name=`"VariableName`">$name</variable><variable name=`"VariableValue`">1</variable></defaultVarList><action/></step>" }
    $sequence = @"
<sequence version="3.00" name="Office">
  <group name="Install" runIn="WinPE"><step name="Install Windows" type="BDD_InstallOS"/><step name="Offline script" type="SMS_TaskSequence_RunCommandLineAction"><action>exit 0</action></step></group>
  <group name="Windows">
    $(& $set 'FIRST')
    <step name="Passed over" type="SMS_TaskSequence_RunCommandLineAction" continueOnError="true"><action>exit 3</action></step>
    <step name="Install Applications" type="BDD_InstallApplication"/>
    <step name="Stops" type="SMS_TaskSequence_RunCommandLineAction"><action>exit 7</action></step>
    <step name="Restart" type="SMS_TaskSequence_RebootAction"><action>x</action></step>
    $(& $set 'LAST')
    <step name="Other model" type="SMS_TaskSequence_RunCommandLineAction"><condition><expression type="SMS_TaskSequence_VariableConditionExpression"><variable name="Variable">Model</variable><variable name="Operator">equals</variable><variable name="Value">X2</variable></expression></condition><action>exit 0</action></step>
    <step name="Capture image" type="SMS_TaskSequence_RunCommandLineAction"><action>cscript.exe "%SCRIPTROOT%\ZTIBackup.wsf"</action></step>
    <step name="Off" type="SMS_TaskSequence_RunCommandLineAction" disable="true"><action>exit 1</action></step>
  </group>
</sequence>
"@
    $saved = Join-Path $laterDir 'TS.xml'
    Write-TestFile $saved $sequence
    Write-TestFile (Join-Path $share 'Control\W11\TS.xml') $sequence
    Write-TestFile (Join-Path $share 'Control\Applications.xml') '<applications><application guid="{A}"><Name>Good</Name><CommandLine>exit 0</CommandLine></application><application guid="{B}"><Name>Bad</Name><CommandLine>exit 9</CommandLine></application><application guid="{C}"><Name>Worse</Name><CommandLine>exit 9</CommandLine></application></applications>'
    Write-TestFile (Join-Path $share 'Control\CustomSettings.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nDomainAdminPassword=FromRules1`r`nModel=changed`r`nNewRule=new"
    Write-TestFile (Join-Path $share 'Control\Bootstrap.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nUserID=reader`r`nUserPassword=ShareSecret1"

    # --- The deployment of a PC that stops at step 2/4, after the two steps of Windows PE.
    $go = { param($file, $state, $variables, $done) & $laterModule { param($f, $s, $v, $d, $dir)
            function Set-RdtRestartPending { }
            $resume = if ($d) { [pscustomobject]@{ TaskSequence = $f; Completed = $d; Variables = [pscustomobject]$v } }
            Invoke-RdtTaskSequence -Path $f -Variables $v -StatePath $s -LogPath "$dir\run.log" -Phase FullOS -ResumeState $resume 6>$null
        } $file $state $variables $done $laterDir }
    $first = $quiet + @{ LTIGUID = '{RUN-9}'; TaskSequenceID = 'W11'; DEPLOYROOT = $share; Model = 'X1'; RdtWinPESteps = '1/1 1/2'; Applications001 = '{A}'; Applications002 = '{B}'; Applications003 = '{C}'
        RdtStarted = '2026-12-24 08:00:00Z'; AdminPassword = 'Sup3rSecret!'; DomainAdminPassword = 'Old-Pass-1'; TypedPassword = 'Typed-Pass-1'; EventToken = 'evt-secret-1'; RdtReportToken = 'own-token-1'; Parameters = 'x Sup3rSecret! y' }
    $stopped = & $go $saved (Join-Path $laterDir 'first\state.json') $first @('1/1', '1/2')
    Assert-Equal '7|2/2=3 2/4=7|2/4|YES' "$($stopped.ExitCode)|$($stopped.Variables['RdtStepResults'])|$($stopped.Variables['RdtStopStep'])|$($stopped.Variables['RdtCanFinish'])" 'failed steps are remembered, also the one that was passed over'

    # --- What stays on the PC.
    $folder = Join-Path $laterDir 'kept'
    $save = { param($result) & $laterModule { param($r, $f, $ts, $root)
            function Get-RdtFinishFolder { $f }
            function New-RdtFinishShortcut { "$f\Finish.lnk" }
            Save-RdtFinishRecord -TaskSequence $ts -Variables $r.Variables -Completed $r.Completed -DeployRoot $root -LogPath "$f.log" 6>$null
        } $result $folder $saved $share }
    & $save $stopped
    $text = [IO.File]::ReadAllText("$folder\record.json")
    foreach ($secret in 'Sup3rSecret!', 'Old-Pass-1', 'Typed-Pass-1', 'evt-secret-1', 'own-token-1') { Assert-True (-not $text.Contains($secret)) "the record does not contain $secret" }
    Assert-True (-not [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes("$folder\token.dat")).Contains('own-token-1')) 'the token of the deployment is encrypted'
    $read = { & $laterModule { param($f) Read-RdtFinishRecord -Folder $f -StateDir "$f\none" } $folder }
    $record = & $read
    Assert-Equal '1/1 done,1/2 done,2/1 done,2/2 failed 3,2/3 done,2/4 failed 7,2/5 open,2/6 open,2/7 open,2/8 open' (($record.Steps | ForEach-Object { "$($_.Key) $($_.State)$(if ($_.ExitCode) { " $($_.ExitCode)" })" }) -join ',') 'the record knows every step'
    Assert-Equal 'AdminPassword,DomainAdminPassword,EventToken,Parameters,TypedPassword' ($record.Secrets -join ',') 'it names what was left out'
    Assert-True (Test-Path -LiteralPath "$folder\Finish-Rdt.ps1") 'its starter is there'

    # --- Going on: the rules of today fill what was left out, nothing else changes.
    $vars = & $laterModule { param($r, $s, $f) Get-RdtFinishVariables -Record $r -DeployRoot $s -Folder $f } $record $share $folder
    Assert-Equal 'FromRules1|ShareSecret1|own-token-1|X1|new|' "$($vars['DomainAdminPassword'])|$($vars['UserPassword'])|$($vars['RdtReportToken'])|$($vars['Model'])|$($vars['NewRule'])|$($vars['TypedPassword'])" 'passwords come from the rules again, saved values stay'

    # Meanwhile an administrator corrected the step that failed, and turned another one off.
    $currentText = $sequence.Replace('exit 7', 'exit 0').Replace('name="Passed over"', 'name="Renamed"')
    $catalogText = [IO.File]::ReadAllText((Join-Path $share 'Control\Applications.xml'))
    $rowsOf = { param($r, $v, $current) & $laterModule { param($a, $b, $c, $d) Get-RdtFinishRows -Record $a -Variables $b -Current ([xml]$c) -Catalog ([xml]$d) } $r $v $current $catalogText }
    $rows = @(& $rowsOf $record $vars $currentText)
    Assert-Equal '2/2,2/3,2/4,2/5,2/6' (($rows | Where-Object Ticked | ForEach-Object Key) -join ',') 'failed and open steps are ticked'
    Assert-Equal '1/1 erases data or applies an image,1/2 belongs to Windows PE,2/8 prepares or takes an image' (($rows | Where-Object Block | ForEach-Object { "$($_.Key) $($_.Block)" }) -join ',') 'steps of Windows PE, images and capture never run here'
    Assert-Equal 'saved,changed,same' (('2/2', '2/4', '2/5' | ForEach-Object { $k = $_; ($rows | Where-Object Key -EQ $k).Source }) -join ',') 'a step is matched with the share by its name and place'
    Assert-Equal 'Good done,Bad failed,Worse failed' ((($rows | Where-Object Key -EQ '2/3').Apps | ForEach-Object { "$($_.Name) $($_.State)" }) -join ',') 'the applications of a step have a state of their own'
    Assert-Equal 'False' "$(($rows | Where-Object Key -EQ '2/7').Met)" 'a condition that is not met is known'
    $off = @(& $rowsOf $record $vars $sequence.Replace('name="Stops" type', 'name="Stops" disable="true" type'))
    Assert-Equal 'turned off on the share' ($off | Where-Object Key -EQ '2/4').Block 'a step that was turned off on the share does not run'

    $plan = { param($choice) & $laterModule { param($r, $v, $w, $c, $more) New-RdtFinishRun -Record $r -Variables $v -Rows $w -Current ([xml]$c) @more } $record $vars $rows $currentText $choice }
    $dangerous = & $plan @{ Keys = @('1/1', '1/2', '2/8', '2/4') }
    Assert-Equal '2/4' (($dangerous.Steps | ForEach-Object Key) -join ',') 'a blocked step stays out, whoever asks for it'
    Assert-True ('1/1' -in $dangerous.Completed -and '2/8' -in $dangerous.Completed) 'the engine gets it as done'
    $nothing = try { & $plan @{ Keys = @('1/1') } } catch { $_.Exception.Message }
    Assert-Equal 'No step is chosen.' $nothing 'nothing to run is said'

    # --- Single steps: one application, and the step that stopped the sequence.
    $start = { param($run, $name)
        $file = Join-Path $laterDir "$name\TS.xml"; [void][IO.Directory]::CreateDirectory((Split-Path $file)); $run.Sequence.Save($file)
        $table = @{}; foreach ($key in $run.Variables.Keys) { $table[$key] = $run.Variables[$key] }
        & $go $file (Join-Path $laterDir "$name\state.json") $table $run.Completed }
    $one = & $start (& $plan @{ Keys = @('2/3', '2/4'); Apps = @('{B}') }) 'one'
    $log = [IO.File]::ReadAllText((Join-Path $laterDir 'run.log'))
    Assert-Equal '1|2/2=3|' "$($one.ExitCode)|$($one.Variables['RdtStepResults'])|$($one.Variables['LAST'])" 'the corrected step runs in its version from the share; the others wait'
    Assert-Contains $log 'The selected steps are done. 2 more step(s) of the sequence are still open.' 'the end says what is open'
    Assert-Contains $log '{C} was not chosen, skipped' 'an application that was not chosen does not run'
    Assert-Contains (Get-Content -LiteralPath (Join-Path $laterDir 'RDTProgress.json') -Raw) '"State": "succeeded"' 'the screen shows no failure'
    & $save $one
    $after = & $read
    Assert-Equal '2/2 failed,2/3 done,2/4 done,2/5 open,2/6 open' (($after.Steps | Where-Object Key -In '2/2', '2/3', '2/4', '2/5', '2/6' | ForEach-Object { "$($_.Key) $($_.State)" }) -join ',') 'the record goes on from there'
    $appsAfter = (@(& $rowsOf $after $one.Variables $currentText) | Where-Object Key -EQ '2/3').Apps
    Assert-Equal 'Good done,Bad failed,Worse failed' (($appsAfter | ForEach-Object { "$($_.Name) $($_.State)" }) -join ',') 'both applications still count as failed'

    # --- A step whose condition is not met, only after a clear yes.
    $forced = & $start (& $plan @{ Keys = @('2/7'); Forced = @('2/7') }) 'forced'
    Assert-Contains ([IO.File]::ReadAllText((Join-Path $laterDir 'run.log'))) 'step: Other model' 'a forced step runs'
    Assert-Equal '2/4' $forced.Variables['RdtStopStep'] 'and the step that stopped the sequence is still open'

    # --- Everything that is left, with a restart in the middle.
    $catalogText = $catalogText.Replace('exit 9', 'exit 0'); Write-TestFile (Join-Path $share 'Control\Applications.xml') $catalogText
    $currentText = $currentText.Replace('name="Renamed"', 'name="Passed over"').Replace('exit 3', 'exit 0')
    $rows = @(& $rowsOf $record $vars $currentText)
    $all = & $plan @{}
    $half = & $start $all 'all'
    Assert-Equal 'True||1' "$($half.RebootRequired)|$($half.Variables['LAST'])|$($half.Variables['FIRST'])" 'the rest runs up to its restart'
    $table = @{}; foreach ($key in $half.Variables.Keys) { $table[$key] = $half.Variables[$key] }
    $rest = & $go (Join-Path $laterDir 'all\TS.xml') (Join-Path $laterDir 'all\state.json') $table $half.Completed
    Assert-Equal '0|1||' "$($rest.ExitCode)|$($rest.Variables['LAST'])|$($rest.Variables['RdtStepResults'])|$($rest.Variables['RdtCanFinish'])" 'after it the sequence comes to its end, and nothing is left to do'
    Assert-Equal '{RUN-9}|2026-12-24 08:00:00Z' "$($rest.Variables['LTIGUID'])|$($rest.Variables['RdtStarted'])" 'it is the same deployment'

    # --- Which endings leave a record.
    $ending = { param($values, $code) & $laterModule { param($v, $c, $root)
            $did = [Collections.Generic.List[string]]::new()
            function schtasks.exe { }
            function Save-RdtFinishRecord { $did.Add('kept') }
            function Remove-RdtFinishRecord { $did.Add('removed') }
            if (Get-Command schtasks.exe | Where-Object CommandType -NE Function) { throw 'the tasks are not faked' }
            $old = $env:SystemDrive
            try { $env:SystemDrive = $root; $null = Complete-RdtPhase -Result @{ Variables = $v; Completed = @(); ExitCode = $c; RebootRequired = $false } -Phase FullOS -TaskSequence 'x' -DeployRoot $root } finally { $env:SystemDrive = $old }
            $did -join ','
        } $values $code $laterDir }
    Assert-Equal 'removed' (& $ending @{ RdtInstalledWindows = 'YES' } 0) 'a complete success leaves nothing'
    Assert-Equal 'kept' (& $ending @{ RdtInstalledWindows = 'YES' } 5) 'a failure leaves the record'
    Assert-Equal 'kept' (& $ending @{ RdtInstalledWindows = 'YES'; RdtStepResults = '2/2=3' } 0) 'so does a success with a step that was passed over'
    Assert-Equal 'kept' (& $ending @{ RdtInstalledWindows = 'YES'; RdtOptionalApplicationFailures001 = '{B}' } 0) 'or with an application that failed'
    Assert-Equal '' (& $ending @{} 5) 'a refresh that failed in the old Windows leaves none'

    # --- A PC whose deployment failed with an engine from before: made from its saved state.
    $oldState = Join-Path $laterDir 'old'
    & $laterModule { param($d, $o) Protect-RdtFolder $d; Protect-RdtFolder $o } $laterDir $oldState
    Write-TestFile (Join-Path $oldState 'TS.xml') $sequence
    Write-TestFile (Join-Path $oldState 'handoff.failed.json') (@{ Phase = 'FullOS'; NextPhase = 'FullOS'; TaskSequence = 'x'; DeployRoot = $share; Completed = @('1/1', '1/2', '2/1', '2/2', '2/3'); Variables = @{ LTIGUID = '{OLD}'; TaskSequenceID = 'W11'; AdminPassword = 'rdt:aes256:AAAA' } } | ConvertTo-Json)
    $made = & $laterModule { param($d) Read-RdtFinishRecord -Folder "$d\none" -StateDir $d } $oldState
    Assert-Equal '{OLD}|done|open' "$($made.Deployment)|$(($made.Steps | Where-Object Key -EQ '2/3').State)|$(($made.Steps | Where-Object Key -EQ '2/4').State)" 'its open steps are known'
    Assert-True ($null -eq (& $laterModule { param($d) Read-RdtFinishRecord -Folder "$d\none" -StateDir "$d\none" } $oldState)) 'without anything there is nothing to finish'

    if ($IsWindows) {
        # Every user could have made C:\RDT and put a sequence of their own there.
        & icacls.exe $oldState /grant '*S-1-5-11:(OI)(CI)M' /Q *> $null
        $refused = try { & $laterModule { param($d) Read-RdtFinishRecord -Folder "$d\none" -StateDir $d } $oldState } catch { $_.Exception.Message }
        Assert-True ("$refused" -like '*could be changed by every user*') 'a folder that users can change is not trusted'
    }

    # --- The start: the state of a restart in Windows, and the task that resumes it.
    $planted = & $laterModule { param($run, $root, $share)
        $did = [Collections.Generic.List[string]]::new()
        function Test-RdtRestartPending { $false }
        function Unregister-ScheduledTask { param($TaskName) $did.Add("-$TaskName") }
        function robocopy.exe { $global:LASTEXITCODE = 1 }
        Set-Item function:Get-CimInstance { [pscustomobject]@{ ProcessId = 11; CommandLine = 'pwsh.exe -File C:\RDT\Engine\Show-RdtProgress.ps1' }; [pscustomobject]@{ ProcessId = 12; CommandLine = 'pwsh.exe -File other.ps1' } }
        Set-Item function:Stop-Process { param($Id) $did.Add("stop $Id") }
        function schtasks.exe { $did.Add("$($args[0]) $($args[-1])"); $global:LASTEXITCODE = 0 }
        if (Get-Command robocopy.exe, schtasks.exe, Unregister-ScheduledTask, Get-CimInstance, Stop-Process | Where-Object CommandType -NE Function) { throw 'the tasks are not faked' }
        $old = $env:SystemDrive
        try {
            $env:SystemDrive = $root
            # Copied from a DVD, the sequence of the first run is write-protected.
            [void][IO.Directory]::CreateDirectory("$root\RDT\state"); Protect-RdtFolder "$root\RDT" -UsersRead; Set-Content -LiteralPath "$root\RDT\state\TS.xml" -Value 'old'
            (Get-Item -LiteralPath "$root\RDT\state\TS.xml").IsReadOnly = $true
            Start-RdtFinishRun -Run $run -DeployRoot $share
            $file = "$root\RDT\state\handoff.json"
            $again = try { Start-RdtFinishRun -Run $run -DeployRoot $share } catch { $_.Exception.Message }
            $state = [IO.File]::ReadAllText($file)
        } finally { $env:SystemDrive = $old; Remove-RdtStateSecrets }
        [pscustomobject]@{ Did = $did -join ','; State = $state; Again = $again; Engine = Test-Path "$root\RDT\Engine\Rdt\FinishLater.ps1"; Task = [IO.File]::ReadAllText("$root\RDT\state\rdt-resume.xml") }
    } $all (Join-Path $laterDir 'pc') $share
    Assert-Equal 'stop 11,-RDT Cleanup,/Create /F,/Run RDT\Resume' $planted.Did 'the screen of the failed run closes, an old cleanup is called off and the resume task starts'
    Assert-True ($planted.Engine -and $planted.Task.Contains('\RDT\PowerShell\pwsh.exe')) 'the engine runs from its usual folder'
    Assert-True (-not $planted.State.Contains('FromRules1') -and -not $planted.State.Contains('ShareSecret1')) 'the saved state holds its passwords encrypted, as always'
    Assert-Equal 'A deployment is already running on this PC.' $planted.Again 'a second run waits'

    # --- The window.
    if ($IsWindows) {
        $asked = [Collections.Generic.List[string]]::new()
        $yes = { param($question) $asked.Add($question); $true }.GetNewClosure()
        $window = & $laterModule { param($r, $c) New-RdtFinishWindow -Rows $r -Subtitle 'x' -Ask $c } $rows $yes
        try {
            $null = $window.Form.Handle; $null = $window.List.Handle
            $find = { param($text) $window.List.Items | Where-Object { $_.Text.Trim() -eq $text } | Select-Object -First 1 }
            (& $find 'Install Windows').Checked = $true
            Assert-Equal 'False' "$((& $find 'Install Windows').Checked)" 'a blocked step cannot be ticked'
            (& $find 'Other model').Checked = $true
            Assert-Equal 'True|1' "$((& $find 'Other model').Checked)|$($asked.Count)" 'a step whose condition is not met asks first'
            (& $find 'Install Applications').Checked = $false
            (& $find 'Bad').Checked = $true
            Assert-Equal 'True,False' "$((& $find 'Install Applications').Checked),$((& $find 'Worse').Checked)" 'one application takes its step with it, not the others'
            $window.Run.PerformClick()
            if (-not $window.State.Answer) { & $laterModule { param($b) [Windows.Forms.Button].GetMethod('OnClick', [Reflection.BindingFlags]'NonPublic, Instance').Invoke($b, @([EventArgs]::Empty)) } $window.Run }
            Assert-Equal 'run|{B}|2/7' "$($window.State.Answer)|$($window.State.Apps -join ',')|$($window.State.Forced -join ',')" 'the choice is what the run gets'
        } finally { $window.Form.Dispose() }
    }

    # --- The starter runs in the Windows PowerShell of any PC, and goes to the administrator as text.
    $starter = Join-Path (Split-Path -Parent $PSScriptRoot) 'Finish-Rdt.ps1'
    $plain = [IO.File]::ReadAllText($starter)
    Assert-True ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($plain)).Length -lt 20000) 'the starter fits on a command line'
    if (Get-Command powershell.exe -ErrorAction SilentlyContinue) {
        $errors = & powershell.exe -NoProfile -NonInteractive -Command "`$e = `$null; [void][Management.Automation.Language.Parser]::ParseFile('$starter', [ref]`$null, [ref]`$e); `$e.Count; `$e = `$null; [void][Management.Automation.Language.Parser]::ParseInput('& {' + [Environment]::NewLine + [IO.File]::ReadAllText('$starter') + [Environment]::NewLine + '} -From x', [ref]`$null, [ref]`$e); `$e.Count"
        Assert-Equal '0,0' ($errors -join ',') 'Windows PowerShell 5.1 can read it'
    }

    # --- The cleanup hands PowerShell and the engine to the record.
    $cleanup = & $laterModule { Get-RdtCleanupScript 'C:' -DeploymentId 'x' }
    $problems = $null; [void][Management.Automation.Language.Parser]::ParseInput($cleanup, [ref]$null, [ref]$problems)
    Assert-Equal 0 @($problems).Count 'the cleanup script parses'
    Assert-True ($cleanup.IndexOf('Move-Item') -gt 0 -and $cleanup.IndexOf('Move-Item') -lt $cleanup.IndexOf("Remove-Item -LiteralPath 'C:\RDT' -Recurse")) 'they move before the folder goes'

    # --- The screen after a failure.
    $list = @(1..40 | ForEach-Object { [pscustomobject]@{ Name = "$_"; Sub = $false; Status = $(if ($_ -in 5, 34) { 'failed' } elseif ($_ -lt 34) { 'done' } else { 'pending' }) } })
    $offset = & $laterModule { param($l) Get-RdtProgressOffset -Rows $l -RowHeight 50 -SubHeight 30 -ViewHeight 500 -Failed } $list
    Assert-True (33 * 50 -ge $offset -and 34 * 50 -le $offset + 500) "the failed step is in sight ($offset)"
    Assert-Equal 0 (& $laterModule { param($l) Get-RdtProgressOffset -Rows $l -RowHeight 50 -SubHeight 30 -ViewHeight 500 } $list) 'before that the running one decides'
    $view = & $laterModule { Get-RdtFailureChoiceView -Data ([pscustomobject]@{ State = 'failed'; Choice = [pscustomobject]@{ Id = 'a'; Step = 's'; CanSkip = $true; Erases = $false; Until = 0; Later = $true } }) }
    Assert-True ($view.Later -and $view.Why.Contains('Finish RDT deployment')) 'the failure screen says that the rest can wait'
    Assert-True (-not $view.CanClose) 'and stays while it waits for an answer'
    $ended = & $laterModule { foreach ($later in $true, $false) { (Get-RdtFailureChoiceView -Data ([pscustomobject]@{ State = 'failed'; Later = $later })).CanClose } }
    Assert-Equal 'True|False' ($ended -join '|') 'after the end it can be closed, but only where a desktop is behind it'
} finally {
    $env:RDT_RETRY = $laterRetry; $env:RDT_PROGRESS = $laterKeep
    & $laterModule { Remove-RdtStateSecrets }
    Remove-Item -LiteralPath $laterDir -Recurse -Force -ErrorAction SilentlyContinue
}
