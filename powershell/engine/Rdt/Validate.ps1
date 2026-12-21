# Pre-flight checks (ZTIValidate, ZTIBIOSCheck). Part of the Rdt module: dot-sourced by Rdt.psm1.

function ConvertTo-RdtInvariantDouble {
    param([string]$Text, [ref]$Value)
    return [double]::TryParse($Text, [Globalization.NumberStyles]::Float, [cultureinfo]::InvariantCulture, $Value) -and
        [double]::IsFinite($Value.Value) -and $Value.Value -ge 0
}

function Get-RdtValidateNumber {
    param($Variables, [string]$Name, [int]$FailureCode, $Failures, [switch]$Positive)
    $text = Get-RdtVariable $Variables $Name
    if (-not $text) { return }
    $number = 0.0
    if ((ConvertTo-RdtInvariantDouble -Text $text -Value ([ref]$number)) -and (-not $Positive -or $number -gt 0)) { return $number }
    $Failures.Add(@{ Code = $FailureCode; Message = "Invalid $Name setting '$text'. Use an invariant decimal number." })
}

function Get-RdtValidatePlan {
    <#
        .SYNOPSIS
            Pure planner for the ZTIValidate step (pre-flight safety checks).
        .DESCRIPTION
            Ports ZTIValidate.wsf: client/server mismatch on refresh, the
            OSInstall authorization flag, refresh downgrade and wrong-target
            guards, minimum memory/CPU and target-disk space checks. Failures
            carry the legacy result codes (9801-9809) so callers can abort with
            the same numbers legacy reports. Facts not present in $Variables are
            read from $Facts (populated by the executor from CIM).
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [AllowNull()][hashtable]$Facts
    )

    if ($null -eq $Facts) { $Facts = @{} }

    $failures = [System.Collections.Generic.List[object]]::new()
    $notes = [System.Collections.Generic.List[object]]::new()

    $deploymentType = [string](Get-RdtVariable $Variables 'DeploymentType')
    $isRefresh = $deploymentType -ieq 'REFRESH'

    # Client/server mismatch (ZTIValidate events 41044/41045); refresh only.
    if ($isRefresh) {
        $verifyOs = [string](Get-RdtVariable $Variables 'VerifyOS')
        $isServer = (Get-RdtVariable $Variables 'IsServerOS') -ieq 'TRUE'
        if ($verifyOs -ieq 'CLIENT' -and $isServer) {
            $failures.Add(@{ Code = 9801; Message = 'Attempting to deploy a client operating system to a machine running a server operating system.' })
        }
        elseif ($verifyOs -ieq 'SERVER' -and -not $isServer) {
            $failures.Add(@{ Code = 9802; Message = 'Attempting to deploy a server operating system to a machine running a client operating system.' })
        }
        elseif (-not $verifyOs) {
            $notes.Add('VerifyOS property not set, OS check bypassed')
        }
    }

    # OSInstall authorization flag (event 41046).
    $osInstall = Get-RdtVariable $Variables 'OSInstall'
    if ($osInstall) {
        $first = $osInstall.Substring(0, 1)
        if ($first -ine 'Y') {
            $failures.Add(@{ Code = 9803; Message = "Machine is not authorized for upgrading (OSInstall=$osInstall), aborting." })
        }
        else {
            $notes.Add('OSInstall flag is set, install is allowed.')
        }
    }
    else {
        $notes.Add('OSInstall flag is not set, validation check bypassed.')
    }

    # Refresh from a newer OS to an older OS is not supported (event 41048).
    if ($isRefresh) {
        $imageBuild = [string](Get-RdtVariable $Variables 'ImageBuild')
        if ($imageBuild) {
            $current = [string](Get-RdtVariable $Variables 'OSCurrentVersion')
            $imgMatch = [regex]::Match($imageBuild, '(\d+)(?:\.(\d+))?')
            $curMatch = [regex]::Match($current, '(\d+)(?:\.(\d+))?')
            if ($imgMatch.Success -and $curMatch.Success) {
                $imgMajor = [int]$imgMatch.Groups[1].Value
                $imgMinor = if ($imgMatch.Groups[2].Success) { [int]$imgMatch.Groups[2].Value } else { 0 }
                $curMajor = [int]$curMatch.Groups[1].Value
                $curMinor = if ($curMatch.Groups[2].Success) { [int]$curMatch.Groups[2].Value } else { 0 }
                if ($imgMajor -lt $curMajor -or ($imgMajor -eq $curMajor -and $imgMinor -lt $curMinor)) {
                    $failures.Add(@{ Code = 9808; Message = 'Refresh from a newer OS version to an older OS version is not supported. You must perform a NewComputer deployment.' })
                }
            }
            else {
                $notes.Add('ImageBuild could not be determined, assuming ConfigMgr deployment')
            }
        }
    }

    # Refreshing onto a different partition than the current OS is not supported.
    if ($isRefresh) {
        $destRefresh = (Get-RdtVariable $Variables 'DestinationOSRefresh') -ieq 'OKTOUSEOTHERDISKANDPARTITION'
        $targetDrive = [string](Get-RdtVariable $Variables 'OSDisk')
        if (-not $targetDrive) { $targetDrive = [string](Get-RdtVariable $Variables 'DestinationOSDriveLetter') }
        if (-not $targetDrive) { $targetDrive = [string]$Facts['TargetDrive'] }
        $systemDrive = [string]$Facts['SystemDrive']
        $targetDrive = $targetDrive.TrimEnd('\')
        $systemDrive = $systemDrive.TrimEnd('\')
        if (-not $destRefresh -and $targetDrive -and $systemDrive -and ($targetDrive -ine $systemDrive)) {
            $failures.Add(@{ Code = 9809; Message = 'Refresh onto a partition that does not match the current OS partition is not supported. You must perform a NewComputer deployment.' })
        }
    }

    # Minimum memory: ImageMemory minus 64MB shared video, default 448MB.
    $memoryMb = Get-RdtValidateNumber $Variables 'Memory' 9804 $failures
    $imageMemoryMb = Get-RdtValidateNumber $Variables 'ImageMemory' 9804 $failures
    if ($null -eq $memoryMb) {
        $detectedMemory = 0.0
        if (ConvertTo-RdtInvariantDouble -Text $Facts['MemoryMB'] -Value ([ref]$detectedMemory)) {
            $memoryMb = $detectedMemory
            if (Get-RdtVariable $Variables 'Memory') { $notes.Add('Using detected memory because the Memory override is invalid.') }
        } else { $notes.Add('Unable to detect physical memory.') }
    }
    $requiredMb = if ($null -ne $imageMemoryMb) { $imageMemoryMb - 64 } else { 448.0 }
    if ($null -ne $memoryMb -and $memoryMb -lt $requiredMb) {
        $failures.Add(@{ Code = 9804; Message = "${memoryMb}MB of memory is not sufficient. At least ${requiredMb}MB of memory is required." })
    }

    # Minimum CPU speed (skipped on VMs); ImageProcessorSpeed minus 10MHz, default 790.
    $isVmRaw = Get-RdtVariable $Variables 'IsVM'
    if (-not $isVmRaw) { $isVmRaw = [string]$Facts['IsVM'] }
    $cpuMhz = Get-RdtValidateNumber $Variables 'ProcessorSpeed' 9805 $failures
    $imageSpeedMhz = Get-RdtValidateNumber $Variables 'ImageProcessorSpeed' 9805 $failures
    if ($isVmRaw -ine 'True') {
        if ($null -eq $cpuMhz) {
            $detectedSpeed = 0.0
            if (ConvertTo-RdtInvariantDouble -Text $Facts['ProcessorSpeedMHz'] -Value ([ref]$detectedSpeed)) {
                $cpuMhz = $detectedSpeed
                if (Get-RdtVariable $Variables 'ProcessorSpeed') { $notes.Add('Using detected processor speed because the ProcessorSpeed override is invalid.') }
            } else { $notes.Add('Unable to detect processor speed.') }
        }
        $requiredMhz = if ($null -ne $imageSpeedMhz) { $imageSpeedMhz - 10 } else { 790.0 }
        if ($null -ne $cpuMhz -and $cpuMhz -lt $requiredMhz) {
            $failures.Add(@{ Code = 9805; Message = "Processor speed of ${cpuMhz}MHz is insufficient. At least ${requiredMhz}MHz is required. Ensure the machine is connected to AC power." })
        }
    }

    # Disk space for refresh/upgrade: image + 150MB (PE/logs) + 3000MB (setup).
    if ($deploymentType -ieq 'REFRESH' -or $deploymentType -ieq 'UPGRADE') {
        $imageMb = Get-RdtValidateNumber $Variables 'ImageSize' 9807 $failures
        $wimMb = 0.0
        $hasWim = ConvertTo-RdtInvariantDouble -Text $Facts['ImageWimSizeMB'] -Value ([ref]$wimMb)
        $multiplier = (Get-RdtValidateNumber $Variables 'ImageSizeMultiplier' 9807 $failures -Positive) ?? 2.5

        if ($null -ne $imageMb) {
            $notes.Add("Using specified ImageSize = $imageMb")
        }
        elseif ($hasWim) {
            $imageMb = ([math]::Floor($wimMb) + 1) * $multiplier
            $notes.Add("Estimated image size (assuming ${multiplier}x compression) = $imageMb")
        }
        else {
            $imageMb = 7168
            $notes.Add('WARNING - Cannot determine image size, guessing 7GB')
        }

        $neededMb = $imageMb + 150 + 3000
        $driveMb = Get-RdtValidateNumber $Variables 'DriveSizeMB' 9807 $failures
        if ($null -eq $driveMb) {
            $detectedDrive = 0.0
            if (ConvertTo-RdtInvariantDouble -Text $Facts['DriveSizeMB'] -Value ([ref]$detectedDrive)) { $driveMb = $detectedDrive }
        }
        if ($null -ne $driveMb) {
            $totalMb = [math]::Floor($driveMb) - 1
            if ($totalMb -gt $neededMb) {
                $notes.Add("Enough space is available on the target drive.")
            }
            else {
                $shortfall = [math]::Ceiling($neededMb - $totalMb)
                $failures.Add(@{ Code = 9807; Message = "Insufficient space is available on the target drive. An additional ${shortfall}MB is required." })
            }
        }
        elseif (-not (Get-RdtVariable $Variables 'DriveSizeMB')) {
            $notes.Add('WARNING - Unable to detect size of the target drive, assuming enough space is available.')
        }
    }
    elseif ($deploymentType -ieq 'NEWCOMPUTER') {
        $notes.Add('Assuming that the drive has enough disk space (once cleaned)')
    }
    else {
        $notes.Add('WARNING - Unable to determine deployment type, assuming it is OK to continue')
    }

    [pscustomobject]@{
        DeploymentType = $deploymentType
        Notes          = @($notes)
        Failures       = @($failures)
    }
}

function Invoke-RdtValidate {
    <#
        .SYNOPSIS
            Runs the ZTIValidate pre-flight checks.
        .DESCRIPTION
            Checks live in Get-RdtValidatePlan. This executor gathers machine
            facts (memory, CPU speed, VM hint, target disk size) from CIM when
            the gathered variables do not already carry them, then fails the
            task sequence with the first legacy result code (9801-9809).
    #>
    param(
        [Parameter(Mandatory)][hashtable]$Context
    )

    $variables = $Context.Variables
    $facts = @{}

    $override = 0.0
    if (-not (ConvertTo-RdtInvariantDouble -Text (Get-RdtVariable $variables 'Memory') -Value ([ref]$override))) {
        try {
            $cs = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop
            if ($null -ne $cs.TotalPhysicalMemory) {
                $facts['MemoryMB'] = [string][math]::Round($cs.TotalPhysicalMemory / 1MB)
            }
        }
        catch { Write-Verbose "validate: Win32_ComputerSystem failed: $_" }
    }
    if (-not (ConvertTo-RdtInvariantDouble -Text (Get-RdtVariable $variables 'ProcessorSpeed') -Value ([ref]$override))) {
        try {
            $cpu = Get-CimInstance -ClassName Win32_Processor -ErrorAction Stop | Select-Object -First 1
            if ($null -ne $cpu.MaxClockSpeed) { $facts['ProcessorSpeedMHz'] = [string]$cpu.MaxClockSpeed }
        }
        catch { Write-Verbose "validate: Win32_Processor failed: $_" }
    }
    if (-not (Get-RdtVariable $variables 'IsVM')) {
        try {
            $cs = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop
            $hint = "$($cs.Manufacturer) $($cs.Model)"
            if ($hint -match 'VMware|Virtual|QEMU|innotek|Xen|Hyper-V|VirtualBox|KVM|Bochs') {
                $facts['IsVM'] = 'True'
            }
        }
        catch { Write-Verbose "validate: VM detection failed: $_" }
    }

    $target = Get-RdtVariable $variables 'OSDisk'
    if (-not $target) { $target = Get-RdtVariable $variables 'DestinationOSDriveLetter' }
    if (-not $target) { $target = $env:SystemDrive }
    $facts['TargetDrive'] = ([string]$target).TrimEnd('\')
    $facts['SystemDrive'] = ([string]$env:SystemDrive).TrimEnd('\')

    try {
        $disk = Get-CimInstance -ClassName Win32_LogicalDisk -ErrorAction Stop |
            Where-Object { $_.DeviceID -ieq $facts['TargetDrive'] } | Select-Object -First 1
        if ($disk -and $null -ne $disk.FreeSpace) { $facts['DriveSizeMB'] = [string][math]::Floor($disk.FreeSpace / 1MB) }
    }
    catch { Write-Verbose "validate: target disk size lookup failed: $_" }

    $wim = ''
    try { $wim = (Find-RdtOsImage -Variables $variables).ImageFile }
    catch {
        $osdPath = Get-RdtVariable $variables 'OSDPACKAGEPATH'
        if ($osdPath) { $wim = Join-Path $osdPath 'OS.WIM' }
    }
    if ($wim -and (Test-Path -LiteralPath $wim -PathType Leaf)) {
        try {
            $facts['ImageWimSizeMB'] = [string][math]::Round((Get-Item -LiteralPath $wim).Length / 1MB)
        }
        catch { Write-Verbose "validate: cannot stat ${wim}: $_" }
    }

    $plan = Get-RdtValidatePlan -Variables $variables -Facts $facts
    foreach ($note in $plan.Notes) {
        Write-RdtLog -Message "validate: $note" -Path $Context.LogPath
    }
    if ($plan.Failures.Count -gt 0) {
        $first = $plan.Failures[0]
        Write-RdtLog -Message "validate: $($first.Message)" -Level ERROR -Path $Context.LogPath
        return [int]$first.Code
    }
    return 0
}

function Test-RdtBiosBlocked {
    <# ZTIBIOSCheck.wsf: names of ZTIBIOSCheck.xml LOOKUP entries whose every DATA value matches this machine. #>
    param([Parameter(Mandatory)][xml]$Xml, [string]$Manufacturer, [string]$Model, [string]$ReleaseDate)

    $hits = @()
    foreach ($lookup in $Xml.SelectNodes('//DRIVER/LOOKUP')) {
        $data = @($lookup.SelectNodes("./DATA[@VALUETYPE='string']"))
        if (-not $data.Count) { continue }
        $match = $true
        foreach ($d in $data) {
            $expected = $d.GetAttribute('VALUE')
            $actual = switch ($d.GetAttribute('NAME')) {
                'Computer Manufacturer' { $Manufacturer }
                'Model' { $Model }
                'Date' {
                    if ($ReleaseDate -match '^(\d{8})\.') {
                        [datetime]::ParseExact($Matches[1], 'yyyyMMdd', [cultureinfo]::InvariantCulture).ToString('yyyy-MM-dd')
                    } else { $ReleaseDate }
                }
                default { $null }
            }
            if ($null -eq $actual) { $match = $false; break }
            if ($d.GetAttribute('NAME') -eq 'Date' -and $expected -and $actual) {
                $expDt = [datetime]::MinValue; $actDt = [datetime]::MinValue
                if ([datetime]::TryParse($expected, [cultureinfo]::InvariantCulture, [Globalization.DateTimeStyles]::None, [ref]$expDt) -and
                    [datetime]::TryParse($actual, [cultureinfo]::InvariantCulture, [Globalization.DateTimeStyles]::None, [ref]$actDt)) {
                    if ($actDt.Date -ne $expDt.Date) { $match = $false; break }
                    continue
                }
            }
            if ($actual -ne $expected) { $match = $false; break }
        }
        if ($match) { $hits += $lookup.GetAttribute('NAME') }
    }
    return $hits
}

function Invoke-RdtBiosCheck {
    param([Parameter(Mandatory)][hashtable]$Context)

    $file = Find-RdtFile -FileName 'ZTIBIOSCheck.xml' -Variables $Context.Variables
    if (-not $file -or $Context.Simulate) { Write-RdtLog -Message "BIOS check: list $(if ($file) { $file } else { 'not found' })" -Path $Context.LogPath; return 0 }
    try { [xml]$xml = Get-Content -LiteralPath $file -Raw } catch { return 0 }
    $bios = Get-CimInstance Win32_BIOS | Select-Object -First 1
    $product = Get-CimInstance Win32_ComputerSystemProduct | Select-Object -First 1
    if (-not $product) { return 0 }
    $hits = @(Test-RdtBiosBlocked -Xml $xml -Manufacturer $product.Vendor -Model $product.Name -ReleaseDate ([string]$bios.ReleaseDate))
    foreach ($h in $hits) { Write-RdtLog -Message "BIOS check: incompatible BIOS ($h)" -Level ERROR -Path $Context.LogPath }
    return $(if ($hits.Count) { 1 } else { 0 })
}
