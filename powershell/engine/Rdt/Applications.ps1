# Application installs, including winget. Part of the Rdt module: dot-sourced by Rdt.psm1.

# winget results that mean the package is already in place (AppInstallerErrors.h):
# UPDATE_NOT_APPLICABLE 0x8A15002B, PACKAGE_ALREADY_INSTALLED 0x8A150061,
# INSTALL_ALREADY_INSTALLED 0x8A15010D, INSTALL_REBOOT_REQUIRED_TO_FINISH 0x8A150109.
$script:RdtWingetSuccessCodes = @(-1978335189, -1978335135, -1978334963, -1978334967)

function Get-RdtWingetSearchPath {
    <#
        Folders winget.exe needs on PATH when started outside its app package
        (SYSTEM): its own and the newest VC++ UWPDesktop runtime package.
        Without them it exits 0xC0000135 (DLL not found).
    #>
    param([Parameter(Mandatory)][string]$WingetPath, [string]$ProgramFiles = $env:ProgramFiles)
    $runtime = Get-ChildItem -LiteralPath (Join-Path $ProgramFiles 'WindowsApps') -Directory -Filter 'Microsoft.VCLibs.140.00.UWPDesktop_*_x64__8wekyb3d8bbwe' -ErrorAction SilentlyContinue |
        Sort-Object { $v = [version]'0.0'; [void][version]::TryParse($_.Name.Split('_')[1], [ref]$v); $v } -Descending |
        Select-Object -First 1
    @((Split-Path -Parent $WingetPath)) + @($runtime | ForEach-Object FullName)
}

function Resolve-RdtWingetPath {
    <#
        Returns the full path of winget.exe. SYSTEM has no App Installer alias on
        PATH, so fall back to the newest DesktopAppInstaller under WindowsApps.
    #>
    param(
        [string]$ProgramFiles = $env:ProgramFiles,
        [switch]$IgnorePath
    )
    if (-not $IgnorePath) {
        $onPath = Get-Command winget.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($onPath) { return $onPath.Source }
    }
    $apps = Join-Path $ProgramFiles 'WindowsApps'
    $candidates = @(Get-ChildItem -LiteralPath $apps -Directory -Filter 'Microsoft.DesktopAppInstaller_*_x64__8wekyb3d8bbwe' -ErrorAction SilentlyContinue |
        Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'winget.exe') } |
        Sort-Object { $v = [version]'0.0'; [void][version]::TryParse($_.Name.Split('_')[1], [ref]$v); $v } -Descending)
    if ($candidates.Count -eq 0) { return $null }
    return Join-Path $candidates[0].FullName 'winget.exe'
}

function Get-RdtApplicationQueue {
    <#
        ZTIApplications: the step's ApplicationGUID, or else MandatoryApplications
        then Applications (wizard, machine records, rules), each preceded by its
        <Dependency> entries (bundles are applications made of dependencies).
        Disabled and unknown entries are skipped with a reason.
    #>
    param($Variables, [xml]$Catalog)

    $single = Get-RdtVariable $Variables 'ApplicationGUID'
    $wanted = if ($single) { @($single) } else {
        # ApplicationProfile is the customer profile (a bundle) picked in the wizard or set by a rule.
        @(Get-RdtListVariable $Variables 'MandatoryApplications') + @(Get-RdtVariable $Variables 'ApplicationProfile') + @(Get-RdtListVariable $Variables 'Applications')
    }
    $byGuid = @{}
    foreach ($node in $Catalog.SelectNodes('//application')) { $byGuid[[string]$node.guid] = $node }
    $queue = [System.Collections.Generic.List[string]]::new()
    $skipped = [System.Collections.Generic.List[string]]::new()
    $visit = $null
    $visit = {
        param([string]$Guid, [string[]]$Path)
        if ($queue.Contains($Guid) -or $Path -contains $Guid) { return }
        $node = $byGuid[$Guid]
        if (-not $node) { $skipped.Add("$Guid (not in Applications.xml)"); return }
        if ($node.GetAttribute('enable') -eq 'False') { $skipped.Add("$Guid (disabled)"); return }
        foreach ($dep in $node.SelectNodes('Dependency')) { & $visit ([string]$dep.InnerText).Trim() (@($Path) + $Guid) }
        $queue.Add($Guid)
    }
    foreach ($guid in $wanted) { if ($guid) { & $visit $guid.Trim() @() } }
    [pscustomobject]@{ Queue = @($queue); Skipped = @($skipped) }
}

function Invoke-RdtInstallApplication {
    <# Install Applications step: every application of Get-RdtApplicationQueue, in order. #>
    param([hashtable]$Context)

    $shareRoot = Get-RdtVariable $Context.Variables 'DEPLOYROOT'
    $appsPath = Join-Path $shareRoot 'Control\Applications.xml'
    if (-not (Test-Path -LiteralPath $appsPath)) {
        $wanted = (Get-RdtVariable $Context.Variables 'ApplicationGUID') -or (Get-RdtListVariable $Context.Variables 'MandatoryApplications') -or (Get-RdtVariable $Context.Variables 'ApplicationProfile') -or (Get-RdtListVariable $Context.Variables 'Applications')
        if (-not $wanted) { Write-RdtLog -Message 'install application: no applications selected' -Path $Context.LogPath; return 0 }
        Write-RdtLog -Message "install application: $appsPath not found" -Level ERROR -Path $Context.LogPath
        return 1
    }
    $plan = Get-RdtApplicationQueue -Variables $Context.Variables -Catalog ([xml](Get-Content -LiteralPath $appsPath -Raw))
    foreach ($reason in $plan.Skipped) { Write-RdtLog -Message "install application: skipped $reason" -Level WARN -Path $Context.LogPath }
    if (-not $plan.Queue) {
        Write-RdtLog -Message 'install application: no applications selected' -Path $Context.LogPath
        return 0
    }
    # Like ZTIApplications, one failure does not stop the others; the step fails at the end.
    $failed = 0
    # An application that has its own step and is also chosen in the wizard or a profile runs once.
    $installed = @(Get-RdtListVariable $Context.Variables 'InstalledApplications')
    foreach ($guid in $plan.Queue) {
        if ($installed -contains $guid) {
            Write-RdtLog -Message "install application: $guid is already installed, skipped" -Path $Context.LogPath
        } elseif ((Install-RdtApplication -Guid $guid -Context $Context) -ne 0) { $failed++ } else { $installed += $guid }
    }
    Set-RdtListVariable $Context.Variables 'InstalledApplications' $installed
    if ($failed) { return 1 }
    return 0
}

