# BIOS settings through the WMI interface of the PC's maker (step type RDTFirmwareSettings): Secure Boot, TPM, boot
# order and any setting by its own name. Compares only, unless BIOSSettingsMode=APPLY. Part of the Rdt module: dot-sourced by Rdt.psm1.
#
# Interfaces: Lenovo root/wmi Lenovo_* (BIOS Setup using WMI deployment guides), Dell root/dcim/sysman/biosattributes
# (PCs since 2018), HP root/HP/InstrumentedBIOS. A setting's name and values differ by model, so the wanted value is
# only ever one that the PC itself offers.

# Names of the common settings by maker, the newest first. The first one the PC has counts.
$script:RdtFirmwareNames = @{
    SecureBoot = @{ Lenovo = 'SecureBoot', 'Secure Boot'; Dell = @('SecureBoot'); HP = 'Secure Boot', 'SecureBoot', 'Configure Legacy Support and Secure Boot' }
    TPM        = @{ Lenovo = 'SecurityChip', 'Security Chip', 'Security Chip 2.0', 'TCG Security Feature'; Dell = @('TpmSecurity'); HP = 'TPM State', 'TPM Device' }
    BootOrder  = @{ Lenovo = 'BootOrder', 'Primary Boot Sequence'; Dell = @('BootOrder'); HP = @('UEFI Boot Order') }
}

function Get-RdtFirmwareVendor {
    param([string]$Make)
    switch -Regex ($Make) { 'Lenovo' { return 'Lenovo' } '^Dell' { return 'Dell' } '^(HP|Hewlett)' { return 'HP' } }
    ''
}

function ConvertTo-RdtFirmwareSettings {
    <# The maker's WMI objects as Name, Value, Options and ReadOnly, a boot order also with its Entries: their names can hold commas and colons. $Selections gives a Lenovo setting's allowed values by name. #>
    param([Parameter(Mandatory)][string]$Vendor, [object[]]$Objects, [scriptblock]$Selections)
    $field = { param($o, $n) $o.PSObject.Properties[$n]?.Value }
    foreach ($o in $Objects) {
        if (-not $o) { continue }
        switch ($Vendor) {
            'Lenovo' {
                # 'SecureBoot,Enable' or, on desktops, 'Secure Boot,Enabled;[Optional:Disabled,Enabled][Status:ShowOnly]'
                $text = [string](& $field $o 'CurrentSetting')
                if ($text -notmatch '\A([^,;]+),([^;]*)(?:;(.*))?\z') { break }
                $name = $Matches[1].Trim(); $value = $Matches[2].Trim(); $extra = [string]$Matches[3]
                $options = @(if ($extra -match '\[Optional:([^\]]*)\]') { $Matches[1] -split ',' } elseif ($Selections) { ([string](& $Selections $name)) -split ',' })
                [pscustomobject]@{ Name = $name; Value = $value; Options = @($options | ForEach-Object Trim | Where-Object { $_ }); ReadOnly = $extra -match '\[Status:ShowOnly\]'
                    Entries = @($value -split ':' | Where-Object { $_ }); Separator = ':' }
            }
            'Dell' {
                $order = & $field $o 'BootOrder'
                if ($null -ne $order) {
                    if ([string](& $field $o 'BootListType') -notin '', 'UEFI') { break }
                    [pscustomobject]@{ Name = 'BootOrder'; Value = @($order) -join ','; Options = @(); ReadOnly = $false; Entries = @($order); Separator = ',' }
                    break
                }
                [pscustomobject]@{ Name = [string](& $field $o 'AttributeName'); Value = ([string](@(& $field $o 'CurrentValue')[0])).Trim()
                    Options = @(& $field $o 'PossibleValue' | Where-Object { $_ }); ReadOnly = [string](& $field $o 'ReadOnly') -in '1', 'True'; Entries = @(); Separator = ',' }
            }
            'HP' {
                $elements = & $field $o 'Elements'
                $readOnly = [string](& $field $o 'IsReadOnly') -in '1', 'True'
                if ($null -ne $elements) {
                    [pscustomobject]@{ Name = [string](& $field $o 'Name'); Value = @($elements) -join ','; Options = @(); ReadOnly = $readOnly; Entries = @($elements); Separator = ',' }
                    break
                }
                # Value lists every choice, an asterisk marks the current one: 'Disable, *Enable'.
                $all = @(([string](& $field $o 'Value')) -split ',' | ForEach-Object Trim | Where-Object { $_ })
                $now = @($all | Where-Object { $_.StartsWith('*') })
                [pscustomobject]@{ Name = [string](& $field $o 'Name'); Value = $(if ($now) { $now[0].Substring(1) } else { $all -join ',' })
                    Options = @(if ($now) { $all | ForEach-Object { $_.TrimStart('*') } }); ReadOnly = $readOnly; Entries = @(); Separator = ',' }
            }
        }
    }
}

