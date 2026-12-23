# Hardware inventory for the finish summary: what the PC is and what is in it. Reads only.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtHardwareFacts {
    <# What Windows or WinPE tells about the hardware. WinPE lacks some classes: a missing answer is $null. #>
    if (-not $IsWindows) { return @{} }
    $read = {
        param([string]$Class, [string]$Namespace = 'root/cimv2', [string]$Filter)
        $query = @{ ClassName = $Class; Namespace = $Namespace; ErrorAction = 'Stop'; OperationTimeoutSec = 15 }
        if ($Filter) { $query.Filter = $Filter }
        try { @(Get-CimInstance @query) }
        catch { Write-Verbose "hardware: $Class failed: $($_.Exception.Message)" }
    }
    $secureBoot = try { if (Confirm-SecureBootUEFI -ErrorAction Stop) { 'On' } else { 'Off' } } catch { 'Not available' }
    @{
        System     = & $read 'Win32_ComputerSystem'
        Firmware   = & $read 'Win32_BIOS'
        Enclosure  = & $read 'Win32_SystemEnclosure'
        Processor  = & $read 'Win32_Processor'
        Memory     = & $read 'Win32_PhysicalMemory'
        Disks      = & $read 'MSFT_PhysicalDisk' 'root/Microsoft/Windows/Storage'
        Drives     = & $read 'Win32_DiskDrive'
        Network    = & $read 'Win32_NetworkAdapter' 'root/cimv2' 'PhysicalAdapter = TRUE'
        Tpm        = & $read 'Win32_Tpm' 'root/CIMV2/Security/MicrosoftTpm'
        Battery    = & $read 'BatteryStaticData' 'root/wmi'
        Charge     = & $read 'BatteryFullChargedCapacity' 'root/wmi'
        Uefi       = Get-RdtFirmwareMode
        SecureBoot = $secureBoot
    }
}

function ConvertTo-RdtHardwareInventory {
    <# The inventory of the finish summary from the facts of Get-RdtHardwareFacts. #>
    param([Parameter(Mandatory)][hashtable]$Facts)
    $all = { param($name) @($Facts[$name] | Where-Object { $null -ne $_ }) }
    $of = { param($item, $name) if ($null -ne $item) { $item.PSObject.Properties[$name]?.Value } }
    $text = { param($item, $name) "$(& $of $item $name)".Trim() }
    $system = & $all 'System' | Select-Object -First 1
    $firmware = & $all 'Firmware' | Select-Object -First 1
    $processors = & $all 'Processor'
    $tpm = & $all 'Tpm' | Select-Object -First 1
    $sum = { param($items, $name) $total = 0L; foreach ($item in $items) { $total += [long](& $of $item $name) }; $total }

    $date = & $of $firmware 'ReleaseDate'
    $disks = & $all 'Disks'
    $diskList = if ($disks) {
        $bus = @{ 3 = 'ATA'; 7 = 'USB'; 8 = 'RAID'; 10 = 'SAS'; 11 = 'SATA'; 12 = 'SD'; 13 = 'MMC'; 14 = 'Virtual'; 15 = 'Virtual'; 17 = 'NVMe'; 19 = 'UFS' }
        $media = @{ 3 = 'HDD'; 4 = 'SSD'; 5 = 'SCM' }
        $health = @{ 0 = 'Healthy'; 1 = 'Warning'; 2 = 'Unhealthy' }
        foreach ($disk in $disks) {
            [ordered]@{ Model = & $text $disk 'FriendlyName'; SizeGB = [Math]::Round([double](& $of $disk 'Size') / 1e9)
                Bus = [string]$bus[[int](& $of $disk 'BusType')]; Media = [string]$media[[int](& $of $disk 'MediaType')]
                Health = [string]$health[[int](& $of $disk 'HealthStatus')]; Firmware = & $text $disk 'FirmwareVersion' }
        }
    } else {
        # WinPE without the storage component.
        foreach ($disk in (& $all 'Drives')) {
            [ordered]@{ Model = & $text $disk 'Model'; SizeGB = [Math]::Round([double](& $of $disk 'Size') / 1e9)
                Bus = & $text $disk 'InterfaceType'; Media = ''; Health = ''; Firmware = & $text $disk 'FirmwareRevision' }
        }
    }
    $batteries = & $all 'Battery'
    $design = & $sum $batteries 'DesignedCapacity'
    $full = & $sum (& $all 'Charge') 'FullChargedCapacity'
    $tpmVersion = ((& $text $tpm 'SpecVersion') -split ',')[0].Trim()
    [ordered]@{
        Manufacturer    = & $text $system 'Manufacturer'
        Model           = & $text $system 'Model'
        Sku             = & $text $system 'SystemSKUNumber'
        SerialNumber    = & $text $firmware 'SerialNumber'
        AssetTag        = & $text (& $all 'Enclosure' | Select-Object -First 1) 'SMBIOSAssetTag'
        FirmwareVersion = & $text $firmware 'SMBIOSBIOSVersion'
        FirmwareDate    = if ($date -is [datetime]) { $date.ToUniversalTime().ToString('yyyy-MM-dd') } else { '' }
        FirmwareType    = switch ([string]$Facts['Uefi']) { 'True' { 'UEFI' } 'False' { 'BIOS' } default { '' } }
        SecureBoot      = [string]$Facts['SecureBoot']
        Tpm             = if (-not $tpm) { 'None found' }
            elseif ((& $of $tpm 'IsEnabled_InitialValue') -and (& $of $tpm 'IsActivated_InitialValue')) { $tpmVersion } else { "$tpmVersion (turned off)" }
        Processor       = (& $text ($processors | Select-Object -First 1) 'Name') -replace '\s+', ' '
        Cores           = & $sum $processors 'NumberOfCores'
        Threads         = & $sum $processors 'NumberOfLogicalProcessors'
        MemoryMB        = [Math]::Round([double](& $of $system 'TotalPhysicalMemory') / 1MB)
        MemoryModules   = @(foreach ($module in (& $all 'Memory')) {
                [ordered]@{ Slot = & $text $module 'DeviceLocator'; SizeMB = [Math]::Round([double](& $of $module 'Capacity') / 1MB); Speed = [int](& $of $module 'Speed') } })
        Disks           = @($diskList)
        Network         = @(foreach ($adapter in (& $all 'Network')) {
                [ordered]@{ Name = & $text $adapter 'Name'; Mac = ConvertTo-RdtMacAddress (& $text $adapter 'MACAddress') } })
        # Milliwatt hours. The driver of some batteries reports no design value.
        Battery         = if ($batteries -or $full) {
            [ordered]@{ DesignMWh = $design; FullMWh = $full
                HealthPercent = if ($design -gt 0 -and $full -gt 0) { [Math]::Min(100, [Math]::Round(100 * $full / $design)) } else { $null } }
        } else { $null }
    }
}

function Get-RdtHardwareInventory {
    <# $null when the rules turn it off (HardwareInventory=NO). An inventory never fails a deployment. #>
    param([Parameter(Mandatory)]$Variables, [string]$LogPath)
    if ((Get-RdtVariable $Variables 'HardwareInventory') -ieq 'NO') { return $null }
    try { ConvertTo-RdtHardwareInventory -Facts (Get-RdtHardwareFacts) }
    catch {
        Write-RdtLog -Message "hardware inventory: $($_.Exception.Message)" -Level WARN -Path $LogPath
        $null
    }
}
