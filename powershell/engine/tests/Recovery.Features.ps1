# A failed step: automatic retries, the choice on the failure screen, the time limit, error explanations and the image
# check. Steps are small command lines in a temporary folder; nothing on this PC changes.
$recoveryModule = Get-Module Rdt
$recoveryDir = New-TempDir
$oldRetry = $env:RDT_RETRY; $oldRecoveryProgress = $env:RDT_PROGRESS
$recoveryAnswer = & $recoveryModule { ${function:Read-RdtFailureAnswer} }
try {
    # ---- error codes: one file, two readers
    $codes = Get-Content -LiteralPath (Join-Path $PSScriptRoot '..\Rdt\ErrorCodes.json') -Raw | ConvertFrom-Json
    $badEntries = @($codes.codes | Where-Object { -not $_.cause -or -not $_.action -or -not $codes.sources.PSObject.Properties[$_.source] -or
            @($_.codes | Where-Object { $_ -ne '*' -and $_ -cne (& $recoveryModule { param($c) Format-RdtErrorCode $c } $_) }).Count })
    Assert-Equal 0 $badEntries.Count 'every error code has a known source, cause, action and the normal form'
    $keys = @($codes.codes | ForEach-Object { $entry = $_; $_.codes | ForEach-Object { "$($entry.source)|$_" } })
    Assert-Equal $keys.Count @($keys | Select-Object -Unique).Count 'no error code is explained twice'
    $explain = { param($s, $c) & $recoveryModule { param($s, $c) $r = Resolve-RdtErrorCode -Source $s -Code $c; if ($r) { "$($r.Code): $($r.Cause)" } } $s $c }
    Assert-Contains (& $explain 'winget' -1978335215) '0x8A150011: The downloaded file' 'a signed WinGet exit code is found by its hex form'
    Assert-Contains (& $explain 'dism' '0x80070005') '0x80070005: Access was denied' 'a Windows error inside an HRESULT is explained'
    Assert-Contains (& $explain 'msiexec' 1618) '1618: Another installation' 'an MSI code is explained'
    Assert-Contains (& $explain 'bcdboot' 193) 'boot files could not be written' 'BCDBoot has one explanation for all codes, not that of Windows'
    Assert-Contains (& $explain '' 1603) '1603: The installer failed' 'an unknown installer that returns an MSI code is explained'
    Assert-True ($null -eq (& $explain '' 5) -and $null -eq (& $explain 'robocopy' 32) -and $null -eq (& $explain 'dism' 0)) 'ambiguous codes and success stay without an explanation'
    $sources = & $recoveryModule { @('msiexec.exe /i x.msi', '"C:\Tools\setup.exe" /S', 'C:\W\winget.exe install --id A', 'net use Z: \\s\x', 'dism.exe', '\\srv\share\reg\setup.exe') | ForEach-Object { "[$(Get-RdtErrorSource $_)]" } }
    Assert-Equal '[msiexec][][winget][smb][dism][]' ($sources -join '') 'the source of an exit code comes from the program'

    # ---- which step may be skipped or repeated
    $safetyOf = { param($attributes, $action)
        $x = [xml]"<step name='x' $attributes><action>$([Security.SecurityElement]::Escape($action))</action></step>"
        $r = & $recoveryModule { param($s) Get-RdtStepSafety $s } $x.DocumentElement
        "$($r.Erases)/$($r.CanSkip)" }
    Assert-Equal 'True/False' (& $safetyOf 'type="SMS_TaskSequence_PartitionDiskAction"' 'cscript.exe "%SCRIPTROOT%\ZTIDiskpart.wsf"') 'a disk step erases and cannot be skipped'
    Assert-Equal 'True/False' (& $safetyOf 'type="BDD_InstallOS"' 'LTIApply.wsf') 'the image step erases and cannot be skipped'
    Assert-Equal 'True/False' (& $safetyOf '' 'diskpart.exe /s X:\data.txt') 'a DiskPart command erases'
    Assert-Equal 'False/False' (& $safetyOf '' 'cscript.exe "%SCRIPTROOT%\ZTIValidate.wsf"') 'a check cannot be skipped'
    Assert-Equal 'False/False' (& $safetyOf 'type="SMS_TaskSequence_RunCommandLineAction"' 'cmd.exe /d /c exit 1') 'the TPM guard cannot be skipped'
    Assert-Equal 'False/False' (& $safetyOf '' 'cscript.exe "%SCRIPTROOT%\LTIApply.wsf" /PE') 'a boot step cannot be skipped'
    Assert-Equal 'False/True' (& $safetyOf 'type="BDD_InstallApplication"' 'ZTIApplications.wsf') 'applications can be skipped'
    Assert-Equal 'False/False' (& $safetyOf 'allowSkip="false"' 'check.cmd') 'allowSkip="false" keeps a step'
    $limitsOf = { param($attributes, $rules = @{}, $action = 'x.cmd')
        $x = [xml]"<step name='x' $attributes><action>$action</action></step>"
        $r = & $recoveryModule { param($s, $v) Get-RdtStepLimits -Step $s -Variables $v } $x.DocumentElement $rules
        "$($r.Retries)/$($r.PauseSeconds)/$($r.LimitMinutes)" }
    Assert-Equal '0/30/0' (& $limitsOf '') 'without attributes nothing is repeated and nothing is limited'
    Assert-Equal '2/5/15' (& $limitsOf 'retryCount="2" retryPauseSeconds="5" timeLimitMinutes="15"') 'the attributes of a step are read'
    Assert-Equal '3/30/0' (& $limitsOf '' @{ AutomaticStepRetries = '3' }) 'AutomaticStepRetries is the default for every step'
    Assert-Equal '0/30/0' (& $limitsOf 'retryCount="0"' @{ AutomaticStepRetries = '3' }) 'a step can turn the default off'
    Assert-Equal '0/30/0' (& $limitsOf 'retryCount="two" timeLimitMinutes="-1"' @{ AutomaticStepRetries = 'many' }) 'wrong values are ignored'
    Assert-Equal '0/30/0' (& $limitsOf 'retryCount="3"' @{ AutomaticStepRetries = '3' } 'diskpart.exe /s x') 'a step that erases data is never repeated by itself'
    Assert-Equal '0/30/0' (& $limitsOf 'type="RDTFirmwareUpdate" timeLimitMinutes="5"') 'a firmware update has no time limit'

    # ---- running a sequence
    $runs = Join-Path $recoveryDir 'runs.txt'
    # Fails with 1618 until it has run $fails times; the third argument is a second step.
    $flaky = Join-Path $recoveryDir 'flaky.cmd'
    Write-TestFile $flaky "@echo off`r`necho run>>`"$runs`"`r`nfor /f %%n in ('%SystemRoot%\System32\find.exe /c `"run`" ^< `"$runs`"') do if %%n LEQ %1 exit /b 1618`r`nexit /b 0"
    $newSequence = { param($name, $attributes, $fails)
        $file = Join-Path $recoveryDir "$name.xml"
        Write-TestFile $file "<sequence version=`"3.00`" name=`"$name`"><step name=`"Flaky`" $attributes><action>`"$flaky`" $fails</action></step><step type=`"SMS_TaskSequence_SetVariableAction`" name=`"After`"><defaultVarList><variable name=`"VariableName`">AFTER</variable><variable name=`"VariableValue`">yes</variable></defaultVarList><action>x</action></step></sequence>"
        $file }
    $start = { param($file, $state, $extra = @{})
        Remove-Item -LiteralPath $runs -Force -ErrorAction SilentlyContinue
        $vars = @{ HighPerformancePowerPlan = 'NO'; AdminPassword = 'Sup3rSecret!'; DEPLOYROOT = $recoveryDir } + $extra
        Invoke-RdtTaskSequence -Path $file -Variables $vars -Phase WinPE -LogPath (Join-Path $recoveryDir 'run.log') -StatePath $state }
    $runCount = { if (Test-Path -LiteralPath $runs) { @(Get-Content -LiteralPath $runs).Count } else { 0 } }
    $state = Join-Path $recoveryDir 'state\RDT-state.json'
    $env:RDT_PROGRESS = Join-Path $recoveryDir 'RDTProgress.json'
    $env:RDT_RETRY = ''

    $retried = & $start (& $newSequence 'Retry' 'retryCount="2" retryPauseSeconds="0"' 2) $state
    Assert-Equal '0|yes|3' "$($retried.ExitCode)|$($retried.Variables['AFTER'])|$(& $runCount)" 'a step that fails twice succeeds on its second repeat'
    Assert-Contains (Get-Content -LiteralPath (Join-Path $recoveryDir 'run.log') -Raw) 'trying again in 0 s (try 2 of 3)' 'each repeat is in the log'
    Remove-Item -LiteralPath $state
    $spent = & $start (& $newSequence 'Spent' 'retryCount="1" retryPauseSeconds="0" continueOnError="true"' 9) $state
    Assert-Equal '0|yes|2' "$($spent.ExitCode)|$($spent.Variables['AFTER'])|$(& $runCount)" 'continueOnError counts only after the repeats'
    Remove-Item -LiteralPath $state

    $plainFail = & $start (& $newSequence 'Plain' '' 9) $state
    Assert-Equal '1618|1' "$($plainFail.ExitCode)|$(& $runCount)" 'without a screen to ask on a failure ends the deployment as before'
    Assert-Equal '1618|Another installation is running.' "$($plainFail.FinishContext.Failure.Code)|$((& $recoveryModule { param($c) (Resolve-RdtErrorCode -Source msiexec -Code $c).Cause } 1618))" 'the failure carries the code of the program'
    Remove-Item -LiteralPath $state -ErrorAction SilentlyContinue

    # The technician answers: this stub plays the screen and looks at what is saved meanwhile.
    $env:RDT_RETRY = '1'
    & $recoveryModule {
        $script:recoveryTest = @{ Answers = [Collections.Generic.Queue[string]]::new(); Seen = [Collections.Generic.List[object]]::new(); State = '' }
        function script:Read-RdtFailureAnswer { param($Path, $Id, $Choice)
            $t = $script:recoveryTest
            $saved = [IO.File]::ReadAllText($t.State)
            $t.Seen.Add([pscustomobject]@{ Id = $Id; CanSkip = $Choice.CanSkip; Plain = $saved.Contains('Sup3rSecret!'); Step = ($saved | ConvertFrom-Json).Variables.RdtFailedStep
                    Key = [bool](Get-ChildItem -LiteralPath (Split-Path -Parent $t.State) -Filter 'rdt.key*'); Screen = Get-Content -LiteralPath $env:RDT_PROGRESS -Raw | ConvertFrom-Json })
            if ($t.Answers.Count) { $t.Answers.Dequeue() } else { 'stop' } }
    }
    $answers = { param([string[]]$list) & $recoveryModule { param($list, $state) $script:recoveryTest.Answers.Clear(); $script:recoveryTest.Seen.Clear(); $script:recoveryTest.State = $state; foreach ($a in $list) { $script:recoveryTest.Answers.Enqueue($a) } } $list $state }
    $seen = { & $recoveryModule { , $script:recoveryTest.Seen } }

    & $answers 'retry'
    $again = & $start (& $newSequence 'Again' '' 1) $state
    $asked = (& $seen)[0]
    Assert-Equal '0|yes|2' "$($again.ExitCode)|$($again.Variables['AFTER'])|$(& $runCount)" 'Retry this step runs the failed step again and goes on'
    Assert-True ($asked.Key -and -not $asked.Plain -and $asked.Step -eq '1') 'while the choice is open the passwords stay encrypted and the key stays'
    Assert-Equal 'failed|Flaky|1618' "$($asked.Screen.State)|$($asked.Screen.Choice.Step)|$($asked.Screen.Failure.Code)" 'the failure screen gets the step, the choice and the code'
    Assert-True (-not $again.Variables.ContainsKey('RdtFailedStep') -and -not (Test-Path -LiteralPath "$env:RDT_PROGRESS.answer")) 'an answered question leaves nothing behind'
    Remove-Item -LiteralPath $state

    & $answers 'skip'
    $skipped = & $start (& $newSequence 'Skip' '' 9) $state
    Assert-Equal '0|yes|1|Flaky' "$($skipped.ExitCode)|$($skipped.Variables['AFTER'])|$(& $runCount)|$($skipped.Variables['RdtSkippedAfterError'])" 'Skip this step goes on without it and remembers that'
    Assert-Equal 'skipped' ((Get-Content -LiteralPath $env:RDT_PROGRESS -Raw | ConvertFrom-Json).Steps[0].Status) 'the screen shows the step as skipped'
    Remove-Item -LiteralPath $state

    & $answers 'stop'
    $stopped = & $start (& $newSequence 'Stop' '' 9) $state
    $screen = Get-Content -LiteralPath $env:RDT_PROGRESS -Raw | ConvertFrom-Json
    Assert-Equal '1618||1' "$($stopped.ExitCode)|$($stopped.Variables['AFTER'])|$(& $runCount)" 'Stop ends the deployment with the code of the step'
    Assert-True ($screen.State -eq 'failed' -and -not $screen.PSObject.Properties['Choice']) 'after Stop the screen offers nothing any more'
    & $recoveryModule { param($v) $null = Complete-RdtPhase -Result @{ Variables = $v; Completed = @(); ExitCode = 1; RebootRequired = $false } -Phase WinPE -TaskSequence 'x' -TargetRoot (Join-Path ([IO.Path]::GetTempPath()) 'rdt-none') } $stopped.Variables
    Assert-Equal 0 @(Get-ChildItem -LiteralPath (Split-Path -Parent $state) -Filter 'rdt.key*').Count 'the end of the failed deployment removes the key'
    Remove-Item -LiteralPath $state

    # Nobody answers, and a restart while the choice is open.
    & $answers @()
    $late = & $start (& $newSequence 'Late' '' 9) $state @{ FailureChoiceMinutes = '0' }
    Assert-Equal '1618|0' "$($late.ExitCode)|$((& $seen).Count)" 'FailureChoiceMinutes=0 asks nobody'
    Remove-Item -LiteralPath $state -ErrorAction SilentlyContinue
    $restartFile = & $newSequence 'Restart' '' 1
    & $answers 'crash'
    $realHandoff = & $recoveryModule { ${function:Save-RdtFailureHandoff} }
    & $recoveryModule { function script:Save-RdtFailureHandoff { param($Context) throw 'power loss' } }
    $crash = try { $null = & $start $restartFile $state; '' } catch { $_.Exception.Message }
    & $recoveryModule { param($f) Set-Item -Path function:script:Save-RdtFailureHandoff -Value $f } $realHandoff
    # The engine died with the question open: put back the state and key as they were on the disk then.
    & $answers 'retry'
    $crashedState = Get-Content -LiteralPath $state -Raw | ConvertFrom-Json
    Assert-Equal 'power loss|1' "$crash|$($crashedState.Variables.RdtFailedStep)" 'the open question is saved with the deployment'
    $crashedState.Variables.AdminPassword = ''
    $crashedState | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $state
    $resumed = Invoke-RdtTaskSequence -Path $restartFile -Variables @{ HighPerformancePowerPlan = 'NO' } -Phase WinPE -LogPath (Join-Path $recoveryDir 'run.log') -StatePath $state
    Assert-Equal '0|yes|2|1' "$($resumed.ExitCode)|$($resumed.Variables['AFTER'])|$(& $runCount)|$((& $seen).Count)" 'after a restart the question comes again before the step runs'
    $crashedState.Variables.RdtFailedUntil = '1000'
    $crashedState | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $state
    & $answers 'retry'
    $expired = Invoke-RdtTaskSequence -Path $restartFile -Variables @{ HighPerformancePowerPlan = 'NO' } -Phase WinPE -LogPath (Join-Path $recoveryDir 'run.log') -StatePath $state
    Assert-Equal '1618|2|0' "$($expired.ExitCode)|$(& $runCount)|$((& $seen).Count)" 'a question whose time ran out during the restart stops the deployment'
    Remove-Item -LiteralPath $state -ErrorAction SilentlyContinue

    # Windows PE keeps a copy on the disk with the new Windows while the choice is open.
    $handoff = & $recoveryModule { param($dir)
        $root = Join-Path $dir 'disk'
        New-Item -ItemType Directory -Force -Path "$root\Windows\System32\config" | Out-Null
        Set-Content -LiteralPath "$root\Windows\System32\config\SYSTEM" -Value x
        Set-Content -LiteralPath "$dir\ts.xml" -Value '<sequence/>'
        $context = @{ Phase = 'WinPE'; StatePath = "$dir\ram\RDT-state.json"; TaskSequence = "$dir\ts.xml"; Completed = @('1', '2'); LogPath = "$dir\run.log"
            Variables = New-RdtVariableTable @{ OSDisk = 'Q:'; DEPLOYROOT = '\\srv\share'; RdtPhaseNumber = '1'; RdtFailedStep = '3'; AdminPassword = 'Sup3rSecret!' } }
        $real = ${function:Get-RdtHandoffPaths}
        try {
            function script:Get-RdtHandoffPaths { param($TargetRoot) [pscustomobject]@{ TargetRoot = $root; StateDir = "$root\RDT\state"; StateFile = "$root\RDT\state\handoff.json" } }
            $file = Save-RdtFailureHandoff -Context $context
            $saved = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
            $text = "$($saved.NextPhase)|$($saved.NextPhaseNumber)|$($saved.Completed.Count)|$($saved.Variables.AdminPassword.StartsWith('rdt:aes256:'))|$(Test-RdtHandoffWaitsForWindows -State $saved -Phase WinPE)"
            Remove-RdtFailureHandoff $file
            "$text|$(@(Get-ChildItem -LiteralPath "$root\RDT\state").Count)"
        } finally { Set-Item -Path function:script:Get-RdtHandoffPaths -Value $real }
    } $recoveryDir
    Assert-Equal 'WinPE|1|2|True|False|0' $handoff 'Windows PE saves the open question on the disk, for Windows PE only and with encrypted passwords, and removes it afterwards'

    # ---- the answer file
    & $recoveryModule { param($f) Set-Item -Path function:script:Read-RdtFailureAnswer -Value $f } $recoveryAnswer
    $readAnswer = { param($text, $canSkip = $true, $erases = $false)
        & $recoveryModule { param($p, $t, $s, $e) [IO.File]::WriteAllText($p, $t); Read-RdtFailureAnswer -Path $p -Id 'abc' -Choice @{ CanSkip = $s; Erases = $e } } (Join-Path $recoveryDir 'a.answer') $text $canSkip $erases }
    Assert-Equal 'retry' (& $readAnswer '{"Id":"abc","Choice":"retry"}') 'an answer to this question counts'
    Assert-Equal '' (& $readAnswer '{"Id":"old","Choice":"retry"}') 'an answer to an earlier question does not count'
    Assert-Equal '' (& $readAnswer '{"Id":"abc","Choice":"skip"}' $false) 'a step that cannot be skipped is not skipped, whatever the file says'
    Assert-Equal '' (& $readAnswer '{"Id":"abc","Choice":"retry"}' $false $true) 'a step that erases data needs the confirmation'
    Assert-Equal 'retry' (& $readAnswer '{"Id":"abc","Choice":"retry","Confirmed":true}' $false $true) 'with the confirmation it is repeated'
    Assert-True ((& $readAnswer '{"Id":"ab') -eq '' -and (& $readAnswer ('x' * 5000)) -eq '' -and (& $readAnswer '{"Id":"abc","Choice":"format"}') -eq '') 'half written, huge and unknown answers are ignored'
    . (Join-Path $PSScriptRoot '..\Show-RdtProgress.ps1')
    $asking = '{"State":"failed","Choice":{"Id":"abc","Step":"Apply image","CanSkip":false,"Erases":true,"Until":1000120},"Failure":{"Source":"dism","SourceName":"DISM","Code":"112","Cause":"The disk is full.","Action":"Use a larger disk."}}' | ConvertFrom-Json
    $view = Get-RdtFailureChoiceView -Data $asking -EngineGone $false -Now ([DateTimeOffset]::FromUnixTimeSeconds(1000000))
    Assert-True ($view.Open -and -not $view.CanSkip -and $view.Erases -and $view.Question -match 'erases data') 'the screen offers to repeat a disk step only behind a question, and no skip'
    Assert-Equal 'Without an answer the deployment stops in 2 min.' $view.Hint 'the screen shows the time left'
    Assert-Contains $view.Why 'DISM 112: The disk is full.' 'the screen explains the code'
    Assert-True (-not (Get-RdtFailureChoiceView -Data $asking -EngineGone $true).Open -and -not (Get-RdtFailureChoiceView -Data $null).Open) 'without a waiting engine there is nothing to choose'
    [IO.File]::WriteAllText("$env:RDT_PROGRESS.answer", '')
    $sent = Write-RdtFailureAnswer -ProgressPath $env:RDT_PROGRESS -Id 'abc' -Choice 'retry' -Confirmed
    Assert-Equal '|retry' "$sent|$(& $recoveryAnswer -Path "$env:RDT_PROGRESS.answer" -Id 'abc' -Choice @{ CanSkip = $false; Erases = $true })" 'the answer of the screen reaches the engine'

    # ---- time limit
    $env:RDT_RETRY = ''
    $pidFile = Join-Path $recoveryDir 'child.pid'
    $slow = Join-Path $recoveryDir 'slow.ps1'
    $pwshPath = (Get-Process -Id $PID).Path
    # The middle process ends at once: its child must be found all the same.
    Write-TestFile $slow "`$c = Start-Process -FilePath '$pwshPath' -ArgumentList '-NoProfile','-Command','Start-Sleep 120' -PassThru -NoNewWindow; Set-Content -LiteralPath '$pidFile' -Value `$c.Id; Start-Sleep 1.5"
    $realLimits = & $recoveryModule { ${function:Get-RdtStepLimits} }
    & $recoveryModule { function script:Get-RdtStepLimits { param($Step, $Variables, $LogPath) [pscustomobject]@{ Retries = 0; PauseSeconds = 0; LimitMinutes = 0.1 } } }
    try {
        $slowTs = Join-Path $recoveryDir 'Slow.xml'
        Write-TestFile $slowTs "<sequence version=`"3.00`" name=`"Slow`"><step name=`"Slow`"><action>start /b `"`" `"$pwshPath`" -NoProfile -File `"$slow`" &amp; ping -n 60 127.0.0.1 &gt;nul</action></step></sequence>"
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $limited = & $start $slowTs $state
        Assert-True ($limited.ExitCode -eq 1460 -and $clock.Elapsed.TotalSeconds -lt 40) "a step over its time limit fails with 1460 [exit $($limited.ExitCode), $([int]$clock.Elapsed.TotalSeconds) s]"
        $orphan = if (Test-Path -LiteralPath $pidFile) { [int](Get-Content -LiteralPath $pidFile) }
        Assert-True ($orphan -and -not (Get-Process -Id $orphan -ErrorAction SilentlyContinue)) 'every process of the step is ended, also one whose parent was gone'
        Assert-Equal '1460' $limited.FinishContext.Failure.Code 'the time limit is named as the reason'
        $native = & $recoveryModule { param($log)
            $c = @{ Simulate = $false; LogPath = $log; StepLimits = @{ LimitMinutes = 0.005 } }
            function Invoke-RdtNativeStep { param($Handler, $Context, $Step) for ($i = 0; $i -lt 100; $i++) { Assert-RdtStepTime; Start-Sleep -Milliseconds 100 }; 0 }
            Start-RdtStepWatch -Context $c
            $code = Invoke-RdtStepInTime -Handler 'x' -Context $c
            "$code|$(Stop-RdtStepWatch -Context $c -Name 'x')|$(Stop-RdtStepWatch -Context $c -Name 'x')" } (Join-Path $recoveryDir 'run.log')
        Assert-Equal '1460|True|False' $native 'a step inside the engine stops at its next pause'
    } finally { & $recoveryModule { param($f) Set-Item -Path function:script:Get-RdtStepLimits -Value $f } $realLimits }
    Remove-Item -LiteralPath $state -ErrorAction SilentlyContinue

    # ---- the image is checked before the disk is erased
    $share = Join-Path $recoveryDir 'share'
    $wim = Join-Path $share 'Operating Systems\W11\install.wim'
    Write-TestFile $wim ('image data ' * 1000)
    Write-TestFile (Join-Path $share 'Control\OperatingSystems.xml') '<operatingSystems><os guid="{OS1}"><Name>W11</Name><ImageFile>.\Operating Systems\W11\install.wim</ImageFile><ImageIndex>1</ImageIndex></os></operatingSystems>'
    [xml]$imageTs = '<sequence name="I"><step type="SMS_TaskSequence_PartitionDiskAction" name="Disk"><action>x</action></step><step type="BDD_InstallOS" name="OS"><defaultVarList><variable name="OSGUID">{OS1}</variable></defaultVarList><action>y</action></step></sequence>'
    $record = { param($hash, $size) [IO.File]::WriteAllText("$wim.hash.json", (@{ sha256 = $hash; size = $size; modified = 1 } | ConvertTo-Json)) }
    $good = (Get-FileHash -LiteralPath $wim).Hash
    $check = { param($vars = @{}, $stepNumber = 0)
        $c = @{ Simulate = $false; Phase = 'WinPE'; LogPath = Join-Path $recoveryDir 'image.log'; SequenceDoc = $imageTs; Completed = [Collections.Generic.HashSet[string]]::new(); StepNumber = 1; TotalSteps = 2; StepError = $null
            Variables = New-RdtTable (@{ DEPLOYROOT = $share } + $vars) }
        Remove-Item -LiteralPath $c.LogPath -ErrorAction SilentlyContinue
        $threw = try { & $recoveryModule { param($c, $s) Confirm-RdtImageFile -Context $c -Step $s } $c $imageTs.SelectNodes('//step')[$stepNumber]; '' } catch { $_.Exception.Message }
        [pscustomobject]@{ Threw = $threw; Log = $(if (Test-Path -LiteralPath $c.LogPath) { Get-Content -LiteralPath $c.LogPath -Raw } else { '' }); Context = $c } }
    function New-RdtTable { param($Initial) & $recoveryModule { param($i) New-RdtVariableTable $i } $Initial }
    $none = & $check
    Assert-True (-not $none.Threw -and $none.Log -match 'no hash is recorded' -and $none.Log -notmatch 'ERROR|WARN') 'an image without a recorded hash gives only a line in the log'
    & $record $good (Get-Item -LiteralPath $wim).Length
    $intact = & $check
    Assert-True (-not $intact.Threw -and $intact.Log -match 'the image is intact') "an intact image passes [$($intact.Threw)]"
    $row = $intact.Context.ProgressSteps[0]
    Assert-Equal 'Check the Windows image|done|Disk' "$($row.Name)|$($row.Status)|$($intact.Context.ProgressSteps[1].Name)" 'the check is a step of its own on the screen, before the disk step'
    $once = & $check @{ RdtVerifiedImage = $intact.Context.Variables['RdtVerifiedImage'] } 1
    Assert-Equal '' "$($once.Threw)$($once.Log)" 'the same version of the file is not read twice'
    Assert-Contains (& $check @{ VerifyImage = 'NO' }).Log 'turned off' 'VerifyImage=NO turns the check off'
    & $record ('0' * 64) (Get-Item -LiteralPath $wim).Length
    $damaged = & $check
    Assert-True ($damaged.Threw -match 'Nothing was erased' -and $damaged.Context.StepError.Code -eq '10951') 'a damaged image stops the deployment before the disk step'
    & $record $good 5
    Assert-True ((& $check).Threw -match 'Nothing was erased') 'an image of another size stops it without reading the file'
    [IO.File]::WriteAllText("$wim.hash.json", 'broken')
    Assert-True ((& $check).Log -match 'no hash is recorded') 'an unreadable record counts as none'
    & $recoveryModule { param($root, $k) $script:RdtSites[$root.ToUpperInvariant()] = [pscustomobject]@{ Name = 'Example-1'; Uri = 'https://127.0.0.1:1'; Fingerprint = '0' * 64; Key = $k } } $share 'k'
    Assert-Contains (& $check).Log 'agent checked the image' 'at a site the agent has checked the file'
    $percent = [Collections.Generic.List[int]]::new()
    $hashed = & $recoveryModule { param($p, $l) Get-RdtFileHash -Path $p -PartSize 1000 -OnProgress { param($n) $l.Add($n) } } $wim $percent
    Assert-Equal "$($good.ToLowerInvariant())|100" "$hashed|$($percent[-1])" 'the hash is right across parts and the progress reaches 100%'
} finally {
    $env:RDT_RETRY = $oldRetry; $env:RDT_PROGRESS = $oldRecoveryProgress
    & $recoveryModule { param($f, $dir) Set-Item -Path function:script:Read-RdtFailureAnswer -Value $f; Remove-Variable -Name recoveryTest -Scope Script -ErrorAction SilentlyContinue; Remove-RdtStateSecrets
        foreach ($key in @($script:RdtSites.Keys)) { if ($key.StartsWith($dir.ToUpperInvariant())) { [void]$script:RdtSites.Remove($key) } } } $recoveryAnswer $recoveryDir
    Remove-Item -LiteralPath $recoveryDir -Recurse -Force -ErrorAction SilentlyContinue
}