function Get-RdtFirmwareWanted {
    <# The wanted settings from the rules: BIOSSecureBoot, BIOSTPM (Enabled or Disabled), BIOSBootOrder, and BIOSSetting001=Name=Value. #>
    param($Variables)
    foreach ($pair in @('SecureBoot', 'BIOSSecureBoot'), @('TPM', 'BIOSTPM'), @('BootOrder', 'BIOSBootOrder')) {
        $value = (Get-RdtVariable $Variables $pair[1]).Trim()
        if ($value) { [pscustomobject]@{ Kind = $pair[0]; Name = ''; Value = $value } }
    }
    foreach ($line in @(Get-RdtListVariable $Variables 'BIOSSetting')) {
        $name, $value = ([string]$line).Split('=', 2)
        [pscustomobject]@{ Kind = 'Named'; Name = $name.Trim(); Value = ([string]$value).Trim() }
    }
}

function Get-RdtFirmwareBootOrder {
    <# The PC's own boot entries, sorted: 'disk,network,usb' names groups, in this order; what no group names keeps its place behind them. #>
    param([string[]]$Current, [string]$Wanted)
    $patterns = @{ disk = '(?i)windows boot manager|nvme|hdd|ssd|sata|ata\d|hard ?(disk|drive)|emmc'; network = '(?i)pxe|network|\blan\b|nic\b|ipv[46]|http'; usb = '(?i)usb' }
    $left = [Collections.Generic.List[string]]::new([string[]]@($Current))
    $sorted = foreach ($group in $Wanted -split '[,;\s]+' | Where-Object { $_ }) {
        $pattern = $patterns[$group.ToLowerInvariant()]
        if (-not $pattern) { throw "BIOSBootOrder names '$group'. Use disk, network and usb." }
        foreach ($entry in @($left)) {
            # 'USB HDD' and 'USB NIC' are USB devices, not the disk or the network adapter of the PC.
            if ($entry -notmatch $pattern -or ($group -ine 'usb' -and $entry -match $patterns.usb)) { continue }
            [void]$left.Remove($entry)
            $entry
        }
    }
    @($sorted) + @($left)
}

