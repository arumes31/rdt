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
} finally { Remove-Item -LiteralPath $root -Force -Recurse }
