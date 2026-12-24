# Disk and volume inventory for target selection and the erase preview.

function Get-RdtBitLockerLockFacts {
    $volumes = @{}
    $known = $false
    try {
        foreach ($volume in Get-CimInstance -Namespace 'root/CIMV2/Security/MicrosoftVolumeEncryption' -ClassName Win32_EncryptableVolume -OperationTimeoutSec 20 -ErrorAction Stop) {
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
    # With a limit: on some PCs the storage provider of Windows PE never answers, and the wizard would never open.
    try {
        foreach ($disk in Get-CimInstance -Namespace 'root/Microsoft/Windows/Storage' -ClassName MSFT_Disk -OperationTimeoutSec 20 -ErrorAction Stop) {
            $storage[[int]$disk.Number] = $disk
        }
        foreach ($part in Get-CimInstance -Namespace 'root/Microsoft/Windows/Storage' -ClassName MSFT_Partition -OperationTimeoutSec 20 -ErrorAction Stop) {
            $paths["$($part.DiskNumber):$($part.Offset)"] = @($part.AccessPaths | Where-Object { $_ -like '\\?\Volume{*' })
        }
        foreach ($volume in Get-CimInstance -ClassName Win32_Volume -OperationTimeoutSec 20 -ErrorAction Stop) {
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

function Get-RdtRequestedDiskIndex {
    <#
        OSDTargetDiskIndex (the OS disk choice), else OSDDiskIndex unless it is the legacy step default 0, which does not choose a disk.
        -Step: a partition step's own non-zero OSDDiskIndex (a data disk) comes first.
    #>
    param($Variables, [switch]$Step)
    $requested = Get-RdtVariable $Variables 'OSDTargetDiskIndex'
    $legacy = Get-RdtVariable $Variables 'OSDDiskIndex'
    $index = 0
    if ($legacy -and [int]::TryParse("$legacy".Trim(), [Globalization.NumberStyles]::None, [cultureinfo]::InvariantCulture, [ref]$index) -and $index -eq 0) { $legacy = '' }
    if ($requested -and -not ($Step -and $legacy)) { return $requested }
    return $legacy
}

function Select-RdtPartitionTarget {
    <# -Step: see Get-RdtRequestedDiskIndex. -DiskIndex with -DiskIdentity: a recorded disk (the OS disk a partition step wrote). #>
    param($Variables, $Disks, [switch]$Step, [string]$DiskIndex, [string]$DiskIdentity)
    $duplicate = $Disks | Where-Object { $null -ne $_.Index } | Group-Object -Property Index | Where-Object Count -GT 1
    if ($duplicate) { throw "The disk inventory contains duplicate disk numbers ($($duplicate.Name -join ', '))." }
    $root = Get-RdtVariable $Variables 'DeployRoot'
    $media = Get-RdtVariable $Variables 'ResourceRoot'
    $mediaOwners = Get-RdtDeploymentMediaOwners -DeployRoot $root -ResourceRoot $media -Disks $Disks
    $allowUsb = (Get-RdtVariable $Variables 'OSDAllowUsbDisk') -ieq 'YES'
    $requested = $DiskIndex
    if (-not $requested) {
        $requested = Get-RdtRequestedDiskIndex $Variables -Step:$Step
        # The erase preview identity belongs to the OS disk choice, not to a data disk a step names.
        # Compared as numbers: '01' and '1' select the same disk.
        $osIndex = Get-RdtVariable $Variables 'OSDTargetDiskIndex'
        $a = 0; $b = 0; $style = [Globalization.NumberStyles]::None; $invariant = [cultureinfo]::InvariantCulture
        if ($requested -eq $osIndex -or ([int]::TryParse("$requested", $style, $invariant, [ref]$a) -and
                [int]::TryParse("$osIndex", $style, $invariant, [ref]$b) -and $a -eq $b)) {
            $DiskIdentity = Get-RdtVariable $Variables 'OSDTargetDiskIdentity'
        }
    }
    if ($requested) {
        $index = 0
        if (-not [int]::TryParse($requested, [Globalization.NumberStyles]::None, [cultureinfo]::InvariantCulture, [ref]$index)) {
            throw "Invalid target disk index '$requested'."
        }
        $disk = $Disks | Where-Object { $null -ne $_.Index -and $_.Index -eq $index } | Select-Object -First 1
        if (-not $disk) { throw "Target disk $index is missing from the disk inventory." }
        if ($DiskIdentity -and $DiskIdentity -ne $disk.PSObject.Properties['Identity']?.Value) {
            throw "Target disk $index has changed since the erase preview. Reopen deployment and select the target again."
        }
        $why = Test-RdtPartitionTarget -DiskIndex $index -Disks $Disks -MediaOwners $mediaOwners -AllowUsb:$allowUsb
        if ($why) { throw $why }
        return $disk
    }
    $candidates = @($Disks | Where-Object { $null -ne $_.Index -and $_.Bus -ne 'USB' -and
            -not (Test-RdtPartitionTarget -DiskIndex $_.Index -Disks $Disks -MediaOwners $mediaOwners) })
    if ($candidates.Count -ne 1) {
        throw "The internal target disk is ambiguous or unavailable ($($candidates.Count) candidates). Set OSDTargetDiskIndex to select a disk explicitly."
    }
    return $candidates[0]
}

function Assert-RdtMediaOffVolumes {
    <# A refresh keeps the disk, so only the volumes it rewrites must not hold the deployment media. #>
    param($Variables, [string[]]$Drives)
    $media = @('DeployRoot', 'ResourceRoot' | ForEach-Object { Get-RdtVariable $Variables $_ } | Where-Object { $_ })
    if (-not $media) { return }
    $targets = @($Drives | Where-Object { $_ } | ForEach-Object { Get-RdtVolumeRoot ($_.TrimEnd('\') + '\') })
    foreach ($path in $media) {
        if ($path -match '\A\\\\(?![?.]\\)') { continue } # A network share is on no local volume.
        # Also the volume the path starts on: a link or mount folder there to other media is deleted by CleanDrive.
        foreach ($root in (Get-RdtVolumeRoot $path), (Get-RdtVolumeRoot ([IO.Path]::GetPathRoot($path)))) {
            if (-not $root) { throw "Cannot verify which volume holds the deployment media ($path)." }
            $normRoot = if ($root -match '^[A-Za-z]:\\$' -or $root.EndsWith('}\')) { $root } else { $root.TrimEnd('\') + '\' }
            if ($targets -contains $normRoot) { throw "The deployment media ($path) is on a volume this refresh rewrites." }
        }
    }
}

function Get-RdtVolumeRoot {
    param([string]$Path)
    Initialize-RdtVolumeDiskApi
    return [RdtVolumeDisk]::ResolveVolumeRoot($Path)
}

function Get-RdtDeploymentMediaOwners {
    param([string]$DeployRoot, [string]$ResourceRoot, $Disks)

    $owners = @{}
    foreach ($path in @($DeployRoot, $ResourceRoot) | Where-Object { $_ } | Select-Object -Unique) {
        # Also the volume the path starts on: erasing it removes the mount folder or link that leads to the media.
        foreach ($start in @($path, [IO.Path]::GetPathRoot($path)) | Where-Object { $_ } | Select-Object -Unique) {
            $owner = Get-RdtDeploymentRootDiskIndex -Path $start
            if ($null -eq $owner) { continue } # Verified network, optical or RAM media.
            if ($owner -notin @($Disks | ForEach-Object Index)) {
                throw "Cannot verify which disk holds the deployment media ($path). Disk $owner is missing from the inventory."
            }
            $owners[[int]$owner] = $path
        }
    }
    return $owners
}

function Get-RdtDeploymentRootDiskIndex {
    param([string]$Path)

    if ($Path -match '\A\\\\(?:\?\\UNC\\|(?![?.]\\))[^\\]+\\[^\\]+(?:\\|\z)') { return }
    if ($Path -match '\A[A-Za-z]:\z') { $Path += '\' }
    if ($Path -match '\A(?:[A-Za-z]:\\|\\\\\?\\Volume\{[0-9a-f-]{36}\}\\)') {
        Initialize-RdtVolumeDiskApi
        $volume = [RdtVolumeDisk]::ResolveVolumeRoot($Path)
        if ($volume) {
            $owner = Get-RdtVolumeDiskIndex -Drive $volume.TrimEnd('\')
            if ($null -ne $owner) { return $owner }
            if ($volume.StartsWith('\\?\UNC\') -or [RdtVolumeDisk]::GetDriveType($volume) -in 4, 5, 6) { return }
        }
    }
    throw "Cannot verify which disk holds the deployment media ($Path)."
}

function Initialize-RdtVolumeDiskApi {
    # WinPE can lack the Storage provider or omit EFI volumes from CIM.
    if ('RdtVolumeDisk' -as [type]) { return }
    Add-Type -Name RdtVolumeDisk -Namespace '' -UsingNamespace Microsoft.Win32.SafeHandles,System.Text,System.Collections.Generic -MemberDefinition @'
private const uint OpenExisting = 3;
private const uint ShareReadWriteDelete = 7;
private const uint BackupSemantics = 0x02000000;
private static readonly Guid EfiType = new Guid("c12a7328-f81f-11d2-ba4b-00a0c93ec93b");

[StructLayout(LayoutKind.Sequential)]
public struct DiskExtent {
    public uint DiskNumber;
    public long StartingOffset;
    public long ExtentLength;
}

[StructLayout(LayoutKind.Sequential)]
private struct VolumeExtent {
    public uint Count;
    public DiskExtent Extent;
}

[StructLayout(LayoutKind.Sequential)]
private struct GptLayout {
    public Guid DiskId;
    public long StartingUsableOffset;
    public long UsableLength;
    public uint MaxPartitionCount;
}

[StructLayout(LayoutKind.Sequential)]
private struct GptPartition {
    public Guid Type;
    public Guid Id;
    public ulong Attributes;
    [MarshalAs(UnmanagedType.ByValArray, SizeConst = 36)]
    public ushort[] Name;
}

[StructLayout(LayoutKind.Sequential)]
private struct Partition {
    public uint Style;
    public long StartingOffset;
    public long Length;
    public uint Number;
    public byte RewritePartition;
    public byte IsServicePartition;
    public GptPartition Gpt;
}

[StructLayout(LayoutKind.Sequential)]
private struct DriveLayout {
    public uint Style;
    public uint Count;
    public GptLayout Gpt;
    public Partition FirstPartition;
}

public class EfiPartition {
    public uint Number;
    public long Offset;
}

[DllImport("kernel32.dll", EntryPoint = "CreateFileW", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
private static extern SafeFileHandle CreateFile(string path, uint access, uint share,
    IntPtr security, uint disposition, uint flags, IntPtr template);

[DllImport("kernel32.dll", EntryPoint = "GetFinalPathNameByHandleW", CharSet = CharSet.Unicode, ExactSpelling = true)]
private static extern uint GetFinalPathNameByHandle(SafeFileHandle file, StringBuilder path, uint size, uint flags);

[DllImport("kernel32.dll", EntryPoint = "GetVolumePathNameW", CharSet = CharSet.Unicode, ExactSpelling = true)]
private static extern bool GetVolumePathName(string path, StringBuilder root, uint size);

[DllImport("kernel32.dll", EntryPoint = "GetDriveTypeW", CharSet = CharSet.Unicode, ExactSpelling = true)]
public static extern uint GetDriveType(string root);

[DllImport("kernel32.dll", SetLastError = true)]
private static extern bool DeviceIoControl(SafeFileHandle device, uint controlCode,
    IntPtr input, uint inputSize, out VolumeExtent output, uint outputSize,
    out uint returned, IntPtr overlapped);

[DllImport("kernel32.dll", SetLastError = true)]
private static extern bool DeviceIoControl(SafeFileHandle device, uint controlCode,
    IntPtr input, uint inputSize, IntPtr output, uint outputSize,
    out uint returned, IntPtr overlapped);

private static SafeFileHandle Open(string path, uint flags = 0) {
    return CreateFile(path, 0, ShareReadWriteDelete, IntPtr.Zero, OpenExisting, flags, IntPtr.Zero);
}

public static string ResolveVolumeRoot(string path) {
    using (var file = Open(path, BackupSemantics)) {
        if (file.IsInvalid) return null;
        var finalPath = new StringBuilder(32768);
        // The GUID form resolves directory mount points and followed reparse
        // points. Optical, remote and RAM volumes can require the DOS form.
        const uint VolumeNameGuid = 1;
        uint length = GetFinalPathNameByHandle(file, finalPath, (uint)finalPath.Capacity, VolumeNameGuid);
        if (length > 0 && length < finalPath.Capacity) {
            string value = finalPath.ToString();
            int rootEnd = value.IndexOf('}');
            if (value.StartsWith(@"\\?\Volume{", StringComparison.OrdinalIgnoreCase) && rootEnd >= 0)
                return value.Substring(0, rootEnd + 1) + @"\";
        }
        length = GetFinalPathNameByHandle(file, finalPath, (uint)finalPath.Capacity, 0);
        if (length == 0 || length >= finalPath.Capacity) return null;
        var root = new StringBuilder(32768);
        return GetVolumePathName(finalPath.ToString(), root, (uint)root.Capacity) ? root.ToString() : null;
    }
}

public static DiskExtent? GetVolumeExtent(string drive) {
    const uint VolumeGetVolumeDiskExtents = 0x00560000;
    string device = drive.StartsWith(@"\\?\", StringComparison.Ordinal) ? drive : @"\\.\" + drive;
    using (var volume = Open(device)) {
        if (volume.IsInvalid) return null;
        uint size = (uint)Marshal.SizeOf<VolumeExtent>();
        if (!DeviceIoControl(volume, VolumeGetVolumeDiskExtents, IntPtr.Zero, 0,
            out var extent, size, out var returned, IntPtr.Zero)) return null;
        return returned == size && extent.Count == 1 ? extent.Extent : (DiskExtent?)null;
    }
}

public static EfiPartition[] GetEfiPartitions(int diskNumber) {
    const uint DiskGetDriveLayoutEx = 0x00070050;
    const int GptStyle = 1;
    const int InsufficientBuffer = 122;
    const int MoreData = 234;
    using (var disk = Open(@"\\.\PhysicalDrive" + diskNumber)) {
        if (disk.IsInvalid) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        for (int length = 32768; length <= 1048576; length *= 2) {
            IntPtr buffer = Marshal.AllocHGlobal(length);
            try {
                if (!DeviceIoControl(disk, DiskGetDriveLayoutEx, IntPtr.Zero, 0, buffer, (uint)length,
                    out var returned, IntPtr.Zero)) {
                    int error = Marshal.GetLastWin32Error();
                    if (error == InsufficientBuffer || error == MoreData) continue;
                    throw new System.ComponentModel.Win32Exception(error);
                }
                int first = Marshal.OffsetOf<DriveLayout>(nameof(DriveLayout.FirstPartition)).ToInt32();
                int size = Marshal.SizeOf<Partition>();
                int count = Marshal.ReadInt32(buffer, sizeof(int));
                if (returned < first || count < 0 || count > (returned - first) / size)
                    throw new InvalidOperationException("The disk returned an invalid partition table.");
                var esp = new List<EfiPartition>();
                if (Marshal.ReadInt32(buffer) != GptStyle) return esp.ToArray();
                for (int index = 0; index < count; index++) {
                    var part = Marshal.PtrToStructure<Partition>(IntPtr.Add(buffer, first + index * size));
                    if (part.Style == GptStyle && part.Gpt.Type == EfiType && part.Number != 0)
                        esp.Add(new EfiPartition { Number = part.Number, Offset = part.StartingOffset });
                }
                return esp.ToArray();
            } finally { Marshal.FreeHGlobal(buffer); }
        }
        throw new InvalidOperationException("The disk partition table exceeds the supported size.");
    }
}
'@ -ErrorAction Stop
}

function Get-RdtVolumeExtent {
    param([string]$Drive)
    Initialize-RdtVolumeDiskApi
    return [RdtVolumeDisk]::GetVolumeExtent($Drive)
}

function Get-RdtVolumeDiskIndex {
    param([string]$Drive)
    $extent = Get-RdtVolumeExtent -Drive $Drive
    if ($null -ne $extent) { return $extent.DiskNumber }
}

function Get-RdtEfiPartitions {
    param([int]$DiskIndex)
    Initialize-RdtVolumeDiskApi
    [RdtVolumeDisk]::GetEfiPartitions($DiskIndex)
}

function Test-RdtEfiVolume {
    param([string]$Drive, [int]$DiskIndex)
    $extent = Get-RdtVolumeExtent -Drive $Drive
    return $null -ne $extent -and $extent.DiskNumber -eq $DiskIndex -and
        $extent.StartingOffset -in @(Get-RdtEfiPartitions -DiskIndex $DiskIndex | ForEach-Object Offset)
}

function Resolve-RdtRefreshBootDrive {
    param([string]$WindowsDrive)

    $reason = Test-RdtCleanDriveTarget -Drive $WindowsDrive
    if ($reason) { throw $reason }
    # A refresh keeps the disk that holds Windows; it selects no erase target.
    $windows = Get-RdtVolumeExtent -Drive $WindowsDrive
    if ($null -eq $windows) { throw "Could not find the disk of Windows drive $WindowsDrive. Set BootPartitionDrive." }
    $target = [pscustomobject]@{ Index = $windows.DiskNumber }
    $efi = @(Get-RdtEfiPartitions -DiskIndex $target.Index)
    if ($efi.Count -ne 1 -or $efi[0].Offset -eq $windows.StartingOffset) {
        throw "Could not identify a unique EFI System Partition separate from Windows on selected disk $($target.Index)."
    }
    foreach ($existing in [System.IO.DriveInfo]::GetDrives()) {
        $letter = $existing.Name.Substring(0, 2)
        $extent = Get-RdtVolumeExtent -Drive $letter
        if ($null -ne $extent -and $extent.DiskNumber -eq $target.Index -and $extent.StartingOffset -eq $efi[0].Offset) {
            return $letter
        }
    }

    $drive = Get-RdtAvailableDrives | Select-Object -Last 1
    if (-not $drive) { throw 'No drive letter is available for the EFI System Partition.' }
    $scriptPath = Join-Path ([System.IO.Path]::GetTempPath()) ('rdt-esp-' + [guid]::NewGuid().ToString('N') + '.txt')
    try {
        @("SELECT DISK $($target.Index)", "SELECT PARTITION $($efi[0].Number)", "ASSIGN LETTER=$($drive[0])", 'EXIT') |
            Set-Content -LiteralPath $scriptPath -Encoding ascii -ErrorAction Stop
        & diskpart.exe /s $scriptPath *> $null
        if ($LASTEXITCODE -ne 0) { throw "DiskPart could not mount the EFI System Partition on selected disk $($target.Index)." }
    } finally { Remove-Item -LiteralPath $scriptPath -Force -ErrorAction SilentlyContinue }
    $missing = Wait-RdtVolumes -Drives @($drive) -TimeoutSeconds 30
    if ($missing) { throw "EFI System Partition drive $drive was not ready after DiskPart." }
    $extent = Get-RdtVolumeExtent -Drive $drive
    if ($null -eq $extent -or $extent.DiskNumber -ne $target.Index -or $extent.StartingOffset -ne $efi[0].Offset) {
        throw "Drive $drive could not be verified as the EFI System Partition on selected disk $($target.Index)."
    }
    return $drive
}

function Resolve-RdtBiosSystemDrive {
    <# Drive of the active partition on the disk that holds Windows: the BIOS system partition a refresh keeps. #>
    param([string]$WindowsDrive)

    # The disk the BIOS boots Windows from, not the erase-target selection: a refresh usually names no target disk.
    $windows = Get-RdtVolumeExtent -Drive $WindowsDrive
    if ($null -eq $windows) { throw "Could not find the disk of Windows drive $WindowsDrive. Set BootPartitionDrive." }
    $target = [pscustomobject]@{ Index = $windows.DiskNumber }
    $active = @(Get-CimInstance -ClassName Win32_DiskPartition -Filter "DiskIndex = $($target.Index)" -ErrorAction Stop | Where-Object BootPartition)
    if ($active.Count -ne 1) {
        throw "Could not identify a unique active partition on Windows disk $($target.Index). Set BootPartitionDrive."
    }
    foreach ($existing in [System.IO.DriveInfo]::GetDrives()) {
        $letter = $existing.Name.Substring(0, 2)
        $extent = Get-RdtVolumeExtent -Drive $letter
        if ($null -ne $extent -and $extent.DiskNumber -eq $target.Index -and $extent.StartingOffset -eq $active[0].StartingOffset) {
            return $letter
        }
    }
    throw "The active partition on Windows disk $($target.Index) has no drive letter. Set BootPartitionDrive."
}

function Assert-RdtImageTarget {
    param($Variables, $Plan)

    $windows = ([string]$Plan.Destination).TrimEnd('\')
    $target = if ((Get-RdtVariable $Variables 'DeploymentType') -ieq 'REFRESH') {
        # A refresh keeps the disk that holds Windows; the checks below still verify both drives on it.
        $owner = Get-RdtVolumeDiskIndex -Drive $windows
        if ($null -eq $owner) { throw "Could not find the disk of Windows drive $windows." }
        Assert-RdtMediaOffVolumes -Variables $Variables -Drives @($Plan.Destination, $Plan.BootDrive)
        [pscustomobject]@{ Index = $owner }
    } else {
        # The disk of the step that created the Windows volume, not a data disk partitioned later.
        Select-RdtPartitionTarget -Variables $Variables -Disks @(Get-RdtDiskFacts) `
            -DiskIndex (Get-RdtVariable $Variables 'RdtOSDiskIndex') -DiskIdentity (Get-RdtVariable $Variables 'RdtOSDiskIdentity')
    }
    $boot = ([string]$Plan.BootDrive).TrimEnd('\')
    $uefi = (Get-RdtVariable $Variables 'IsUEFI') -ieq 'TRUE'
    if ($uefi -and $windows -ieq $boot) {
        throw "The UEFI boot drive $boot must be distinct from the Windows volume."
    }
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
    if ($uefi -and -not (Test-RdtEfiVolume -Drive $boot -DiskIndex $target.Index)) {
        throw "Drive $boot is not a verified EFI System Partition on selected disk $($target.Index)."
    }
    if ($uefi -and (Test-RdtEfiVolume -Drive $windows -DiskIndex $target.Index)) {
        throw "The Windows drive $windows must be distinct from the EFI System Partition."
    }
}