function Get-RdtFirmwareSettingsPlan {
    <#
        Pure planner. For each wanted setting: Name, From, To and State: 'right' (nothing to do), 'change' or 'refused' with Reason.
        A value is looked up among those the PC offers, so 'Enabled' also finds 'Enable' or 'Active'.
    #>
    param([Parameter(Mandatory)][string]$Vendor, [object[]]$Settings, [object[]]$Wanted, [bool]$Uefi = $true)
    $byName = @{}
    foreach ($s in $Settings) { if (-not $byName.ContainsKey($s.Name)) { $byName[$s.Name] = $s } }
    $like = @{ on = 'Enabled', 'Enable', 'Active', 'On', 'Yes'; off = 'Disabled', 'Disable', 'Inactive', 'Off', 'No' }
    foreach ($w in $Wanted) {
        $row = [pscustomobject]@{ Name = $(if ($w.Name) { $w.Name } else { $w.Kind }); From = ''; To = $w.Value; State = 'refused'; Reason = ''; Entries = @() }
        $names = if ($w.Kind -eq 'Named') { @($w.Name) } else { @($script:RdtFirmwareNames[$w.Kind][$Vendor]) }
        $setting = $names | ForEach-Object { $byName[$_] } | Where-Object { $_ } | Select-Object -First 1
        if (-not $row.To) { $row.Reason = 'no value is given (BIOSSetting001=Name=Value)'; $row; continue }
        if (-not $setting) { $row.Reason = 'this PC has no such setting'; $row; continue }
        $row.Name = $setting.Name
        $row.From = $setting.Value
        if ($w.Kind -eq 'BootOrder') {
            try { $row.Entries = @(Get-RdtFirmwareBootOrder -Current $setting.Entries -Wanted $w.Value) }
            catch { $row.Reason = $_.Exception.Message; $row; continue }
            $row.To = $row.Entries -join $setting.Separator
        } elseif ($setting.Name -eq 'Configure Legacy Support and Secure Boot') {
            $row.To = if ($w.Value -in $like.on) { 'Legacy Support Disable and Secure Boot Enable' } else { 'Legacy Support Disable and Secure Boot Disable' }
        } elseif ($w.Kind -eq 'TPM' -and $setting.Name -eq 'TPM Device') {
            $row.To = if ($w.Value -in $like.on) { 'Available' } else { 'Hidden' }
        }
        if ($w.Kind -ne 'BootOrder' -and $setting.Options.Count) {
            $offered = @($setting.Options | Where-Object { $_ -ieq $row.To })
            if (-not $offered) {
                $group = if ($row.To -in $like.on) { $like.on } elseif ($row.To -in $like.off) { $like.off } else { @() }
                $offered = @(foreach ($word in $group) { $setting.Options | Where-Object { $_ -ieq $word } })
            }
            if (-not $offered) { $row.Reason = "this PC only offers: $($setting.Options -join ', ')"; $row; continue }
            $row.To = $offered[0]
        }
        if ($row.To -ieq $setting.Value) { $row.State = 'right'; $row; continue }
        # Enable against Enabled, without a list of values to compare with.
        if ($w.Kind -ne 'BootOrder' -and (($row.To -in $like.on -and $setting.Value -in $like.on) -or ($row.To -in $like.off -and $setting.Value -in $like.off))) { $row.State = 'right'; $row; continue }
        if ($setting.ReadOnly) { $row.Reason = 'the PC does not let programs change it'; $row; continue }
        if ($w.Kind -eq 'SecureBoot' -and $row.To -match '(?i)(\A|Secure Boot )(enable|on\z)' -and -not $Uefi) {
            $row.Reason = 'the PC starts in BIOS mode: Windows would not start any more with Secure Boot'; $row; continue
        }
        $row.State = 'change'
        $row
    }
}

function Format-RdtFirmwareReport {
    <# The result as aligned lines for the log and the summary. #>
    param([object[]]$Rows)
    $words = @{ right = 'right'; change = 'differs'; changed = 'changed'; refused = 'refused'; 'not tried' = 'not tried' }
    foreach ($row in $Rows) {
        $what = switch ($row.State) {
            'right' { $row.From }
            { $_ -in 'change', 'changed' } { "$($row.From) -> $($row.To)" }
            default { "$(if ($row.From) { "$($row.From), " })wanted $($row.To): $($row.Reason)" }
        }
        '{0,-9} {1}: {2}' -f $words[$row.State], $row.Name, $what
    }
}

