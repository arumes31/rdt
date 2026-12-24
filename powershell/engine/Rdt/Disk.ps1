# Partitioning, wiping, VHDs and BitLocker. Part of the Rdt module: dot-sourced by Rdt.psm1.

function ConvertTo-RdtPartitionSizeMB {
    <#
        legacy SizeUnits semantics: MB, GB/TB (decimal), %/PERCENT of remaining
        space. Returns $null when the partition should consume the remainder.
    #>
    param([string]$Size, [string]$Units, [double]$RemainingMB, [switch]$SyntaxOnly)

    $value = 0.0
    if (-not (ConvertTo-RdtInvariantDouble -Text $Size -Value ([ref]$value))) {
        throw "partition size is not numeric: '$Size'"
    }
    if (-not $SyntaxOnly -and $RemainingMB -lt 1) { throw "Partition does not fit the disk." }
    if ($Units -in @('%', 'PERCENT') -and $value -gt 100) { throw "partition size cannot exceed 100 percent (got '$Size')" }
    if ($value -le 0) { throw "partition size must be positive (got '$Size')" }

    $mb = switch ($Units.ToUpperInvariant()) {
        'TB' { $value * 1000 * 1000 }
        'GB' { $value * 1000 }
        'MB' { $value }
        '%' { if ($value -ge 100 -or $SyntaxOnly) { return $null }; [math]::Floor($RemainingMB * $value / 100) }
        'PERCENT' { if ($value -ge 100 -or $SyntaxOnly) { return $null }; [math]::Floor($RemainingMB * $value / 100) }
        default { throw "unknown partition size units: '$Units'" }
    }

    $floored = [int64][math]::Floor($mb)
    if ($floored -lt 1) { throw "partition size rounds down to 0 MB (got '$Size' $Units)" }
    if ($SyntaxOnly) { return $null }
    if ($mb -gt $RemainingMB -or ($mb -lt $RemainingMB -and $RemainingMB - $mb -lt 2)) { throw "Partition size $Size $Units does not fit the disk." }
    return $floored
}

function ConvertTo-RdtUefiPartitionLayout {
    param($Variables, [int]$Count, [double]$DiskSizeMB, [ref]$WindowsPartition)
    if ($DiskSizeMB -lt 320) { throw 'The target disk is too small for a UEFI/GPT layout.' }
    $converted = New-RdtVariableTable -Initial $Variables
    $converted['OSDPartitionStyle'] = 'GPT'
    $converted['OSDPartitions0Type'] = 'EFI'
    $converted['OSDPartitions0Size'] = '300'
    $converted['OSDPartitions0SizeUnits'] = 'MB'
    $converted['OSDPartitions0Bootable'] = 'TRUE'
    $converted['OSDPartitions0FileSystem'] = 'FAT32'
    $converted['OSDPartitions0VolumeName'] = 'System'
    $converted['OSDPartitions0QuickFormat'] = 'TRUE'
    $converted['OSDPartitions0VolumeLetterVariable'] = ''
    $converted['OSDPartitions1Type'] = 'MSR'
    $converted['OSDPartitions1Size'] = '16'
    $converted['OSDPartitions1SizeUnits'] = 'MB'
    $converted['OSDPartitions1Bootable'] = 'FALSE'
    $converted['OSDPartitions1VolumeLetterVariable'] = ''

    $remaining = $DiskSizeMB - 318 # EFI, MSR and partition alignment/metadata
    $next = 2
    $candidates = @(for ($i = 0; $i -lt $Count; $i++) {
        $type = Get-RdtVariable $Variables "OSDPartitions${i}Type" 'Primary'
        if ($type -in @('Primary', 'Logical') -and (Get-RdtVariable $Variables "OSDPartitions${i}FileSystem" 'NTFS') -eq 'NTFS') { $i }
    })
    $os = @($candidates | Where-Object { (Get-RdtVariable $Variables "OSDPartitions${_}VolumeLetterVariable") -in @('OSDisk', 'DestinationOSDriveLetter', 'DestinationDrive') })
    if (-not $os.Count) {
        $os = @($candidates | Where-Object { (Get-RdtVariable $Variables "OSDPartitions${_}Bootable") -ne 'TRUE' })
        if (-not $os.Count -and $candidates.Count -eq 1) { $os = $candidates }
    }
    if ($os.Count -ne 1) { throw 'UEFI requires GPT, but the MBR layout does not identify a unique Windows NTFS partition.' }

    for ($i = 0; $i -lt $Count; $i++) {
        $prefix = "OSDPartitions$i"
        $type = Get-RdtVariable $Variables "${prefix}Type" 'Primary'
        $volumeVariable = Get-RdtVariable $Variables "${prefix}VolumeLetterVariable"
        $size = Get-RdtVariable $Variables "${prefix}Size" '100'
        $units = Get-RdtVariable $Variables "${prefix}SizeUnits" '%'
        # Reject malformed sizes even when the corresponding partition is replaced, without capacity-checking discarded entries.
        if ($type -in @('Extended', 'EFI', 'MSR')) {
            $null = ConvertTo-RdtPartitionSizeMB -Size $size -Units $units -RemainingMB $remaining -SyntaxOnly
            if ($volumeVariable) { throw "Cannot convert partition $i ($type) with an exported drive variable to GPT." }
            continue
        }
        if ($i -ne $os[0] -and -not $volumeVariable -and (Get-RdtVariable $Variables "${prefix}Bootable") -eq 'TRUE' -and
            (Get-RdtVariable $Variables "${prefix}VolumeName") -in @('System Reserved', 'System')) {
            $null = ConvertTo-RdtPartitionSizeMB -Size $size -Units $units -RemainingMB $remaining -SyntaxOnly
            continue
        }
        $sizeMB = ConvertTo-RdtPartitionSizeMB -Size $size -Units $units -RemainingMB $remaining
        if ($type -notin @('Primary', 'Logical', 'Recovery', 'Hidden')) { throw "Cannot convert partition $i ($type) to GPT." }
        if ($remaining -le 0 -or ($null -eq $sizeMB -and ($units -notin @('%', 'PERCENT') -or [double]::Parse($size, [cultureinfo]::InvariantCulture) -ne 100))) {
            throw "Partition $i does not fit the corrected GPT layout."
        }
        $remaining = if ($null -eq $sizeMB) { 0 } else { $remaining - $sizeMB }
        foreach ($suffix in @('VolumeName', 'FileSystem', 'Size', 'SizeUnits', 'QuickFormat', 'VolumeLetterVariable')) {
            $converted["OSDPartitions${next}$suffix"] = Get-RdtVariable $Variables "$prefix$suffix"
        }
        if ($i -eq $os[0]) { $WindowsPartition.Value = $next }
        $converted["OSDPartitions${next}Type"] = if ($type -eq 'Logical') { 'Primary' } else { $type }
        $converted["OSDPartitions${next}Bootable"] = 'FALSE'
        $next++
    }
    $converted['OSDPartitions'] = [string]$next
    return ,$converted
}

