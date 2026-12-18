# Disk and volume inventory for target selection and the erase preview.

function Get-RdtBitLockerLockFacts {
    $volumes = @{}
    $known = $false
    try {
        foreach ($volume in Get-CimInstance -Namespace 'root/CIMV2/Security/MicrosoftVolumeEncryption' -ClassName Win32_EncryptableVolume -ErrorAction Stop) {
            $lock = Invoke-CimMethod -InputObject $volume -MethodName GetLockStatus -ErrorAction Stop
            if ($lock.ReturnValue -ne 0) { throw "GetLockStatus returned $($lock.ReturnValue)" }
            if ($lock.LockStatus -ne 1) { continue }
            $id = [string]$volume.DeviceID
            $letter = [string]$volume.DriveLetter
            if ($id) { $volumes[$id.TrimEnd('\')] = $true }
            if ($letter) { $volumes[$letter] = $true }
        }
        $known = $true
    } catch { Write-Verbose "disk inventory: BitLocker lock status unavailable: $_" }
    [pscustomobject]@{ Known = $known; Locked = $volumes }
}

function Get-RdtDiskFacts {
    # Win32 classes remain the fallback when the WinPE Storage provider is absent.
    try {
        $drives = @(Get-CimInstance -ClassName Win32_DiskDrive -ErrorAction Stop)
        $parts = @(Get-CimInstance -ClassName Win32_DiskPartition -ErrorAction Stop)
        $logical = @(Get-CimInstance -ClassName Win32_LogicalDisk -ErrorAction Stop)
        $maps = @(Get-CimInstance -ClassName Win32_LogicalDiskToPartition -ErrorAction Stop)
    } catch {
        Write-Verbose "disk inventory: disk/partition association lookup failed: $_"
        return
    }
    $storage = @{}; $paths = @{}; $volumes = @{}
    try {
        foreach ($disk in Get-CimInstance -Namespace 'root/Microsoft/Windows/Storage' -ClassName MSFT_Disk -ErrorAction Stop) {
            $storage[[int]$disk.Number] = $disk
        }
        foreach ($part in Get-CimInstance -Namespace 'root/Microsoft/Windows/Storage' -ClassName MSFT_Partition -ErrorAction Stop) {
            $paths["$($part.DiskNumber):$($part.Offset)"] = @($part.AccessPaths | Where-Object { $_ -like '\\?\Volume{*' })
        }
        foreach ($volume in Get-CimInstance -ClassName Win32_Volume -ErrorAction Stop) {
            $volumes[([string]$volume.DeviceID).TrimEnd('\')] = $volume
        }
    } catch { Write-Verbose "disk inventory: extended volume information unavailable: $_" }
    $locks = Get-RdtBitLockerLockFacts
    foreach ($disk in $drives) {
        $index = [int]$disk.Index
        $storageDisk = $storage[$index]
        $bus = if ($disk.PNPDeviceID -match '^USB(?:STOR)?\\' -or ($storageDisk -and $storageDisk.BusType -eq 7)) { 'USB' } else { [string]$disk.InterfaceType }
        $entries = @(foreach ($part in $parts | Where-Object DiskIndex -EQ $index) {
            $mapping = $maps | Where-Object { $_.Antecedent.DeviceID -eq $part.DeviceID } | Select-Object -First 1
            $letter = if ($mapping) { [string]$mapping.Dependent.DeviceID }
            $logicalDisk = if ($letter) { $logical | Where-Object DeviceID -EQ $letter | Select-Object -First 1 }
            $id = $paths["${index}:$($part.StartingOffset)"] | Select-Object -First 1
            if ($id) { $id = $id.TrimEnd('\') }
            $volume = if ($id) { $volumes[$id] }
            $locked = ($letter -and $locks.Locked.ContainsKey($letter)) -or ($id -and $locks.Locked.ContainsKey($id))
            $capacity = if ($volume) { $volume.Capacity } elseif ($logicalDisk) { $logicalDisk.Size }
            $free = if ($volume) { $volume.FreeSpace } elseif ($logicalDisk) { $logicalDisk.FreeSpace }
            [pscustomobject]@{
                Name = if ($letter) { $letter } elseif ($id) { $id } else { $part.DeviceID }
                Letter = $letter
                Label = if ($volume) { $volume.Label } elseif ($logicalDisk) { $logicalDisk.VolumeName }
                Size = $part.Size
                Used = if (-not $locked -and $null -ne $capacity -and $null -ne $free) { [math]::Max(0L, [int64]$capacity - [int64]$free) }
                Locked = $locked
                LockStatusKnown = $locks.Known -and ($letter -or $id)
                VolumeId = $id
            }
        })
        [pscustomobject]@{
            Index = $index; Bus = $bus; Model = [string]$disk.Model; Size = $disk.Size
            Identity = if ($disk.PNPDeviceID) { "$($disk.PNPDeviceID)|$($disk.SerialNumber)" }
            Letters = @($entries | ForEach-Object Letter | Where-Object { $_ })
            Volumes = $entries
        }
    }
    # A provider may expose locked, letterless BitLocker volumes without an owning partition path.
    # Keep these visible in the preview without assigning them to a guessed disk.
    foreach ($id in $locks.Locked.Keys | Where-Object { $_ -like '\\?\Volume{*' }) {
        if ($id -in @($paths.Values | ForEach-Object { $_ } | ForEach-Object { $_.TrimEnd('\') })) { continue }
        $drive = $volumes[$id]
        if ($drive -and $drive.DriveLetter -and $locks.Locked.ContainsKey([string]$drive.DriveLetter)) { continue }
        [pscustomobject]@{ Index = $null; Bus = ''; Model = ''; Size = $null; Letters = @(); Volumes = @(
            [pscustomobject]@{ Name = $id; Label = ''; Size = $null; Used = $null; Locked = $true; LockStatusKnown = $true }
        ) }
    }
}

function Get-RdtDiskPreview {
    param($Disk)
    $formatSize = { param($bytes) if ($null -eq $bytes) { 'unknown' } else {
            '{0} GiB' -f ([double]($bytes / 1GB)).ToString('0.##', [cultureinfo]::InvariantCulture)
        } }
    if ($null -ne $Disk.Index) { "Disk $($Disk.Index) $($Disk.Model) [$($Disk.Bus), $(& $formatSize $Disk.Size)]" }
    else { 'Volumes with an unknown disk' }
    if (-not $Disk.Volumes.Count) { '  No existing partitions found.' }
    foreach ($volume in $Disk.Volumes) {
        $label = if ($volume.Label) { " [$($volume.Label)]" } else { '' }
        $status = if ($volume.Locked) { ', BITLOCKER LOCKED' } elseif (-not $volume.LockStatusKnown) { ', BitLocker status unavailable' } else { '' }
        "  $($volume.Name)$label, $(& $formatSize $volume.Size) total, $(& $formatSize $volume.Used) used$status"
    }
}

function Select-RdtPartitionTarget {
    param($Variables, $Disks)
    $duplicate = $Disks | Where-Object { $null -ne $_.Index } | Group-Object -Property Index | Where-Object Count -GT 1
    if ($duplicate) { throw "The disk inventory contains duplicate disk numbers ($($duplicate.Name -join ', '))." }
    $root = Get-RdtVariable $Variables 'DeployRoot'
    $media = Get-RdtVariable $Variables 'ResourceRoot'
    $allowUsb = (Get-RdtVariable $Variables 'OSDAllowUsbDisk') -ieq 'YES'
    $requested = Get-RdtVariable $Variables 'OSDTargetDiskIndex'
    $legacy = Get-RdtVariable $Variables 'OSDDiskIndex'
    if (-not $requested -and $legacy -and $legacy -ne '0') { $requested = $legacy }
    if ($requested) {
        $index = 0
        if (-not [int]::TryParse($requested, [Globalization.NumberStyles]::None, [cultureinfo]::InvariantCulture, [ref]$index)) {
            throw "Invalid target disk index '$requested'."
        }
        $disk = $Disks | Where-Object { $null -ne $_.Index -and $_.Index -eq $index } | Select-Object -First 1
        if (-not $disk) { throw "Target disk $index is missing from the disk inventory." }
        $identity = Get-RdtVariable $Variables 'OSDTargetDiskIdentity'
        if ($identity -and $identity -ne $disk.PSObject.Properties['Identity']?.Value) {
            throw "Target disk $index has changed since the erase preview. Reopen deployment and select the target again."
        }
        $why = Test-RdtPartitionTarget -DiskIndex $index -Disks $Disks -DeployRoot $root -ResourceRoot $media -AllowUsb:$allowUsb
        if ($why) { throw $why }
        return $disk
    }
    $candidates = @($Disks | Where-Object { $null -ne $_.Index -and $_.Bus -ne 'USB' -and
            -not (Test-RdtPartitionTarget -DiskIndex $_.Index -Disks $Disks -DeployRoot $root -ResourceRoot $media) })
    if ($candidates.Count -ne 1) {
        throw "The internal target disk is ambiguous or unavailable ($($candidates.Count) candidates). Set OSDTargetDiskIndex to select a disk explicitly."
    }
    return $candidates[0]
}

function Get-RdtVolumeDiskIndex {
    param([string]$Drive)

    # WinPE CIM may omit the mounted EFI partition. Query the actual volume
    # device without requesting read or write access, or loading Storage cmdlets.
    if (-not ('RdtVolumeDisk' -as [type])) {
        Add-Type -Name RdtVolumeDisk -Namespace '' -UsingNamespace Microsoft.Win32.SafeHandles -MemberDefinition @'
[StructLayout(LayoutKind.Sequential)]
private struct DiskExtent {
    public uint DiskNumber;
    public long StartingOffset;
    public long ExtentLength;
}

[StructLayout(LayoutKind.Sequential)]
private struct VolumeExtent {
    public uint Count;
    public DiskExtent Extent;
}

[DllImport("kernel32.dll", EntryPoint = "CreateFileW", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
private static extern SafeFileHandle CreateFile(string path, uint access, uint share,
    IntPtr security, uint disposition, uint flags, IntPtr template);

[DllImport("kernel32.dll", SetLastError = true)]
private static extern bool DeviceIoControl(SafeFileHandle device, uint controlCode,
    IntPtr input, uint inputSize, out VolumeExtent output, uint outputSize,
    out uint returned, IntPtr overlapped);

public static uint? GetDiskNumber(string drive) {
    const uint OpenExisting = 3;
    const uint ShareReadWrite = 3;
    const uint VolumeGetVolumeDiskExtents = 0x00560000;
    using (var volume = CreateFile(@"\\.\" + drive, 0, ShareReadWrite, IntPtr.Zero,
        OpenExisting, 0, IntPtr.Zero)) {
        if (volume.IsInvalid) return null;
        uint size = (uint)Marshal.SizeOf<VolumeExtent>();
        if (!DeviceIoControl(volume, VolumeGetVolumeDiskExtents, IntPtr.Zero, 0,
            out var extent, size, out var returned, IntPtr.Zero)) return null;
        return returned == size && extent.Count == 1 ? extent.Extent.DiskNumber : (uint?)null;
    }
}
'@ -ErrorAction Stop
    }
    return [RdtVolumeDisk]::GetDiskNumber($Drive)
}

function Assert-RdtImageTarget {
    param($Variables, $Plan)

    $target = Select-RdtPartitionTarget -Variables $Variables -Disks @(Get-RdtDiskFacts)
    foreach ($drive in @($Plan.Destination, $Plan.BootDrive) | Select-Object -Unique) {
        if ($drive -notmatch '\A([A-Za-z]:)\\?\z') { throw "Invalid image target drive '$drive'." }
        $letter = $Matches[1].ToUpperInvariant()
        $owner = Get-RdtVolumeDiskIndex -Drive $letter
        if ($null -eq $owner -or $owner -ne $target.Index) {
            throw "Drive $letter could not be verified on selected disk $($target.Index)."
        }
        $reason = Test-RdtCleanDriveTarget -Drive $letter
        if ($reason) { throw $reason }
    }
}