function Get-RdtFirmwareObjects {
    <# The settings of this PC as the maker's WMI classes give them. Windows PE needs a while until Dell's are there. #>
    param([Parameter(Mandatory)][string]$Vendor)
    $query = { param($namespace, $class) @(Get-CimInstance -Namespace $namespace -ClassName $class -ErrorAction Stop) }
    switch ($Vendor) {
        'Lenovo' { & $query 'root/wmi' 'Lenovo_BiosSetting' }
        'Dell' {
            for ($try = 1; ; $try++) {
                try { & $query 'root/dcim/sysman/biosattributes' 'EnumerationAttribute'; break }
                catch { if ($try -ge 7 -or (Get-RdtCurrentPhase) -ne 'WinPE') { throw }; Assert-RdtStepTime; Start-Sleep -Seconds 30 }
            }
            foreach ($class in 'IntegerAttribute', 'StringAttribute', 'BootOrder') {
                try { & $query 'root/dcim/sysman/biosattributes' $class } catch { Write-Verbose "${class}: $($_.Exception.Message)" }
            }
        }
        'HP' {
            & $query 'root/HP/InstrumentedBIOS' 'HP_BIOSEnumeration'
            foreach ($class in 'HP_BIOSOrderedList', 'HP_BIOSInteger', 'HP_BIOSString') {
                try { & $query 'root/HP/InstrumentedBIOS' $class } catch { Write-Verbose "${class}: $($_.Exception.Message)" }
            }
        }
    }
}

function Get-RdtFirmwareCall {
    <# The WMI calls that change one setting, in order: Namespace, Class, Method and Arguments. The arguments can hold the password: never log them. #>
    param([Parameter(Mandatory)][string]$Vendor, [Parameter(Mandatory)]$Row, [string]$Password, [bool]$Opcode)
    $call = { param($namespace, $class, $method, $arguments) [pscustomobject]@{ Namespace = $namespace; Class = $class; Method = $method; Arguments = $arguments } }
    switch ($Vendor) {
        'Lenovo' {
            # Since 2020 the password goes to its own class; older models take it behind the value.
            if ($Password -and $Opcode) {
                & $call 'root/wmi' 'Lenovo_SetBiosSetting' 'SetBiosSetting' @{ parameter = "$($Row.Name),$($Row.To)" }
                & $call 'root/wmi' 'Lenovo_WmiOpcodeInterface' 'WmiOpcodeInterface' @{ parameter = "WmiOpcodePasswordAdmin:$Password" }
                & $call 'root/wmi' 'Lenovo_SaveBiosSettings' 'SaveBiosSettings' @{}
            } else {
                $suffix = if ($Password) { "$Password,ascii,us" } else { '' }
                & $call 'root/wmi' 'Lenovo_SetBiosSetting' 'SetBiosSetting' @{ parameter = "$($Row.Name),$($Row.To)$(if ($suffix) { ",$suffix" })" }
                & $call 'root/wmi' 'Lenovo_SaveBiosSettings' 'SaveBiosSettings' $(if ($suffix) { @{ parameter = $suffix } } else { @{} })
            }
        }
        'Dell' {
            $bytes = [Text.Encoding]::UTF8.GetBytes($Password)
            $secret = @{ SecType = [uint32]$(if ($Password) { 1 } else { 0 }); SecHndCount = [uint32]$bytes.Length; SecHandle = $(if ($Password) { [byte[]]$bytes } else { [byte[]]@(0) }) }
            if ($Row.Name -eq 'BootOrder') {
                $entries = [string[]]$Row.Entries
                & $call 'root/dcim/sysman/biosattributes' 'BootOrderInterface' 'Set' ($secret + @{ BootListType = 'UEFI'; BootOrderCount = [uint32]$entries.Count; BootOrder = $entries })
            } else {
                & $call 'root/dcim/sysman/biosattributes' 'BIOSAttributeInterface' 'SetAttribute' ($secret + @{ AttributeName = $Row.Name; AttributeValue = $Row.To })
            }
        }
        'HP' {
            & $call 'root/HP/InstrumentedBIOS' 'HP_BIOSSettingInterface' 'SetBIOSSetting' @{ Name = $Row.Name; Value = $Row.To; Password = "<utf-16/>$Password" }
        }
    }
}

