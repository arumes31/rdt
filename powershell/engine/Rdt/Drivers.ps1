# Driver matching, injection and vendor update tools. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtDriverPackKey {
    <#
        The DriverPacks\<Make>\<Key> folder of this hardware: Lenovo by machine
        type (first four characters of the model), Dell by system SKU, HP by
        baseboard product, anything else by its model.
    #>
    param($Variables)
    # The wizard can name another model's pack (DriverPack=<Make>\<Key>) when this model has none.
    if ((Get-RdtVariable $Variables 'DriverPack') -match '\A([^\\/:*?"<>|.][^\\/:*?"<>|]*)\\([^\\/:*?"<>|.][^\\/:*?"<>|]*)\z') {
        return [pscustomobject]@{ Make = $Matches[1]; Key = $Matches[2].ToUpperInvariant() }
    }
    $make = [string](Get-RdtVariable $Variables 'Make')
    $model = [string](Get-RdtVariable $Variables 'Model')
    $pick = switch -Regex ($make) {
        '^LENOVO' { if ($model.Length -ge 4) { 'Lenovo', $model.Substring(0, 4) } ; break }
        '^Dell' { 'Dell', [string](Get-RdtVariable $Variables 'SystemSKU'); break }
        '^(HP|Hewlett)' { 'HP', [string](Get-RdtVariable $Variables 'Product'); break }
        '^Microsoft' { 'Microsoft', $model; break }
        default { $make.Trim(), $model }
    }
    if (-not $pick -or -not $pick[0] -or -not $pick[1]) { return $null }
    # The key becomes a folder name.
    $key = ($pick[1].Trim().ToUpperInvariant() -replace '[\\/:*?"<>|]', '_')
    [pscustomobject]@{ Make = $pick[0]; Key = $key }
}

function Get-RdtDriverModel {
    <# This hardware for the server's driver coverage report. Pack is empty for a make without vendor packs. #>
    param($Variables)
    $facts = @{}
    # Not DriverPack: the wizard may have chosen the pack of another model.
    foreach ($name in 'Make', 'Model', 'SystemSKU', 'Product') { $facts[$name] = [string](Get-RdtVariable $Variables $name) }
    $pack = Get-RdtDriverPackKey $facts
    [ordered]@{
        Make  = $facts['Make']
        Model = $facts['Model']
        Pack  = if ($pack -and $pack.Make -in 'Lenovo', 'Dell', 'HP') { "$($pack.Make) $($pack.Key)" } else { '' }
    }
}

function Get-RdtInfHardwareIds {
    <#
        Hardware IDs of an INF: the models sections named in [Manufacturer]
        (with any decoration such as .NTamd64.10.0), one "desc = install, id,
        id..." line per device. %token% IDs resolve through [Strings].
    #>
    param([string]$Path)
    $sections = @{}
    $current = $null
    foreach ($raw in (Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue)) {
        $line = ($raw -replace ';.*$', '').Trim()
        if (-not $line) { continue }
        if ($line -match '^\[(.+)\]$') {
            $current = $Matches[1].Trim().ToLowerInvariant()
            if (-not $sections.ContainsKey($current)) { $sections[$current] = [System.Collections.Generic.List[string]]::new() }
        } elseif ($current) { $sections[$current].Add($line) }
    }
    $strings = @{}
    foreach ($l in @($sections['strings'])) { if ($l -match '^([^=]+)=(.*)$') { $strings[$Matches[1].Trim().ToLowerInvariant()] = $Matches[2].Trim().Trim('"') } }
    $models = @(foreach ($l in @($sections['manufacturer'])) {
        if ($l -match '=(.*)$') { (($Matches[1] -split ',')[0]).Trim().Trim('"').ToLowerInvariant() }
    })
    $ids = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($name in $sections.Keys) {
        if (-not ($models | Where-Object { $name -eq $_ -or $name.StartsWith("$_.") })) { continue }
        foreach ($l in $sections[$name]) {
            if ($l -notmatch '=(.*)$') { continue }
            foreach ($id in @($Matches[1] -split ',' | Select-Object -Skip 1)) {
                $id = $id.Trim().Trim('"')
                if ($id -match '^%(.+)%$' -and $strings.ContainsKey($Matches[1].ToLowerInvariant())) { $id = $strings[$Matches[1].ToLowerInvariant()] }
                if ($id) { [void]$ids.Add($id) }
            }
        }
    }
    @($ids)
}

