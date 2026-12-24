Write-Host "`n-- Target inventory, requirements and wizard --"
$targetDisks = @(
    [pscustomobject]@{ Index = 0; Bus = 'NVMe'; Letters = @('C:'); Model = 'SSD'; Size = 100GB; Volumes = @(
            [pscustomobject]@{ Name = 'C:'; Label = 'Data'; Size = 60GB; Used = 10GB; Locked = $false; LockStatusKnown = $true }
            [pscustomobject]@{ Name = 'Partition #2'; Label = ''; Size = 5GB; Used = $null; Locked = $true; LockStatusKnown = $true }
        ) }
    [pscustomobject]@{ Index = 1; Bus = 'SATA'; Letters = @('D:'); Model = 'SSD 2'; Size = 100GB; Volumes = @() }
    [pscustomobject]@{ Index = 2; Bus = 'USB'; Letters = @('E:'); Model = 'USB'; Size = 20GB; Volumes = @() }
)
$ambiguous = & $mod { param($disks) try { Select-RdtPartitionTarget -Variables @{ OSDDiskIndex = '0' } -Disks $disks } catch { $_.Exception.Message } } $targetDisks
Assert-Contains $ambiguous 'ambiguous' 'legacy step default disk 0 does not disambiguate internal disks'
$refusal = & $mod { param($inventory)
    function Get-RdtDiskFacts { $inventory }
    function Invoke-RdtCommandPlan { throw 'The destructive action was reached.' }
    function diskpart.exe { throw 'The destructive action was reached.' }
    if (Get-Command diskpart.exe | Where-Object CommandType -NE Function) { throw 'diskpart.exe is not faked: stopping before a real launch.' }
    try { Invoke-RdtPartitionDisk -Context @{ Variables = @{ OSDDiskIndex = '0' }; LogPath = ''; Simulate = $false } 6>$null }
    catch { $_.Exception.Message }
} $targetDisks
Assert-Contains $refusal 'ambiguous' 'the real partition entry point throws before calling DiskPart when no target is clear'
$zero = & $mod { param($disks) Select-RdtPartitionTarget -Variables @{ OSDTargetDiskIndex = '0' } -Disks $disks } $targetDisks
Assert-Equal 0 $zero.Index 'explicit int zero is a valid target'
$changedDisk = & $mod { param($disks) try {
        Select-RdtPartitionTarget -Variables @{ OSDTargetDiskIndex = '0'; OSDTargetDiskIdentity = 'previewed-disk' } -Disks $disks
    } catch { $_.Exception.Message } } $targetDisks
Assert-Contains $changedDisk 'changed since the erase preview' 'an explicit wizard selection is bound to the previewed disk'
$paddedStep = & $mod { param($disks) try {
        Select-RdtPartitionTarget -Variables @{ OSDDiskIndex = '01'; OSDTargetDiskIndex = '1'; OSDTargetDiskIdentity = 'previewed-disk' } -Disks $disks -Step
    } catch { $_.Exception.Message } } $targetDisks
