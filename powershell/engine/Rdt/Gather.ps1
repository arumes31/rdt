# Hardware and OS facts (ZTIGather). Part of the Rdt module: dot-sourced by Rdt.psm1.

function ConvertTo-RdtIsUefi {
    <# 'True' on UEFI firmware: %firmware_type% (Windows 8+), else WinPE's PEFirmwareType (2 = UEFI). #>
    param([string]$FirmwareType, $PEFirmwareType)
    if ($FirmwareType) { return $(if ($FirmwareType -ieq 'UEFI') { 'True' } else { 'False' }) }
    if ("$PEFirmwareType" -eq '2') { return 'True' }
    return 'False'
}

function Get-RdtFirmwareMode {
    if (-not $IsWindows) { return '' }
    if ($env:firmware_type -in @('UEFI', 'Legacy', 'BIOS')) {
        return ConvertTo-RdtIsUefi -FirmwareType $env:firmware_type
    }
    $read = { Get-ItemPropertyValue -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control' -Name PEFirmwareType -ErrorAction SilentlyContinue }
    $peFirmware = & $read
    if ($peFirmware -notin @(1, 2) -and $env:SystemDrive -eq 'X:' -and (Get-Command wpeutil.exe -ErrorAction SilentlyContinue)) {
        & wpeutil.exe UpdateBootInfo | Out-Null
        $peFirmware = & $read
    }
    if ($peFirmware -in @(1, 2)) { return ConvertTo-RdtIsUefi -PEFirmwareType $peFirmware }
    return ''
}

function Get-RdtTargetArchitecture {
    if ($IsWindows) {
        try {
            $cpu = Get-CimInstance -ClassName Win32_Processor -ErrorAction Stop | Select-Object -First 1
            if ($cpu) {
                $architecture = ConvertTo-RdtArchitecture ([string]$cpu.Architecture)
                if ($architecture) { return $architecture }
            }
        } catch { Write-Verbose "gather: processor architecture unavailable from CIM: $_" }
    }
    return ConvertTo-RdtArchitecture ([string][Runtime.InteropServices.RuntimeInformation]::OSArchitecture)
}

function Get-RdtGatherData {
    param(
        [switch]$SkipCim,
        $Overrides = @{}
    )

    $data = New-RdtOrderedMap

    # ZTIGather IsUEFI drives GPT vs MBR partitioning and the BCD layout.
    if ($IsWindows) {
        $firmware = Get-RdtFirmwareMode
        if ($firmware) { $data['IsUEFI'] = $firmware }
    }

    if (-not $SkipCim -and $IsWindows) {
        try {
            $cs = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop
            if ($cs.Manufacturer) { $data['Make'] = ([string]$cs.Manufacturer).Trim() }
            if ($cs.Model) { $data['Model'] = [string]$cs.Model.Trim() }
            if ($cs.SystemSKUNumber) { $data['SystemSKU'] = [string]$cs.SystemSKUNumber.Trim() }
            if ($null -ne $cs.TotalPhysicalMemory) {
                $data['Memory'] = [string][math]::Round($cs.TotalPhysicalMemory / 1MB)
            }
            if ($cs.PCSystemType -eq 2) { $data['IsLaptop'] = 'True' }
            $hint = "$($cs.Manufacturer) $($cs.Model)"
            $data['IsVM'] = if ($hint -match 'VMware|Virtual|QEMU|innotek|Xen|Hyper-V|VirtualBox|KVM|Bochs') { 'True' } else { 'False' }
        } catch {
            Write-Verbose "gather: Win32_ComputerSystem failed: $_"
        }
        $facts = Get-RdtWindowsFacts
        foreach ($name in $facts.Keys) { $data[$name] = $facts[$name]; $data["RdtGathered$name"] = $facts[$name] }
        try {
            $bios = Get-CimInstance -ClassName Win32_BIOS -ErrorAction Stop
            if ($bios.SerialNumber) { $data['SerialNumber'] = ([string]$bios.SerialNumber).Trim() }
        } catch {
            Write-Verbose "gather: Win32_BIOS failed: $_"
        }
        try {
            # ZTIGather: Product is the baseboard product (HP's platform id).
            $board = Get-CimInstance -ClassName Win32_BaseBoard -ErrorAction Stop | Select-Object -First 1
            if ($board.Product) { $data['Product'] = [string]$board.Product.Trim() }
        } catch {
            Write-Verbose "gather: Win32_BaseBoard failed: $_"
        }
        try {
            $product = Get-CimInstance -ClassName Win32_ComputerSystemProduct -ErrorAction Stop
            if ($product.UUID) { $data['UUID'] = ([string]$product.UUID).Trim() }
        } catch {
            Write-Verbose "gather: Win32_ComputerSystemProduct failed: $_"
        }
        try {
            $net = Get-CimInstance -ClassName Win32_NetworkAdapterConfiguration `
                -Filter 'IPEnabled = True' -ErrorAction Stop
            $macs = @($net | ForEach-Object { ConvertTo-RdtMacAddress $_.MACAddress } | Where-Object { $_ } | Select-Object -Unique)
            if ($macs.Count) {
                $data['MacAddress'] = $macs[0]
                for ($i = 0; $i -lt $macs.Count; $i++) {
                    $data[('MacAddress{0:000}' -f ($i + 1))] = $macs[$i]
                }
            }
            foreach ($adapter in @($net)) {
                if (-not $data.Contains('IPAddress')) {
                    $v4 = @($adapter.IPAddress | Where-Object { $_ -match '^\d{1,3}(\.\d{1,3}){3}$' })
                    if ($v4.Count -gt 0) { $data['IPAddress'] = [string]$v4[0] }
                }
                if (-not $data.Contains('DefaultGateway')) {
                    $gw = @($adapter.DefaultIPGateway | Where-Object { $_ })
                    if ($gw.Count -gt 0) { $data['DefaultGateway'] = [string]$gw[0] }
                }
            }
        } catch {
            Write-Verbose "gather: Win32_NetworkAdapterConfiguration failed: $_"
        }
    }

    if (-not $data.Contains('OSVersion')) {
        # ZTIGather reports OSVersion=WinPE inside PE.
        $data['OSVersion'] = if ((Get-RdtCurrentPhase) -eq 'WinPE') { 'WinPE' } else { [Environment]::OSVersion.Version.ToString() }
    }
    if (-not $data.Contains('OSCurrentVersion') -and $data['OSVersion'] -ne 'WinPE') {
        $data['OSCurrentVersion'] = [string]$data['OSVersion']
    }
    $data['Architecture'] = if ($SkipCim) { ConvertTo-RdtArchitecture ([string][Runtime.InteropServices.RuntimeInformation]::OSArchitecture) } else { Get-RdtTargetArchitecture }

    $vars = New-RdtVariableTable -Initial $data
    if ($null -ne $Overrides) {
        foreach ($key in $Overrides.Keys) {
            $vars[[string]$key] = [string]$Overrides[$key]
        }
    }
    return $vars
}

function Get-RdtWindowsFacts {
    <# What the running Windows is. WinPE, the old and the new Windows of one deployment differ in it. #>
    $facts = @{}
    try {
        $os = Get-CimInstance -ClassName Win32_OperatingSystem -ErrorAction Stop
        if ($os.Version) { $facts['OSCurrentVersion'] = ([string]$os.Version).Trim() }
        if ($null -ne $os.ProductType) {
            $isServer = [int]$os.ProductType -in 2, 3
            $facts['IsServerOS'] = if ($isServer) { 'True' } else { 'False' }
            $installType = [string](Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -Name InstallationType -ErrorAction SilentlyContinue)
            $facts['IsServerCoreOS'] = if ($isServer -and $installType -ieq 'Server Core') { 'True' } else { 'False' }
        }
    } catch {
        Write-Verbose "gather: Win32_OperatingSystem failed: $_"
    }
    $facts
}

function Update-RdtWindowsFacts {
    <# After a restart into another Windows the gathered facts are wrong. One that a rule, a machine record or a step set stays: it is not what was gathered. #>
    param([Parameter(Mandatory)]$Variables)
    $facts = Get-RdtWindowsFacts
    foreach ($name in $facts.Keys) {
        $now = Get-RdtVariable $Variables $name
        if (-not $now -or $now -ieq (Get-RdtVariable $Variables "RdtGathered$name")) { $Variables[$name] = $facts[$name] }
        $Variables["RdtGathered$name"] = $facts[$name]
    }
}

function ConvertTo-RdtMacAddress {
    param([string]$Address)
    $normal = ($Address.Trim() -replace '[:.\-]', '').ToUpperInvariant()
    if ($normal -match '^[0-9A-F]{12}$' -and $normal -notin @('000000000000', 'FFFFFFFFFFFF')) { return $normal }
    return ''
}

function Invoke-RdtGatherStep {
    param([hashtable]$Context)

    $data = Get-RdtGatherData
    $updated = 0
    foreach ($key in $data.Keys) {
        if (-not $Context.Variables.ContainsKey($key) -or -not $Context.Variables[$key]) {
            $Context.Variables[$key] = $data[$key]
            $updated++
        }
    }
    # The environment can change across a reboot; never keep a stale OSVersion.
    if (-not $Context.Simulate) { Update-RdtWindowsFacts $Context.Variables }
    if ($Context.Simulate -and $Context.Phase -eq 'WinPE') { $Context.Variables['OSVersion'] = 'WinPE' }
    elseif ($data['OSVersion']) { $Context.Variables['OSVersion'] = [string]$data['OSVersion'] }
    Write-RdtLog -Message "gather: $($data.Count) variable(s), $updated new" -Path $Context.LogPath
    return 0
}

function ConvertTo-RdtOsVersion {
    param([AllowNull()][AllowEmptyString()][string]$Version)

    $major = 32767
    $minor = 32767
    if ($Version) {
        $parts = $Version.Split('.')
        if ($parts.Count -ge 2) {
            $parsedMajor = 0
            $parsedMinor = 0
            if ([int]::TryParse($parts[0], [ref]$parsedMajor) -and
                [int]::TryParse($parts[1], [ref]$parsedMinor)) {
                $major = $parsedMajor
                $minor = $parsedMinor
            }
        }
    }
    [pscustomobject]@{ Major = $major; Minor = $minor }
}

function ConvertTo-RdtCimProperties {
    <# CIM takes a [datetime] for a DATETIME property, not the DMTF text the registry tattoo keeps. #>
    param($Properties)
    $out = @{}
    foreach ($key in $Properties.Keys) {
        $value = $Properties[$key]
        if ($value -is [string] -and $value -match '^(\d{14})\.\d{6}[+-]\d{3}$') {
            $value = [datetime]::ParseExact($Matches[1], 'yyyyMMddHHmmss', [cultureinfo]::InvariantCulture)
        }
        $out[$key] = $value
    }
    $out
}

function Test-RdtSecureBootCa {
    <# Whether a signer's issuer belongs to the chain SecureBootCA names ('2023': Windows UEFI CA 2023). #>
    param([string]$Issuer, [string]$Ca)
    if ($Ca -ne '2023') { return $true }
    $Issuer -match 'CN=Windows UEFI CA 2023'
}