function Get-RdtHardwareIds {
    # The PnP IDs ZTIDrivers matches (PnpEnum: HardwareID and CompatibleID of every device).
    try {
        @(Get-CimInstance Win32_PnPEntity -ErrorAction Stop | ForEach-Object { $_.HardwareID; $_.CompatibleID } | Where-Object { $_ } | Sort-Object -Unique)
    } catch { @() }
}

function Get-RdtVendorUpdatePlan {
    <#
        Vendor update step (RDTVendorUpdate): the vendor's own tool brings drivers,
        BIOS and firmware to the latest release after setup. Returns the tool, where
        it lives, its winget package (installed when the tool is missing) and its
        silent arguments; or Skip with the reason. Makes are matched like
        Get-RdtDriverPackKey, without needing a model.
    #>
    param($Variables, [string]$ProgramFiles = $env:ProgramFiles, [string]$ProgramFilesX86 = ${env:ProgramFiles(x86)}, [string]$SystemDrive = $env:SystemDrive)
    if ((Get-RdtVariable $Variables 'VendorUpdate') -ine 'YES') { return [pscustomobject]@{ Skip = 'VendorUpdate is not YES' } }
    if ((Get-RdtVariable $Variables 'IsVM') -ieq 'True') { return [pscustomobject]@{ Skip = 'virtual machine' } }
    $make = [string](Get-RdtVariable $Variables 'Make')
    $logDir = [string](Get-RdtVariable $Variables 'LOGPATH')
    if (-not $logDir) { $logDir = Join-Path $SystemDrive 'MININT\SMSOSD\OSDLOGS' }
    switch -Regex ($make) {
        '^LENOVO' {
            # System Update reads Lenovo's CDN (Thin Installer only reads a repository).
            # Switches: https://docs.lenovocdrt.com/guides/sus/su_dg/su_dg_ch5/ (5.1). Reboot
            # type 3 only: types 1, 4 and 5 (most BIOS/firmware) reboot or prompt by themselves.
            $arguments = @('/CM', '-search', 'A', '-action', 'INSTALL', '-includerebootpackages', '3', '-noreboot', '-noicon', '-nolicense', '-exporttowmi')
            $repo = [string](Get-RdtVariable $Variables 'VendorUpdateRepository')
            if ($repo) { $arguments += @('-repository', $repo) }
            return [pscustomobject]@{
                Make = 'Lenovo'; Tool = 'Lenovo System Update'; WingetId = 'Lenovo.SystemUpdate'
                Paths = @((Join-Path $ProgramFilesX86 'Lenovo\System Update\tvsu.exe'), (Join-Path $ProgramFiles 'Lenovo\System Update\tvsu.exe'))
                Arguments = $arguments
            }
        }
        '^Dell' {
            # https://www.dell.com/support/manuals/en-us/command-update/dcu_rg/dell-command-update-cli-commands?guid=guid-92619086-5f7c-4a05-bce2-0d560c15e8ed
            return [pscustomobject]@{
                Make = 'Dell'; Tool = 'Dell Command | Update'; WingetId = 'Dell.CommandUpdate.Universal'
                Paths = @((Join-Path $ProgramFiles 'Dell\CommandUpdate\dcu-cli.exe'), (Join-Path $ProgramFilesX86 'Dell\CommandUpdate\dcu-cli.exe'))
                Arguments = @('/applyUpdates', '-silent', '-reboot=disable', '-autoSuspendBitLocker=enable', "-outputLog=$(Join-Path $logDir 'DellCommandUpdate.log')")
            }
        }
        '^(HP|Hewlett)' {
            # HP Image Assistant user guide, ch. 6: https://ftp.hp.com/pub/caps-softpaq/cmit/whitepapers/HPIAUserGuide.pdf
            # (no /Noninteractive: it shows a progress bar over the RDT progress screen).
            $hpia = Join-Path $SystemDrive 'SWSetup\HPImageAssistant'
            return [pscustomobject]@{
                Make = 'HP'; Tool = 'HP Image Assistant'; WingetId = 'HP.ImageAssistant'
                Paths = @(Join-Path $hpia 'HPImageAssistant.exe')
                Arguments = @('/Operation:Analyze', '/Category:All', '/Selection:All', '/Action:Install', '/Silent',
                    "/ReportFolder:$(Join-Path $logDir 'HPIA')", "/SoftPaqDownloadFolder:$(Join-Path $SystemDrive 'SWSetup\HPIA-SoftPaqs')")
            }
        }
    }
    [pscustomobject]@{ Skip = "no vendor update tool for make '$make'" }
}

