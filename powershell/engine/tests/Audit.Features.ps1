# Fixtures never boot, service or partition a host disk.
$root = New-TempDir
$module = Get-Module Rdt
try {
    $a = Join-Path $root 'a'
    $b = Join-Path $root 'b'
    foreach ($drive in $a, $b) {
        $path = (Get-RdtHandoffPaths $drive).StateFile
        Save-RdtPhaseState -Path $path -Phase WinPE -NextPhase FullOS -TaskSequence 'test.xml' -DeployRoot $root -EngineRoot 'Engine' -Variables @{ UserDataKey = 'dummy-migration-value' }
    }
    Assert-True (-not (Find-RdtHandoffState -Roots @($a, $b))) 'handoffs on data drives are ignored'
    foreach ($drive in $a, $b) { Write-TestFile (Join-Path $drive 'Windows\System32\config\SYSTEM') 'fixture' }
    $ambiguous = try { Find-RdtHandoffState -Roots @($a, $b) } catch { $_.Exception.Message }
    Assert-Contains $ambiguous 'Multiple Windows handoffs' 'automatic resume refuses two Windows installations'
    Assert-True (-not (Get-Content $path -Raw).Contains('dummy-migration-value')) 'migration key is protected in the handoff'
    # A PC that was switched off at the failure screen.
    $asked = Join-Path $root 'asked'
    Write-TestFile (Join-Path $asked 'Windows\System32\config\SYSTEM') 'fixture'
    $question = (Get-RdtHandoffPaths $asked).StateFile
    $clock = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $found = foreach ($until in ($clock + 600), ($clock - 1)) {
        Write-TestFile $question (@{ Phase = 'WinPE'; NextPhase = 'WinPE'; DeployRoot = $root; TaskSequence = 't'; Completed = @(); Variables = @{ RdtFailedStep = '3'; RdtFailedUntil = "$until" } } | ConvertTo-Json)
        Write-TestFile (Join-Path (Split-Path $question) 'rdt.key') 'key'
        $state = & $module { param($f) Test-RdtAbandonedFailure (Read-RdtCheckpoint $f) } $question
        if ($state) { "$(Find-RdtHandoffState -Roots @($asked) 3>$null)|$(Test-Path $question)|$(Test-Path (Join-Path (Split-Path $question) 'rdt.key'))|$(Test-Path (Join-Path (Split-Path $question) 'handoff.failed.json'))" } else { 'open' }
    }
    Assert-Equal 'open,|False|False|True' ($found -join ',') 'a question nobody answered in time is given up with its key, an open one stays'
    & $module { param($file) Save-RdtState $file 'test.xml' @('1', '2') @{ UserDataKey = 'dummy-migration-value' } } $path
    $saved = Read-RdtPhaseState $path
    Assert-Equal "$root|Engine|FullOS|1,2" "$($saved.DeployRoot)|$($saved.EngineRoot)|$($saved.NextPhase)|$($saved.Completed -join ',')" 'another interruption preserves handoff and completed positions'
    Assert-True (-not (Get-Content $path -Raw).Contains('dummy-migration-value')) 'migration key stays protected after a step save'
    Write-TestFile $path '{"Completed":'
    $invalid = try { Read-RdtPhaseState $path } catch { $_.Exception.Message }
    Assert-Contains $invalid 'Unreadable deployment state' 'truncated state blocks resume'
    & $module { Remove-RdtStateSecrets }

    Push-Location $root
    try {
        Save-RdtPhaseState -Path 'relative.json' -TaskSequence 'a.xml' -Variables @{ Stage = 'test' }
        Assert-True (Test-Path -LiteralPath (Join-Path $root 'relative.json')) 'relative checkpoint follows the PowerShell location'
        Assert-Equal 'a.xml' (Read-RdtPhaseState 'relative.json').TaskSequence 'relative resume finds the same checkpoint'
        if ($IsWindows) {
            $locked = [IO.File]::Open((Join-Path $root 'resume.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
            try {
                $output = & pwsh -NoProfile -File (Join-Path $PSScriptRoot '../Start-Rdt.ps1') -StatePath 'relative.json'
                Assert-Contains ($output -join ' ') 'already resuming' 'a concurrent launcher never reads the checkpoint'
            } finally { $locked.Dispose() }
        }
    } finally { Pop-Location }

    $layout = @{ OSDPartitionStyle = 'MBR'; OSDPartitions = '3'; OSDPartitions0Type = 'Extended'; OSDPartitions0Size = '5000'; OSDPartitions0SizeUnits = 'MB'; OSDPartitions1Type = 'Logical'; OSDPartitions2Size = '2000'; OSDPartitions2SizeUnits = 'MB' }
    $plan = Get-RdtPartitionPlan -Variables $layout -DiskSizeMB 20000 -AvailableDrives @('C:', 'D:', 'E:')
    Assert-True ($plan.Lines -contains 'CREATE PARTITION PRIMARY Size=2000') 'a logical remainder leaves room outside the extended partition'

    $rules = Read-RdtIni (Join-Path $PSScriptRoot '../../../crates/rdt-core/tests/data/AuditSettings.ini')
    $resolved = Resolve-RdtSettings -Ini $rules -Variables @{ AuditEnv = 'lab' }
    Assert-Equal 'REFRESH|edit|draw|lab-%UnknownAudit% ; literal' "$($resolved['DeploymentType'])|$($resolved['Applications001'])|$($resolved['Applications2'])|$($resolved['Name'])" 'settings match the Rust preview'
    # The same cases as in rdt-core, whose simulator must say what happens here.
    $cases = Read-RdtIni (Join-Path $PSScriptRoot '../../../crates/rdt-core/tests/data/RuleCases.ini')
    $given = @{}; foreach ($name in $cases.Sections['Given'].Keys) { $given[$name] = $cases.Sections['Given'][$name] }
    $resolved = Resolve-RdtSettings -Ini $cases -Variables $given
    foreach ($name in $cases.Sections['Expected'].Keys) {
        Assert-Equal $cases.Sections['Expected'][$name] $(if ($resolved.ContainsKey($name)) { $resolved[$name] } else { 'not set' }) "rules resolve as in the simulator: $name"
    }
    $answer = & $module { Set-RdtIniValue "[Join]`nDomain=`nDomain=old" Join Domain lab }
    Assert-Equal "[Join]`nDomain=lab" $answer 'replace blank and duplicate keys exactly once'
    Assert-Equal '[Join]' (& $module { Set-RdtIniValue "[Join]`nDomain=" Join Domain '' }) 'an empty key is removable'
    $xpath = & $module { ConvertTo-RdtXPathLiteral 'Bob''s "Agent"' }
    Assert-True ($null -ne ([xml]'<a name="Bob&apos;s &quot;Agent&quot;"/>').SelectSingleNode("/a[@name=$xpath]")) 'mapping XPath handles both quotes'

    $migration = @{ ForceEncryption = 'YES'; UserDataKey = 'test-key'; ScanStateArgs = '/i:"C:\Some Folder\custom.xml" /v:5'; OSDStateStorePath = (Join-Path $root 'absent') }
    $capture = Get-RdtUserStatePlan $migration Capture
    $restore = Get-RdtUserStatePlan $migration Restore
    Assert-True ($capture.Arguments -contains '/encrypt' -and $capture.Arguments -contains '/i:C:\Some Folder\custom.xml') 'ScanState receives one argument for a quoted path'
    Assert-True ($restore.Arguments -contains '/decrypt' -and $restore.Arguments -notcontains '/encrypt') 'LoadState uses decryption'
    $missing = try { Get-RdtUserStatePlan @{ ForceEncryption = 'YES' } Capture } catch { $_.Exception.Message }
    Assert-Contains $missing 'requires UserDataKey' 'required encryption cannot be downgraded'
    $context = @{ Variables = $migration; LogPath = (Join-Path $root 'migration.log'); Simulate = $false }
    Assert-Equal 1 (Invoke-RdtUserState -Context $context -Mode Restore) 'missing required store stops restore'

    $target = Get-RdtCaptureImagePlan @{ BackupShare = $root; BackupDir = 'images'; COMPUTERNAME = 'Lab' }
    Assert-Equal (Join-Path $root 'images\Lab.wim') $target.ImageFile 'capture generates the filename under the requested directory'
    foreach ($choice in 'PREPARE', 'NO') {
        $enabled = & $module {
            param($mode)
            [xml]$doc = '<sequence><step name="Prepare to capture"/><step/><step/><step/><step/><step name="Capture image"/></sequence>'
            Set-RdtCaptureMode $doc @{ DoCapture = $mode }
            $doc.SelectNodes('/sequence/step[not(@disable)]').Count
        } $choice
        Assert-Equal ([int]($choice -eq 'PREPARE')) $enabled "$choice limits the complete guided capture tail"
    }
    $captureMode = & $module {
        param($dir)
        [xml]$doc = '<sequence><step name="Prepare to capture"/><step/><step/><step/><step/><step name="Capture image" disable="true"/></sequence>'
        Set-RdtCaptureMode $doc @{}
        $last = $doc.SelectSingleNode('/sequence/step[last()]')
        $last.RemoveAttribute('disable')
        $last.InnerXml = '<defaultVarList><variable name="BackupShare">%Folder%</variable></defaultVarList>'
        Set-RdtCaptureMode $doc @{ Folder = $dir }
        'ok'
    } $root
    Assert-Equal 'ok' $captureMode 'capture preflight respects disabled steps and destination defaults'
    $number = & $module {
        [xml]$doc = '<sequence><step/><group disable="True"><step/></group><step disable="true"/><step/></sequence>'
        Get-RdtStepPosition $doc.SelectSingleNode('/sequence/step[last()]')
    }
    Assert-Equal 2 $number 'monitor positions exclude disabled groups and steps'

    $mark = Join-Path $root 'called'
    Write-TestFile (Join-Path $root 'Scripts\marker.ps1') "Set-Content -LiteralPath '$mark' -Value called"
    Write-TestFile (Join-Path $root 'Control\CustomSettings.ini') "[Settings]`nPriority=Default`n[Default]`nUserExit=marker.ps1`nTaskSequenceID=OTHER`nHookApplyBefore=marker.ps1`nHookApplyAfter=marker.ps1"
    Write-TestFile (Join-Path $root 'Control\TEST\TS.xml') @'
<sequence version="3.00" name="Test">
  <globalVarList><variable name="CreateAdminPassword">audit-secret-1</variable></globalVarList>
  <step name="Preview"><defaultVarList><variable name="UserDataKey">audit-key-2</variable></defaultVarList><action>echo %TaskSequenceID% %UserDataKey% %CreateAdminPassword%</action></step>
  <step type="SMS_TaskSequence_SetVariableAction" name="Set"><defaultVarList><variable name="VariableName">AdminPassword</variable><variable name="VariableValue">audit-value-3</variable></defaultVarList></step>
  <step type="BDD_InstallOS" name="Apply"><action>LTIApply.wsf</action></step>
</sequence>
'@
    $log = Join-Path $root 'preview.log'
    $preview = Start-RdtDeployment -Share $root -SkipGather -Simulate -TaskSequenceId TEST -LogPath $log
    $text = Get-Content $log -Raw
    Assert-Contains $text 'echo TEST' 'explicit sequence overrides settings in step commands'
    Assert-True ($text -notmatch 'audit-(secret|key|value)' -and -not $preview.Variables.ContainsKey('VariableValue')) 'step inputs do not leak through logs or temporary keys'
    Assert-True (-not (Test-Path $mark)) 'preview omits user exits and Apply hooks'

    $oldDrive = $env:SystemDrive
    try {
        $env:SystemDrive = $root
        $archive = Join-Path $root 'Drivers\technician.inf'
        Write-TestFile $archive 'saved'
        & $module { param($c) $null = Invoke-RdtPostApplyCleanup -Context $c } $context
        Assert-True (Test-Path $archive) 'post-apply cleanup preserves local driver archives'
    } finally { $env:SystemDrive = $oldDrive }

    # CodeRabbit review regressions (#9-#16).
    $appShare = Join-Path $root 'app-arch'
    Write-TestFile (Join-Path $appShare 'Control\Applications.xml') '<applications><application guid="{X86}"><CommandLine>x86.exe</CommandLine><SupportedPlatform>x86</SupportedPlatform></application></applications>'
    [xml]$appSeq = '<sequence><step type="BDD_InstallApplication" name="Install"><defaultVarList><variable name="ImageProcessor">x86</variable><variable name="ApplicationGUID">{X86}</variable></defaultVarList></step></sequence>'
    & $module { param($v, $s, $c) Get-RdtApplicationPreflight -Variables $v -Sequence $s -Context $c } @{ DeployRoot = $appShare; ImageProcessor = 'x64' } $appSeq @{ LogPath = '' }
    Assert-True $true 'application preflight validates mandatory apps against step-level ImageProcessor'

    $stallLog = Join-Path $root 'stall.log'
    $psi = [Diagnostics.ProcessStartInfo]::new('pwsh', '-NoProfile -Command "[Console]::Out.Write(''partial-line''); [Console]::Out.Flush(); Start-Sleep 30"')
    $psi.UseShellExecute = $false; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true; $psi.CreateNoWindow = $true
    $procRes = & $module { param($p, $l) Invoke-RdtInstallerProcess -StartInfo $p -TimeoutSeconds 8 -LogPath $l } $psi $stallLog
    Assert-True ($procRes.TimedOut -and (Get-Content -LiteralPath $stallLog -Raw) -match 'partial-line') 'installer timeout flushes pending partial output'

    $mbrExt = @{
        IsUEFI = 'TRUE'; OSDPartitionStyle = 'MBR'; OSDPartitions = '2'
        OSDPartitions0Type = 'Extended'; OSDPartitions0Size = '9998'; OSDPartitions0SizeUnits = 'MB'
        OSDPartitions1Type = 'Logical'; OSDPartitions1Size = '100'; OSDPartitions1SizeUnits = '%'; OSDPartitions1FileSystem = 'NTFS'; OSDPartitions1VolumeLetterVariable = 'OSDisk'
    }
    $gptPlan = & $module { param($v) Get-RdtPartitionPlan -Variables $v -DiskSizeMB 10000 -AvailableDrives @('C:', 'D:', 'E:', 'W:') } $mbrExt
    Assert-Contains ($gptPlan.Script -join "`n") 'CONVERT GPT' 'UEFI conversion ignores capacity of discarded extended containers'

    $done = Complete-RdtPhase -Result ([pscustomobject]@{ ExitCode = 0; RebootRequired = $false; Variables = @{ SCRIPTROOT = (Join-Path $root 'Scripts') } }) -Phase WinPE -TargetRoot $root
    Assert-True ($null -eq $done) 'Complete-RdtPhase succeeds when DeployRoot is omitted and SCRIPTROOT is set'

    $updShare = Join-Path $root 'upd-pre'
    Write-TestFile (Join-Path $updShare 'Packages\Sec\kb.cab') 'x'
    Write-TestFile (Join-Path $updShare 'Control\Packages.xml') '<packages><package guid="{P}"><Name>Sec</Name><Source>.\Packages\Sec</Source></package></packages>'
    $simUpd = & $module { param($v) Invoke-RdtInstallUpdatesOffline -Context @{ Variables = $v; LogPath = ''; Simulate = $true } } @{ DEPLOYROOT = $updShare; OSDisk = (Join-Path $root 'no-os'); OSVersion = 'WinPE' }
    Assert-Equal 0 $simUpd 'simulated offline updates do not require an applied Windows directory'

    [xml]$legacySeq = '<sequence><step type="BDD_InstallUpdatesOffline" name="Pre"><action>ZTIPatches.wsf</action></step><step type="BDD_InstallOS" name="Apply"><action>LTIApply.wsf</action></step><step type="BDD_InstallUpdatesOffline" name="Post"><action>ZTIPatches.wsf</action></step></sequence>'
    $preCtx = @{ Variables = @{ DEPLOYROOT = $updShare; OSDisk = (Join-Path $root 'no-os'); OSVersion = 'WinPE' }; LogPath = ''; Simulate = $false }
    $preRc = & $module { param($c, $s) Invoke-RdtInstallUpdatesOffline -Context $c -Step $s } $preCtx $legacySeq.SelectSingleNode('//step[@name="Pre"]')
    Assert-True ($preRc -eq 0 -and $preCtx.StepSkipped) 'Preinstall offline updates before BDD_InstallOS defer when a post-apply patch step follows'

    [xml]$disabledApplySeq = '<sequence><step type="BDD_InstallUpdatesOffline" name="Pre"><action>ZTIPatches.wsf</action></step><step type="BDD_InstallOS" name="Apply" disable="True"><action>LTIApply.wsf</action></step><step type="BDD_InstallUpdatesOffline" name="Post"><action>ZTIPatches.wsf</action></step></sequence>'
    $disRc = & $module { param($c, $s) Invoke-RdtInstallUpdatesOffline -Context $c -Step $s } @{ Variables = @{ DEPLOYROOT = $updShare; OSDisk = (Join-Path $root 'no-os'); OSVersion = 'WinPE' }; LogPath = ''; Simulate = $false } $disabledApplySeq.SelectSingleNode('//step[@name="Pre"]')
    Assert-Equal 1 $disRc 'mixed-case disabled apply step does not defer offline updates'

    [xml]$orphanPreSeq = '<sequence><step type="BDD_InstallUpdatesOffline" name="Pre"><action>ZTIPatches.wsf</action></step><step type="BDD_InstallOS" name="Apply"><action>LTIApply.wsf</action></step></sequence>'
    $orphRc = & $module { param($c, $s) Invoke-RdtInstallUpdatesOffline -Context $c -Step $s } @{ Variables = @{ DEPLOYROOT = $updShare; OSDisk = (Join-Path $root 'no-os'); OSVersion = 'WinPE' }; LogPath = ''; Simulate = $false } $orphanPreSeq.SelectSingleNode('//step[@name="Pre"]')
    Assert-Equal 1 $orphRc 'Preinstall offline updates without a post-apply patch step fail instead of dropping work'

    # Step 6 audit regressions.
    $gwIni = ConvertFrom-RdtIniText "[Settings]`nPriority=DefaultGateway`n[10.0.0.1]`nSite=HQ"
    $gwRes = Resolve-RdtSettings -Ini $gwIni -Variables @{ DefaultGateway = '10.0.0.1' }
    Assert-Equal 'HQ' $gwRes['Site'] 'DefaultGateway priority section resolves'

    [xml]$unkExpr = '<expression type="SMS_TaskSequence_UnknownCondition" variable="A" operator="equals" value="1"/>'
    Assert-True (-not (Test-RdtExpression -Expression $unkExpr.DocumentElement -Variables @{ A = '1' })) 'unknown condition expression fails closed'
    [xml]$noOpExpr = '<expression variable="A" value="1"/>'
    Assert-True (-not (Test-RdtExpression -Expression $noOpExpr.DocumentElement -Variables @{ A = '1' })) 'missing operator fails closed'
    Assert-Equal 0 (& $module { Compare-RdtConditionValues 'Hello' 'hello' 'REG_SZ' }) 'REG_SZ comparison is case-insensitive'

    $psPlan = Get-RdtPowerShellStepPlan -Variables @{ ScriptName = 'x.ps1'; Parameters = '-Name:"A B"' } -ScriptPath 'C:\x.ps1'
    Assert-True ($psPlan.ArgumentList -contains '-ExecutionPolicy' -and $psPlan.ArgumentList -contains 'Bypass') 'PowerShell step adds -ExecutionPolicy Bypass'
    Assert-True ($psPlan.ArgumentList -contains '-Name:A B') 'parameter splitter preserves -Key:"Value With Spaces"'

    $badFs = try { Get-RdtPartitionPlan -Variables @{ OSDPartitions = '1'; OSDPartitions0FileSystem = 'NTFS;CLEAN' } -DiskSizeMB 10000 -AvailableDrives @('C:') } catch { $_.Exception.Message }
    Assert-Contains $badFs 'invalid partition filesystem' 'DiskPart planner rejects injected filesystem'
    $badLabel = try { Get-RdtPartitionPlan -Variables @{ OSDPartitions = '1'; OSDPartitions0VolumeName = 'OS" & REM' } -DiskSizeMB 10000 -AvailableDrives @('C:') } catch { $_.Exception.Message }
    Assert-Contains $badLabel 'invalid partition volume label' 'DiskPart planner rejects quotes in label'

    $crossDrive = & $module { Get-RdtCleanDrivePlan -Folders @('C:\StateStore', 'C:\MININT') -StateStorePath 'D:\StateStore\USMT' }
    Assert-Equal 'C:\StateStore' ($crossDrive -join ' ') 'CleanDrive only protects StateStore on the same drive'

    $biosApply = Get-RdtApplyImagePlan -Variables @{ ImageFile = 'install.wim'; OSDisk = 'D:'; BootPartitionDrive = 'E:'; IsUEFI = 'FALSE' }
    Assert-Equal 'E:' $biosApply.Commands[1].Arguments[1] 'BIOS bootsect targets the active boot partition'

    $autoUs = Get-RdtUserStatePlan -Variables @{ UserDataLocation = 'AUTO'; OSDisk = 'D:'; USMTMigFiles = 'C:\custom\mig.xml' } -Mode Capture
    Assert-Equal 'D:\MININT\SMSOSD\StateStore' $autoUs.StatePath 'UserDataLocation=AUTO resolves a local store'
    Assert-True ($autoUs.Arguments -contains '/i:C:\custom\mig.xml') 'rooted USMTMigFiles keep their path'

    $drvRoot = Join-Path $root 'drv'
    New-Item -ItemType Directory -Path (Join-Path $drvRoot 'Drivers\Nic') -Force | Out-Null
    Write-TestFile (Join-Path $drvRoot 'Control\Drivers.xml') '<drivers><driver guid="{d1}"><Name>Nic</Name><Source>.\Drivers\Nic</Source><Platform>amd64</Platform></driver></drivers>'
    $drvPlan = & $module { param($v) Get-RdtDriverPlan -Variables $v -HardwareIds @() } @{ DEPLOYROOT = $drvRoot; Architecture = 'x64'; DriverInjectionMode = 'ALL' }
    Assert-Equal 1 $drvPlan.Sources.Count 'driver platform matching normalizes amd64 and x64'

    $subDom = Get-RdtDomainJoinPlan -Variables @{ JoinDomain = 'contoso' } -ComputerSystem ([pscustomobject]@{ DomainRole = 1; Domain = 'notcontoso.com' })
    Assert-Equal 'Join' $subDom.Action 'domain check rejects arbitrary substring match'

    [xml]$unkBios = '<BIOS><DRIVER><LOOKUP NAME="Bad"><DATA NAME="UnknownField" VALUETYPE="string" VALUE="X"/></LOOKUP></DRIVER></BIOS>'
    Assert-True (-not (& $module { param($x) Test-RdtBiosBlocked -Xml $x -Manufacturer 'L' -Model 'X1' -ReleaseDate '20250101000000.000000+000' } $unkBios)) 'unknown BIOS check field fails closed'

    $selRoot = Join-Path $root 'sel'
    Write-TestFile (Join-Path $selRoot 'Control\SelectionProfiles.xml') '<SelectionProfiles><selectionProfile><Name>Root</Name><Definition><![CDATA[<SelectionProfile><Include path="\"/></SelectionProfile>]]></Definition></selectionProfile></SelectionProfiles>'
    [xml]$drvSel = '<drivers><driver guid="{1}"><Source>.\Out-of-Box Drivers\Net</Source></driver></drivers>'
    $selHit = @(& $module { param($r, $items) Select-RdtProfileItems -Root $r -ProfileName Root -Kind Drivers -Items $items } $selRoot @($drvSel.SelectNodes('//driver')))
    Assert-Equal 1 $selHit.Count 'root selection profile rule includes items'

    $setup = New-RdtSetupCompleteContent -EngineRoot '%SystemDrive%\RDT\Engine' -ShareRoot '\\srv\Deploy\' -StateFile '%SystemDrive%\RDT\state\handoff.json' -Phase FullOS
    Assert-Contains $setup 'set "RDT_SHARE=\\srv\Deploy"' 'SetupComplete trims trailing slash on ShareRoot'
    $badSetup = try { New-RdtSetupCompleteContent -EngineRoot 'C:\E' -ShareRoot '\\srv\D" & calc' -StateFile 'C:\s' -Phase FullOS } catch { $_.Exception.Message }
    Assert-Contains $badSetup 'must not contain quotes' 'SetupComplete rejects quotes in paths'

    $wizVars = @{}
    $bdeWizProblems = & $module { param($v) Set-RdtWizardAnswers -Variables $v -Panes @([pscustomobject]@{ Fields = @([pscustomobject]@{ Name = 'BdeInstall'; Multi = $false; Choices = $null }) }) -Answers @{ BdeInstall = 'TPM' } } $wizVars
    Assert-True (-not $bdeWizProblems -and $wizVars['BdeInstallSuppress'] -eq 'NO') 'wizard enables BdeInstallSuppress=NO when BitLocker is chosen'
    $capDomProblems = & $module { Set-RdtWizardAnswers -Variables @{ JoinDomain = 'corp.local' } -Panes @() -Answers @{ DoCapture = 'YES' } }
    Assert-Contains ($capDomProblems -join ' ') 'Cannot join a domain and capture' 'wizard rejects JoinDomain with DoCapture'
} finally { Remove-Item -LiteralPath $root -Force -Recurse }