function Get-RdtFirmwareCallProblem {
    <# '' when the call worked, or why not. 'Access' marks a wrong or missing password. #>
    param([Parameter(Mandatory)][string]$Vendor, [AllowNull()]$Result)
    $value = foreach ($name in 'return', 'Return', 'Status', 'ReturnValue') { $found = if ($Result) { $Result.PSObject.Properties[$name]?.Value }; if ($null -ne $found -and "$found" -ne '') { "$found"; break } }
    if ($Vendor -eq 'Lenovo') {
        switch -Regex ("$value") {
            '\ASuccess' { return '' }
            'Access' { return 'Access: the supervisor password is missing or wrong (BIOSPassword)' }
            'Busy' { return 'an earlier change waits for a restart' }
            'Not Supported' { return 'this PC does not support the setting' }
            'Invalid' { return 'the PC refuses the name or value' }
        }
        return "the PC answers '$value'"
    }
    $codes = if ($Vendor -eq 'Dell') { @{ 1 = 'the change failed'; 2 = 'the PC refuses the name or value'; 4 = 'this PC does not support the setting'; 5 = 'the firmware ran out of memory'; 6 = 'the firmware did not answer correctly' } }
    else { @{ 1 = 'this PC does not support the setting'; 2 = 'the change failed'; 3 = 'the firmware did not answer in time'; 4 = 'the change failed'; 5 = 'the PC refuses the name or value' } }
    $code = 0
    if (-not [int]::TryParse("$value", [ref]$code)) { return "the PC answers '$value'" }
    if ($code -eq 0) { return '' }
    if ($code -eq $(if ($Vendor -eq 'Dell') { 3 } else { 6 })) { return 'Access: the supervisor password is missing or wrong (BIOSPassword)' }
    if ($codes.ContainsKey($code)) { $codes[$code] } else { "the PC answers with code $code" }
}

function Set-RdtFirmwareSettings {
    <#
        Changes the rows marked 'change' and gives each its result. After the first refused password nothing more is
        tried: the firmware locks itself after a few wrong ones. $Call runs one planned WMI call.
    #>
    param([Parameter(Mandatory)][string]$Vendor, [object[]]$Rows, [string]$Password, [bool]$Opcode, [Parameter(Mandatory)][scriptblock]$Call)
    $locked = $false
    foreach ($row in $Rows) {
        if ($row.State -ne 'change') { continue }
        if ($locked) { $row.State = 'not tried'; $row.Reason = 'the password was refused before'; continue }
        $problem = ''
        foreach ($step in Get-RdtFirmwareCall -Vendor $Vendor -Row $row -Password $Password -Opcode $Opcode) {
            # An error message of WMI can repeat the arguments, and with them the password.
            try { $problem = Get-RdtFirmwareCallProblem -Vendor $Vendor -Result (& $Call $step) }
            catch { $problem = "the call failed ($($_.Exception.GetBaseException().GetType().Name))" }
            if ($problem) { break }
        }
        if (-not $problem) { $row.State = 'changed'; continue }
        $row.State = 'refused'
        if ($problem.StartsWith('Access: ')) { $locked = $true; $problem = $problem.Substring(8) }
        $row.Reason = $problem
    }
}

