# BIOS and firmware steps: plans, power checks and settings from recorded WMI-like objects. No vendor tool, no WMI, no BitLocker.
$fw = Get-Module Rdt
$fwLog = Join-Path ([IO.Path]::GetTempPath()) ("rdt-fw-$([guid]::NewGuid().ToString('N')).log")
$fwStubs = 'Get-RdtPowerState', 'Install-RdtVendorTool', 'Suspend-RdtSystemProtection', 'Resume-RdtSystemProtection', 'Invoke-RdtFirmwareTool', 'Get-RdtFirmwareObjects'
$fwReal = & $fw { param($names) $h = @{}; foreach ($n in $names) { $h[$n] = (Get-Item "function:$n").ScriptBlock }; $h } $fwStubs
try {
    Assert-Equal 'firmware|firmwaresettings' (& $fw { "$(Get-RdtNativeHandler -Type 'RDTFirmwareUpdate')|$(Get-RdtNativeHandler -Type 'RDTFirmwareSettings')" }) 'both step types have a handler'
    $planOf = { param($vars, $phase = 'FullOS') & $fw { param($v, $p) Get-RdtFirmwareUpdatePlan -Variables $v -Phase $p -ProgramFiles 'C:\PF' -ProgramFilesX86 'C:\PF86' -SystemDrive 'C:' } $vars $phase }
    $lenovo = & $planOf @{ Make = 'LENOVO'; VendorUpdateRepository = '\\srv\repo' }
    Assert-Contains ($lenovo.Arguments -join ' ') '-packagetypes 3,4 -includerebootpackages 1,3,5 -noreboot' 'Lenovo: BIOS and firmware with their restart types, but none that turns the PC off'
    Assert-Contains ($lenovo.Arguments -join ' ') '-repository \\srv\repo' 'Lenovo: the repository of the vendor step counts here too'
    $dell = & $planOf @{ Make = 'Dell Inc.'; BIOSPassword = 'Sup3rvisor!' }
    Assert-Contains ($dell.Arguments -join ' ') '/applyUpdates -updateType=bios,firmware -silent -reboot=disable -autoSuspendBitLocker=enable' 'Dell: BIOS and firmware only, RDT restarts'
    $hp = & $planOf @{ Make = 'HP'; BIOSPassword = 'Sup3rvisor!' }
    Assert-Contains ($hp.Arguments -join ' ') '/Category:BIOS,Firmware' 'HP: BIOS and firmware only'
    Assert-True (-not (($dell.Arguments + $hp.Arguments) -join ' ').Contains('Sup3rvisor!') -and $hp.PasswordVia -eq 'environment') 'the firmware password is in no argument list of a plan'
    Assert-Contains (& $planOf @{ Make = 'Dell' } 'WinPE').Skip 'installed Windows' 'Windows PE skips the update'
    Assert-True ((& $planOf @{ Make = 'Dell'; FirmwareUpdate = 'NO' }).Skip -and (& $planOf @{ Make = 'Dell'; IsVM = 'True' }).Skip -and (& $planOf @{ Make = 'Acme' }).Skip) 'turned off, a virtual machine and an unknown maker are skipped'

    $power = { param($mains, $battery, $percent) & $fw { param($p) Test-RdtFirmwarePower -Power $p } ([pscustomobject]@{ OnMains = $mains; HasBattery = $battery; Percent = $percent }) }
    Assert-Equal '' (& $power $false $false 0) 'a PC without a battery can be flashed'
    Assert-Contains (& $power $false $true 90) 'power adapter' 'not on battery'
    Assert-Contains (& $power $true $true 12) '12%' 'not with an empty battery, also on mains power'
    Assert-Equal '' (& $power $true $true 80) 'mains power and a charged battery are fine'

    # The step with stubs for everything outside.
    & $fw {
        $script:fwTest = @{ Power = $null; Codes = $null; Calls = $null; Protection = $true }
        function script:Get-RdtPowerState { $script:fwTest.Power }
        function script:Install-RdtVendorTool { param($Context, $Plan, $Label, $Level) [pscustomobject]@{ Path = 'C:\tool.exe'; Restart = $false } }
        function script:Suspend-RdtSystemProtection { param($Context, $Label) if ("$($script:fwTest.Protection)" -eq 'stuck') { throw 'BitLocker stayed on' }; $script:fwTest.Calls.Add('suspend'); $true }
        function script:Resume-RdtSystemProtection { param($Context, $Label) $script:fwTest.Calls.Add('resume') }
        function script:Invoke-RdtFirmwareTool { param($Path, $Arguments, $Environment, $Context, [switch]$Hidden)
            $script:fwTest.Calls.Add("$($Arguments[0]) $(@(${Environment}?.Keys) -join ',')$(if ($Hidden) { 'hidden' })".Trim())
            if ($Arguments[0] -eq '/configure') { 0 } else { $script:fwTest.Codes.Dequeue() } }
    }
    $flash = { param($vars, [object[]]$codes, $battery = @($true, $false, 100), $protection = $true)
        $context = @{ Simulate = $false; Phase = 'FullOS'; LogPath = $fwLog; StatePath = ''; TaskSequence = 'x'; Completed = @(); StepNumber = 0; TotalSteps = 0
            Variables = & $fw { param($v) New-RdtVariableTable $v } $vars }
        $code = & $fw { param($c, $codes, $battery, $protection)
            $script:fwTest.Power = [pscustomobject]@{ OnMains = $battery[0]; HasBattery = $battery[1]; Percent = $battery[2] }
            $script:fwTest.Codes = [Collections.Generic.Queue[object]]::new($codes); $script:fwTest.Calls = [Collections.Generic.List[string]]::new(); $script:fwTest.Protection = $protection
            Invoke-RdtFirmwareUpdate -Context $c } $context $codes $battery $protection
        $calls = & $fw { $script:fwTest.Calls -join '; ' }
        "$code|$calls|$($context.Variables['SMSTSRebootRequested'])|$($context.Variables['SMSTSRetryRequested'])" }
    Assert-Equal '0|suspend; /CM|true|' (& $flash @{ Make = 'LENOVO' } @(0)) 'Lenovo: BitLocker is suspended first and RDT restarts afterwards'
    Assert-Equal '0|suspend; /configure hidden; /applyUpdates; /configure; resume||' (& $flash @{ Make = 'Dell'; BIOSPassword = 'Sup3rvisor!' } @(500)) 'Dell: nothing to update turns BitLocker on again, and the password leaves the tool'
    Assert-Equal '0|suspend; /applyUpdates|true|true' (& $flash @{ Make = 'Dell' } @(5)) 'Dell: a restart pending from before comes first, then the step runs again'
    Assert-Equal '0|suspend; /Operation:Analyze RDT_BIOS_PASSWORD|true|' (& $flash @{ Make = 'HP'; BIOSPassword = 'Sup3rvisor!' } @(3010)) 'HP: the password goes through the environment of the tool'
    Assert-Equal '0|suspend; /Operation:Analyze; resume||' (& $flash @{ Make = 'HP' } @(3020)) 'a failed update only warns'
    Assert-Equal '3020|suspend; /Operation:Analyze; resume||' (& $flash @{ Make = 'HP'; FirmwareUpdateRequired = 'YES' } @(3020)) 'FirmwareUpdateRequired=YES makes it an error with the code of the tool'
    Assert-Equal '0|||' (& $flash @{ Make = 'HP' } @(0) @($false, $true, 90)) 'on battery nothing is started'
    Assert-Equal '1|||' (& $flash @{ Make = 'HP'; FirmwareUpdateRequired = 'YES' } @(0) @($true, $true, 10)) 'a required update fails with an empty battery'
    Assert-Equal '1|||' (& $flash @{ Make = 'HP'; FirmwareUpdateRequired = 'YES' } @(0) @($true, $false, 0) 'stuck') 'nothing is flashed while BitLocker cannot be suspended'
    Assert-Equal '0|||' (& $flash @{ Make = 'HP'; RdtFirmwareRounds = '3' } @(0)) 'an update that restarts the PC again and again ends after three rounds'
    Assert-True (-not (Get-Content -LiteralPath $fwLog -Raw).Contains('Sup3rvisor!')) 'the firmware password is not in the log'

    # ---- settings: objects as the makers' WMI classes return them
    $lenovoObjects = @(@{ CurrentSetting = 'SecureBoot,Disable' }, @{ CurrentSetting = 'SecurityChip,Active' }, @{ CurrentSetting = 'BootOrder,USBHDD:PXEBOOT:NVMe0:HDD0' }, @{ CurrentSetting = '' },
        @{ CurrentSetting = 'WakeOnLAN,ACOnly' } | ForEach-Object { [pscustomobject]$_ })
    $desktopObjects = @([pscustomobject]@{ CurrentSetting = 'Secure Boot,Disabled;[Optional:Disabled,Enabled]' }, [pscustomobject]@{ CurrentSetting = 'Security Chip 2.0,Disabled;[Optional:Disabled,Enabled][Status:ShowOnly]' })
    $dellObjects = @([pscustomobject]@{ AttributeName = 'SecureBoot'; CurrentValue = 'Enabled'; PossibleValue = @('Disabled', 'Enabled') }, [pscustomobject]@{ AttributeName = 'TpmSecurity'; CurrentValue = 'Disabled'; PossibleValue = @('Disabled', 'Enabled') },
        [pscustomobject]@{ BootListType = 'LEGACY'; BootOrder = @('Diskette') }, [pscustomobject]@{ BootListType = 'UEFI'; BootOrder = @('UEFI: USB, Partition 1', 'Onboard NIC(IPV4)', 'Windows Boot Manager') })
    $hpObjects = @([pscustomobject]@{ Name = 'Configure Legacy Support and Secure Boot'; IsReadOnly = 0; Value = 'Legacy Support Enable and Secure Boot Disable, *Legacy Support Disable and Secure Boot Disable, Legacy Support Disable and Secure Boot Enable' },
        [pscustomobject]@{ Name = 'TPM Device'; IsReadOnly = 1; Value = '*Hidden, Available' }, [pscustomobject]@{ Name = 'UEFI Boot Order'; IsReadOnly = 0; Elements = @('HDD:USB:1', 'NETWORK IPV4:EMBEDDED:1', 'HDD:M.2:1') })
    $plan = { param($vendor, $objects, $rules, $uefi = $true)
        & $fw { param($vendor, $objects, $rules, $uefi)
            $settings = @(ConvertTo-RdtFirmwareSettings -Vendor $vendor -Objects $objects -Selections { param($name) if ($name -eq 'SecurityChip') { 'Active,Inactive,Disable' } elseif ($name -eq 'SecureBoot') { 'Disable,Enable' } else { '' } })
            , @(Get-RdtFirmwareSettingsPlan -Vendor $vendor -Settings $settings -Wanted @(Get-RdtFirmwareWanted $rules) -Uefi $uefi) } $vendor $objects $rules $uefi }
    $show = { param($rows) ($rows | ForEach-Object { "$($_.Name)=$($_.State):$($_.To)" }) -join '|' }
    $all = @{ BIOSSecureBoot = 'Enabled'; BIOSTPM = 'Enabled'; BIOSBootOrder = 'disk,network,usb' }
    Assert-Equal 'SecureBoot=change:Enable|SecurityChip=right:Active|BootOrder=change:NVMe0:HDD0:PXEBOOT:USBHDD' (& $show (& $plan 'Lenovo' $lenovoObjects $all)) 'ThinkPad: Enabled finds Enable and Active, the boot order is sorted by groups'
    $desktop = & $plan 'Lenovo' $desktopObjects @{ BIOSSecureBoot = 'Enabled'; BIOSTPM = 'Enabled' }
    Assert-Equal 'Secure Boot=change:Enabled|Security Chip 2.0=refused:Enabled' (& $show $desktop) 'ThinkCentre: other names, and a setting that is shown only'
    $dellPlan = & $plan 'Dell' $dellObjects $all
    Assert-Equal 'SecureBoot=right:Enabled|TpmSecurity=change:Enabled|BootOrder=change:Windows Boot Manager,Onboard NIC(IPV4),UEFI: USB, Partition 1' (& $show $dellPlan) 'Dell: the UEFI list counts, entries may hold commas'
    Assert-Equal 'Configure Legacy Support and Secure Boot=change:Legacy Support Disable and Secure Boot Enable|TPM Device=refused:Available|UEFI Boot Order=change:HDD:M.2:1,NETWORK IPV4:EMBEDDED:1,HDD:USB:1' (& $show (& $plan 'HP' $hpObjects $all)) 'HP: the combined Secure Boot setting and the ordered list'
    $named = & $plan 'Lenovo' $lenovoObjects @{ BIOSSetting001 = 'WakeOnLAN=Disable'; BIOSSetting002 = 'NoSuchThing=On'; BIOSSetting003 = 'WakeOnLAN' }
    Assert-Equal 'WakeOnLAN=change:Disable|NoSuchThing=refused:On|WakeOnLAN=refused:' (& $show $named) 'settings by their own name'
    Assert-Contains (& $plan 'Dell' $dellObjects @{ BIOSSetting001 = 'TpmSecurity=Perhaps' })[0].Reason 'only offers: Disabled, Enabled' 'a value the PC does not offer is refused'
    Assert-Contains (& $plan 'Lenovo' $lenovoObjects @{ BIOSSecureBoot = 'Enabled' } $false)[0].Reason 'BIOS mode' 'Secure Boot is not turned on for a PC that starts in BIOS mode'
    Assert-Contains (& $plan 'Lenovo' $lenovoObjects @{ BIOSBootOrder = 'floppy' })[0].Reason 'disk, network and usb' 'an unknown boot group is refused'

    $write = { param($vendor, $rows, $supervisor, $opcode, [string[]]$results)
        & $fw { param($vendor, $rows, $supervisor, $opcode, $results)
            $queue = [Collections.Generic.Queue[string]]::new([string[]]$results); $calls = [Collections.Generic.List[string]]::new()
            Set-RdtFirmwareSettings -Vendor $vendor -Rows $rows -Secret $supervisor -Opcode $opcode -Call { param($step)
                $calls.Add("$($step.Method)($(@($step.Arguments.Values | ForEach-Object { if ($_ -is [array]) { "[$($_ -join ';')]" } else { $_ } } | Sort-Object) -join ' '))")
                $answer = $queue.Dequeue()
                if ($answer -eq 'throw') { throw "invalid argument $supervisor" }
                [pscustomobject]@{ return = $answer } }
            [pscustomobject]@{ Calls = @($calls); Report = @(Format-RdtFirmwareReport $rows) } } $vendor $rows $supervisor $opcode $results }
    $old = & $write 'Lenovo' (& $plan 'Lenovo' $lenovoObjects @{ BIOSSecureBoot = 'Enabled' }) 'pw' $false @('Success', 'Success')
    Assert-Equal 'SetBiosSetting(SecureBoot,Enable,pw,ascii,us)|SaveBiosSettings(pw,ascii,us)' ($old.Calls -join '|') 'Lenovo before 2020: the password follows the value'
    Assert-Equal 'changed   SecureBoot: Disable -> Enable' $old.Report[0] 'the report names old and new value'
    $new = & $write 'Lenovo' (& $plan 'Lenovo' $lenovoObjects @{ BIOSSecureBoot = 'Enabled' }) 'pw' $true @('Success', 'Success', 'Success')
    Assert-Equal 'SetBiosSetting(SecureBoot,Enable)|WmiOpcodeInterface(WmiOpcodePasswordAdmin:pw)|SaveBiosSettings()' ($new.Calls -join '|') 'Lenovo since 2020: the password has its own call'
    $rows = & $plan 'Lenovo' $lenovoObjects $all
    $denied = & $write 'Lenovo' $rows 'wrong' $false @('Access Denied')
    Assert-Equal 1 $denied.Calls.Count 'after a refused password nothing more is tried'
    Assert-True ($denied.Report[0] -match 'refused.*BIOSPassword' -and $denied.Report[1] -match '\Aright' -and $denied.Report[2] -match '\Anot tried' -and -not ($denied.Report -join '').Contains('wrong,')) 'the report shows refused, right and not tried settings without the password'
    $dellWrite = & $write 'Dell' $dellPlan 'pw' $false @('0', '3')
    Assert-Equal 'SetAttribute([112;119] 1 2 Enabled TpmSecurity)' $dellWrite.Calls[0] 'Dell: the password goes as bytes'
    Assert-Contains $dellWrite.Calls[1] '[Windows Boot Manager;Onboard NIC(IPV4);UEFI: USB, Partition 1]' 'Dell: the boot order goes as a list'
    Assert-Contains $dellWrite.Report[2] 'the supervisor password is missing or wrong' 'Dell: code 3 is the password'
    $hpWrite = & $write 'HP' (& $plan 'HP' $hpObjects @{ BIOSBootOrder = 'disk' }) 'geheim9' $false @('throw')
    Assert-True ($hpWrite.Calls[0] -match '<utf-16/>geheim9' -and -not ($hpWrite.Report -join '').Contains('geheim9')) 'HP: an error message with the password stays out of the report'

    # The whole step: compare is the default.
    & $fw { param($objects) $script:fwTest.Objects = $objects; function script:Get-RdtFirmwareObjects { param($Vendor) $script:fwTest.Objects } } $dellObjects
    $settingsStep = { param($vars, $simulate = $false)
        $c = @{ Simulate = $simulate; Phase = 'FullOS'; LogPath = $fwLog; StepNumber = 0; TotalSteps = 0; Variables = & $fw { param($v) New-RdtVariableTable $v } (@{ Make = 'Dell Inc.' } + $vars) }
        Remove-Item -LiteralPath $fwLog -ErrorAction SilentlyContinue
        $code = & $fw { param($c) $script:fwTest.Calls = [Collections.Generic.List[string]]::new(); Invoke-RdtFirmwareSettings -Context $c } $c
        [pscustomobject]@{ Code = $code; Log = Get-Content -LiteralPath $fwLog -Raw; Calls = & $fw { $script:fwTest.Calls -join ';' }; Reboot = $c.Variables['SMSTSRebootRequested'] } }
    $compare = & $settingsStep @{ BIOSSecureBoot = 'Enabled'; BIOSTPM = 'Enabled' }
    Assert-True ($compare.Code -eq 0 -and -not $compare.Calls -and -not $compare.Reboot -and $compare.Log -match 'differs   TpmSecurity: Disabled -> Enabled' -and $compare.Log -match 'right     SecureBoot') 'without BIOSSettingsMode=APPLY the step only compares'
    Assert-Equal 1 (& $settingsStep @{ BIOSTPM = 'Enabled'; BIOSSettingsRequired = 'YES' }).Code 'BIOSSettingsRequired=YES fails on a difference'
    Assert-Contains (& $settingsStep @{}).Log 'the rules name none' 'without wanted settings the step is skipped'
}
finally {
    & $fw { param($real) foreach ($n in $real.Keys) { Set-Item -Path "function:script:$n" -Value $real[$n] }; Remove-Variable -Name fwTest -Scope Script -ErrorAction SilentlyContinue } $fwReal
    Remove-Item -LiteralPath $fwLog -Force -ErrorAction SilentlyContinue
}
