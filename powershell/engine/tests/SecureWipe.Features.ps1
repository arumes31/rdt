# Secure wipe: who may start it, which disks, the way per disk, the proof by samples and the certificate.
# Files stand in for disks. The operations of real disks are blocked for the whole suite.
$swModule = Get-Module Rdt
$swDir = New-TempDir
$real = & $swModule { @{ Phase = ${function:Get-RdtCurrentPhase}; Disks = ${function:Get-RdtWipeDisks}; Operations = ${function:Get-RdtWipeOperations}; Send = ${function:Send-RdtWipeRecord} } }
try {
    & $swModule {
        function script:Get-RdtWipeOperations { throw 'a test must never reach a real disk' }
        function script:Get-RdtWipeDisks { throw 'a test must never list real disks' }
        Initialize-RdtWipeApi
    }
    $wipeXml = '<sequence name="Wipe"><step name="Erase" type="RDTSecureWipe"><action>RDTSecureWipe</action></step></sequence>'
    $deployXml = '<sequence name="W"><step name="Apply" type="BDD_InstallOS"><action>x</action></step></sequence>'
    $mixedXml = '<sequence name="M"><group name="G"><step name="Apply" type="BDD_InstallOS"><action>x</action></step><step name="Erase" type="RDTSecureWipe" disable="true"><action>x</action></step></group></sequence>'
    $kind = { param($x) & $swModule { param($s) Get-RdtSequenceWipeKind ([xml]$s) } $x }
    Assert-Equal 'wipe|none|mixed' "$(& $kind $wipeXml)|$(& $kind $deployXml)|$(& $kind $mixedXml)" 'a wipe is a sequence of its own'

    # Out of reach of a deployment.
    $share = Join-Path $swDir 'share'
    foreach ($entry in @('WIPE', $wipeXml), @('W11', $deployXml), @('MIX', $mixedXml)) { Write-TestFile (Join-Path $share "Control/$($entry[0])/TS.xml") $entry[1] }
    Write-TestFile (Join-Path $share 'Control/CustomSettings.ini') "[Settings]`nPriority=Default`n[Default]`nTaskSequenceID=WIPE`nSkipWizard=YES`nHighPerformancePowerPlan=NO`nDefenderStagingExclusions=NO`nRdtWipeApproval=YES`n"
    $start = { param($id) try { $null = Start-RdtDeployment -Share $share -SkipGather -Phase WinPE -TaskSequenceId $id -LogPath (Join-Path $swDir "run-$id/rdt.log") -TargetRoot (Join-Path $swDir 'target'); '' } catch { $_.Exception.Message } }
    Assert-Contains (& $start 'WIPE') 'only from its own choice at the PC' 'rules cannot start a wipe, whatever they set'
    Assert-Contains (& $start 'MIX') 'mixes a secure wipe with other steps' 'a deployment with a wipe step does not run, not even with that step disabled'
    $choices = [pscustomobject]@{ TaskSequences = @([pscustomobject]@{ Value = 'W11' }, [pscustomobject]@{ Value = 'WIPE' }); DisabledTaskSequences = @([pscustomobject]@{ Value = 'MIX' }) }
    $wipes = @(& $swModule { param($c, $r) Split-RdtWipeChoices -Choices $c -DeployRoot $r } $choices $share)
    Assert-Equal 'WIPE|W11|0' "$($wipes.Value -join ',')|$($choices.TaskSequences.Value -join ',')|$($choices.DisabledTaskSequences.Count)" 'the deployment wizard never lists a wipe'
    Assert-Equal '' (& $swModule { param($c, $r) Select-RdtSecureWipe -Choices $c -DeployRoot $r -Variables @{} -Phase 'FullOS' } ([pscustomobject]@{ TaskSequences = @([pscustomobject]@{ Value = 'WIPE' }); DisabledTaskSequences = @() }) $share) 'outside WinPE there is no such choice'

    # The disks as Windows reports them. One without details counts too.
    $listed = & $swModule { param($list)
        $kept = @{}; foreach ($name in 'Get-RdtDiskFacts', 'Get-RdtDeploymentMediaOwners', 'Test-RdtPartitionTarget') { $kept[$name] = (Get-Item "function:$name").ScriptBlock }
        function script:Get-RdtDiskFacts { [pscustomobject]@{ Index = 0; Model = 'Fast '; Size = 5GB; Bus = 'SCSI'; Identity = 'a' }; [pscustomobject]@{ Index = 1; Model = 'Other'; Size = 6GB; Bus = 'SCSI'; Identity = 'b' } }
        function script:Get-CimInstance { $null = $args; [pscustomobject]@{ DeviceId = '0'; SerialNumber = ' S-0. '; BusType = 17; MediaType = 4 } }
        function script:Get-RdtDeploymentMediaOwners { $null = $args; @() }
        function script:Test-RdtPartitionTarget { $null = $args; '' }
        try { & $list -Variables (New-RdtVariableTable -Initial @{}) } finally {
            Remove-Item function:Get-CimInstance
            foreach ($name in $kept.Keys) { Set-Item -Path "function:script:$name" -Value $kept[$name] }
        }
    } $real.Disks
    Assert-Equal 'S-0 NVMe SSD| SCSI ' (($listed | ForEach-Object { "$($_.Serial) $($_.Bus) $($_.Media)" }) -join '|') 'serial number, connection and kind of each disk'

    # Which disks, and how.
    $disk = { param($i, $bus, $media, $protected) [pscustomobject]@{ Index = $i; Model = "Disk$i"; Serial = "D-$i"; Size = 3MB; Bus = $bus; Media = $media; Identity = "id$i"; Protected = $protected } }
    $plan = @(& $swModule { param($d) Get-RdtWipePlan -Disks $d } @((& $disk 0 'NVMe' 'SSD' ''), (& $disk 1 'SATA' 'HDD' ''), (& $disk 2 'RAID' '' ''), (& $disk 3 'USB' '' 'disk 3 is a USB disk')))
    Assert-Equal 'nvme-crypto,nvme-block,nvme-format,overwrite|ata-erase,overwrite|overwrite|' (($plan | ForEach-Object { $_.Ways -join ',' }) -join '|') 'each kind of disk gets its own way, and overwriting is the last'
    Assert-Contains ((& $swModule { param($p) Format-RdtWipePlan $p } $plan) -join "`n") 'NOT ERASED: disk 3 is a USB disk' 'the technician sees which disk stays'
    $words = { param($v) (& $swModule { param($x) Get-RdtWipeWords -Variables (New-RdtVariableTable -Initial $x) -Disks @([pscustomobject]@{ Serial = 'D-0' }) } $v) -join ',' }
    Assert-Equal 'S-123,PC-1' (& $words @{ SerialNumber = 'S-123'; OSDComputerName = 'PC-1' }) 'serial number or name approve'
    Assert-Equal 'D-0' (& $words @{ SerialNumber = 'To be filled by O.E.M.'; OSDComputerName = '%x%' }) 'a placeholder of the firmware approves nothing, the disk stands in'
    $approve = { param($typed, $name) & $swModule { param($t, $n, $p) New-RdtWipeApproval -Typed $t -Technician $n -Words 'S-123' -Plan $p } $typed $name $plan }
    Assert-Contains (& $approve 'S-124' 'Alex') 'not the serial number' 'another serial number approves nothing'
    Assert-Contains (& $approve 's-123' '') 'your name' 'the certificate needs a name'
    Assert-Equal "id0`nid1`nid2" (& $approve 's-123' 'Alex').Disks 'the approval is for exactly these disks'
    if ($IsWindows) {
        $dialog = & $swModule { param($p) Read-RdtWipeApproval -Plan $p -Words 'S-123' -PassThru } $plan
        try {
            Assert-Equal 'back|back' "$($dialog.Form.AcceptButton.Name)|$($dialog.Form.CancelButton.Name)" 'Enter and Escape cancel'
            $dialog.Form.CreateControl(); $dialog.Typed.Text = 'wrong'; $dialog.Technician.Text = 'Alex'
            $click = { $dialog.Go.GetType().GetMethod('OnClick', [Reflection.BindingFlags]'NonPublic, Instance').Invoke($dialog.Go, @([EventArgs]::Empty)) }
            & $click
            Assert-True ($dialog.Problem.Text -and -not $dialog.State.Approval) 'a wrong answer stays on the page'
            $dialog.Typed.Text = 'S-123'; & $click
            Assert-Equal 'Alex' $dialog.State.Approval.Technician 'the right answer approves'
        } finally { $dialog.Form.Dispose() }
    }

    # Commands for the disk, as Windows and the ATA standard define them.
    Assert-Equal '01000000100000003C00000002000000' ([Convert]::ToHexString([RdtWipeApi]::SanitizeRequest(2, 60))) 'the sanitize request has the layout of STORAGE_REINITIALIZE_MEDIA'
    $request = [RdtWipeApi]::AtaRequest(0xF4, 4, 30, [byte[]]::new(512))
    Assert-Equal '560|48|5|512|48|1|160|244' "$($request.Length)|$([BitConverter]::ToUInt16($request, 0))|$([BitConverter]::ToUInt16($request, 2))|$([BitConverter]::ToInt32($request, 8))|$([BitConverter]::ToInt64($request, 24))|$($request[41])|$($request[45])|$($request[46])" 'the ATA request has the layout of ATA_PASS_THROUGH_EX'
    $identity = [byte[]]::new(512)
    $state = { param($bits) $identity[256] = $bits; [RdtWipeApi]::AtaState($identity) }
    Assert-Equal 'the disk has no secure erase||the firmware of the PC froze the disk''s security|the disk is locked with a password somebody set before' "$(& $state 0)|$(& $state 33)|$(& $state 9)|$(& $state 3)" 'the security state of the disk decides'
    $identity[178] = 30
    Assert-Equal '7800|43200' "$([RdtWipeApi]::AtaSeconds($identity, $false))|$([RdtWipeApi]::AtaSeconds($identity, $true))" 'the wait follows the estimate of the disk'
    $places = [RdtWipeApi]::Places(3MB, 64)
    Assert-True ($places.Count -eq 64 -and $places[0] -eq 0 -and $places[-1] -eq 3MB - 4096 -and -not ($places | Where-Object { $_ % 4096 })) 'samples cover start, end and places between, on whole sectors'

    # Erasing, on files.
    $file = Join-Path $swDir 'disk.bin'
    $fill = { $bytes = [byte[]]::new(3MB); [Random]::new(1).NextBytes($bytes); [IO.File]::WriteAllBytes($file, $bytes) }
    $script:swErased = [Collections.Generic.List[string]]::new()
    $operations = { param([scriptblock]$Erase) $path = $file; @{ Empty = { param($Disk, $Context) $null = $Disk, $Context }; Open = { param($Disk) $null = $Disk; [IO.File]::Open($path, 'Open', 'ReadWrite') }.GetNewClosure(); Erase = $Erase } }
    $wipe = { param($entry, $erase) & $fill; $script:swErased.Clear()
        & $swModule { param($p, $o, $l) Invoke-RdtDiskWipe -Plan $p -Operations $o -LogPath $l -Samples 64 } $entry (& $operations $erase) (Join-Path $swDir 'wipe.log') }
    $blank = { [IO.File]::WriteAllBytes($file, [byte[]]::new(3MB)) }
    $good = & $wipe $plan[0] { param($Disk, $Way) $null = $Disk; $script:swErased.Add($Way); & $blank; $Way; '' }
    Assert-Equal 'erased|NVMe sanitize, crypto erase|Purge|64|D-0|nvme-crypto' "$($good.Result)|$($good.Method)|$($good.Level)|$($good.Samples)|$($good.Serial)|$($script:swErased -join ',')" 'the best way is enough when the samples are gone'
    $liar = & $wipe $plan[0] { param($Disk, $Way) $null = $Disk; $script:swErased.Add($Way); $Way; $(if ($Way -eq 'nvme-block') { 'not supported' } else { '' }) }
    Assert-Equal 'erased|Overwritten with zeros|Clear|3' "$($liar.Result)|$($liar.Method)|$($liar.Level)|$($script:swErased.Count)" 'a disk that claims success but keeps the data is overwritten'
    Assert-True ($liar.Note -match 'still show old data' -and $liar.Note -match 'not supported' -and $liar.Note -match 'spare areas') 'the certificate says what did not work, and what overwriting leaves'
    Assert-True (-not @([IO.File]::ReadAllBytes($file) | Where-Object { $_ }).Count) 'overwriting leaves only zeros, to the last byte'
    # Win32_DiskDrive rounds down: what counts is what the disk itself says.
    $short = $plan[2].PSObject.Copy(); $short.Disk = $plan[2].Disk.PSObject.Copy(); $short.Disk.Size = 2MB; & $fill
    $ops = & $operations {}; $ops.Size = { param($Disk) $null = $Disk; [long]3MB }
    $whole = & $swModule { param($p, $o, $l) Invoke-RdtDiskWipe -Plan $p -Operations $o -LogPath $l -Samples 64 } $short $ops (Join-Path $swDir 'wipe.log')
    Assert-Equal "erased|$(3MB)|0" "$($whole.Result)|$($whole.Size)|$(@([IO.File]::ReadAllBytes($file) | Where-Object { $_ }).Count)" 'the end of the disk is erased as well, and the certificate has its real size'
    [xml]$wipeStep = '<step type="RDTSecureWipe" name="w" retryCount="3"><action>RDTSecureWipe</action></step>'
    $limits = & $swModule { param($s) "$((Get-RdtStepSafety $s).CanSkip)|$((Get-RdtStepLimits $s @{ AutomaticStepRetries = '2' } '').Retries)" } $wipeStep.DocumentElement
    Assert-Equal 'False|0' $limits 'a failed wipe is neither skipped nor repeated by itself'
    $strong = & $wipe $plan[1] { param($Disk, $Way) $null = $Disk, $Way; & $blank; 'ata-enhanced'; '' }
    Assert-Equal 'ATA enhanced secure erase|Purge' "$($strong.Method)|$($strong.Level)" 'the certificate names what the disk really did'
    $skipped = & $wipe $plan[3] { throw 'never' }
    Assert-Equal 'not erased|disk 3 is a USB disk|' "$($skipped.Result)|$($skipped.Note)|$($skipped.Method)" 'a protected disk is listed and not touched'
    $broken = & $swModule { param($p, $l) Invoke-RdtDiskWipe -Plan $p -Operations @{ Empty = { throw 'no answer' }; Open = {}; Erase = {} } -LogPath $l } $plan[2] (Join-Path $swDir 'wipe.log')
    Assert-Equal 'failed|no answer' "$($broken.Result)|$($broken.Note)" 'a disk with an error is failed, never erased'

    # The real operation that removes the partitions, with the program it starts replaced and that checked first.
    $realPlan = & $swModule { ${function:Invoke-RdtCommandPlan} }
    try {
        & $swModule { function script:Invoke-RdtCommandPlan { param($Commands, $Context, $StepName, $OnOutput) $null = $OnOutput; "$($Commands[0].Program)|$StepName|$($Context.LogPath)|$((Get-Content -LiteralPath $Commands[0].Arguments[1]) -join ',')" | Set-Variable -Scope Script -Name swCommand; 0 } }
        if ((& $swModule { ${function:Invoke-RdtCommandPlan} }).ToString() -notmatch 'swCommand') { throw 'the command runner is not replaced' }
        & $swModule { param($f) $ops = & $f @{ LogPath = 'log' }; & $ops.Empty ([pscustomobject]@{ Index = 9999 }) $ops.Context } $real.Operations
        Assert-Equal 'diskpart.exe|Secure wipe|log|SELECT DISK 9999,ATTRIBUTES DISK CLEAR READONLY,ONLINE DISK NOERR,CLEAN,EXIT' (& $swModule { $script:swCommand }) 'the partitions of the chosen disk go first'
    } finally { & $swModule { param($f) Set-Item -Path function:script:Invoke-RdtCommandPlan -Value $f } $realPlan }

    # The step.
    & $swModule { param($d)
        $script:swDisks = $d; $script:swSent = [Collections.Generic.List[string]]::new(); $script:swRefuse = 0
        function script:Get-RdtCurrentPhase { 'WinPE' }
        function script:Get-RdtWipeDisks { param($Variables) $null = $Variables; $script:swDisks }
        function script:Send-RdtWipeRecord { param($Variables, $Record, $LogPath, $Attempts) $null = $Variables, $LogPath, $Attempts
            if ($script:swRefuse -and $script:swSent.Count + 1 -ge $script:swRefuse) { throw 'The server does not answer.' }
            $script:swSent.Add((ConvertTo-Json -InputObject $Record -Depth 5 -Compress)) }
    } @((& $disk 0 'NVMe' 'SSD' ''), (& $disk 3 'USB' '' 'disk 3 is a USB disk'))
    $log = Join-Path $swDir 'step/rdt.log'
    [void](New-Item -ItemType Directory -Path (Split-Path -Parent $log) -Force)
    $step = { param($approval, $refuse = 0, $xml = $wipeXml)
        & $fill; $script:swErased.Clear()
        & $swModule { param($a, $r) $script:swSent.Clear(); $script:swRefuse = $r; $script:RdtWipeApproval = $a } $approval $refuse
        $context = @{ Simulate = $false; LogPath = $log; Phase = 'WinPE'; StepNumber = 1; TotalSteps = 1; SequenceDoc = [xml]$xml; Completed = [Collections.Generic.HashSet[string]]::new()
            Variables = (& $swModule { New-RdtVariableTable -Initial @{ SerialNumber = 'S-123'; Make = 'Example'; Model = 'One' } }) }
        try { & $swModule { param($c, $o) Invoke-RdtSecureWipe -Context $c -Operations $o } $context (& $operations { param($Disk, $Way) $null = $Disk; $script:swErased.Add($Way); & $blank; $Way; '' }) } catch { $_.Exception.Message } }
    $yes = { param($disks = 'id0') @{ Id = 'a' * 32; Typed = 'S-123'; Technician = 'Alex'; Disks = $disks } }
    Assert-Equal 0 (& $step (& $yes)) 'an approved wipe runs'
    $sent = @(& $swModule { $script:swSent } | ForEach-Object { $_ | ConvertFrom-Json })
    Assert-Equal 'started|erased|2|S-123|Alex|erased,not erased' "$($sent[0].result)|$($sent[1].result)|$($sent.Count)|$($sent[1].computer.SerialNumber)|$($sent[1].technician)|$($sent[1].disks.result -join ',')" 'the server hears of the start and gets the certificate'
    Assert-Contains (& $step $null) 'needs the approval' 'without an approval the step erases nothing'
    Assert-True (-not (& $swModule { $script:RdtWipeApproval })) 'an approval is good for one run'
    Assert-Contains (& $step (& $yes 'id9')) 'changed since the approval' 'other disks than the approved ones are not erased'
    Assert-Contains (& $step (& $yes) 1) 'Nothing was erased' 'without a server for the certificate nothing is erased'
    Assert-Contains (& $step (& $yes) 0 $mixedXml) 'mixes a secure wipe' 'the step itself refuses a mixed sequence too'
    Assert-Equal 0 $script:swErased.Count 'none of the refusals touched a disk'
    Assert-Equal 1 (& $step (& $yes) 2) 'a certificate that cannot be delivered is a failure'
    Assert-Equal 'erased' (Get-Content -LiteralPath (Join-Path $swDir "step/RDT-wipe-$('a' * 32).json") -Raw | ConvertFrom-Json).result 'the certificate is kept beside the log then'
    & $swModule { function script:Get-RdtCurrentPhase { 'FullOS' } }
    Assert-Contains (& $step (& $yes)) 'runs only in WinPE' 'the running Windows is never erased'
    Assert-Equal 0 $script:swErased.Count 'outside WinPE no disk is touched'
} finally {
    & $swModule { param($r)
        Set-Item -Path function:script:Get-RdtCurrentPhase -Value $r.Phase; Set-Item -Path function:script:Get-RdtWipeDisks -Value $r.Disks
        Set-Item -Path function:script:Get-RdtWipeOperations -Value $r.Operations; Set-Item -Path function:script:Send-RdtWipeRecord -Value $r.Send; $script:RdtWipeApproval = $null
    } $real
    Remove-Item -LiteralPath $swDir -Recurse -Force -ErrorAction SilentlyContinue
}