function Invoke-RdtFirmwareSettings {
    <#
        Compares the BIOS with the rules and, with BIOSSettingsMode=APPLY, changes what differs. A refused setting only
        warns, unless BIOSSettingsRequired=YES. Changes count from the next restart, which the step asks for in the
        installed Windows; in Windows PE they wait for the restart of the sequence.
    #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $v = $Context.Variables
    $log = { param($m, $level = 'INFO') Write-RdtLog -Message "bios settings: $m" -Level $level -Path $Context.LogPath }
    $wanted = @(Get-RdtFirmwareWanted $v)
    if (-not $wanted.Count) { & $log 'skipped, the rules name none (BIOSSecureBoot, BIOSTPM, BIOSBootOrder, BIOSSetting001)'; $Context.StepSkipped = $true; return 0 }
    $vendor = Get-RdtFirmwareVendor (Get-RdtVariable $v 'Make')
    if (-not $vendor -or (Get-RdtVariable $v 'IsVM') -ieq 'True') { & $log "skipped, no interface for make '$(Get-RdtVariable $v 'Make')'"; $Context.StepSkipped = $true; return 0 }
    $apply = (Get-RdtVariable $v 'BIOSSettingsMode') -ieq 'APPLY'
    $required = Test-RdtYes $v 'BIOSSettingsRequired'
    if ($Context.Simulate) { & $log "simulate $(if ($apply) { 'changing' } else { 'comparing' }) $($wanted.Count) setting(s) of a $vendor PC"; return 0 }
    try {
        $objects = @(Get-RdtFirmwareObjects -Vendor $vendor)
        $selections = if ($vendor -eq 'Lenovo') {
            $source = Get-CimInstance -Namespace 'root/wmi' -ClassName 'Lenovo_GetBiosSelections' -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($source) { { param($name) try { (Invoke-CimMethod -InputObject $source -MethodName GetBiosSelections -Arguments @{ Item = $name } -ErrorAction Stop).Selections } catch { '' } }.GetNewClosure() }
        }
        # Asking a Lenovo for the values of every setting takes minutes: only for those that matter.
        $names = @($wanted | ForEach-Object { if ($_.Name) { $_.Name } else { $script:RdtFirmwareNames[$_.Kind][$vendor] } })
        $settings = @(ConvertTo-RdtFirmwareSettings -Vendor $vendor -Objects @($objects | Where-Object {
                    $vendor -ne 'Lenovo' -or ([string]$_.PSObject.Properties['CurrentSetting']?.Value).Split(',')[0].Trim() -in $names }) -Selections $selections)
    } catch {
        & $log "the settings cannot be read, this model may not offer them: $($_.Exception.Message)" $(if ($required) { 'ERROR' } else { 'WARN' })
        return $(if ($required) { 1 } else { 0 })
    }
    $rows = @(Get-RdtFirmwareSettingsPlan -Vendor $vendor -Settings $settings -Wanted $wanted -Uefi ((Get-RdtVariable $v 'IsUEFI') -ine 'False'))
    $changes = @($rows | Where-Object State -EQ 'change')
    if ($apply -and $changes) {
        $ready = $true
        if ($Context.Phase -eq 'FullOS') {
            try { [void](Suspend-RdtSystemProtection -Context $Context -Label 'bios settings') }
            catch {
                $ready = $false
                foreach ($row in $changes) { $row.State = 'not tried'; $row.Reason = 'BitLocker cannot be suspended, the PC would ask for the recovery key' }
            }
        }
        if ($ready) {
            $opcode = $vendor -eq 'Lenovo' -and [bool](Get-CimInstance -Namespace 'root/wmi' -ClassName 'Lenovo_WmiOpcodeInterface' -ErrorAction SilentlyContinue | Select-Object -First 1)
            Set-RdtFirmwareSettings -Vendor $vendor -Rows $rows -Password (Get-RdtVariable $v 'BIOSPassword') -Opcode $opcode -Call {
                param($step)
                $target = Get-CimInstance -Namespace $step.Namespace -ClassName $step.Class -ErrorAction Stop | Select-Object -First 1
                Invoke-CimMethod -InputObject $target -MethodName $step.Method -Arguments $step.Arguments -ErrorAction Stop
            }
        }
    }
    foreach ($line in Format-RdtFirmwareReport $rows) { & $log $line $(if ($line -match '\A(right|changed)') { 'INFO' } else { 'WARN' }) }
    $open = @($rows | Where-Object { $_.State -in 'refused', 'not tried' }).Count
    $differs = @($rows | Where-Object State -EQ 'change').Count
    $changed = @($rows | Where-Object State -EQ 'changed').Count
    & $log "$($rows.Count) checked: $(@($rows | Where-Object State -EQ 'right').Count) right, $changed changed, $differs different, $open refused$(if ($differs) { ' (BIOSSettingsMode=APPLY changes them)' })"
    if ($open -or $differs) { Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message "BIOS settings: $differs different, $open refused" }
    if ($changed -and $Context.Phase -eq 'FullOS') { $v['SMSTSRebootRequested'] = 'true' }
    if ($required -and ($open -or $differs)) { return 1 }
    0
}