Assert-Contains $paddedStep 'changed since the erase preview' "a step's OSDDiskIndex=01 names the wizard's disk 1 and keeps its preview identity"
$mountedMedia = & $mod { param($disks) try {
        function Get-RdtDeploymentRootDiskIndex { param($Path) switch ($Path) { 'D:\Mount\Media' { 1 } 'D:\' { 0 } } }
        Select-RdtPartitionTarget -Variables @{ OSDTargetDiskIndex = '0'; DeployRoot = 'D:\Mount\Media' } -Disks $disks
    } catch { $_.Exception.Message } } $targetDisks
Assert-Contains $mountedMedia 'deployment media' 'the disk holding the mount folder of the media is protected as well as the media disk'
$unique = & $mod { param($disks)
    function Get-RdtDeploymentRootDiskIndex { 0 }
    Select-RdtPartitionTarget -Variables @{ ResourceRoot = 'D:\Mount\Deploy' } -Disks $disks
} $targetDisks
Assert-Equal 1 $unique.Index 'the local resource disk and USB disk are excluded from auto-selection'
$empty = & $mod { try { Select-RdtPartitionTarget -Variables @{ OSDTargetDiskIndex = '0' } -Disks @() } catch { $_.Exception.Message } }
Assert-Contains $empty 'missing' 'missing inventory prevents explicit erasure'
$diskPreview = & $mod { param($disk) (Get-RdtDiskPreview $disk) -join "`n" } $zero
Assert-Contains $diskPreview '60 GiB total, 10 GiB used' 'erase preview includes volume usage'
Assert-Contains $diskPreview 'BITLOCKER LOCKED' 'erase preview identifies a locked volume even without a letter'
$diskTargets = & $mod { param($disks)
    function Get-RdtDeploymentRootDiskIndex { 2 }
    Get-RdtWizardDiskTargets -Variables @{ DeployRoot = 'E:\Media' } -Disks $disks
} $targetDisks
Assert-Contains $diskTargets.Notice[0] 'BitLocker locked' 'wizard warns before disk selection'
Assert-Contains $diskTargets.Choices[2].DisabledReason 'deployment media' 'wizard shows why the media disk cannot be selected'
foreach ($legacyZero in @('00', ' 0')) {
    $legacyAmbiguous = & $mod { param($disks, $value) try { Select-RdtPartitionTarget -Variables @{ OSDDiskIndex = $value } -Disks $disks } catch { $_.Exception.Message } } $targetDisks $legacyZero
    Assert-Contains $legacyAmbiguous 'ambiguous' "legacy disk zero written as '$legacyZero' does not disambiguate internal disks"
}
$legacyDefault = & $mod { param($disks) Get-RdtWizardDiskTargets -Variables @{ OSDDiskIndex = '0' } -Disks $disks } $targetDisks
Assert-Equal 0 @($legacyDefault.Choices | Where-Object Default).Count 'wizard does not preselect a disk from the legacy default disk 0'
$explicitDefault = & $mod { param($disks) Get-RdtWizardDiskTargets -Variables @{ OSDTargetDiskIndex = '0' } -Disks $disks } $targetDisks
Assert-Equal '0' (@($explicitDefault.Choices | Where-Object Default).Value -join ',') 'wizard preselects an explicit OSDTargetDiskIndex=0'

$wipeCases = @(
    @{ Variables = @{ OSDDiskIndex = '0' }; Error = 'ambiguous' }
    @{ Variables = @{ OSDTargetDiskIndex = '*' }; Error = 'Invalid target disk index' }
    @{ Variables = @{ OSDTargetDiskIndex = '4' }; Error = 'missing' }
    @{ Variables = @{ OSDTargetDiskIndex = '0'; DeployRoot = 'D:\Mount\Deploy' }; Error = 'deployment media' }
    @{ Variables = @{ OSDTargetDiskIndex = '2'; ResourceRoot = 'E:\Media'; OSDAllowUsbDisk = 'YES' }; Error = 'deployment media' }
    @{ Variables = @{ OSDTargetDiskIndex = '2' }; Error = 'USB disk' }
    @{ Variables = @{ OSDTargetDiskIndex = '0'; ResourceRoot = 'F:\Media' }; Error = 'Cannot verify which disk' }
    @{ Variables = @{ OSDTargetDiskIndex = '0'; OSDTargetDiskIdentity = 'previewed-disk' }; Error = 'changed since the erase preview' }
)
foreach ($case in $wipeCases) {
    $failure = & $mod { param($inventory, $variables)
        function Get-RdtDiskFacts { $inventory }
        function Get-RdtDeploymentRootDiskIndex {
            param($Path)
            switch ($Path) {
                'D:\Mount\Deploy' { 0 }
                'D:\' { 0 }
                'E:\Media' { 2 }
                'E:\' { 2 }
                default { throw "Cannot verify which disk holds the deployment media ($Path)." }
            }
        }
        function Get-RdtMockCim { @([pscustomobject]@{ DeviceID = 'F:'; DriveType = 3 }) }
        Set-Alias -Scope Local -Name Get-CimInstance -Value Get-RdtMockCim
        function Invoke-RdtCommandPlan { throw 'The destructive action was reached.' }
        function format.exe { throw 'The destructive action was reached.' }
        if (Get-Command format.exe | Where-Object CommandType -NE Function) { throw 'format.exe is not faked: stopping before a real format.' }
        try { Invoke-RdtWipeDisk -Context @{ Variables = $variables; LogPath = ''; Simulate = $false } 6>$null }
        catch { $_.Exception.Message }
    } $targetDisks (@{ WipeDisk = 'TRUE' } + $case.Variables)
    Assert-Contains $failure $case.Error "the real wipe entry point refuses unsafe targets: $($case.Error)"
}

$wipeCommands = @(& $mod { param($inventory)
    function Get-RdtDiskFacts { $inventory }
    function Get-RdtDeploymentRootDiskIndex { param($Path) if ($Path -eq 'E:\Media') { 2 } }
    function Get-RdtMockCim {
        foreach ($letter in @('C:', 'D:', 'E:', 'X:', 'Z:')) { [pscustomobject]@{ DeviceID = $letter; DriveType = 3 } }
        [pscustomobject]@{ DeviceID = 'F:'; DriveType = 5 }
    }
    Set-Alias -Scope Local -Name Get-CimInstance -Value Get-RdtMockCim
    function Invoke-RdtCommandPlan { param($Commands) $Commands }
    function format.exe { throw 'The destructive action was reached.' }
    if (Get-Command format.exe | Where-Object CommandType -NE Function) { throw 'format.exe is not faked: stopping before a real format of C:.' }
    Invoke-RdtWipeDisk -Context @{ Variables = @{ WipeDisk = 'TRUE'; OSDTargetDiskIndex = '0'; DeployRoot = 'F:\Media'; ResourceRoot = 'E:\Media' }; LogPath = ''; Simulate = $false } 6>$null
} $targetDisks)
Assert-Equal 1 $wipeCommands.Count 'wipe generates exactly one command for the fixed volume on the selected disk'
Assert-Equal 'format.exe C: /fs:ntfs /p:3 /Y' "$($wipeCommands[0].Program) $($wipeCommands[0].Arguments -join ' ')" 'wipe preserves format options and sends a literal drive letter'

$duplicateOwner = try {
    Get-RdtWipeDiskPlan -Variables @{ WipeDisk = 'TRUE'; OSDTargetDiskIndex = '0' } -Disks ($targetDisks + @(
        [pscustomobject]@{ Index = 3; Bus = 'SATA'; Letters = @('C:') }
    )) -Drives @([pscustomobject]@{ DeviceID = 'C:'; DriveType = 3 })
} catch { $_.Exception.Message }
Assert-Contains $duplicateOwner 'unique disk for volume C:' 'wipe refuses a volume with multiple disk owners'
$duplicateIndex = try {
    Get-RdtWipeDiskPlan -Variables @{ WipeDisk = 'TRUE'; OSDTargetDiskIndex = '0' } -Disks ($targetDisks + @($targetDisks[0]))
} catch { $_.Exception.Message }
Assert-Contains $duplicateIndex 'duplicate disk numbers' 'wipe refuses an inventory with duplicate disk numbers'

$repaired = Get-RdtPartitionPlan -Variables @{
    IsUEFI = 'TRUE'; OSDPartitionStyle = 'MBR'; OSDPartitions = '3'
    OSDPartitions0Bootable = 'TRUE'; OSDPartitions0VolumeName = 'System Reserved'; OSDPartitions0Size = '499'; OSDPartitions0SizeUnits = 'MB'
    OSDPartitions1VolumeLetterVariable = 'OSDisk'; OSDPartitions1Size = '99'; OSDPartitions1SizeUnits = '%'
    OSDPartitions2Type = 'Recovery'; OSDPartitions2Size = '100'
} -DiskSizeMB 100000 -AvailableDrives @('C:', 'D:', 'E:', 'F:')
Assert-Equal 'GPT' $repaired.PartitionStyle 'UEFI with MBR selects GPT'
Assert-True $repaired.CorrectedLayout 'the planner reports the firmware conflict'
Assert-Contains $repaired.Script 'CREATE PARTITION EFI Size=300' 'GPT repair provisions a 4Kn-compatible ESP'
Assert-Contains $repaired.Script 'FS=FAT32' 'the new EFI partition uses FAT32'
Assert-Contains $repaired.Script 'CREATE PARTITION MSR Size=16' 'GPT repair provisions an MSR'
Assert-True (-not ($repaired.Lines -contains 'ACTIVE')) 'GPT layout contains no MBR active flag'
Assert-Equal 'F:' $repaired.BootDrive 'BCDBoot receives the esp drive'
Assert-Equal 'D:' $repaired.AssignedVariables['OSDisk'] 'GPT preserves the Windows target variable'
$singlePartition = Get-RdtPartitionPlan -Variables @{ IsUEFI = 'TRUE'; OSDPartitionStyle = 'MBR'; OSDPartitions = '1'; OSDPartitions0Bootable = 'TRUE' } -DiskSizeMB 10000 -AvailableDrives @('C:', 'D:', 'E:')
Assert-True ([bool]$singlePartition.AssignedVariables['OSDisk']) 'GPT repair exports Windows destination on formerly combined boot and OS partitions'

$legacyDestination = @{ OSDTargetDiskIndex = '1'; OSDisk = 'C:'; IsUEFI = 'TRUE'; OSDPartitionStyle = 'MBR'
    OSDPartitions = '1'; ImageFile = 'install.wim'; OSDPartitions0VolumeLetterVariable = 'DestinationOSDriveLetter' }
$legacyPlan = Get-RdtPartitionPlan -Variables $legacyDestination -DiskSizeMB 100000 -AvailableDrives @('E:', 'F:', 'G:')
Assert-Equal 'SELECT DISK 1' $legacyPlan.Lines[0] 'UEFI correction keeps the selected disk'
Assert-Equal 'F:' $legacyPlan.AssignedVariables['DestinationOSDriveLetter'] 'legacy Windows destination is exported'
Assert-Equal 'F:' $legacyPlan.AssignedVariables['OSDisk'] 'an unambiguous legacy Windows export replaces a stale OSDisk'
Assert-True ($legacyPlan.Lines -contains 'ASSIGN LETTER=G') 'DiskPart assigns the EFI volume a single-letter argument'
$legacyDestination['OSDPartitions0VolumeLetterVariable'] = 'DestinationDrive'
$alternatePlan = Get-RdtPartitionPlan -Variables $legacyDestination -DiskSizeMB 100000 -AvailableDrives @('E:', 'F:', 'G:')
Assert-Equal 'F:' $alternatePlan.AssignedVariables['OSDisk'] 'DestinationDrive also updates OSDisk'
$legacyDestination['OSDPartitions0VolumeLetterVariable'] = 'WindowsVolume'
$customPlan = Get-RdtPartitionPlan -Variables $legacyDestination -DiskSizeMB 100000 -AvailableDrives @('E:', 'F:', 'G:')
Assert-Equal 'F:' $customPlan.AssignedVariables['WindowsVolume'] 'GPT correction preserves the custom Windows export'
Assert-Equal 'F:' $customPlan.AssignedVariables['OSDisk'] 'the assigned Windows partition also provides OSDisk'
$fractionalLayout = @{
    IsUEFI = 'TRUE'; OSDPartitionStyle = 'MBR'; OSDPartitions = '2'
    OSDPartitions0Size = '19680.5'; OSDPartitions0SizeUnits = 'MB'; OSDPartitions1Type = 'Recovery'
}
$fractionalFailure = try {
    Get-RdtPartitionPlan -Variables $fractionalLayout -DiskSizeMB 20000.75 -AvailableDrives @('C:', 'D:', 'E:', 'F:')
} catch { $_.Exception.Message }
Assert-Contains $fractionalFailure 'does not fit' 'GPT planning rejects insufficient space after flooring disk capacity'
$fractionalPlan = Get-RdtPartitionPlan -Variables $fractionalLayout -DiskSizeMB 20001.75 -AvailableDrives @('C:', 'D:', 'E:', 'F:')
Assert-Equal 1 @($fractionalPlan.Lines | Where-Object { $_ -eq 'CREATE PARTITION PRIMARY' }).Count 'a fitting GPT layout has only one remainder partition'
$nativeOverflow = try {
    Get-RdtPartitionPlan -Variables @{ OSDPartitionStyle = 'GPT'; OSDPartitions = '2'; OSDPartitions0Size = '19998.5'; OSDPartitions0SizeUnits = 'MB' } -DiskSizeMB 20000.75 -AvailableDrives @('C:', 'D:')
} catch { $_.Exception.Message }
Assert-Contains $nativeOverflow 'does not fit' 'a fixed partition that does not fit never becomes a second remainder partition'
$afterRest = try {
    Get-RdtPartitionPlan -Variables @{ OSDPartitionStyle = 'GPT'; OSDPartitions = '2'; OSDPartitions1Type = 'Recovery'; OSDPartitions1Size = '500'; OSDPartitions1SizeUnits = 'MB' } -DiskSizeMB 100000 -AvailableDrives @('C:', 'D:')
} catch { $_.Exception.Message }
Assert-Contains $afterRest 'takes the rest' 'a partition after a 100% partition is rejected: the disk has no space left for it'
$logical = Get-RdtPartitionPlan -Variables @{ OSDPartitionStyle = 'MBR'; OSDPartitions = '2'; OSDPartitions0Type = 'Extended'; OSDPartitions1Type = 'Logical' } -DiskSizeMB 100000 -AvailableDrives @('C:', 'D:')
Assert-True ($logical.Lines -contains 'CREATE PARTITION LOGICAL') 'a logical partition still fits inside an extended partition that takes the rest of the disk'
$zeroSize = try { ConvertTo-RdtPartitionSizeMB '0.5' 'MB' 2000 } catch { $_.Exception.Message }
Assert-Contains $zeroSize 'rounds down to 0 MB' 'a fixed size below 1 MB is rejected instead of emitting Size=0'
foreach ($cleanCase in @(@{ Folder = $true; Error = 'could not delete Q:\Windows' }, @{ Folder = $false; Error = 'file is locked' })) {
    $cleanFailure = & $mod { param($testCase)
        function Test-RdtCleanDriveTarget { '' }
        function Test-RdtMockPath { $true }
        function Get-RdtMockChildItem { param($LiteralPath, [switch]$Directory, [switch]$File, [switch]$Force)
            if ($Directory) { if ($testCase.Folder) { [pscustomobject]@{ FullName = 'Q:\Windows' } } } else { 'Q:\pagefile.sys' } }
        function Remove-RdtMockItem { [CmdletBinding()] param([Parameter(ValueFromPipeline)]$InputObject, [string]$LiteralPath, [switch]$Recurse, [switch]$Force) process { Write-Error 'file is locked' } }
        Set-Alias -Scope Local -Name Test-Path -Value Test-RdtMockPath
        Set-Alias -Scope Local -Name Get-ChildItem -Value Get-RdtMockChildItem
        Set-Alias -Scope Local -Name Remove-Item -Value Remove-RdtMockItem
        function cmd.exe { }
        function takeown.exe { }
        function icacls.exe { }
        if (Get-Command cmd.exe, takeown.exe, icacls.exe, Test-Path, Get-ChildItem, Remove-Item | Where-Object CommandType -NotIn Function, Alias) {
            throw 'A CleanDrive call is not faked: stopping before it reaches a real volume.'
        }
        try { Clear-RdtTargetDrive -Context @{ Simulate = $false; LogPath = ''; Variables = @{} } -Drive 'Q:\' 6>$null; '' } catch { $_.Exception.Message }
    } $cleanCase
    Assert-Contains $cleanFailure $cleanCase.Error "CleanDrive fails instead of leaving a partly cleaned target: $($cleanCase.Error)"
}
foreach ($key in $legacyPlan.AssignedVariables.Keys) { $legacyDestination[$key] = $legacyPlan.AssignedVariables[$key] }
$legacyDestination['BootPartitionDrive'] = $legacyPlan.BootDrive
$legacyApply = Get-RdtApplyImagePlan -Variables $legacyDestination -WinPE
Assert-Equal 'F:\' $legacyApply.Destination 'DISM applies to the newly assigned Windows volume'
Assert-Equal 'G:' $legacyApply.BootDrive 'BCDBoot uses the assigned EFI volume'

$applyCases = @(
    @{ Windows = 'C:'; Boot = 'G:'; Error = 'Drive C: could not be verified on selected disk 1.'; Calls = '' }
    @{ Windows = 'F:'; Boot = 'C:'; Error = 'Drive C: could not be verified on selected disk 1.'; Calls = '' }
    @{ Windows = 'F:'; Boot = 'H:'; Error = 'Drive H: could not be verified on selected disk 1.'; Calls = '' }
    @{ Windows = 'F:'; Boot = 'F:'; Error = 'The UEFI boot drive F: must be distinct from the Windows volume.'; Calls = '' }
    @{ Windows = 'F:'; Boot = 'I:'; Error = 'Drive I: is not a verified EFI System Partition on selected disk 1.'; Calls = '' }
    @{ Windows = 'F:'; Boot = 'G:'; MoveAfterClean = $true; Error = 'Drive F: could not be verified on selected disk 1.'; Calls = 'clean F:\' }
    @{ Windows = 'F:'; Boot = 'G:'; Error = ''; Calls = 'clean F:\,dism F:' }
)
foreach ($case in $applyCases) {
    $result = & $mod { param($testCase)
        $calls = [System.Collections.Generic.List[string]]::new()
        function Get-RdtInstallImageIssues { [pscustomobject]@{ Reasons = @() } }
        function Get-RdtDiskFacts {
            [pscustomobject]@{ Index = 0; Bus = 'SATA'; Letters = @('C:') }
            [pscustomobject]@{ Index = 1; Bus = 'SATA'; Letters = @('F:') }
        }
        function Get-RdtVolumeDiskIndex {
            param($Drive)
            switch ($Drive) {
                'C:' { 0 }
                'F:' { if ($testCase['MoveAfterClean'] -and $calls.Count) { 0 } else { 1 } }
                'G:' { 1 } # Windows' partition inventory can omit the mounted EFI letter.
                'I:' { 1 }
            }
        }
        function Test-RdtEfiVolume { param($Drive, $DiskIndex) $Drive -eq 'G:' -and $DiskIndex -eq 1 }
        function Clear-RdtTargetDrive {
            param($Context, $Drive)
            if ($Context.Simulate) { throw 'Expected to test the real apply path.' }
            $calls.Add("clean $Drive")
        }
        function Invoke-RdtCommandPlan {
            param($Commands)
            $calls.Add("dism $(($Commands[0].Arguments | Where-Object { $_ -like '/ApplyDir:*' }) -replace '^/ApplyDir:')")
            return 1
        }
        $failure = try {
            [void](Invoke-RdtNativeStep -Handler apply -Context @{ Phase = 'WinPE'; Simulate = $false; LogPath = ''; Variables = @{
                ImageFile = 'install.wim'; IsUEFI = 'TRUE'; OSDTargetDiskIndex = '1'
                OSDisk = $testCase.Windows; BootPartitionDrive = $testCase.Boot
            } } 6>$null)
            ''
        } catch { $_.Exception.Message }
        [pscustomobject]@{ Error = $failure; Calls = $calls -join ',' }
    } $case
    Assert-Equal $case.Error $result.Error "WinPE validates Windows $($case.Windows) and EFI $($case.Boot)"
    Assert-Equal $case.Calls $result.Calls 'only verified volumes reach CleanDrive and DISM'
}

$refreshPlan = & $mod {
    function Resolve-RdtRefreshBootDrive { param($WindowsDrive) if ($WindowsDrive -eq 'F:') { 'S:' } }
    Get-RdtApplyImagePlan -Variables @{ DeploymentType = 'REFRESH'; IsUEFI = 'TRUE'; OSDisk = 'F:'; ImageFile = 'install.wim' } -WinPE -ResolveRefreshBoot
}
Assert-Equal 'S:' $refreshPlan.BootDrive 'UEFI refresh plans use the verified existing ESP without an explicit assignment'
Assert-True ($refreshPlan.Commands[1].Arguments -contains 'S:') 'BCDBoot receives the discovered ESP drive'
$ambiguousEsp = & $mod {
    function Get-RdtDiskFacts { [pscustomobject]@{ Index = 1; Bus = 'SATA'; Letters = @('F:') } }
    function Get-RdtVolumeExtent { [pscustomobject]@{ DiskNumber = 1; StartingOffset = 100 } }
    function Get-RdtEfiPartitions { @([pscustomobject]@{ Offset = 1 }, [pscustomobject]@{ Offset = 2 }) }
    function diskpart.exe { throw 'Mounting an ambiguous ESP is unsafe.' }
    if (Get-Command diskpart.exe | Where-Object CommandType -NE Function) { throw 'diskpart.exe is not faked: stopping before a real launch.' }
    try { Resolve-RdtRefreshBootDrive -WindowsDrive 'F:' } catch { $_.Exception.Message }
}
Assert-Contains $ambiguousEsp 'unique EFI System Partition' 'UEFI refresh refuses an ambiguous ESP before mounting a volume'
$biosRefresh = & $mod {
    function Resolve-RdtBiosSystemDrive { 'C:' }
    Get-RdtApplyImagePlan -Variables @{ DeploymentType = 'REFRESH'; OSDisk = 'F:'; ImageFile = 'install.wim' } -WinPE -ResolveRefreshBoot
}
Assert-Equal 'C:' $biosRefresh.BootDrive 'BIOS refresh targets the active System Reserved partition, not the Windows volume'
Assert-True ($biosRefresh.Commands[2].Arguments -contains 'C:') 'BCDBoot receives the active system partition on BIOS refresh'
$ambiguousActive = & $mod {
    function Get-RdtVolumeExtent { [pscustomobject]@{ DiskNumber = 1; StartingOffset = 5 } }
    function Get-RdtMockCim { [pscustomobject]@{ BootPartition = $true; StartingOffset = 1 }; [pscustomobject]@{ BootPartition = $true; StartingOffset = 2 } }
    Set-Alias -Scope Local -Name Get-CimInstance -Value Get-RdtMockCim
    try { Resolve-RdtBiosSystemDrive -WindowsDrive 'F:' } catch { $_.Exception.Message }
}
Assert-Contains $ambiguousActive 'unique active partition' 'BIOS refresh refuses a disk without one active partition'
$activeDrive = & $mod {
    function Get-RdtMockCim { [pscustomobject]@{ BootPartition = $false; StartingOffset = 1 }; [pscustomobject]@{ BootPartition = $true; StartingOffset = 2 } }
    Set-Alias -Scope Local -Name Get-CimInstance -Value Get-RdtMockCim
    function Get-RdtVolumeExtent { [pscustomobject]@{ DiskNumber = 1; StartingOffset = 2 } }
    Resolve-RdtBiosSystemDrive -WindowsDrive 'F:'
}
Assert-Equal ([System.IO.DriveInfo]::GetDrives()[0].Name.Substring(0, 2)) $activeDrive 'BIOS refresh returns the mounted drive of the active partition'
$windowsDisk = & $mod {
    # Two internal disks and a target index naming the data disk: the boot disk is still the one that holds Windows.
    function Get-RdtDiskFacts { throw 'a refresh must not need an erase-target selection' }
    function Get-RdtVolumeExtent { [pscustomobject]@{ DiskNumber = 0; StartingOffset = 7 } }
    function Get-RdtMockCim { param($ClassName, $Filter) $script:biosFilter = $Filter; [pscustomobject]@{ BootPartition = $true; StartingOffset = 7 } }
    Set-Alias -Scope Local -Name Get-CimInstance -Value Get-RdtMockCim
    $null = Resolve-RdtBiosSystemDrive -WindowsDrive 'C:'
    $script:biosFilter
}
Assert-Equal 'DiskIndex = 0' $windowsDisk 'BIOS refresh reads the active partition of the Windows disk, not the selected target disk'
$uefiRefresh = & $mod {
    # Two internal disks and no target index: the ESP is looked up on the disk that holds Windows.
    function Get-RdtDiskFacts { throw 'a refresh must not need an erase-target selection' }
    function Test-RdtCleanDriveTarget { }
    function Get-RdtVolumeExtent { param($Drive) [pscustomobject]@{ DiskNumber = 0; StartingOffset = $(if ($Drive -eq 'S:') { 1 } else { 100 }) } }
    function Get-RdtEfiPartitions { param($DiskIndex) if ($DiskIndex -eq 0) { [pscustomobject]@{ Offset = 1; Number = 1 } } }
    function Get-RdtAvailableDrives { 'S:' }
    function Wait-RdtVolumes { }
    function diskpart.exe { $global:LASTEXITCODE = 0 }
    if (Get-Command diskpart.exe | Where-Object CommandType -NE Function) { throw 'diskpart.exe is not faked: stopping before a real ESP mount.' }
    Resolve-RdtRefreshBootDrive -WindowsDrive 'F:'
}
Assert-Equal 'S:' $uefiRefresh 'UEFI refresh finds the ESP on the Windows disk, not on the selected or an ambiguous target disk'
$refreshTarget = & $mod {
    function Get-RdtDiskFacts { throw 'a refresh must not need an erase-target selection' }
    function Get-RdtVolumeDiskIndex { 0 }
    function Test-RdtCleanDriveTarget { }
    function Test-RdtEfiVolume { param($Drive, $DiskIndex) $Drive -eq 'S:' -and $DiskIndex -eq 0 }
    try { Assert-RdtImageTarget -Variables @{ DeploymentType = 'REFRESH'; IsUEFI = 'TRUE'; OSDTargetDiskIndex = '1' } -Plan @{ Destination = 'F:\'; BootDrive = 'S:' }; 'ok' } catch { $_.Exception.Message }
}
Assert-Equal 'ok' $refreshTarget 'a refresh verifies its drives on the Windows disk even when the target index names a data disk'
$refreshMedia = & $mod {
    function Get-RdtVolumeDiskIndex { 0 }
    function Test-RdtCleanDriveTarget { }
    function Test-RdtEfiVolume { param($Drive, $DiskIndex) $Drive -eq 'S:' }
    # F:\Linked is a mount folder on the Windows volume for media on E:.
    function Get-RdtVolumeRoot { param($Path) '\\?\Volume{' + $(if ($Path -like 'F:\Linked*') { 'E' } else { $Path.Substring(0, 1).ToUpperInvariant() }) + '}\' }
    foreach ($root in 'F:\Media', 'D:\Media', '\\server\deploy', 'F:\Linked\Media') {
        try { Assert-RdtImageTarget -Variables @{ DeploymentType = 'REFRESH'; IsUEFI = 'TRUE'; DeployRoot = $root } -Plan @{ Destination = 'F:\'; BootDrive = 'S:' }; 'ok' } catch { $_.Exception.Message }
    }
}
Assert-Contains $refreshMedia[0] 'this refresh rewrites' 'a refresh refuses deployment media on the Windows volume it rewrites'
Assert-Equal 'ok' $refreshMedia[1] 'a refresh keeps deployment media on another volume of the Windows disk'
Assert-Equal 'ok' $refreshMedia[2] 'a refresh from a network share needs no volume check'
Assert-Contains $refreshMedia[3] 'this refresh rewrites' 'a refresh refuses deployment media reached through a folder on the Windows volume it cleans'

$oldCulture = [cultureinfo]::CurrentCulture
$oldUiCulture = [cultureinfo]::CurrentUICulture
try {
    foreach ($locale in @('en-US', 'de-DE', 'fr-FR', 'ja-JP', 'ar-SA')) {
        [cultureinfo]::CurrentCulture = [cultureinfo]::GetCultureInfo($locale)
        [cultureinfo]::CurrentUICulture = [cultureinfo]::GetCultureInfo($locale)
        Assert-Equal 1250 (ConvertTo-RdtPartitionSizeMB '1.25' 'GB' 2000) "partition decimals are invariant under $locale"
        foreach ($unit in @('%', 'PERCENT')) {
            $badPercent = try { ConvertTo-RdtPartitionSizeMB '100.1' $unit 2000 } catch { $_.Exception.Message }
            Assert-Contains $badPercent 'cannot exceed 100 percent' "$unit values over 100 fail under $locale"
        }
        $validated = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; DriveSizeMB = '3400.5'; ImageSizeMultiplier = '2.5' } -Facts @{ ImageWimSizeMB = '100.5' }
        Assert-Equal 9807 $validated.Failures[0].Code "fractional configuration enforces refresh size under $locale"
        $date = & $mod { (ConvertTo-RdtCimProperties @{ Date = '20261217120908.000000+000' }).Date }
        Assert-Equal 2026 $date.Year "CIM date uses the intended year under $locale"
        Assert-Equal 17 $date.Day "CIM date uses the intended day under $locale"
    }
} finally {
    [cultureinfo]::CurrentCulture = $oldCulture
    [cultureinfo]::CurrentUICulture = $oldUiCulture
}

$targetFixture = Join-Path $temp 'target-features'
$targetControl = Join-Path $targetFixture 'Control'
New-Item -ItemType Directory -Path $targetControl -Force | Out-Null
Set-Content -LiteralPath (Join-Path $targetControl 'Machines.xml') -Value @'
<machines>
  <machine guid="{serial}"><Description>PC A</Description><SerialNumber>A</SerialNumber></machine>
  <machine guid="{dock}"><Description>PC B</Description><MACAddress>00-11-22-33-44-55</MACAddress></machine>
</machines>
'@
$ambiguousRecord = & $mod { param($root) try {
        Get-RdtMachineRecord -ControlRoot $root -Variables @{ SerialNumber = 'A'; MACAddress = '0011.2233.4455' }
    } catch { $_.Exception.Message } } $targetControl
Assert-Contains $ambiguousRecord 'Conflicting Machines.xml records' 'multiple identity matches stop automatic machine assignment'
$identity = & $mod { param($root) Get-RdtMachineRecord -ControlRoot $root -Variables @{
        SerialNumber = 'A'; MACAddress = '001122334455'; MachineMacDenyList = '00:11:22:33:44:55'
    } } $targetControl
Assert-Equal '{serial}' $identity.Guid 'shared dock exclusion leaves the serial match'

$targetTs = Join-Path $targetControl 'target.xml'
Set-Content -LiteralPath $targetTs -Value '<sequence minimumTpmVersion="2.0" />'
$noTpm = & $mod { param($path) Get-RdtTaskSequenceTargetStatus -Variables @{} -TaskSequencePath $path -TpmVersion '1.2' } $targetTs
Assert-Contains $noTpm.Reasons[0] 'requires TPM 2.0' 'sequence TPM requirement rejects older TPM hardware'
$hasTpm = & $mod { param($path) Get-RdtTaskSequenceTargetStatus -Variables @{} -TaskSequencePath $path -TpmVersion '2.0' } $targetTs
Assert-Equal 0 $hasTpm.Reasons.Count 'sequence TPM requirement accepts matching hardware'
Set-Content -LiteralPath $targetTs -Value '<sequence><globalVarList><variable name="MinimumTpmVersion">1.2</variable></globalVarList></sequence>'
$unknownTpm = & $mod { param($path) Get-RdtTaskSequenceTargetStatus -Variables @{} -TaskSequencePath $path -TpmVersion '' } $targetTs
Assert-Contains $unknownTpm.Reasons[0] 'could not be verified' 'a TPM requirement fails when the TPM cannot be verified'

$targetWim = Join-Path $targetFixture 'install.wim'
Set-Content -LiteralPath $targetWim -Value 'test image probe fixture'
$badArch = & $mod { param($wim) Get-RdtInstallImageIssues -Variables @{ ImageFile = $wim; ImageIndex = '2' } -TargetArchitecture 'x64' -Probe { 'ARM64' } } $targetWim
Assert-True $badArch.ArchitectureMismatch 'image architecture is checked at the selected image index'
$noWim = & $mod { param($root) Get-RdtInstallImageIssues -Variables @{ ImageFile = Join-Path $root 'missing.wim' } -TargetArchitecture 'x64' -Probe { throw 'probe should not run' } } $targetFixture
Assert-Contains $noWim.Reasons[0] 'missing or inaccessible' 'missing images carry an availability reason'

$targetWizardVars = @{ SkipWindowsUpdate = 'YES'; SkipDriverSelection = 'YES'; MandatoryApplications001 = '{a}' }
$targetChoices = @([pscustomobject]@{ Value = 'UNAVAILABLE'; Label = 'Unavailable'; DisabledReason = 'Missing image' })
$targetApps = @([pscustomobject]@{ Value = '{a}'; Label = 'Required App' }, [pscustomobject]@{ Value = '{b}'; Label = 'Optional App' })
$targetPanes = @(Get-RdtWizardPanes -Variables $targetWizardVars -TaskSequences $targetChoices -Applications $targetApps)
$targetForm = @(& $mod { param($v, $p) Get-RdtWizardFormModel -Variables $v -Panes $p } $targetWizardVars $targetPanes)
Assert-Equal 'ChoiceList' ($targetForm | ForEach-Object Fields | Where-Object Name -EQ 'TaskSequenceID').Kind 'unavailable images use an independently styled choice list'
Assert-True ($targetForm | ForEach-Object Fields | Where-Object Name -EQ 'Applications').Choices[0].Mandatory 'required applications are identified in the form model'
$targetErrors = @(& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ TaskSequenceID = 'UNAVAILABLE'; Applications = @() } } $targetWizardVars $targetPanes)
Assert-Contains $targetErrors[0] 'Missing image' 'wizard cannot submit a disabled image'
[void](& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ Applications = @() } } $targetWizardVars $targetPanes)
Assert-Equal '{a}' $targetWizardVars['MandatoryApplications001'] 'editing optional applications cannot remove mandatory applications'

Set-Content -LiteralPath (Join-Path $targetControl 'Applications.xml') -Value @'
<applications>
  <application guid="{a}"><Name>Required App</Name></application>
  <application guid="{b}"><Name>Optional App</Name></application>
  <application guid="{p}"><Name>Customer Profile</Name><Dependency>{q}</Dependency><Dependency>{a}</Dependency></application>
  <application guid="{q}"><Name>Nested Profile</Name><Dependency>{b}</Dependency></application>
</applications>
'@
$targetCatalog = & $mod { param($root) Get-RdtWizardChoices -DeployRoot $root } $targetFixture
$selectedProfile = $targetCatalog.Profiles | Where-Object Value -EQ '{p}'
Assert-Equal 'Optional App,Required App' ($selectedProfile.Details -join ',') 'profile preview unfolds nested application bundles in order'

# Two Format-and-Partition steps through the real step path: each step's OSDDiskIndex default is applied.
$twoDiskSteps = @{
    Data = '<step type="SMS_TaskSequence_PartitionDiskAction" name="Data disk"><defaultVarList>' +
        '<variable name="OSDDiskIndex" property="DiskIndex">1</variable><variable name="OSDPartitionStyle" property="PartitionStyle">GPT</variable>' +
        '<variable name="OSDPartitions" property="Partitions">1</variable><variable name="OSDPartitions0Type">Primary</variable>' +
        '<variable name="OSDPartitions0FileSystem">NTFS</variable><variable name="OSDPartitions0Bootable">FALSE</variable>' +
        '<variable name="OSDPartitions0Size">100</variable><variable name="OSDPartitions0SizeUnits">%</variable>' +
        '<variable name="OSDPartitions0VolumeName">Data</variable><variable name="OSDPartitions0VolumeLetterVariable">DataDrive</variable>' +
        '</defaultVarList><action>cscript.exe "%SCRIPTROOT%\ZTIDiskpart.wsf"</action></step>'
    OS = '<step type="SMS_TaskSequence_PartitionDiskAction" name="OS disk"><defaultVarList>' +
        '<variable name="OSDDiskIndex" property="DiskIndex">0</variable><variable name="OSDPartitionStyle" property="PartitionStyle">GPT</variable>' +
        '<variable name="OSDPartitions" property="Partitions">2</variable><variable name="OSDPartitions0Type">EFI</variable>' +
        '<variable name="OSDPartitions0FileSystem">FAT32</variable><variable name="OSDPartitions0Bootable">TRUE</variable>' +
        '<variable name="OSDPartitions0Size">499</variable><variable name="OSDPartitions0SizeUnits">MB</variable>' +
        '<variable name="OSDPartitions0VolumeName">Boot</variable><variable name="OSDPartitions0VolumeLetterVariable"></variable>' +
        '<variable name="OSDPartitions1Type">Primary</variable><variable name="OSDPartitions1FileSystem">NTFS</variable>' +
        '<variable name="OSDPartitions1Bootable">FALSE</variable><variable name="OSDPartitions1Size">100</variable>' +
        '<variable name="OSDPartitions1SizeUnits">%</variable><variable name="OSDPartitions1VolumeName">OS</variable>' +
        '<variable name="OSDPartitions1VolumeLetterVariable">OSDisk</variable></defaultVarList><action>cscript.exe "%SCRIPTROOT%\ZTIDiskpart.wsf"</action></step>'
}
$twoDiskInventory = @(
    [pscustomobject]@{ Index = 0; Bus = 'NVMe'; Letters = @(); Model = 'OS SSD'; Size = 100GB; Identity = 'disk-0'; Volumes = @() }
    [pscustomobject]@{ Index = 1; Bus = 'SATA'; Letters = @(); Model = 'Data HDD'; Size = 200GB; Identity = 'disk-1'; Volumes = @() }
)
$twoDiskSteps.OS1 = $twoDiskSteps.OS.Replace('property="DiskIndex">0<', 'property="DiskIndex">1<')
$twoDiskSteps.Data0 = $twoDiskSteps.Data.Replace('property="DiskIndex">1<', 'property="DiskIndex">0<')
$runTwoDisks = { param([string[]]$Order, [hashtable]$Initial, $Inventory = $twoDiskInventory)
    & $mod { param($inventory, [string]$xml, $initial)
        $erased = [Collections.Generic.List[string]]::new()
        function Get-RdtDiskFacts { $inventory }
        function Get-RdtFirmwareMode { 'TRUE' }
        function Get-RdtAvailableDrives { 'C:', 'D:', 'E:', 'W:' }
        function Get-RdtDeploymentRootDiskIndex { throw 'No deployment media is configured in this fixture.' }
        function Wait-RdtVolumes { @() }
        function Write-RdtProgress { }
        function Send-RdtMonitorEvent { }
        function Invoke-RdtCommandPlan { param($Commands) $erased.Add((Get-Content -LiteralPath $Commands[0].Arguments[1] -TotalCount 1)); 0 }
        function diskpart.exe { throw 'The destructive action was reached.' }
        if (Get-Command diskpart.exe | Where-Object CommandType -NE Function) { throw 'diskpart.exe is not faked: stopping before a real launch.' }
        [xml]$doc = "<sequence name=`"Two disks`">$xml</sequence>"
        $vars = New-RdtVariableTable -Initial $initial
        $context = @{ Variables = $vars; Completed = [Collections.Generic.HashSet[string]]::new(); LogPath = ''; Simulate = $false
            Phase = 'WinPE'; TaskSequence = ''; StatePath = ''; Stop = $false }
        $i = 0
        $failure = try {
            foreach ($step in $doc.DocumentElement.SelectNodes('step')) { $i++; Invoke-RdtStep -Step $step -Key "$i" -Context $context 6>$null }
            ''
        } catch { $_.Exception.Message }
        $verified = try {
            function Get-RdtVolumeDiskIndex { param($Drive) if ($Drive -in 'C:', 'W:') { 0 } else { 1 } }
            function Test-RdtCleanDriveTarget { '' }
            function Test-RdtEfiVolume { param($Drive) $Drive -eq 'W:' }
            Assert-RdtImageTarget -Variables $vars -Plan @{ Destination = $vars['OSDisk']; BootDrive = $vars['BootPartitionDrive'] }
            'ok'
        } catch { $_.Exception.Message }
        [pscustomobject]@{ Erased = $erased -join ','; Stopped = $context.Stop; Failure = $failure; Vars = $vars; Verified = $verified }
    } $Inventory (($Order | ForEach-Object { $twoDiskSteps[$_] }) -join '') $Initial
}
$wizardDisk = @{ OSDTargetDiskIndex = '0'; OSDTargetDiskIdentity = 'disk-0' }
foreach ($order in @(@('Data', 'OS'), @('OS', 'Data'))) {
    $run = & $runTwoDisks $order $wizardDisk
    $label = $order -join ' then '
    $expected = (@($order | ForEach-Object { if ($_ -eq 'OS') { 'SELECT DISK 0' } else { 'SELECT DISK 1' } })) -join ','
    Assert-Equal $expected $run.Erased "$label`: each step partitions its own disk, the data disk once"
    Assert-True (-not $run.Stopped -and -not $run.Failure) "$label`: both partition steps succeed with the wizard's disk identity"
    Assert-Equal '0' $run.Vars['OSDTargetDiskIndex'] "$label`: the partition steps keep the technician's disk choice"
    Assert-Equal '0' $run.Vars['RdtOSDiskIndex'] "$label`: only the step that creates Windows records the OS disk"
    Assert-Equal 'W:' $run.Vars['BootPartitionDrive'] "$label`: a data step keeps the EFI drive of the OS step"
    Assert-Equal 'ok' $run.Verified "$label`: the image target check uses the OS disk, not the last partitioned disk"
}
$osOnOne = & $runTwoDisks @('OS1') $wizardDisk
Assert-Equal 'SELECT DISK 0' $osOnOne.Erased "the step that creates Windows keeps the wizard's disk over its own OSDDiskIndex=1"
Assert-Equal 'ok' $osOnOne.Verified 'Windows is verified on the disk the wizard previewed'
$osOnMissing = & $runTwoDisks @('OS1') $wizardDisk @($twoDiskInventory[0])
Assert-Equal 'SELECT DISK 0' $osOnMissing.Erased "the step that creates Windows uses the wizard's disk 0 although its own disk 1 is missing"
$dataOnMissing = & $runTwoDisks @('Data') $wizardDisk @($twoDiskInventory[0])
Assert-True (-not $dataOnMissing.Erased -and $dataOnMissing.Failure -match 'missing') 'a data step whose own disk is missing erases nothing'
# UEFI turns an MBR layout into GPT and names its NTFS partition OSDisk: that does not make the data step the Windows step.
$twoDiskSteps.DataMbr = $twoDiskSteps.Data.Replace('PartitionStyle">GPT<', 'PartitionStyle">MBR<')
$mbrDataOnMissing = & $runTwoDisks @('DataMbr') $wizardDisk @($twoDiskInventory[0])
Assert-True (-not $mbrDataOnMissing.Erased -and $mbrDataOnMissing.Failure -match 'missing') 'an MBR data step on UEFI whose own disk is missing erases nothing'
Assert-Equal 'SELECT DISK 1' (& $runTwoDisks @('DataMbr') $wizardDisk).Erased 'an MBR data step on UEFI erases its own disk, not the OS disk'
$smallDisk = [pscustomobject]@{ Index = 1; Bus = 'SATA'; Letters = @(); Model = 'Small'; Size = 300MB; Identity = 'disk-1'; Volumes = @() }
$osOnSmall = & $runTwoDisks @('OS1') $wizardDisk @($twoDiskInventory[0], $smallDisk)
Assert-Equal 'SELECT DISK 0' $osOnSmall.Erased "the step that creates Windows is sized on the wizard's disk, not on its own smaller disk 1"
$dataOnZero = & $runTwoDisks @('Data0', 'OS') @{ OSDTargetDiskIndex = '1'; OSDTargetDiskIdentity = 'disk-1' }
Assert-Equal 'SELECT DISK 1' $dataOnZero.Erased 'a data step with OSDDiskIndex=0 cannot reach disk 0 and never erases the OS disk twice'
Assert-Contains $dataOnZero.Failure 'already partitioned' 'the second erase of the same disk stops the deployment'

# A provider that never answers must not stop the deployment without a word.
$queries = @(Select-String -Path (Join-Path $PSScriptRoot '../Rdt/*.ps1') -Pattern 'Get-CimInstance.*(Windows/Storage|MicrosoftVolumeEncryption)')
Assert-True ($queries.Count -ge 4 -and -not ($queries | Where-Object Line -NotMatch 'OperationTimeoutSec')) 'every question to the storage and BitLocker providers has a time limit'
