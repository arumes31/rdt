# Offline updates, Windows Update and language packs. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Invoke-RdtInstallUpdatesOffline {
    <#
        Installs offline updates/patches from Control/Packages.xml.
        Uses DISM to add packages to the offline Windows image.
    #>
    param([hashtable]$Context)

    $selectionName = Get-RdtVariable $Context.Variables 'PackageSelectionProfile'
    $osdDrive = Get-RdtVariable $Context.Variables 'OSDisk'

    $shareRoot = Get-RdtVariable $Context.Variables 'DEPLOYROOT'
    # Load package database
    $packagesPath = Join-Path $shareRoot 'Control\Packages.xml'
    if (-not (Test-Path -LiteralPath $packagesPath)) {
        Write-RdtLog -Message "install offline updates: $packagesPath not found" -Level WARN -Path $Context.LogPath
        return 0
    }

    [xml]$packages = Get-Content -LiteralPath $packagesPath
    $packageList = $packages.SelectNodes('//package') | Where-Object { $_.enable -ne 'False' }

    # Filter by selection profile if specified
    $profilesPath = Join-Path $shareRoot 'Control\SelectionProfiles.xml'
    if ($selectionName -and (Test-Path -LiteralPath $profilesPath)) {
        [xml]$profiles = Get-Content -LiteralPath $profilesPath
        $profileNode = $profiles.SelectNodes('//selectionProfile') | Where-Object { $_.name -eq $selectionName }
        if ($profileNode) {
            $profilePackages = $profileNode.SelectSingleNode('Packages')?.InnerText -split ',' | ForEach-Object { $_.Trim() }
            $packageList = $packageList | Where-Object { $profilePackages -contains $_.guid }
        }
    }

    if (-not $packageList -or $packageList.Count -eq 0) {
        Write-RdtLog -Message "install offline updates: no packages selected for profile '$selectionName'" -Level WARN -Path $Context.LogPath
        return 0
    }

    # Determine the image path to service
    $imagePath = Get-RdtVariable $Context.Variables 'ImageMountPoint'
    if (-not $imagePath) {
        Write-RdtLog -Message "install offline updates: no image mount point specified" -Level WARN -Path $Context.LogPath
        return 0
    }

    Write-RdtLog -Message "install offline updates: servicing image at $imagePath with $($packageList.Count) packages" -Path $Context.LogPath

    if ($Context.Simulate) {
        return 0
    }

    try {
        foreach ($package in $packageList) {
            $packageSource = $package.SelectSingleNode('Source')?.InnerText
            $packageName = $package.SelectSingleNode('Name')?.InnerText
            if (-not $packageSource) { continue }

            if ($packageSource.StartsWith('.\')) {
                $packageSource = $packageSource.Substring(2)
            }
            $fullSource = Join-Path $shareRoot $packageSource

            if (Test-Path -LiteralPath $fullSource) {
                # Find package files (MSU, CAB, etc.)
                $packageFiles = Get-ChildItem -Path $fullSource -Include '*.msu', '*.cab' -Recurse -ErrorAction SilentlyContinue
                foreach ($file in $packageFiles) {
                    $dismCmd = "dism.exe /Image:$imagePath /Add-Package /PackagePath:`"$($file.FullName)`""
                    Write-RdtLog -Message "install offline updates: $dismCmd" -Path $Context.LogPath
                    & $env:ComSpec /d /c $dismCmd 2>&1 | ForEach-Object {
                        if ($_) { Write-RdtLog -Message "[install offline updates] $_" -Path $Context.LogPath }
                    }
                }
            }
        }
        return 0
    } catch {
        Write-RdtLog -Message "install offline updates: $_" -Level ERROR -Path $Context.LogPath
        return 1
    }
}

function Invoke-RdtWindowsUpdate {
    <#
        Runs Windows Update online using COM API or wusa.exe.
        This is a simplified implementation that searches and installs updates.
    #>
    param([hashtable]$Context)

    try {
        Write-RdtLog -Message "windows update: searching for updates..." -Path $Context.LogPath

        if ($Context.Simulate) {
            Write-RdtLog -Message "windows update: simulate mode, skipping actual update" -Path $Context.LogPath
            return 0
        }

        # Use COM API for Windows Update
        $search = New-Object -ComObject Microsoft.Update.Searcher
        $result = $search.Search("IsInstalled=0")

        if ($result.Updates.Count -eq 0) {
            Write-RdtLog -Message "windows update: no updates found" -Path $Context.LogPath
            return 0
        }

        Write-RdtLog -Message "windows update: found $($result.Updates.Count) updates" -Path $Context.LogPath

        $session = New-Object -ComObject Microsoft.Update.Session
        $downloader = $session.CreateUpdateDownloader()
        $downloader.Updates = $result.Updates
        $downloadResult = $downloader.Download()

        if ($downloadResult.ResultCode -ne 2) {  # 2 = Succeeded
            Write-RdtLog -Message "windows update: download failed with code $($downloadResult.ResultCode)" -Level ERROR -Path $Context.LogPath
            return 1
        }

        $installer = $session.CreateUpdateInstaller()
        $installer.Updates = $result.Updates
        $installResult = $installer.Install()

        if ($installResult.ResultCode -ne 2) {  # 2 = Succeeded
            Write-RdtLog -Message "windows update: install failed with code $($installResult.ResultCode)" -Level ERROR -Path $Context.LogPath
            return 1
        }

        Write-RdtLog -Message "windows update: installation completed successfully" -Path $Context.LogPath
        return 0
    } catch {
        Write-RdtLog -Message "windows update: $_" -Level ERROR -Path $Context.LogPath
        return 1
    }
}

function Get-RdtLangPacksPlan {
    <#
        Pure ZTILangPacksOnline logic. Major OS < 6 or WinPE skips
        non-fatally; otherwise each folder containing CABs gets one
        lpksetup /i * /p <folder> /s command.
    #>
    param(
        $Variables,
        [AllowNull()][string[]]$Folders,
        [AllowEmptyString()][string]$LpkSetupPath = 'lpksetup.exe'
    )

    $osVersion = [string](Get-RdtVariable $Variables 'OSVersion')
    $ver = ConvertTo-RdtOsVersion -Version ([string](Get-RdtVariable $Variables 'OSCurrentVersion'))
    if ($ver.Major -lt 6 -or $osVersion -ieq 'WinPE') {
        return [pscustomobject]@{
            Skipped = $true
            SkipReason = 'Language Packs can only be installed from within Windows Vista, Windows Server 2008, or later OSes'
            Program = $LpkSetupPath; Commands = @()
        }
    }
    if (-not $LpkSetupPath) { $LpkSetupPath = 'lpksetup.exe' }
    $commands = [System.Collections.Generic.List[object]]::new()
    $seen = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($folder in @($Folders)) {
        $path = [string]$folder
        if (-not $path) { continue }
        if (-not $seen.Add($path)) { continue }
        $commands.Add([pscustomobject]@{
            Program = $LpkSetupPath
            Arguments = @('/i', '*', '/p', $path, '/s')
            Description = "Online language pack installation. Folder Name: $path"
        })
    }
    return [pscustomobject]@{
        Skipped = $false; SkipReason = ''; Program = $LpkSetupPath; Commands = @($commands)
    }
}

function Invoke-RdtLangPacks {
    param([Parameter(Mandatory)][hashtable]$Context)

    $systemRoot = if ($env:SystemRoot) { $env:SystemRoot } else { '' }
    $lpkSetup = if ($systemRoot -and (Test-Path -LiteralPath (Join-Path $systemRoot 'system32\lpksetup.exe') -PathType Leaf)) {
        Join-Path $systemRoot 'system32\lpksetup.exe'
    }
    elseif ($systemRoot -and (Test-Path -LiteralPath (Join-Path $systemRoot 'sysnative\lpksetup.exe') -PathType Leaf)) {
        Join-Path $systemRoot 'sysnative\lpksetup.exe'
    }
    else { 'lpksetup.exe' }

    $folders = [System.Collections.Generic.List[string]]::new()
    try {
        foreach ($directory in @(Get-ChildItem -LiteralPath (Get-Location).Path -Directory -ErrorAction Stop)) {
            $hasCab = $false
            foreach ($file in @(Get-ChildItem -LiteralPath $directory.FullName -File -ErrorAction SilentlyContinue)) {
                if ($file.Extension -ieq '.CAB') { $hasCab = $true; break }
            }
            if ($hasCab) { $folders.Add($directory.FullName) }
        }
    }
    catch {
        Write-RdtLog -Message "langpacks: cannot scan current directory: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    }

    $plan = Get-RdtLangPacksPlan -Variables $Context.Variables -Folders @($folders) -LpkSetupPath $lpkSetup
    if ($plan.Skipped) {
        Write-RdtLog -Message "langpacks: $($plan.SkipReason)" -Level ERROR -Path $Context.LogPath
        return 0
    }
    foreach ($command in $plan.Commands) {
        Write-RdtLog -Message "langpacks: $($command.Description)" -Path $Context.LogPath
        if ($Context.Simulate) { continue }
        try {
            $arguments = @($command.Arguments)
            $output = & $command.Program @arguments 2>&1
            $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
            foreach ($line in @($output)) {
                if ("$line") { Write-RdtLog -Message "[langpacks] $line" -Path $Context.LogPath }
            }
            if ($exit -ne 0 -and $exit -ne 3010) {
                Write-RdtLog -Message "langpacks: lpksetup exited $exit for $($command.Arguments[3])" `
                    -Level ERROR -Path $Context.LogPath
            }
        }
        catch {
            Write-RdtLog -Message "langpacks: cannot run lpksetup: $($_.Exception.Message)" `
                -Level ERROR -Path $Context.LogPath
        }
    }
    return 0
}
