# Deployment performance helpers: high-performance power plan, scoped Defender staging exclusions,
# offline first-logon animation skip, and phase-by-phase timing breakdown.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

$script:RdtHighPerfScheme = '8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c'
$script:RdtBalancedScheme = '381b4222-f694-41f0-9685-ff5bb260df2e'
$script:RdtGuidPattern = '([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})'

function Set-RdtHighPerformancePowerPlan {
    <# Activate High Performance during deployment to avoid CPU throttling on decompression; saves previous scheme for restore. #>
    param($Variables, [string]$LogPath, [switch]$Simulate)
    if ($Simulate -or -not $IsWindows -or (Get-RdtVariable $Variables 'HighPerformancePowerPlan') -ieq 'NO') { return }
    try {
        # The plan of Windows PE, or of the Windows it replaces, is not the one of the new Windows.
        if ((Get-RdtCurrentPhase) -eq 'WinPE') { $Variables['RdtPreviousPowerScheme'] = '' }
        elseif (-not (Get-RdtVariable $Variables 'RdtPreviousPowerScheme')) {
            $active = (& powercfg.exe /getactivescheme 2>&1) -join ' '
            if ($LASTEXITCODE -eq 0 -and $active -match $script:RdtGuidPattern) {
                $Variables['RdtPreviousPowerScheme'] = $Matches[1]
            }
        }
        & powercfg.exe /setactive $script:RdtHighPerfScheme *> $null
        if ($LASTEXITCODE -eq 0) {
            $Variables['RdtHighPerformanceApplied'] = 'YES'
            Write-RdtLog -Message 'power: activated High Performance scheme' -Path $LogPath
        } else {
            Write-RdtLog -Message "power: could not activate High Performance scheme (exit $LASTEXITCODE)" -Level WARN -Path $LogPath
        }
    } catch {
        Write-RdtLog -Message "power: High Performance skipped: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}

function Restore-RdtPowerPlan {
    <# Restore the saved power scheme (or Balanced if High Performance was applied without a saved GUID). #>
    param($Variables, [string]$LogPath, [switch]$Simulate)
    if ($Simulate -or -not $IsWindows) { return }
    $target = [string](Get-RdtVariable $Variables 'RdtPreviousPowerScheme')
    if (-not $target -and (Test-RdtYes $Variables 'RdtHighPerformanceApplied')) {
        $target = $script:RdtBalancedScheme
    }
    if (-not $target -or $target -notmatch "\A$script:RdtGuidPattern\z") { return }
    try {
        & powercfg.exe /setactive $target *> $null
        if ($LASTEXITCODE -eq 0) {
            Write-RdtLog -Message "power: restored scheme $target" -Path $LogPath
            $Variables['RdtHighPerformanceApplied'] = ''
        } else {
            Write-RdtLog -Message "power: could not restore scheme $target (exit $LASTEXITCODE)" -Level WARN -Path $LogPath
        }
    } catch {
        Write-RdtLog -Message "power: restore skipped: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}

function Get-RdtDefenderStagingPaths {
    <# Return deduplicated RDT staging paths on the system drive for temporary Defender exclusions. #>
    param([string]$SystemDrive = $env:SystemDrive, [string]$TempPath = $env:TEMP)
    $drv = ([string]$SystemDrive).TrimEnd('\')
    if (-not $drv) { return @() }
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $list = [Collections.Generic.List[string]]::new()
    $candidates = @("$drv\RDT", "$drv\MININT", "$drv\SWSetup", "$drv\Windows\Temp")
    if ($TempPath) {
        $cleanTemp = $TempPath.TrimEnd('\')
        if ($cleanTemp.StartsWith("$drv\", [StringComparison]::OrdinalIgnoreCase)) { $candidates += $cleanTemp }
    }
    foreach ($p in $candidates) {
        if ($p -and $seen.Add($p)) { $list.Add($p) }
    }
    @($list)
}

function Set-RdtDefenderStagingExclusions {
    <# Add temporary FullOS Defender exclusions for RDT staging directories; tracks only newly added paths for revert. #>
    param($Variables, [string]$LogPath, [switch]$Simulate)
    if ($Simulate -or -not $IsWindows -or (Get-RdtCurrentPhase) -ne 'FullOS' -or
        (Get-RdtVariable $Variables 'DefenderStagingExclusions') -ieq 'NO') { return }
    try {
        if (-not (Get-Command Add-MpPreference -ErrorAction SilentlyContinue) -or
            -not (Get-Command Get-MpPreference -ErrorAction SilentlyContinue)) { return }
        $existing = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($ep in @((Get-MpPreference -ErrorAction Stop).ExclusionPath | Where-Object { $_ })) {
            [void]$existing.Add(([string]$ep).TrimEnd('\'))
        }
        $toAdd = @(Get-RdtDefenderStagingPaths | Where-Object { -not $existing.Contains($_.TrimEnd('\')) })
        if (-not $toAdd.Count) { return }
        Add-MpPreference -ExclusionPath $toAdd -ErrorAction Stop
        $tracked = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        $ordered = [Collections.Generic.List[string]]::new()
        foreach ($p in @(([string](Get-RdtVariable $Variables 'RdtDefenderAddedExclusions')) -split '\|' | Where-Object { $_ }) + $toAdd) {
            if ($tracked.Add($p)) { $ordered.Add($p) }
        }
        $Variables['RdtDefenderAddedExclusions'] = $ordered -join '|'
        Write-RdtLog -Message "defender: added temporary staging exclusions ($($toAdd -join ', '))" -Path $LogPath
    } catch {
        Write-RdtLog -Message "defender: staging exclusions skipped: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}

function Remove-RdtDefenderStagingExclusions {
    <# Remove only the Defender staging exclusions added by this deployment. #>
    param($Variables, [string]$LogPath, [switch]$Simulate)
    if ($Simulate -or -not $IsWindows -or (Get-RdtCurrentPhase) -ne 'FullOS') { return }
    $paths = @(([string](Get-RdtVariable $Variables 'RdtDefenderAddedExclusions')) -split '\|' | Where-Object { $_ })
    if (-not $paths.Count) { return }
    try {
        if (Get-Command Remove-MpPreference -ErrorAction SilentlyContinue) {
            Remove-MpPreference -ExclusionPath $paths -ErrorAction Stop
            $Variables['RdtDefenderAddedExclusions'] = ''
            Write-RdtLog -Message "defender: removed temporary staging exclusions ($($paths -join ', '))" -Path $LogPath
        }
    } catch {
        Write-RdtLog -Message "defender: could not remove staging exclusions: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}

function Set-RdtOfflineFirstLogonOptimization {
    <# Disable the first-logon animation in the applied OS SOFTWARE hive to speed up initial autologon transition.
       RdtFirstLogonAnimation notes what was there for Restore-RdtFirstLogonAnimation: a number, or 'none'. #>
    param([Parameter(Mandatory)][string]$TargetRoot, $Variables, [string]$LogPath, [switch]$Simulate)
    if ($Simulate -or -not $IsWindows -or (Get-RdtVariable $Variables 'SkipFirstLogonAnimation') -ieq 'NO') { return }
    $hive = Join-Path ($TargetRoot.TrimEnd('\')) 'Windows\System32\config\SOFTWARE'
    if (-not (Test-Path -LiteralPath $hive -PathType Leaf)) { return }
    & reg.exe load HKLM\RDT_OFFLINE_SW $hive *> $null
    if ($LASTEXITCODE -ne 0) {
        Write-RdtLog -Message "first-logon: could not load offline SOFTWARE hive (exit $LASTEXITCODE)" -Level WARN -Path $LogPath
        return
    }
    try {
        $key = 'HKLM\RDT_OFFLINE_SW\Microsoft\Windows\CurrentVersion\Policies\System'
        $before = Get-RdtFirstLogonAnimation $key
        if ($before -eq '0') { return }
        & reg.exe add $key /v EnableFirstLogonAnimation /t REG_DWORD /d 0 /f *> $null
        if ($LASTEXITCODE -eq 0) {
            $Variables['RdtFirstLogonAnimation'] = $before
            Write-RdtLog -Message 'first-logon: disabled first-logon animation offline' -Path $LogPath
        } else {
            Write-RdtLog -Message "first-logon: reg add exited $LASTEXITCODE" -Level WARN -Path $LogPath
        }
    } catch {
        Write-RdtLog -Message "first-logon: offline tweak skipped: $($_.Exception.Message)" -Level WARN -Path $LogPath
    } finally {
        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()
        & reg.exe unload HKLM\RDT_OFFLINE_SW *> $null
    }
}

function Get-RdtFirstLogonAnimation {
    <# The policy value in a key of reg.exe as a decimal number, or 'none'. #>
    param([Parameter(Mandatory)][string]$Key)
    $text = (& reg.exe query $Key /v EnableFirstLogonAnimation 2>&1) -join ' '
    if ($LASTEXITCODE -eq 0 -and $text -match 'REG_DWORD\s+0x([0-9a-fA-F]{1,8})') { [string][Convert]::ToUInt32($Matches[1], 16) } else { 'none' }
}

function Restore-RdtFirstLogonAnimation {
    <# At the end of the deployment: the policy as the image had it. Only when RDT changed it, and nobody else since. #>
    param($Variables, [string]$LogPath)
    $before = Get-RdtVariable $Variables 'RdtFirstLogonAnimation'
    if (-not $before -or -not $IsWindows) { return }
    $key = 'HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
    if ((Get-RdtFirstLogonAnimation $key) -eq '0') {
        if ($before -eq 'none') { & reg.exe delete $key /v EnableFirstLogonAnimation /f *> $null }
        else { & reg.exe add $key /v EnableFirstLogonAnimation /t REG_DWORD /d $before /f *> $null }
        if ($LASTEXITCODE) { Write-RdtLog -Message "first-logon: could not restore the animation (exit $LASTEXITCODE)" -Level WARN -Path $LogPath; return }
        Write-RdtLog -Message 'first-logon: restored the first-logon animation setting' -Path $LogPath
    }
    $Variables['RdtFirstLogonAnimation'] = ''
}

function Format-RdtTimingBreakdown {
    <# Format per-phase deployment timing summary (e.g. "Partition: 3s | Image Apply: 1m 2s (Total: 1m 5s)"). #>
    param([object[]]$Steps = @(), $StepSeconds)
    $map = if ($StepSeconds -is [string]) { ConvertFrom-RdtStepSeconds $StepSeconds }
        elseif ($StepSeconds -is [Collections.IDictionary]) { $StepSeconds }
        else { [ordered]@{} }
    if (-not $map.Count -or -not $Steps.Count) { return '' }
    $buckets = [ordered]@{
        'Partition'      = 0
        'Image Apply'    = 0
        'Drivers'        = 0
        'Updates'        = 0
        'Post-OS / Apps' = 0
        'Pre-flight'     = 0
        'Other'          = 0
    }
    $kinds = @{ partition = 'Partition'; wipedisk = 'Partition'; securewipe = 'Partition'; apply = 'Image Apply'; capture = 'Image Apply'
        drivers = 'Drivers'; vendorupdate = 'Drivers'; windowsupdate = 'Updates'; patches = 'Updates'; application = 'Post-OS / Apps'
        configure = 'Post-OS / Apps'; nicconfig = 'Post-OS / Apps'; domainjoin = 'Post-OS / Apps'; bitlocker = 'Post-OS / Apps'; tattoo = 'Post-OS / Apps'
        langpacks = 'Post-OS / Apps'; cleanup = 'Post-OS / Apps'; gather = 'Pre-flight'; validate = 'Pre-flight'; bioscheck = 'Pre-flight' }
    $total = 0
    $timed = 0
    foreach ($s in $Steps) {
        $key = [string]$s['Key']
        if (-not $key -or -not $map.Contains($key)) { continue }
        $sec = [int]$map[$key]
        $name = [string]$s['Name']
        $group = [string]$s['Group']
        # The kind of the step says it for renamed and translated steps too; the name only helps where there is none.
        $bucket = if ($kinds[[string]$s['Kind']]) { $kinds[[string]$s['Kind']] }
            elseif ($name -match 'partition|format|diskpart|wipe') { 'Partition' }
            elseif ($name -match 'driver') { 'Drivers' }
            elseif ($name -match 'update|patch') { 'Updates' }
            elseif ($name -match 'install operating system|apply|capture') { 'Image Apply' }
            elseif ($name -match 'application|configure|domain|bitlocker|tattoo|powershell|role|language|vendor|clean up' -or $group -match 'State Restore') { 'Post-OS / Apps' }
            elseif ($name -match 'gather|validate|bios|pre-flight' -or $group -match 'Initialization|Validation') { 'Pre-flight' }
            else { 'Other' }
        $buckets[$bucket] += $sec
        $total += $sec
        $timed++
    }
    if (-not $timed) { return '' }
    $fmt = { param([int]$s) if ($s -ge 60) { "$([int][Math]::Floor($s / 60))m $($s % 60)s" } else { "${s}s" } }
    $parts = @(foreach ($b in $buckets.Keys) {
            if ($buckets[$b] -gt 0) { "${b}: $(& $fmt $buckets[$b])" }
        })
    if (-not $parts.Count) { return "Total: 0s" }
    ($parts -join ' | ') + " (Total: $(& $fmt $total))"
}