function Install-RdtApplication {
    <#
        Installs one application from Control/Applications.xml metadata:
        runs the command line and checks success codes.
    #>
    param([string]$Guid, [hashtable]$Context)

    $appGuid = $Guid
    $shareRoot = Get-RdtVariable $Context.Variables 'DEPLOYROOT'
    $appsPath = Join-Path $shareRoot 'Control\Applications.xml'
    if (-not (Test-Path -LiteralPath $appsPath)) {
        Write-RdtLog -Message "install application: $appsPath not found" -Level ERROR -Path $Context.LogPath
        return 1
    }

    [xml]$apps = Get-Content -LiteralPath $appsPath
    $app = $apps.SelectNodes('//application') | Where-Object { $_.guid -eq $appGuid }
    if (-not $app) {
        Write-RdtLog -Message "install application: GUID $appGuid not found in $appsPath" -Level ERROR -Path $Context.LogPath
        return 1
    }

    $cmdLine = $app.SelectSingleNode('CommandLine')?.InnerText
    $workDir = $app.SelectSingleNode('WorkingDirectory')?.InnerText
    if (-not $cmdLine) {
        # A bundle (customer profile) only lists its applications.
        Write-RdtLog -Message "install application: no CommandLine for $appGuid" -Level $(if ($app.SelectNodes('Dependency').Count) { 'INFO' } else { 'WARN' }) -Path $Context.LogPath
        return 0
    }

    # Resolve relative paths against the application source directory
    $sourceDir = $app.SelectSingleNode('Source')?.InnerText
    if ($sourceDir -and $sourceDir.StartsWith('.\')) {
        $sourceDir = $sourceDir.Substring(2)
    }
    if ($sourceDir) {
        $fullSource = Join-Path $shareRoot $sourceDir
        if ($cmdLine.StartsWith('.\')) {
            $cmdLine = Join-Path $fullSource $cmdLine.Substring(2)
        }
        if ($workDir -and $workDir.StartsWith('.\')) {
            $workDir = Join-Path $fullSource $workDir.Substring(2)
        }
    }

    $isWinget = $cmdLine -match '^winget\s'
    if ($isWinget -and -not $Context.Simulate) {
        $winget = Resolve-RdtWingetPath
        if (-not $winget) {
            Write-RdtLog -Message "install application: winget.exe not found on PATH or under $env:ProgramFiles\WindowsApps (App Installer missing); cannot run: $cmdLine" -Level ERROR -Path $Context.LogPath
            return 1
        }
        # Pin the community source: without it a package also in msstore is ambiguous,
        # and msstore can fail outright (certificate pinning) on fresh installs.
        if ($cmdLine -notmatch '\s(--source|-s)\s') { $cmdLine = $cmdLine -replace '^winget\s+(\S+)', 'winget $1 --source winget' }
        $cmdLine = "`"$winget`"" + $cmdLine.Substring(6)
        $wingetPath = (Get-RdtWingetSearchPath -WingetPath $winget) -join ';'
    }

    Write-RdtLog -Message "install application: $cmdLine" -Path $Context.LogPath

    if ($Context.Simulate) {
        return 0
    }

    try {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $env:ComSpec
        $psi.Arguments = "/d /c `"$cmdLine`""
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        if ($isWinget -and $wingetPath) { $psi.EnvironmentVariables['PATH'] = "$wingetPath;$env:PATH" }
        if ($workDir) {
            $psi.WorkingDirectory = $workDir
        }

        $process = [System.Diagnostics.Process]::Start($psi)
        $stdout = $process.StandardOutput.ReadToEnd()
        $stderr = $process.StandardError.ReadToEnd()
        $process.WaitForExit()
        $exitCode = $process.ExitCode

        foreach ($line in @($stdout, $stderr)) {
            if ($line) {
                Write-RdtLog -Message "[install application] $line" -Path $Context.LogPath
            }
        }

        $successCodes = @(0, 3010)
        $rawCodes = $app.SelectSingleNode('SuccessCodes')?.InnerText
        if ($rawCodes) {
            $successCodes = @($rawCodes -split '\s+' | Where-Object { $_ } | ForEach-Object { [int]$_ })
        }
        if ($isWinget) {
            $successCodes += $script:RdtWingetSuccessCodes
        }

        if ($successCodes -notcontains $exitCode) {
            Write-RdtLog -Message "install application: exited $exitCode (success: $($successCodes -join ', '))" -Level ERROR -Path $Context.LogPath
            return 1
        }

        return 0
    } catch {
        Write-RdtLog -Message "install application: $_" -Level ERROR -Path $Context.LogPath
        return 1
    }
}