function Get-RdtVendorUpdateResult {
    <#
        ok / none / reboot / retry (reboot first, then run again) / fail for a tool's exit code.
        Lenovo: 3010 per System Update Suite guide 5.2.1 (documented for Thin Installer; System
          Update publishes no codes, 0 assumed success).
        Dell: dcu_rg "Command Line Interface Error codes" (0, 1 reboot, 5 reboot pending, 500 none).
        HP: HPIA user guide table 7-1 (0, 256/257 none, 3010 reboot, 3011 skipped not-auto-installable).
    #>
    param([string]$Make, [int]$ExitCode)
    $map = switch ($Make) {
        'Lenovo' { @{ 0 = 'ok'; 3010 = 'reboot' } }
        'Dell' { @{ 0 = 'ok'; 1 = 'reboot'; 5 = 'retry'; 500 = 'none' } }
        'HP' { @{ 0 = 'ok'; 256 = 'none'; 257 = 'none'; 3010 = 'reboot'; 3011 = 'ok' } }
        default { @{ 0 = 'ok' } }
    }
    if ($map.ContainsKey($ExitCode)) { return $map[$ExitCode] }
    'fail'
}

function Get-RdtVendorInstaller {
    param($Variables, [string]$Make)

    $root = Get-RdtVariable $Variables 'DeployRoot'
    $path = Get-RdtVariable $Variables 'VendorUpdateInstaller'
    if ($path) {
        if (-not [IO.Path]::IsPathFullyQualified($path) -and $root) { $path = Join-Path $root $path }
    } elseif ($root) {
        $path = Join-Path $root "Tools\VendorUpdate\$Make\installer.msi"
    }
    if (-not $path -or -not (Test-Path -LiteralPath $path -PathType Leaf)) { return }
    $arguments = Get-RdtVariable $Variables 'VendorUpdateInstallerArguments'
    switch ([IO.Path]::GetExtension($path)) {
        '.msi' { return @{ Path = $path; Program = 'msiexec.exe'; Arguments = "/i `"$path`" /qn /norestart $arguments" } }
        '.exe' { return @{ Path = $path; Program = $path; Arguments = $arguments } }
    }
}

function Install-RdtVendorTool {
    <# The path of the plan's tool, installed first if need be; '' when that fails. Restart: its installer needs a restart, and the step then runs again. #>
    param([hashtable]$Context, [Parameter(Mandatory)]$Plan, [string]$Label, [string]$Level)
    $vars = $Context.Variables
    $found = { param([string]$Path, [bool]$Restart) [pscustomobject]@{ Path = $Path; Restart = $Restart } }
    $exe = $plan.Paths | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    $localInstaller = if (-not $exe) { Get-RdtVendorInstaller -Variables $vars -Make $plan.Make }
    if ($Context.Simulate) {
        $source = if ($exe) { $exe } elseif ($localInstaller) { "install $($localInstaller.Path), then $($plan.Paths[0])" }
            else { "winget install $($plan.WingetId), then $($plan.Paths[0])" }
        Write-RdtLog -Message "${Label}: simulate $($plan.Tool): $source $($plan.Arguments -join ' ')" -Path $Context.LogPath
        return & $found '' $false
    }
    if ($localInstaller) {
        Write-RdtLog -Message "${Label}: installing $($plan.Tool) from $($localInstaller.Path)" -Path $Context.LogPath
        try {
            $params = @{ FilePath = $localInstaller.Program; Wait = $true; PassThru = $true; ErrorAction = 'Stop' }
            if ($localInstaller.Arguments) { $params.ArgumentList = $localInstaller.Arguments }
            $install = Start-Process @params
            if ($install.ExitCode -in 3010, 1641) {
                $vars['SMSTSRebootRequested'] = 'true'
                if (-not (Test-RdtYes $vars 'VendorInstallerRetried')) {
                    $vars['VendorInstallerRetried'] = 'YES'
                    $vars['SMSTSRetryRequested'] = 'true'
                    return & $found '' $true
                }
                Write-RdtLog -Message "${Label}: local installer still requests a restart; retaining the restart without another retry" -Level WARN -Path $Context.LogPath
            } elseif ($install.ExitCode -ne 0) {
                Write-RdtLog -Message "${Label}: local installer exited $($install.ExitCode)" -Level WARN -Path $Context.LogPath
            }
        } catch { Write-RdtLog -Message "${Label}: local installer failed: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
        $exe = $plan.Paths | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    }
    if (-not $exe) {
        $winget = Resolve-RdtWingetPath
        if ($winget) {
            Write-RdtLog -Message "${Label}: installing $($plan.Tool) ($($plan.WingetId)) with winget" -Path $Context.LogPath
            $oldPath = $env:PATH
            try {
                # winget also pulls dependencies (DCU needs the .NET 8 Desktop Runtime).
                $env:PATH = ((Get-RdtWingetSearchPath -WingetPath $winget) -join ';') + ";$oldPath"
                $output = & $winget install --id $plan.WingetId -e --source winget --silent --accept-package-agreements --accept-source-agreements 2>&1
                foreach ($line in @($output)) { if ("$line".Trim()) { Write-RdtLog -Message "[$Label] $line" -Path $Context.LogPath } }
            } catch {
                Write-RdtLog -Message "${Label}: winget failed: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
            } finally { $env:PATH = $oldPath }
            $exe = $plan.Paths | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
        }
        if (-not $exe) {
            Write-RdtLog -Message "${Label}: $($plan.Tool) is not installed and could not be installed (winget $(if ($winget) { 'failed' } else { 'missing' }))" -Level $level -Path $Context.LogPath
            return & $found '' $false
        }
    }
    & $found $exe $false
}

function Invoke-RdtVendorUpdate {
    <# Runs the vendor update tool; tool errors only WARN unless VendorUpdateRequired=YES. #>
    param([hashtable]$Context)
    $vars = $Context.Variables
    $plan = Get-RdtVendorUpdatePlan -Variables $vars
    if ($plan.PSObject.Properties['Skip']) {
        Write-RdtLog -Message "vendor update: skipped ($($plan.Skip))" -Path $Context.LogPath
        return 0
    }
    $failCode = if ((Get-RdtVariable $vars 'VendorUpdateRequired') -ieq 'YES') { 1 } else { 0 }
    $level = if ($failCode) { 'ERROR' } else { 'WARN' }
    $tool = Install-RdtVendorTool -Context $Context -Plan $plan -Label 'vendor update' -Level $level
    if ($Context.Simulate -or $tool.Restart) { return 0 }
    $exe = $tool.Path
    if (-not $exe) { return $failCode }
    Write-RdtLog -Message "vendor update: $exe $($plan.Arguments -join ' ')" -Path $Context.LogPath
    try {
        $psi = [System.Diagnostics.ProcessStartInfo]::new($exe)
        foreach ($arg in @($plan.Arguments)) { $psi.ArgumentList.Add([string]$arg) }
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $procRes = Invoke-RdtInstallerProcess -StartInfo $psi -TimeoutSeconds 3600 -LogPath $Context.LogPath
        if ($procRes.TimedOut) {
            Write-RdtLog -Message "vendor update: $($plan.Tool) timed out after 60 min" -Level $level -Path $Context.LogPath
            return $failCode
        }
        $code = if ($null -ne $procRes.ExitCode) { [int]$procRes.ExitCode } else { 0 }
    } catch {
        Write-RdtLog -Message "vendor update: cannot run $exe`: $($_.Exception.Message)" -Level $level -Path $Context.LogPath
        return $failCode
    }
    if ($plan.Make -eq 'Lenovo') {
        # shortcut: tvsu.exe hands the work to Tvsukernel.exe and may return first; unverified on hardware.
        Get-Process -Name 'Tvsukernel' -ErrorAction SilentlyContinue | Wait-Process -Timeout 7200 -ErrorAction SilentlyContinue
    }
    $result = Get-RdtVendorUpdateResult -Make $plan.Make -ExitCode $code
    Write-RdtLog -Message "vendor update: $($plan.Tool) exit $code ($result)" -Path $Context.LogPath
    switch ($result) {
        'reboot' { $vars['SMSTSRebootRequested'] = 'true' }
        'retry' {
            $vars['SMSTSRebootRequested'] = 'true'
            # Once only: a reboot pending before the run means nothing was installed yet.
            if ((Get-RdtVariable $vars 'VendorUpdateRetried') -ine 'YES') { $vars['VendorUpdateRetried'] = 'YES'; $vars['SMSTSRetryRequested'] = 'true' }
        }
        'fail' {
            Write-RdtLog -Message "vendor update: $($plan.Tool) failed with exit code $code" -Level $level -Path $Context.LogPath
            return $failCode
        }
    }
    0
}

function Select-RdtDriverSources {
    param($Drivers, [string]$Root, [string]$Architecture, [switch]$All, [string[]]$HardwareIds, $Notes, $Used = [Collections.Generic.List[string]]::new())

    $sources = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $pnp = [Collections.Generic.HashSet[string]]::new([string[]]@($HardwareIds), [StringComparer]::OrdinalIgnoreCase)
    foreach ($driver in $Drivers) {
        $source = ([string]$driver.SelectSingleNode('Source')?.InnerText) -replace '^\.\\', ''
        if (!$source) { continue }
        $full = Join-Path $Root $source
        if ($sources.Contains($full)) { $Used.Add($driver.GetAttribute('guid')); continue }
        $name = [string]$driver.SelectSingleNode('Name')?.InnerText
        $rawPlatforms = @($driver.SelectNodes('Platform') | ForEach-Object InnerText)
        $platforms = @($rawPlatforms | ForEach-Object { ConvertTo-RdtArchitecture $_ } | Where-Object { $_ })
        if ($Architecture -and $platforms -and $Architecture -notin $platforms) {
            $Notes.Add("skipped $name ($($rawPlatforms -join ',') != $Architecture)")
            continue
        }
        if (!$All) {
            $ids = @($driver.SelectNodes('PNPID | PNPId') | ForEach-Object { $_.InnerText.Trim() })
            if (!$ids) {
                $ids = @(Get-ChildItem -LiteralPath $full -Filter *.inf -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object { Get-RdtInfHardwareIds $_.FullName })
            }
            $match = $ids | Where-Object { $pnp.Contains($_) } | Select-Object -First 1
            if (!$match) { $Notes.Add("no device for $name"); continue }
        }
        if (!(Test-Path -LiteralPath $full)) { continue }
        if (!$All) { $Notes.Add("$name matches $match") }
        [void]$sources.Add($full)
        $Used.Add($driver.GetAttribute('guid'))
        $full
    }
}

function Find-RdtDriverPack {
    <# The vendor pack of this hardware: Pack (Make and Key), its folder PackDir, and whether it is there (HasPack). #>
    param($Variables)
    $root = [string](Get-RdtVariable $Variables 'DEPLOYROOT')
    $modelRoot = [string](Get-RdtVariable $Variables 'DriverModelGroupRoot')
    $pack = Get-RdtDriverPackKey $Variables
    $packRoot = if ($modelRoot -and !(Get-RdtVariable $Variables 'DriverPack')) { "DriverPacks\$modelRoot" } else { 'DriverPacks' }
    $packDir = if ($pack) { Join-Path $root "$packRoot\$($pack.Make)\$($pack.Key)" } else { '' }
    $hasPack = $packDir -and (Test-Path -LiteralPath (Join-Path $packDir 'DriverPack.txt') -PathType Leaf)
    if ($modelRoot -and $pack -and !$hasPack) {
        # The console and rdt drivers know no model folders. Their pack fits when it is for the same Windows.
        $general = Join-Path $root "DriverPacks\$($pack.Make)\$($pack.Key)"
        $marker = Join-Path $general 'DriverPack.txt'
        if ((Test-Path -LiteralPath $marker -PathType Leaf) -and ((Get-Content -LiteralPath $marker -Raw) -match '(?m)^OS=win(\d+)\s*$') -and $modelRoot -match "(?i)\bwindows $($Matches[1])\b") {
            $packDir = $general; $hasPack = $true
        }
    }
    [pscustomobject]@{ Pack = $pack; PackDir = $packDir; HasPack = [bool]$hasPack }
}

function Get-RdtDriverPlan {
    <#
        ZTIDrivers replacement. Sources: the Out-of-Box driver folders of the
        selection profile and DriverGroup001... (Drivers.xml) and the model's
        vendor driver pack (DriverPacks\<Make>\<Key>, see rdt drivers). Drivers
        are added straight from the share: WinPE's X: has no room for copies.
        DriverInjectionMode Auto (default) keeps only drivers whose PNPIDs (or
        INF hardware IDs) match this PC; All keeps the whole selection. The
        pack is always added whole: DISM picks its matching drivers itself.
        DriverModelGroupRoot opts into model-first selection with a hardware-ID
        fallback across the catalog when the model yields no usable source.
    #>
    param($Variables, [string[]]$HardwareIds)

    $root = [string](Get-RdtVariable $Variables 'DEPLOYROOT')
    $notes = [System.Collections.Generic.List[string]]::new()
    $used = [System.Collections.Generic.List[string]]::new()
    $modelRoot = [string](Get-RdtVariable $Variables 'DriverModelGroupRoot')
    $found = Find-RdtDriverPack $Variables
    $pack = $found.Pack; $packDir = $found.PackDir; $hasPack = $found.HasPack
    $sources = @()
    $driversPath = Join-Path $root 'Control\Drivers.xml'
    if ($modelRoot -and $hasPack) {
        $sources = @($packDir)
    } elseif (Test-Path -LiteralPath $driversPath) {
        [xml]$drivers = Get-Content -LiteralPath $driversPath -Raw
        $catalog = @($drivers.SelectNodes('//driver') | Where-Object { $_.GetAttribute('enable') -ne 'False' })
        $generalDrivers = @($catalog | Where-Object { $_.GetAttribute('rdtModelOnly') -ne 'True' })
        $selected = $generalDrivers
        $selectionName = [string](Get-RdtVariable $Variables 'DriverSelectionProfile')
        # As ZTIConfigFile: no profile or Everything selects all; otherwise profile plus groups.
        if ($modelRoot -or $selectionName) {
            $keep = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
            $groups = if ($modelRoot -and $pack) {
                $fullModel = ([string](Get-RdtVariable $Variables 'Model')).Trim()
                @($fullModel, $pack.Key) | Where-Object { $_ } | Select-Object -Unique | ForEach-Object { "$($modelRoot.TrimEnd('\'))\$($pack.Make)\$_" }
            } elseif (!$modelRoot) {
                @(Get-RdtListVariable $Variables 'DriverGroup')
            }
            if (!$modelRoot) {
                foreach ($d in @(Select-RdtProfileItems -Root $root -ProfileName $selectionName -Kind Drivers -Items $generalDrivers)) {
                    [void]$keep.Add($d.GetAttribute('guid'))
                }
            }
            $groupsPath = Join-Path $root 'Control\DriverGroups.xml'
            if ($groups -and (Test-Path -LiteralPath $groupsPath)) {
                [xml]$groupXml = Get-Content -LiteralPath $groupsPath -Raw
                $subfolders = (Get-RdtVariable $Variables 'SkipGroupSubFolders') -ne 'YES'
                $availableGroups = @($groupXml.SelectNodes('//group'))
                if ($modelRoot) {
                    foreach ($candidate in $groups) {
                        $matchingGroups = @($availableGroups | Where-Object {
                            $name = [string]$_.SelectSingleNode('Name')?.InnerText
                            $name -ieq $candidate -or ($subfolders -and $name.StartsWith("$candidate\", 'OrdinalIgnoreCase'))
                        })
                        if ($matchingGroups | Where-Object { $_.SelectSingleNode('Member') } | Select-Object -First 1) {
                            $groups = @($candidate)
                            break
                        }
                    }
                }
                foreach ($g in $availableGroups) {
                    $name = [string]$g.SelectSingleNode('Name')?.InnerText
                    $hit = $groups | Where-Object { $name -ieq $_ -or ($subfolders -and "$name\".StartsWith("$($_.TrimEnd('\'))\", 'OrdinalIgnoreCase')) }
                    if ($hit) { $g.SelectNodes('Member') | ForEach-Object { [void]$keep.Add($_.InnerText.Trim()) }; $notes.Add("driver group '$name' selected") }
                }
            }
            $selected = @($catalog | Where-Object { $keep.Contains($_.GetAttribute('guid')) })
        }
        $arch = ConvertTo-RdtArchitecture (Get-RdtVariable $Variables 'ImageProcessor' (Get-RdtVariable $Variables 'Architecture'))
        $all = (Get-RdtVariable $Variables 'DriverInjectionMode') -eq 'ALL'
        if ((!$all -or $modelRoot) -and !$PSBoundParameters.ContainsKey('HardwareIds')) { $HardwareIds = @(Get-RdtHardwareIds) }
        $sources = @(Select-RdtDriverSources -Drivers $selected -Root $root -Architecture $arch -All:$all -HardwareIds $HardwareIds -Notes $notes -Used $used)
        if ($modelRoot -and !$sources.Count) {
            $notes.Add('no matching model driver source; checking All Drivers by hardware ID')
            $sources = @(Select-RdtDriverSources -Drivers $generalDrivers -Root $root -Architecture $arch -HardwareIds $HardwareIds -Notes $notes -Used $used)
        }
    }
    if (!$modelRoot -and $hasPack) { $sources += $packDir }

    [pscustomobject]@{
        Sources = @($sources)
        Notes   = @($notes)
        Used    = @($used)
        Pack    = $pack
        PackDir = $packDir
        HasPack = [bool]$hasPack
        Offline = (Get-RdtVariable $Variables 'OSVersion') -eq 'WinPE'
        Target  = [string](Get-RdtVariable $Variables 'OSDisk')
    }
}

function Get-RdtDriverBatches {
    <#
        The commands that add the driver sources. A source is a folder or one INF file. DISM refuses /Recurse together
        with a file (error 87), so files and folders never share a call.
    #>
    param([string[]]$Sources, [bool]$Offline, [string]$Target, [int]$Size = 20)
    foreach ($files in $true, $false) {
        $same = @($Sources | Where-Object { ($_ -match '(?i)\.inf$') -eq $files })
        if (-not $Offline) {
            foreach ($source in $same) {
                $what = if ($files) { @($source) } else { @("$source\*.inf", '/subdirs') }
                [pscustomobject]@{ Sources = @($source); Command = @('pnputil.exe', '/add-driver') + $what + @('/install') }
            }
            continue
        }
        for ($i = 0; $i -lt $same.Count; $i += $Size) {
            $batch = @($same[$i..([Math]::Min($i + $Size, $same.Count) - 1)])
            $deep = @(if (-not $files) { '/Recurse' })
            [pscustomobject]@{ Sources = $batch; Command = @('dism.exe', "/Image:$Target\", '/Add-Driver') + @($batch | ForEach-Object { "/Driver:$_" }) + $deep + @("/ScratchDir:$Target\Windows\Temp") }
        }
    }
}

function Invoke-RdtInjectDrivers {
    <#
        Adds the planned drivers: with DISM to the applied OS in WinPE, with
        pnputil in the full OS. A driver that does not install (wrong
        architecture, unsigned) is a warning, as in ZTIDrivers, not a failed
        deployment.
    #>
    param([hashtable]$Context)

    if ((Get-RdtVariable $Context.Variables 'InstallDrivers') -ieq 'NO') {
        Write-RdtLog -Message 'inject drivers: turned off (InstallDrivers=NO)' -Path $Context.LogPath
        return 0
    }
    $target = ([string](Get-RdtVariable $Context.Variables 'OSDisk')).TrimEnd('\')
    if ((Get-RdtVariable $Context.Variables 'OSVersion') -eq 'WinPE' -and (-not $target -or -not (Test-Path -LiteralPath "$target\Windows\System32"))) {
        # The Preinstall step runs before the OS is applied; the Postinstall one injects.
        Write-RdtLog -Message "inject drivers: no applied OS on '$target' yet, skipped" -Path $Context.LogPath
        return 0
    }
    Wait-RdtDriverPack -Context $Context
    $plan = Get-RdtDriverPlan $Context.Variables
    foreach ($n in $plan.Notes) { Write-RdtLog -Message "inject drivers: $n" -Path $Context.LogPath }
    if ($plan.Pack) {
        $packNote = if ($plan.HasPack) { "using $($plan.PackDir)" } else { "none in the share ($($plan.PackDir); add it with: rdt drivers)" }
        Write-RdtLog -Message "inject drivers: driver pack for $($plan.Pack.Make) $($plan.Pack.Key): $packNote" -Level $(if ($plan.HasPack -or $plan.Sources) { 'INFO' } else { 'WARN' }) -Path $Context.LogPath
    }
    if ($plan.Pack -and -not $plan.HasPack -and $plan.Pack.Make -in 'Lenovo', 'Dell', 'HP' -and -not $Context['Simulate']) {
        # Ask for the pack: rdt drivers sync downloads the models listed here.
        $list = Join-Path (Get-RdtVariable $Context.Variables 'DEPLOYROOT') 'DriverPacks\Models.txt'
        $line = "$($plan.Pack.Make) $($plan.Pack.Key)"
        try {
            New-Item -ItemType Directory -Force -Path (Split-Path $list) -ErrorAction Stop | Out-Null
            for ($try = 1; $try -le 5; $try++) {
                try {
                    $fs = [IO.File]::Open($list, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
                    try {
                        $reader = [IO.StreamReader]::new($fs, [Text.Encoding]::UTF8, $true, 4096, $true)
                        $existing = $reader.ReadToEnd()
                        $reader.Dispose()
                        $known = @($existing -split '\r?\n' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
                        if ($known -notcontains $line) {
                            $prefix = if ($existing -and -not $existing.EndsWith("`n")) { "`r`n" } else { '' }
                            $bytes = [Text.Encoding]::UTF8.GetBytes("$prefix$line`r`n")
                            $fs.Seek(0, [IO.SeekOrigin]::End) | Out-Null
                            $fs.Write($bytes, 0, $bytes.Length)
                            $fs.Flush()
                            Write-RdtLog -Message "inject drivers: requested the pack in $list" -Path $Context.LogPath
                        }
                    } finally { $fs.Dispose() }
                    break
                } catch [IO.IOException] {
                    if ($try -ge 5) { throw }
                    Start-Sleep -Milliseconds (Get-Random -Minimum 100 -Maximum 500)
                }
            }
        } catch {
            Write-RdtLog -Message "inject drivers: cannot request the pack in $list (read-only share?)" -Path $Context.LogPath
        }
    }
    # The console shows when a PC last needed each driver and pack.
    if ($plan.Used) { $Context.Variables['RdtDriversUsed'] = @(@((Get-RdtVariable $Context.Variables 'RdtDriversUsed') -split ';') + $plan.Used | Where-Object { $_ } | Select-Object -Unique) -join ';' }
    if ($plan.PackDir -and $plan.PackDir -in $plan.Sources) {
        $packs = Join-Path (Get-RdtVariable $Context.Variables 'DEPLOYROOT') 'DriverPacks\'
        if ($plan.PackDir.StartsWith($packs, [StringComparison]::OrdinalIgnoreCase)) { $Context.Variables['RdtDriverPackUsed'] = $plan.PackDir.Substring($packs.Length) }
    }
    if (-not $plan.Sources) {
        Write-RdtLog -Message 'inject drivers: no drivers to inject' -Level WARN -Path $Context.LogPath
        return 0
    }

    if ($plan.Offline -and $plan.PackDir -in $plan.Sources) {
        $copy = Receive-RdtPeerContent -Context $Context -Path $plan.PackDir -Drive $target -FreeAfter 10GB
        if ($copy) { $plan.Sources = @($plan.Sources | ForEach-Object { if ($_ -eq $plan.PackDir) { $copy } else { $_ } }) }
    }
    $batches = @(Get-RdtDriverBatches -Sources $plan.Sources -Offline $plan.Offline -Target $target)

    $runOne = {
        param([string[]]$cmd)
        Write-RdtLog -Message "inject drivers: $($cmd -join ' ')" -Path $Context.LogPath
        if ($Context.Simulate) { return 0 }
        try {
            $output = & $cmd[0] @($cmd[1..($cmd.Count - 1)]) 2>&1
            $code = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
        } catch {
            Write-RdtLog -Message "inject drivers: cannot run $($cmd[0]): $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
            return -1
        }
        foreach ($line in @($output)) { if ("$line".Trim()) { Write-RdtLog -Message "[inject drivers] $line" -Path $Context.LogPath } }
        if ($code -notin 0, 259, 3010) { Set-RdtStepError -Context $Context -Source (Get-RdtErrorSource $cmd[0]) -Code $code }
        return $code
    }

    foreach ($entry in $batches) {
        Assert-RdtStepTime
        $command = $entry.Command
        $code = & $runOne $command
        if ($code -eq -1) { continue }
        if ($code -eq 3010 -and -not $plan.Offline) { $Context.Variables['SMSTSRebootRequested'] = 'true' }
        elseif ($code -notin 0, 3010 -and -not ($command[0] -eq 'pnputil.exe' -and $code -eq 259)) {
            if ($plan.Offline -and $entry.Sources.Count -gt 1) {
                Write-RdtLog -Message "inject drivers: batch exited $code; retrying $($entry.Sources.Count) source(s) individually" -Level WARN -Path $Context.LogPath
                foreach ($single in Get-RdtDriverBatches -Sources $entry.Sources -Offline $true -Target $target -Size 1) {
                    $singleCode = & $runOne $single.Command
                    if ($singleCode -notin -1, 0, 3010) {
                        Write-RdtLog -Message "inject drivers: dism.exe exited $singleCode for $($single.Sources[0]); driver skipped" -Level WARN -Path $Context.LogPath
                    }
                }
            } else {
                Write-RdtLog -Message "inject drivers: $($command[0]) exited $code; some drivers were not added" -Level WARN -Path $Context.LogPath
            }
        }
    }
    return 0
}
