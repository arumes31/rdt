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

function Get-RdtWindowsUpdateApi {
    <# The Windows Update Agent calls Invoke-RdtWindowsUpdate needs; tests pass their own. #>
    @{
        RebootPending = { [bool](New-Object -ComObject Microsoft.Update.SystemInfo).RebootRequired }
        Search        = { (New-Object -ComObject Microsoft.Update.Searcher).Search('IsInstalled=0 and IsHidden=0').Updates }
        Install       = { param($Updates)
            # PowerShell hands the search result on as a plain array; the agent only takes its own collection.
            $wanted = New-Object -ComObject Microsoft.Update.UpdateColl
            foreach ($u in $Updates) { if (-not $u.EulaAccepted) { $u.AcceptEula() }; [void]$wanted.Add($u) }
            $session = New-Object -ComObject Microsoft.Update.Session
            $downloader = $session.CreateUpdateDownloader(); $downloader.Updates = $wanted
            $code = [int]$downloader.Download().ResultCode
            # 2 = succeeded, 3 = succeeded with errors: install what did download.
            if ($code -notin 2, 3) { return @{ ResultCode = $code; RebootRequired = $false; Stage = 'download' } }
            $installer = $session.CreateUpdateInstaller(); $installer.Updates = $wanted
            $r = $installer.Install()
            @{ ResultCode = [int]$r.ResultCode; RebootRequired = [bool]$r.RebootRequired; Stage = 'install' }
        }
    }
}

function Invoke-RdtWindowsUpdate {
    <#
        Installs Windows updates until none are left. When an update needs a
        restart the step asks for one and runs again afterwards
        (SMSTSRebootRequested + SMSTSRetryRequested), so the sequence only
        moves on to the applications when Windows is up to date.
        WindowsUpdate=NO turns the step off; it is on by default.
        shortcut: at most 8 rounds (WindowsUpdateRound), then it goes on with a
        warning, so an update that never settles cannot loop the PC forever.
    #>
    param([hashtable]$Context, [hashtable]$Api)

    $v = $Context.Variables
    $log = { param($m, $level = 'INFO') Write-RdtLog -Message "windows update: $m" -Level $level -Path $Context.LogPath }
    if ((Get-RdtVariable $v 'WindowsUpdate') -ieq 'NO') { & $log 'turned off (WindowsUpdate=NO)'; return 0 }
    if ($Context.Simulate) { & $log 'simulate mode, skipping actual update'; return 0 }
    # Going on without all updates: the admin sees it in Monitoring, because the log leaves with the cleanup.
    $giveUp = { param($why)
        & $log $why 'WARN'
        Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message "Windows Update: $why"
        $v['WindowsUpdateRound'] = ''
        0 }
    $restart = { param($why)
        & $log "$why, restarting and continuing afterwards"
        $v['SMSTSRebootRequested'] = 'true'; $v['SMSTSRetryRequested'] = 'true'
        0 }
    try {
        if (-not $Api) { $Api = Get-RdtWindowsUpdateApi }
        while ($true) {
            $round = 0; [void][int]::TryParse([string](Get-RdtVariable $v 'WindowsUpdateRound'), [ref]$round)
            # The count ends with the step, so a second update step starts its own.
            if ($round -ge 8) { return & $giveUp 'still not finished after 8 rounds, going on' }
            $v['WindowsUpdateRound'] = [string]($round + 1)
            if (& $Api.RebootPending) { return & $restart 'a restart is pending' }
            & $log "searching for updates (round $($round + 1))"
            $updates = & $Api.Search
            if (-not $updates -or $updates.Count -eq 0) { & $log 'Windows is up to date'; $v['WindowsUpdateRound'] = ''; return 0 }
            & $log "installing $($updates.Count) update(s)"
            $r = & $Api.Install $updates
            if ($r.Stage -eq 'install' -and $r.ResultCode -in 4, 5) {
                # Updates that did install may still need their restart.
                if ($r.RebootRequired) { $v['SMSTSRebootRequested'] = 'true' }
                # What is left would fail again in every round: one bad update must not fail the deployment.
                return & $giveUp "$($updates.Count) update(s) could not be installed (result code $($r.ResultCode)), going on without them"
            }
            if ($r.ResultCode -notin 2, 3) {
                & $log "$($r.Stage) failed with result code $($r.ResultCode)" 'ERROR'
                $v['WindowsUpdateRound'] = ''; return 1
            }
            if ($r.ResultCode -eq 3) { & $log 'some updates failed; they are tried again in the next round' 'WARN' }
            if ($r.RebootRequired) { return & $restart 'the updates need a restart' }
        }
    } catch {
        & $log "$_" 'ERROR'
        # A failed step ends its rounds too: a later update step (continueOnError) starts at one.
        $v['WindowsUpdateRound'] = ''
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