function Get-RdtAvailableDrives {
    <#
        the ZTIDiskpart uses C..W, excluding M: and S:. Return only free
        letters, in ascending order.
    #>
    $used = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    try {
        foreach ($drive in [System.IO.DriveInfo]::GetDrives()) {
            [void]$used.Add($drive.Name.Substring(0, 2))
        }
    } catch {
        Write-Verbose "available drives: $($_.Exception.Message)"
    }

    $free = [System.Collections.Generic.List[string]]::new()
    for ($code = [int][char]'C'; $code -le [int][char]'W'; $code++) {
        $letter = [string][char]$code
        if ($letter -in @('M', 'S')) { continue }
        $root = "${letter}:"
        if (-not $used.Contains($root)) { [void]$free.Add($root) }
    }
    return @($free)
}

function Get-RdtPartitionPlan {
    <#
        Build the diskpart script for SMS_TaskSequence_PartitionDiskAction.
        `AvailableDrives` is injectable so the plan is testable without disks.
        Explicit bootable partitions are supported; the automatic hidden
        boot-partition insertion is not (define it in the TS instead).
    #>
    param(
        $Variables,
        [double]$DiskSizeMB,
        [string[]]$AvailableDrives
    )

    if ($DiskSizeMB -le 0) {
        throw "disk size must be positive (got $DiskSizeMB MB)"
    }

    $diskIndex = 0
    $rawIndex = Get-RdtRequestedDiskIndex $Variables -Step
    if ($rawIndex) {
        $diskIndex = [int]$rawIndex
    }

    $count = 0
    $rawCount = Get-RdtVariable $Variables 'OSDPartitions'
    if ($rawCount) {
        $count = [int]$rawCount
    }
    if ($count -le 0) {
        throw 'the partition step defines no partitions (OSDPartitions)'
    }

    $style = Get-RdtVariable $Variables 'OSDPartitionStyle'
    if (-not $style) {
        $style = if ((Get-RdtVariable $Variables 'IsUEFI') -ieq 'TRUE') { 'GPT' } else { 'MBR' }
    }
    $style = $style.ToUpperInvariant()
    if ($style -notin @('MBR', 'GPT')) {
        throw "unknown partition style '$style'"
    }
    $DiskSizeMB = [math]::Floor($DiskSizeMB)
    $windowsPartition = -1
    $corrected = $style -eq 'MBR' -and (Get-RdtVariable $Variables 'IsUEFI') -ieq 'TRUE'
    if ($corrected) {
        $Variables = ConvertTo-RdtUefiPartitionLayout -Variables $Variables -Count $count -DiskSizeMB $DiskSizeMB -WindowsPartition ([ref]$windowsPartition)
        $count = [int]$Variables['OSDPartitions']
        $style = 'GPT'
    }

    $free = [System.Collections.Generic.List[string]]::new()
    $source = if ($AvailableDrives) { $AvailableDrives } else { Get-RdtAvailableDrives }
    foreach ($letter in @($source)) {
        $normalized = ([string]$letter).Trim().ToUpperInvariant()
        if ($normalized -match '^[A-W]:$') { [void]$free.Add($normalized) }
    }
    if ($free.Count -lt $count) {
        throw "not enough free drive letters for $count partition(s): $($free -join ', ')"
    }

    $lines = [System.Collections.Generic.List[string]]::new()
    [void]$lines.Add("SELECT DISK $diskIndex")
    [void]$lines.Add('CLEAN')
    [void]$lines.Add($(if ($corrected) { 'CONVERT GPT' } else { "CONVERT $style NOERR" }))

    $assigned = New-RdtOrderedMap
    $remaining = $DiskSizeMB - 2 # alignment and partition table
    $bootLetter = ''
    $windowsLetter = ''
    $logicalFree = $null

    for ($i = 0; $i -lt $count; $i++) {
        $prefix = "OSDPartitions$i"
        $type = Get-RdtVariable $Variables "${prefix}Type" 'Primary'
        if ($type -notin @('Primary', 'Extended', 'Logical', 'EFI', 'MSR', 'Recovery', 'Hidden')) {
            throw "invalid partition type '$type' for partition $i"
        }
        $size = Get-RdtVariable $Variables "${prefix}Size" '100'
        $units = Get-RdtVariable $Variables "${prefix}SizeUnits" '%'
        # Logical drives consume their container, not the free space outside it.
        if ($type -ieq 'Logical') {
            if ($null -eq $logicalFree) { throw "Logical partition $i requires an extended partition." }
            $logicalFree -= 1 # extended boot record
            $sizeMB = ConvertTo-RdtPartitionSizeMB -Size $size -Units $units -RemainingMB $logicalFree
            $logicalFree -= ($sizeMB ?? $logicalFree)
        } else {
            if ($remaining -lt 1) { throw "Partition $i does not fit the disk: an earlier partition takes the rest of it." }
            $sizeMB = ConvertTo-RdtPartitionSizeMB -Size $size -Units $units -RemainingMB $remaining
            if ($type -ieq 'Extended') {
                if ($null -ne $logicalFree -or $style -ne 'MBR') { throw 'Only one extended partition is allowed on an MBR disk.' }
                $logicalFree = $sizeMB ?? $remaining
            }
            $remaining -= ($sizeMB ?? $remaining)
        }

        $translated = switch ($type.ToUpperInvariant()) {
            'RECOVERY' { 'PRIMARY' }
            'HIDDEN' { 'PRIMARY' }
            default { $type.ToUpperInvariant() }
        }

        [void]$lines.Add("REM --------------")
        [void]$lines.Add("REM Partition $i ($type)")
        if ($null -eq $sizeMB) {
            [void]$lines.Add("CREATE PARTITION $translated")
        } else {
            [void]$lines.Add("CREATE PARTITION $translated Size=$sizeMB")
        }

        $isBootable = (Get-RdtVariable $Variables "${prefix}Bootable" 'False') -ieq 'TRUE'
        $letter = $null
        if ($isBootable) {
            $letter = $free[$free.Count - 1]
            $free.RemoveAt($free.Count - 1)
            if (-not $bootLetter -and $type -ine 'MSR') { $bootLetter = $letter }
        } else {
            $letter = $free[0]
            $free.RemoveAt(0)
        }

        $isMsr = $type -ieq 'MSR'
        $isExtended = $type -ieq 'Extended'
        if ($isBootable -and $style -eq 'MBR' -and $type -notin @('EFI', 'MSR')) {
            [void]$lines.Add('ACTIVE')
        }

        if (-not $isMsr -and -not $isExtended) {
            [void]$lines.Add("ASSIGN LETTER=$($letter[0])")
            if ($style -eq 'GPT' -and $type -ieq 'EFI') { $bootLetter = $letter }
            $letterVariable = Get-RdtVariable $Variables "${prefix}VolumeLetterVariable"
            if ($letterVariable) {
                $assigned[$letterVariable] = $letter
            }
            if ($i -eq $windowsPartition) { $windowsLetter = $letter }

            $fileSystem = Get-RdtVariable $Variables "${prefix}FileSystem" $(if ($type -ieq 'EFI') { 'FAT32' } else { 'NTFS' })
            if ($fileSystem -ine 'NONE') {
                if ($fileSystem -notin @('NTFS', 'FAT32', 'FAT', 'exFAT', 'ReFS')) {
                    throw "invalid partition filesystem '$fileSystem' for partition $i"
                }
                $label = Get-RdtVariable $Variables "${prefix}VolumeName" 'NewDisk'
                if ($label -match '["\r\n]') { throw "invalid partition volume label '$label' for partition $i" }
                $maxLabel = if ($fileSystem -ieq 'FAT32') { 11 } else { 32 }
                if ($label.Length -gt $maxLabel) { $label = $label.Substring(0, $maxLabel) }
                $quick = if ((Get-RdtVariable $Variables "${prefix}QuickFormat" 'True') -ieq 'FALSE') { '' } else { 'QUICK ' }
                [void]$lines.Add("FORMAT ${quick}FS=$($fileSystem.ToUpperInvariant()) LABEL=`"$label`"")
            }

            if ($type -ieq 'Recovery') {
                if ($style -eq 'GPT') {
                    [void]$lines.Add('SET ID = de94bba4-06d1-4d40-a16a-bfd50179d6ac')
                    [void]$lines.Add('GPT ATTRIBUTES = 0x8000000000000000')
                } else {
                    [void]$lines.Add('SET ID = 27')
                }
            } elseif ($type -ieq 'Hidden') {
                if ($style -eq 'GPT') {
                    [void]$lines.Add('GPT ATTRIBUTES = 0x8000000000000000')
                } else {
                    [void]$lines.Add('SET ID = 17')
                }
            }
        }
    }

    $windowsDrives = @($assigned.Keys | Where-Object { $_ -in @('OSDisk', 'DestinationOSDriveLetter', 'DestinationDrive') } |
        ForEach-Object { $assigned[$_] } | Select-Object -Unique)
    if ($windowsLetter) { $assigned['OSDisk'] = $windowsLetter }
    elseif ($windowsDrives.Count -eq 1) { $assigned['OSDisk'] = $windowsDrives[0] }

    [pscustomobject]@{
        Script            = ($lines -join "`r`n")
        Lines             = @($lines)
        AssignedVariables = $assigned
        BootDrive         = $bootLetter
        DiskIndex         = $diskIndex
        PartitionStyle    = $style
        CorrectedLayout   = $corrected
        RemainingMB       = $remaining
    }
}

function Wait-RdtVolumes {
    <# Drives (like 'F:') that are still not ready after the timeout; empty when all are. #>
    param([string[]]$Drives, [int]$TimeoutSeconds = 180, [int]$PollMilliseconds = 500)
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    while ($true) {
        # .NET, not Test-Path: PowerShell may not have a PSDrive for a new letter yet.
        $missing = @($Drives | Where-Object { $_ -and -not [System.IO.Directory]::Exists("$($_.Substring(0, 2))\") })
        if (-not $missing -or [DateTime]::UtcNow -ge $deadline) { return $missing }
        Start-Sleep -Milliseconds $PollMilliseconds
    }
}

function Test-RdtPartitionTarget {
    <# Return the reason a disk is protected, or an empty string when it may be targeted. #>
    param([int]$DiskIndex, $Disks, [string]$DeployRoot, [string]$ResourceRoot, [switch]$AllowUsb, $MediaOwners)
    $disk = $Disks | Where-Object { $null -ne $_.Index -and $_.Index -eq $DiskIndex } | Select-Object -First 1
    if (-not $disk) { return '' }
    if ($disk.Letters -contains 'X:') { return "disk $DiskIndex holds the WinPE boot volume (X:)" }
    if ($null -eq $MediaOwners) {
        try { $MediaOwners = Get-RdtDeploymentMediaOwners -DeployRoot $DeployRoot -ResourceRoot $ResourceRoot -Disks $Disks }
        catch { return $_.Exception.Message }
    }
    if ($MediaOwners.ContainsKey($DiskIndex)) { return "disk $DiskIndex holds the deployment media ($($MediaOwners[$DiskIndex]))" }
    if ($disk.Bus -eq 'USB' -and -not $AllowUsb) { return "disk $DiskIndex is a USB disk (OSDAllowUsbDisk=YES overrides)" }
    return ''
}

function Invoke-RdtPartitionDisk {
    param([hashtable]$Context)

    $variables = $Context.Variables
    $sizeMB = 0.0
    try {
        # The step that creates Windows (it names the Windows drive) keeps the technician's or rules' OS disk over its own
        # OSDDiskIndex and is sized on it; any other step keeps its own disk, also when that is missing or protected.
        $count = 0; [void][int]::TryParse((Get-RdtVariable $variables 'OSDPartitions'), [ref]$count)
        $createsWindows = [bool](@(for ($i = 0; $i -lt $count; $i++) { Get-RdtVariable $variables "OSDPartitions${i}VolumeLetterVariable" }) |
                Where-Object { $_ -in 'OSDisk', 'DestinationOSDriveLetter', 'DestinationDrive' })
        if (-not $Context.Simulate) {
            $inventory = @(Get-RdtDiskFacts)
            foreach ($disk in $inventory) {
                foreach ($line in Get-RdtDiskPreview $disk) { Write-RdtLog -Message "disk preview: $line" -Path $Context.LogPath }
            }
            $target = Select-RdtPartitionTarget -Variables $variables -Disks $inventory -Step:(-not $createsWindows)
            $variables['OSDDiskIndex'] = [string]$target.Index
            $sizeMB = [double]$target.Size / 1MB
            $firmware = Get-RdtFirmwareMode
            if ($firmware) { $variables['IsUEFI'] = $firmware }
        } elseif (-not (ConvertTo-RdtInvariantDouble -Text (Get-RdtVariable $variables 'OSDDiskSizeMB') -Value ([ref]$sizeMB))) {
            $index = [int](Get-RdtRequestedDiskIndex $variables -Step:(-not $createsWindows))
            $disk = Get-CimInstance -ClassName Win32_DiskDrive -Filter "Index = $index" -ErrorAction Stop
            $sizeMB = [double]$disk.Size / 1MB
        }
        $plan = Get-RdtPartitionPlan -Variables $variables -DiskSizeMB $sizeMB
        if (-not $Context.Simulate -and $plan.DiskIndex -ne $target.Index) {
            throw "The DiskPart script selects disk $($plan.DiskIndex), not the target disk $($target.Index)."
        }
        # A data disk 0 cannot be told from the step default OSDDiskIndex=0, which selects the OS disk: never erase a disk twice.
        $partitioned = @((Get-RdtVariable $variables 'RdtPartitionedDisks') -split ' ' | Where-Object { $_ })
        $identity = if (-not $Context.Simulate) { [string]$target.PSObject.Properties['Identity']?.Value }
        $identities = @((Get-RdtVariable $variables 'RdtPartitionedIdentities') -split "`n" | Where-Object { $_ })
        if (-not $Context.Simulate -and ([string]$target.Index -in $partitioned -or ($identity -and $identity -in $identities))) {
            throw "Disk $($target.Index) was already partitioned by an earlier step. A data disk must have a non-zero OSDDiskIndex."
        }
    } catch {
        Write-RdtLog -Message "partition: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
        # A later step must never apply an image to a fallback drive after target selection failed.
        if (-not $Context.Simulate) { throw }
        return 1
    }
    if ($plan.CorrectedLayout) {
        Write-RdtLog -Message 'partition: UEFI conflicts with the configured MBR style; using GPT with an EFI system partition and MSR.' -Level WARN -Path $Context.LogPath
    }

    if ($Context.Simulate) {
        foreach ($line in $plan.Lines) {
            Write-RdtLog -Message "diskpart: $line" -Path $Context.LogPath
        }
    } else {
        Write-RdtLog -Message "partition: erasing disk $($plan.DiskIndex) ($($plan.PartitionStyle))" -Path $Context.LogPath
        $scriptPath = Join-Path ([System.IO.Path]::GetTempPath()) (
            'rdt-diskpart-' + [guid]::NewGuid().ToString('N') + '.txt')
        try {
            Set-Content -LiteralPath $scriptPath -Value $plan.Script -Encoding ascii
            $commands = @([pscustomobject]@{
                Program     = 'diskpart.exe'
                Arguments   = @('/s', $scriptPath)
                Description = 'partition disk'
            })
            $exitCode = Invoke-RdtCommandPlan -Commands $commands -Context $Context -StepName 'Partition'
            if ($exitCode -ne 0) {
                throw "Partitioning disk $($plan.DiskIndex) failed. DiskPart exited $exitCode."
            }
            $missing = Wait-RdtVolumes -Drives (@($plan.AssignedVariables.Values) + @($plan.BootDrive)) -TimeoutSeconds 180
            if ($missing) {
                throw "Drive(s) $($missing -join ', ') not ready after DiskPart."
            }
        } finally {
            Remove-Item -LiteralPath $scriptPath -Force -ErrorAction SilentlyContinue
        }
    }

    # OSDTargetDiskIndex stays the technician's or rules' OS disk choice; only the step that creates Windows records its disk.
    if ($identity) { $variables['RdtPartitionedIdentities'] = @($identities + $identity) -join "`n" }
    if (-not $Context.Simulate) { $variables['RdtPartitionedDisks'] = @($partitioned + [string]$target.Index) -join ' ' }
    if (-not $Context.Simulate -and $plan.AssignedVariables.Contains('OSDisk')) {
        $variables['RdtOSDiskIndex'] = [string]$target.Index
        $variables['RdtOSDiskIdentity'] = [string]$target.PSObject.Properties['Identity']?.Value
        $variables['RdtFreshlyPartitionedDrive'] = [string]$plan.AssignedVariables['OSDisk']
    }
    $variables['OSDPartitionStyle'] = $plan.PartitionStyle
    foreach ($name in $plan.AssignedVariables.Keys) {
        $variables[$name] = [string]$plan.AssignedVariables[$name]
        Write-RdtLog -Message "partition: $name=$($variables[$name])" -Path $Context.LogPath
    }
    if ($plan.BootDrive) {
        $variables['BootPartitionDrive'] = [string]$plan.BootDrive
        Write-RdtLog -Message "partition: boot partition $($plan.BootDrive)" -Path $Context.LogPath
    }
    return 0
}

function Get-RdtWipeDiskPlan {
    <#
        .SYNOPSIS
            Pure planner for the ZTIWipeDisk step.
        .DESCRIPTION
            With WipeDisk=TRUE, reformat fixed volumes that belong to a single
            permitted target disk. Drive letters must have an unambiguous owner.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [AllowNull()]$Drives,
        [AllowNull()]$Disks
    )

    $wipe = Get-RdtVariable $Variables 'WipeDisk'
    if ($wipe -ine 'TRUE') {
        $reason = if ($wipe) { "WipeDisk=$wipe" } else { 'WipeDisk not set' }
        return [pscustomobject]@{ Skipped = $true; SkipReason = $reason; Drives = @() }
    }

    $target = Select-RdtPartitionTarget -Variables $Variables -Disks $Disks
    $targets = @($Drives | Where-Object { $null -ne $_ -and $_.DriveType -eq 3 -and
            $_.DeviceID -match '\A[A-Za-z]:\z' -and $_.DeviceID -ine 'X:' -and $target.Letters -contains $_.DeviceID })
    foreach ($drive in $targets) {
        $owners = @($Disks | Where-Object { $_.Letters -contains $drive.DeviceID })
        if ($owners.Count -ne 1) { throw "Cannot verify a unique disk for volume $($drive.DeviceID)." }
    }
    return [pscustomobject]@{ Skipped = $false; SkipReason = ''; DiskIndex = $target.Index; Drives = $targets }
}

function Invoke-RdtWipeDisk {
    <#
        .SYNOPSIS
            Reformat existing fixed volumes on the selected deployment disk.
    #>
    param(
        [Parameter(Mandatory)][hashtable]$Context
    )

    $drives = @()
    $disks = @()
    try {
        if ((Get-RdtVariable $Context.Variables 'WipeDisk') -ieq 'TRUE') {
            $disks = @(Get-RdtDiskFacts)
            $drives = @(Get-CimInstance -ClassName Win32_LogicalDisk -ErrorAction Stop)
        }
        $plan = Get-RdtWipeDiskPlan -Variables $Context.Variables -Drives $drives -Disks $disks
    } catch {
        Write-RdtLog -Message "wipe disk: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
        if (-not $Context.Simulate) { throw }
        return 1
    }

    if ($plan.Skipped) {
        Write-RdtLog -Message "wipe disk: skipped ($($plan.SkipReason))" -Path $Context.LogPath
        return 0
    }

    $commands = @(foreach ($drive in $plan.Drives) {
        [pscustomobject]@{
            Program = 'format.exe'
            Arguments = @($drive.DeviceID, '/fs:ntfs', '/p:3', '/Y')
            Description = "format $($drive.DeviceID) on disk $($plan.DiskIndex)"
        }
    })
    if (-not $commands.Count) { return 0 }
    return Invoke-RdtCommandPlan -Commands $commands -Context $Context -StepName 'WipeDisk'
}

function Get-RdtBitLockerPlan {
    <#
        .SYNOPSIS
            Pure planner for ZTIBde.wsf.
        .DESCRIPTION
            Returns Action Skip, PreProvision (manage-bde -on -used in WinPE),
            InstallFeature (server without BitLocker), EnableOnly (already
            pre-provisioned elsewhere: just enable protectors) or Encrypt, with
            the protector mode, startup-key drive, recovery and wait options.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [bool]$InWinPE,
        [bool]$FeatureInstalled = $true,
        [string]$SystemDrive = 'C:'
    )

    $v = { param($n, $d = '') Get-RdtVariable $Variables $n $d }
    $skip = { param($why) [pscustomobject]@{ Action = 'Skip'; Reason = $why } }
    $suppress = & $v 'BdeInstallSuppress'
    if ((& $v 'DeploymentMethod') -eq 'SCCM') { $suppress = 'NO' }
    if ($suppress -ne 'NO' -and (& $v 'IsBDE') -ine 'TRUE') { return & $skip 'BdeInstallSuppress is not NO' }

    if ($InWinPE) {
        if ((& $v 'BDEDisablePreProvisioning') -eq 'YES' -or (& $v 'DoNotCreateExtraPartition') -ieq 'TRUE') {
            return & $skip 'pre-provisioning disabled'
        }
        if ((& $v 'IsBDE') -ieq 'TRUE') { return & $skip 'already BitLocker enabled' }
        $target = & $v 'OSDisk' (& $v 'DestinationOSDriveLetter')
        if (-not $target) { return & $skip 'no OS target drive' }
        return [pscustomobject]@{ Action = 'PreProvision'; Reason = ''; Drive = $target.Substring(0, 2) }
    }

    $drive = & $v 'OSDBitLockerTargetDrive' (& $v 'OSDBdeTargetDriveLetter' $SystemDrive)
    if ((& $v 'IsBDE') -ieq 'TRUE' -and (& $v 'IsBDEPreProvisioned') -ine 'TRUE') {
        return [pscustomobject]@{ Action = 'EnableOnly'; Reason = ''; Drive = $drive }
    }
    $mode = (& $v 'BdeInstall' (& $v 'OSDBitLockerMode')).ToUpperInvariant()
    if (-not $mode -and $drive -eq $SystemDrive -and (& $v 'DeploymentMethod') -ne 'SCCM') {
        return & $skip 'no BdeInstall/OSDBitLockerMode'
    }
    if (-not $mode -or $drive -ne $SystemDrive) { $mode = 'KEY' }
    $recoveryPassword = & $v 'OSDBitLockerRecoveryPassword'
    if ($recoveryPassword -and $recoveryPassword.Length -lt 48) { return & $skip 'OSDBitLockerRecoveryPassword is malformed' }
    if ((& $v 'IsServerOS') -ieq 'TRUE' -and -not $FeatureInstalled -and (& $v 'BitlockerInstalled') -ine 'true') {
        return [pscustomobject]@{ Action = 'InstallFeature'; Reason = '' }
    }
    $pin = & $v 'BdePin'
    if ($mode -eq 'TPMPIN') {
        $alnum = (& $v 'BDEAllowAlphaNumericPin') -eq 'YES'
        if ($pin.Length -lt 4 -or $pin.Length -gt 20 -or (-not $alnum -and $pin -notmatch '^\d+$')) {
            return [pscustomobject]@{ Action = 'Fail'; Reason = 'BdePin must be 4-20 digits'; Code = 6701 }
        }
    }
    if ($mode -notin 'TPM', 'TPMKEY', 'TPMANDKEY', 'TPMPIN', 'KEY') {
        return [pscustomobject]@{ Action = 'Fail'; Reason = "unknown BitLocker mode $mode"; Code = 6701 }
    }
    [pscustomobject]@{
        Action           = 'Encrypt'
        Reason           = ''
        Drive            = $drive
        Mode             = $mode
        KeyDrive         = & $v 'BdeKeyLocation' (& $v 'OSDBitLockerStartupKeyDrive' $SystemDrive)
        Recovery         = & $v 'BdeRecoveryKey' (& $v 'OSDBitLockerCreateRecoveryPassword')
        RecoveryPassword = $recoveryPassword
        Pin              = $pin
        Wait             = (& $v 'BdeWaitForEncryption' (& $v 'OSDBitLockerWaitForEncryption' 'TRUE')) -ieq 'TRUE'
        DataDrive        = $drive -ne $SystemDrive
    }
}

function Invoke-RdtBitLocker {
    <#
        ZTIBde.wsf on the BitLocker PowerShell module. shortcut: no BDEDrive
        partition shrink/creation (current templates partition a system volume
        up front); add it if MBR single-partition layouts must be supported.
    #>
    param([Parameter(Mandatory)][hashtable]$Context)

    $vars = $Context.Variables
    $inPE = (Get-RdtVariable $vars 'OSVersion') -eq 'WinPE'
    $feature = $true
    if (-not $inPE -and -not $Context.Simulate -and (Get-RdtVariable $vars 'IsServerOS') -ieq 'TRUE') {
        $feature = [bool](Get-Command Enable-BitLocker -ErrorAction SilentlyContinue)
    }
    $plan = Get-RdtBitLockerPlan -Variables $vars -InWinPE $inPE -FeatureInstalled $feature `
        -SystemDrive $(if ($env:SystemDrive) { $env:SystemDrive } else { 'C:' })
    Write-RdtLog -Message "bitlocker: $(($plan.PSObject.Properties | Where-Object Name -notmatch 'Password|Pin' | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ' ')" -Path $Context.LogPath
    switch ($plan.Action) {
        'Skip' { return 0 }
        'Fail' { Write-RdtLog -Message "bitlocker: $($plan.Reason)" -Level ERROR -Path $Context.LogPath; return $plan.Code }
        'PreProvision' {
            $cmd = New-RdtCommand (Join-Path $env:SystemRoot 'system32\manage-bde.exe') @('-on', $plan.Drive, '-used') 'pre-provision BitLocker'
            $exit = Invoke-RdtCommandPlan -Commands @($cmd) -Context $Context -StepName 'BitLocker'
            if ($exit -ne 0) {
                Write-RdtLog -Message "bitlocker: pre-provisioning exited $exit" -Level ERROR -Path $Context.LogPath
                return $exit
            }
            $vars['IsBDEPreProvisioned'] = 'True'
            return 0
        }
        'InstallFeature' {
            $cmd = New-RdtCommand 'dism.exe' @('/online', '/enable-feature', '/featurename:BitLocker', '/all', '/NoRestart') 'install BitLocker feature'
            $exit = Invoke-RdtCommandPlan -Commands @($cmd) -Context $Context -StepName 'BitLocker'
            if ($exit -notin 0, 3010) { return $exit }
            $vars['BitlockerInstalled'] = 'true'; $vars['SMSTSRetryRequested'] = 'true'; $vars['SMSTSRebootRequested'] = 'true'
            return 0
        }
    }
    if ($Context.Simulate) { return 0 }
    try {
        if ($plan.Action -eq 'EnableOnly') {
            Resume-BitLocker -MountPoint $plan.Drive -ErrorAction Stop | Out-Null
            return 0
        }
        if ($plan.Mode -ne 'TPM') {
            $fve = 'HKLM:\Software\Policies\Microsoft\FVE'
            Add-RdtRegistryKey $fve
            Set-ItemProperty $fve -Name UseAdvancedStartup -Value 1 -Type DWord
            Set-ItemProperty $fve -Name UseTPM -Value 2 -Type DWord
            Set-ItemProperty $fve -Name UseTPMPIN -Value 2 -Type DWord
            Set-ItemProperty $fve -Name UseTPMKey -Value 2 -Type DWord
            Set-ItemProperty $fve -Name UseTPMKeyPIN -Value 2 -Type DWord
            if ($plan.Mode -eq 'KEY') { Set-ItemProperty $fve -Name EnableBDEWithNoTPM -Value 1 -Type DWord }
        }
        if ($plan.Mode -ne 'KEY') {
            $tpm = Get-Tpm -ErrorAction Stop
            if (-not $tpm.TpmPresent -or -not $tpm.TpmReady) {
                if (-not $tpm.TpmPresent) { return 6739 }
                Initialize-Tpm -AllowClear:$false -AllowPhysicalPresence:$false -ErrorAction Stop | Out-Null
            }
        }
        # Windows refuses to add a protector twice. After a first try that failed later (the backup of the key, the time limit) the drive has it.
        $wanted = switch ($plan.Mode) { 'TPM' { 'Tpm' } 'TPMPIN' { 'TpmPin' } 'KEY' { 'ExternalKey' } default { 'TpmStartupKey' } }
        $volume = Get-BitLockerVolume -MountPoint $plan.Drive -ErrorAction Stop
        $there = @($volume.KeyProtector | Where-Object { $_ -and "$($_.KeyProtectorType)" -eq $wanted })
        if ($there.Count -and "$($volume.VolumeStatus)" -ne 'FullyDecrypted') {
            Write-RdtLog -Message "bitlocker: $($plan.Drive) is already protected ($wanted)" -Path $Context.LogPath
            if ("$($volume.ProtectionStatus)" -ne 'On') { Resume-BitLocker -MountPoint $plan.Drive -ErrorAction Stop | Out-Null }
        } else {
            foreach ($left in $there) { Remove-BitLockerKeyProtector -MountPoint $plan.Drive -KeyProtectorId $left.KeyProtectorId -ErrorAction Stop | Out-Null }
            $common = @{ MountPoint = $plan.Drive; UsedSpaceOnly = $true; SkipHardwareTest = $true; ErrorAction = 'Stop' }
            switch ($plan.Mode) {
                'TPM' { Enable-BitLocker @common -TpmProtector | Out-Null }
                'TPMPIN' { Enable-BitLocker @common -TpmAndPinProtector -Pin (ConvertTo-SecureString $plan.Pin -AsPlainText -Force) | Out-Null }
                { $_ -in 'TPMKEY', 'TPMANDKEY' } { Enable-BitLocker @common -TpmAndStartupKeyProtector -StartupKeyPath $plan.KeyDrive | Out-Null }
                'KEY' { Enable-BitLocker @common -StartupKeyProtector -StartupKeyPath $plan.KeyDrive | Out-Null }
            }
        }
        if (-not (Backup-RdtRecoveryKey -Context $Context -Plan $plan)) { return 6720 }
        if ($plan.Wait) {
            while ((Get-BitLockerVolume -MountPoint $plan.Drive).VolumeStatus -eq 'EncryptionInProgress') { Assert-RdtStepTime; Start-Sleep -Seconds 5 }
        }
    } catch {
        Write-RdtLog -Message "bitlocker: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
        return 6720
    }
    $vars['IsBDE'] = 'TRUE'
    return 0
}

function Invoke-RdtDisableBdeProtectors {
    <# ZTIDisableBDEProtectors.wsf: suspend BitLocker protectors so the next reboots need no key. Always succeeds. #>
    param([Parameter(Mandatory)][hashtable]$Context)

    Write-RdtLog -Message 'bitlocker: suspending protectors on protected volumes' -Path $Context.LogPath
    if ($Context.Simulate -or -not (Get-Command Get-BitLockerVolume -ErrorAction SilentlyContinue)) { return 0 }
    try {
        $protected = @(Get-BitLockerVolume -ErrorAction Stop | Where-Object ProtectionStatus -eq 'On')
        $Context.Variables['IsBDE'] = if ($protected.Count) { 'TRUE' } else { 'FALSE' }
        foreach ($volume in $protected) { Suspend-BitLocker -MountPoint $volume.MountPoint -RebootCount 0 -ErrorAction Stop | Out-Null }
    } catch {
        Write-RdtLog -Message "bitlocker: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    }
    return 0
}

function Invoke-RdtVhdCreate {
    <# ZTIVHDCreate.wsf: create (and optionally difference) a VHD with diskpart, attach it, report its disk index. #>
    param([Parameter(Mandatory)][hashtable]$Context)

    $vars = $Context.Variables
    $inVar = Get-RdtVariable $vars 'VHDInputVariable'
    $drive = if ($inVar -and (Get-RdtVariable $vars $inVar) -match '^[A-Za-z]:') { (Get-RdtVariable $vars $inVar).Substring(0, 2) } else { $env:SystemDrive }
    $name = Get-RdtVariable $vars 'VHDCreateFileName'
    if (-not $name -or $name -eq 'RANDOM') { $name = "\VHD\$(Get-RdtVariable $vars 'TaskSequenceID')$([IO.Path]::GetFileNameWithoutExtension([IO.Path]::GetRandomFileName())).VHD" }
    elseif ($name -notmatch '\\') { $name = "\VHD\$name" }
    $file = $drive + ($name -replace '^[A-Za-z]:', '')
    if ($file -match '["\r\n]') { throw "invalid VHD file path '$file'" }
    $type = if ((Get-RdtVariable $vars 'VHDCreateType') -eq 'FIXED') { 'FIXED' } else { 'EXPANDABLE' }
    $free = if ($Context.Simulate) { 100000 } else { [math]::Floor([IO.DriveInfo]::new("$drive\").AvailableFreeSpace / 1MB) }
    $size = [math]::Floor($free * 0.8)
    $pct = Get-RdtVariable $vars 'VHDCreateSizePercent'; $max = Get-RdtVariable $vars 'VHDCreateSizeMax'
    if ($pct -match '^\d+$' -and [int]$pct -le 95) { $size = [math]::Floor($free * [int]$pct / 100) }
    elseif ($max -match '^\d+$' -and [int]$max -le $free * 0.95) { $size = [int]$max }
    if ($size -le 0) { Write-RdtLog -Message 'VHD create: computed size is 0 MB' -Level ERROR -Path $Context.LogPath; return 10301 }
    $src = Get-RdtVariable $vars 'VHDCreateSource'
    if ($src -match '["\r\n]') { throw "invalid VHD source path '$src'" }
    $create = "CREATE VDISK FILE=`"$file`" TYPE=$type MAXIMUM=$size"
    if ($src) { $create += " SOURCE=`"$src`"" }
    $lines = @($create)
    $diff = Get-RdtVariable $vars 'VHDCreateDiffVHD'
    $attach = $file
    if ($diff) {
        if ($diff -eq 'RANDOM') { $diff = "$([IO.Path]::GetFileNameWithoutExtension([IO.Path]::GetRandomFileName())).AVHD"; $vars['VHDCreateDiffVHD'] = $diff }
        $attach = Join-Path (Split-Path -Parent $file) (Split-Path -Leaf $diff)
        if ($attach -match '["\r\n]') { throw "invalid differencing VHD path '$attach'" }
        $lines += "CREATE VDISK FILE=`"$attach`" PARENT=`"$file`""
    }
    $lines += "SELECT VDISK FILE=`"$attach`"", 'ATTACH VDISK', 'EXIT'
    Write-RdtLog -Message "VHD create: $($lines -join ' | ')" -Path $Context.LogPath
    if ($Context.Simulate) { return 0 }

    New-Item -ItemType Directory -Path (Split-Path -Parent $file) -Force | Out-Null
    $before = @(Get-CimInstance Win32_DiskDrive | ForEach-Object PNPDeviceID)
    $script = New-TemporaryFile
    try {
        Set-Content -LiteralPath $script -Value $lines -Encoding ascii
        & diskpart.exe /s $script.FullName *> $null
    } finally {
        Remove-Item -LiteralPath $script -Force -ErrorAction SilentlyContinue
    }
    if (-not (Test-Path -LiteralPath $attach)) { return $(if ($diff) { 10303 } else { 10302 }) }
    $new = @(Get-CimInstance Win32_DiskDrive | Where-Object { $_.PNPDeviceID -notin $before })
    if ($new.Count -ne 1) { return 10310 }
    $outVar = Get-RdtVariable $vars 'VHDOutputVariable'
    if ($outVar) { $vars[$outVar] = [string]$new[0].Index }
    $vars['VHDDisks'] = "$(Get-RdtVariable $vars 'VHDDisks') $($new[0].Index)"
    return 0
}

function Get-RdtCleanDrivePlan {
    <#
        LTIApply.wsf CleanDrive: top-level folders of the target to delete before
        applying a new OS in WinPE. Keeps the work folders, the user state
        store (OSDStateStorePath) and RDT's handoff state.
    #>
    param([string[]]$Folders, [string]$StateStorePath)

    $keep = 'minint', 'recycler', 'system volume information', 'deploy', 'drivers',
        '_smstasksequence', 'smstslog', 'sysprep', 'rdt'
    $storeDrive = if ($StateStorePath.Length -gt 1 -and $StateStorePath[1] -eq ':') { $StateStorePath.Substring(0, 2) } else { '' }
    $store = if ($StateStorePath.Length -gt 3 -and $StateStorePath[1] -eq ':') { $StateStorePath.Substring(2).TrimEnd('\') + '\' } else { '' }
    @($Folders | Where-Object {
            $name = Split-Path -Leaf $_
            $folderDrive = if ($_.Length -gt 1 -and $_[1] -eq ':') { $_.Substring(0, 2) } else { '' }
            $sameDrive = -not $storeDrive -or -not $folderDrive -or ($storeDrive -ieq $folderDrive)
            $rel = $_.Substring([Math]::Min(2, $_.Length)).TrimEnd('\') + '\'
            $name.ToLowerInvariant() -notin $keep -and -not ($sameDrive -and $store -and $store.StartsWith($rel, [StringComparison]::OrdinalIgnoreCase))
        })
}

function Test-RdtCleanDriveTarget {
    <# Why CleanDrive must not wipe $Drive ('' when it may): empty, X: (WinPE) or the running system drive. #>
    param([string]$Drive, [string]$SystemDrive = $env:SystemDrive)

    if ($Drive -notmatch '^[A-Za-z]:\\?$') { return "OSDisk '$Drive' is not a drive root" }
    $letter = $Drive.Substring(0, 2).ToUpperInvariant()
    if ($letter -eq 'X:') { return 'OSDisk is X: (the WinPE RAM drive)' }
    if ($SystemDrive -and $letter -eq $SystemDrive.Substring(0, 2).ToUpperInvariant()) { return "OSDisk $letter is the running system drive" }
    return ''
}

function Clear-RdtTargetDrive {
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Drive)

    if ($Context.Simulate) { return }
    $refuse = Test-RdtCleanDriveTarget -Drive $drive
    if ($refuse) { Write-RdtLog -Message "clean drive: skipped, $refuse" -Level WARN -Path $Context.LogPath; return }
    $drive = $drive.Substring(0, 2)
    if (-not (Test-Path -LiteralPath "$drive\")) { return }
    $folders = @(Get-ChildItem -LiteralPath "$drive\" -Directory -Force | ForEach-Object FullName)
    $store = Get-RdtVariable $Context.Variables 'OSDStateStorePath'
    # The old Windows saved the path with its own drive letter; WinPE can give the volume another one.
    $oldDrive = Get-RdtVariable $Context.Variables 'RdtOldSystemDrive'
    if ($oldDrive -and $store.StartsWith($oldDrive, [StringComparison]::OrdinalIgnoreCase)) { $store = $drive + $store.Substring(2) }
    foreach ($folder in (Get-RdtCleanDrivePlan -Folders $folders -StateStorePath $store)) {
        Write-RdtLog -Message "clean drive: deleting $folder" -Path $Context.LogPath
        Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $folder) {
            & takeown.exe /F $folder /R /A /D Y *> $null
            & icacls.exe $folder /grant '*S-1-5-32-544:F' /T /C /Q *> $null
            Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue
            # Applying over a partly cleaned volume mixes the old and new Windows.
            if (Test-Path -LiteralPath $folder) { throw "CleanDrive could not delete $folder." }
        }
    }
    Get-ChildItem -LiteralPath "$drive\" -File -Force | Remove-Item -Force -ErrorAction Stop
}
