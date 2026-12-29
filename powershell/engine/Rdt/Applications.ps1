# Application installs, including winget. Part of the Rdt module: dot-sourced by Rdt.psm1.

# winget results that mean the package is already in place (AppInstallerErrors.h):
# UPDATE_NOT_APPLICABLE 0x8A15002B, PACKAGE_ALREADY_INSTALLED 0x8A150061,
# INSTALL_ALREADY_INSTALLED 0x8A15010D, INSTALL_REBOOT_REQUIRED_TO_FINISH 0x8A150109.
$script:RdtWingetSuccessCodes = @(-1978335189, -1978335135, -1978334963, -1978334967)

function Get-RdtWingetArch {
    if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq [Runtime.InteropServices.Architecture]::Arm64) { 'arm64' } else { 'x64' }
}

function Get-RdtWingetSearchPath {
    <#
        Folders winget.exe needs on PATH when started outside its app package
        (SYSTEM): its own and the newest VC++ UWPDesktop runtime package.
        Without them it exits 0xC0000135 (DLL not found).
    #>
    param([Parameter(Mandatory)][string]$WingetPath, [string]$ProgramFiles = $env:ProgramFiles)
    $arch = Get-RdtWingetArch
    $runtime = Get-ChildItem -LiteralPath (Join-Path $ProgramFiles 'WindowsApps') -Directory -Filter "Microsoft.VCLibs.140.00.UWPDesktop_*_${arch}__8wekyb3d8bbwe" -ErrorAction SilentlyContinue |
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
    $arch = Get-RdtWingetArch
    $apps = Join-Path $ProgramFiles 'WindowsApps'
    $candidates = @(Get-ChildItem -LiteralPath $apps -Directory -Filter "Microsoft.DesktopAppInstaller_*_${arch}__8wekyb3d8bbwe" -ErrorAction SilentlyContinue |
        Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'winget.exe') } |
        Sort-Object { $v = [version]'0.0'; [void][version]::TryParse($_.Name.Split('_')[1], [ref]$v); $v } -Descending)
    if ($candidates.Count -eq 0) { return $null }
    return Join-Path $candidates[0].FullName 'winget.exe'
}

function Split-RdtApplicationProfiles {
    param([string]$Selection)

    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($item in ($Selection -split '[,;]')) {
        $id = $item.Trim()
        if ($id -and $seen.Add($id)) { $id }
    }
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
        # ApplicationProfile accepts a single profile or an ordered list of customer profiles.
        @(Get-RdtMandatoryApplicationIds $Variables) + @(Split-RdtApplicationProfiles (Get-RdtVariable $Variables 'ApplicationProfile')) + @(Get-RdtListVariable $Variables 'Applications')
    }
    $byGuid = @{}
    foreach ($node in $Catalog.SelectNodes('//application')) {
        $k = $node.GetAttribute('guid').Trim('{}')
        if (-not $byGuid.ContainsKey($k)) { $byGuid[$k] = $node }
    }
    $arch = Get-RdtApplicationArchitecture $Variables
    $queue = [System.Collections.Generic.List[string]]::new()
    $skipped = [System.Collections.Generic.List[string]]::new()
    $replaced = [System.Collections.Generic.List[string]]::new()
    $cycles = [System.Collections.Generic.List[string]]::new()
    $visit = $null
    $visit = {
        # $Path: the applications that led here, with a > before one that came in the place of an old one.
        param([string]$Guid, [string[]]$Path)
        $node = $byGuid[$Guid.Trim('{}')]
        if (-not $node) { $skipped.Add("$Guid ($(Get-RdtMissingReason -Otherwise 'not in Applications.xml'))"); return }
        $newest = Resolve-RdtReplacedApplication -Node $node -ByGuid $byGuid -Architecture $arch
        if ($newest -ne $node) {
            $replaced.Add("$($node.SelectSingleNode('Name')?.InnerText) by $($newest.SelectSingleNode('Name')?.InnerText)")
            $node = $newest
            $mark = '>'
        } else { $mark = '' }
        $Guid = $node.GetAttribute('guid')
        if ($queue -contains $Guid) { return }
        $at = [array]::FindIndex([string[]]@($Path | Where-Object { $_ }), [Predicate[string]] { param($known) $known.TrimStart('>') -ieq $Guid })
        if ($at -ge 0) {
            # The new version may need the old one: only without the replacement is this a circle.
            if (-not $mark -and -not @(@($Path) | Select-Object -Skip ($at + 1) | Where-Object { $_ -like '>*' }).Count) { $cycles.Add("$Guid (cyclic dependency)") }
            return
        }
        $platforms = @(Get-RdtApplicationPlatforms $node)
        if ($arch -and $platforms.Count -and $arch -notin $platforms) { $skipped.Add("$Guid (unsupported platform $arch)"); return }
        if ($node.GetAttribute('enable') -eq 'False') { $skipped.Add("$Guid (disabled)"); return }
        foreach ($dep in $node.SelectNodes('Dependency')) {
            $id = $dep.InnerText.Trim()
            if ($id) { & $visit $id (@($Path) + "$mark$Guid") }
            else { $skipped.Add("$Guid (empty dependency)") }
        }
        $queue.Add($Guid)
    }
    foreach ($guid in $wanted) { if ($guid) { & $visit $guid.Trim() @() } }
    [pscustomobject]@{ Queue = @($queue); Skipped = @($skipped); Cycles = @($cycles); Replaced = @($replaced | Select-Object -Unique) }
}

function Get-RdtMandatoryApplicationIds {
    param($Variables)
    $direct = Get-RdtVariable $Variables 'MandatoryApplications'
    if ($direct) { $direct -split '[,;]' | ForEach-Object { if ($_.Trim()) { $_.Trim() } } }
    Get-RdtListVariable $Variables 'MandatoryApplications'
}

function Get-RdtRequiredApplicationQueue {
    param([string[]]$Required, [xml]$Catalog, $Variables = @{})
    if (!$Required) { return }
    $byGuid = @{}
    foreach ($node in $Catalog.SelectNodes('//application')) {
        $k = [string]$node.guid
        if (-not $byGuid.ContainsKey($k)) { $byGuid[$k] = $node }
    }
    foreach ($id in $required) {
        $plan = Get-RdtApplicationQueue -Variables @{ ApplicationGUID = $id; Architecture = Get-RdtVariable $Variables 'ImageProcessor' (Get-RdtVariable $Variables 'Architecture') } -Catalog $catalog
        $problems = @($plan.Skipped) + @($plan.Cycles) + @(foreach ($member in $plan.Queue) {
            $node = $byGuid[$member]
            if ([string]::IsNullOrWhiteSpace($node.SelectSingleNode('CommandLine')?.InnerText) -and -not $node.SelectNodes('Dependency').Count) {
                "$member (no installer or dependencies)"
            }
        })
        if ($problems.Count) { throw "Mandatory application $id is unavailable: $($problems -join ', ')" }
        $plan.Queue
    }
}

function Get-RdtApplicationPreflight {
    param($Variables, [xml]$Sequence, [hashtable]$Context)

    $requiredSteps = @()
    $selections = foreach ($step in $Sequence.SelectNodes('//step')) {
        $handler = Get-RdtNativeHandler -Type $step.GetAttribute('type') -Action $step.SelectSingleNode('action')?.InnerText
        if ($handler -ne 'application') { continue }
        $selection = Get-RdtPreflightStepInputs $Variables $step -Replaceable 'MandatoryApplications*', 'Applications*', 'ApplicationGUID', 'ApplicationProfile'
        if ($null -eq $selection) { continue }
        # A previous step can provide these references at runtime. Check again at installation.
        $stepRequired = @()
        $explicit = Get-RdtVariable $selection 'ApplicationGUID'
        if ($explicit -and $explicit -notmatch '%[^%]+%') { $stepRequired += $explicit }
        $stepRequired += @(Get-RdtMandatoryApplicationIds $selection | Where-Object { $_ -notmatch '%[^%]+%' })
        if ($stepRequired.Count) { $requiredSteps += [pscustomobject]@{ Selection = $selection; Required = $stepRequired } }
        $selection
    }
    $allRequired = @($requiredSteps | ForEach-Object { $_.Required })
    $root = Get-RdtVariable $Variables 'DeployRoot'
    $catalog = $null
    if ($root) {
        $catalogPath = Join-Path $root 'Control\Applications.xml'
        if (Test-Path -LiteralPath $catalogPath -PathType Leaf) {
            try { $catalog = [xml](Get-Content -LiteralPath $catalogPath -Raw -ErrorAction Stop) }
            catch {
                if ($allRequired.Count) { throw "Cannot validate mandatory applications: $catalogPath is unreadable: $_" }
                Write-RdtLog -Message "application estimate: $catalogPath is unreadable: $_" -Level WARN -Path $Context.LogPath
            }
        }
    }
    if (-not $catalog) {
        if ($allRequired.Count) { throw "Mandatory applications require Control\Applications.xml: $($allRequired -join ', ')" }
        return
    }
    $byGuid = @{}
    foreach ($node in $catalog.SelectNodes('//application')) {
        $k = [string]$node.guid
        if (-not $byGuid.ContainsKey($k)) { $byGuid[$k] = $node }
    }
    $queue = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in $requiredSteps) {
        foreach ($member in (Get-RdtRequiredApplicationQueue -Required $entry.Required -Catalog $catalog -Variables $entry.Selection)) { [void]$queue.Add($member) }
    }
    foreach ($selection in $selections) {
        foreach ($member in (Get-RdtApplicationQueue -Variables $selection -Catalog $catalog).Queue) { [void]$queue.Add($member) }
    }
    $seconds = 0L
    $fallback = 0
    $installers = 0
    $times = Get-RdtInstallTimes -DeployRoot $root
    foreach ($id in $queue) {
        $app = $byGuid[$id]
        if ([string]::IsNullOrWhiteSpace($app.SelectSingleNode('CommandLine')?.InnerText)) { continue }
        $installers++
        $estimate = Get-RdtInstallSeconds -App $app -Times $times
        if (-not $estimate) {
            $estimate = 120
            $fallback++
        }
        $seconds += $estimate
    }
    if ($installers) {
        $Variables['RdtEstimatedApplicationSeconds'] = [string]$seconds
        Write-RdtLog -Message "deployment application estimate: $seconds s for $installers installer(s), $fallback using the default" -Path $Context.LogPath
    }
}

function Invoke-RdtInstallApplication {
    <# Install Applications step: every application of Get-RdtApplicationQueue, in order. #>
    param([hashtable]$Context)

    $shareRoot = Get-RdtVariable $Context.Variables 'DEPLOYROOT'
    $appsPath = Get-RdtCatalogFile $Context.Variables 'Applications.xml'
    $mandatory = @(Get-RdtMandatoryApplicationIds $Context.Variables)
    $explicit = Get-RdtVariable $Context.Variables 'ApplicationGUID'
    try {
    if (-not $appsPath -or -not (Test-Path -LiteralPath $appsPath -PathType Leaf)) {
        if ($mandatory.Count -or $explicit) {
            Write-RdtLog -Message 'install application: Control\Applications.xml is missing for required applications' -Level ERROR -Path $Context.LogPath
            return 1
        }
        $wanted = (Get-RdtListVariable $Context.Variables 'Applications') -or (Get-RdtVariable $Context.Variables 'ApplicationProfile')
        if ($wanted) { Write-RdtLog -Message 'install application: optional selections skipped because Control\Applications.xml is missing' -Level WARN -Path $Context.LogPath }
        return 0
    }
    $catalog = [xml](Get-Content -LiteralPath $appsPath -Raw)
    $plan = Get-RdtApplicationQueue -Variables $Context.Variables -Catalog $catalog
    if ($explicit) { $mandatory += $explicit }
    try {
        if ($plan.Cycles) { throw ($plan.Cycles -join ', ') }
        $required = @(Get-RdtRequiredApplicationQueue -Required $mandatory -Catalog $catalog -Variables $Context.Variables)
    }
    catch {
        Write-RdtLog -Message "install application: $_" -Level ERROR -Path $Context.LogPath
        return 1
    }
    foreach ($reason in $plan.Skipped) { Write-RdtLog -Message "install application: skipped $reason" -Level WARN -Path $Context.LogPath }
    foreach ($change in $plan.Replaced) { Write-RdtLog -Message "install application: replaced $change" -Path $Context.LogPath }
    if (-not $plan.Queue) {
        Write-RdtLog -Message 'install application: no applications selected' -Path $Context.LogPath
        return 0
    }
    Start-RdtApplicationPreload -Context $Context -Catalog $catalog
    # Finish the queue before requesting a reboot or failing a required install.
    $failed = 0
    $installed = @(Get-RdtListVariable $Context.Variables 'InstalledApplications')
    $reboot = $false
    $optionalFailures = @(Get-RdtListVariable $Context.Variables 'RdtOptionalApplicationFailures')
    # Every application is a named substep on the progress screen; a bundle installs nothing itself, so it has none.
    $itemOf = @{}
    # XPath compares case-sensitively; GUIDs from rules or the wizard may differ in case from the catalog. @{} keys do not.
    $nodeOf = @{}
    foreach ($n in $catalog.SelectNodes('//application')) { $g = $n.GetAttribute('guid'); if (-not $nodeOf.ContainsKey($g)) { $nodeOf[$g] = $n } }
    # Not chosen in "Finish RDT deployment": what is known about them stays as it is.
    $held = @((Get-RdtVariable $Context.Variables 'RdtHeldApplications').Split(' ', [StringSplitOptions]::RemoveEmptyEntries))
    $items = @(foreach ($guid in $plan.Queue) {
            if ($guid -in $held) { continue }
            $node = $nodeOf[$guid]
            if ($node -and -not $node.SelectSingleNode('CommandLine')?.InnerText -and $node.SelectNodes('Dependency').Count) { continue }
            $itemOf[$guid] = [ordered]@{ Name = if ($node) { [string]$node.SelectSingleNode('Name')?.InnerText } else { $guid }
                Status = if ($installed -contains $guid) { 'done' } else { 'pending' } }
            $itemOf[$guid]
        })
    for ($i = 0; $i -lt $plan.Queue.Count; $i++) {
        $guid = $plan.Queue[$i]
        if ($guid -in $held) {
            Write-RdtLog -Message "install application: $guid was not chosen, skipped" -Path $Context.LogPath
            continue
        }
        if ($installed -contains $guid) {
            Write-RdtLog -Message "install application: $guid is already installed, skipped" -Path $Context.LogPath
            continue
        }
        Assert-RdtStepTime
        $item = $itemOf[$guid]
        if ($item) {
            $item.Status = 'running'
            Write-RdtProgress -Context $Context -Items $items
        }
        $code = Install-RdtApplication -Guid $guid -Context $Context -App $nodeOf[$guid] -LocalFolder (Get-RdtPreloadedFolder -Context $Context -Guid $guid)
        Complete-RdtPreloadedApplication -Context $Context -Guid $guid
        if ($item) {
            $item.Status = if ($code -in 0, 3010, 1641) { 'done' } else { 'failed' }
            Write-RdtProgress -Context $Context -Items $items
        }
        if ($code -in 3010, 1641) {
            $reboot = $true
            $Context.Variables['RdtApplicationRebootPending'] = 'YES'
        }
        $optionalFailures = @($optionalFailures | Where-Object { $_ -ine $guid })
        if ($code -in 0, 3010, 1641) {
            $installed += $guid
            Set-RdtListVariable $Context.Variables 'InstalledApplications' $installed
            Set-RdtListVariable -Variables $Context.Variables -Name 'RdtOptionalApplicationFailures' -Values $optionalFailures
            if ($code -eq 1641) {
                $Context.Variables['SMSTSRebootRequested'] = 'true'
                if ($i + 1 -lt $plan.Queue.Count) { $Context.Variables['SMSTSRetryRequested'] = 'true' }
                break
            }
            continue
        }
        if ($required -contains $guid -or $explicit) { $failed++ }
        else {
            $optionalFailures += $guid
            $Context.Variables['RdtOptionalApplicationsOffered'] = ''
        }
    }
    Set-RdtListVariable $Context.Variables 'InstalledApplications' $installed
    Set-RdtListVariable -Variables $Context.Variables -Name 'RdtOptionalApplicationFailures' -Values $optionalFailures
    if ($failed) { return 1 }
    if ($reboot -and -not $Context.TaskSequence) { return 3010 }
    return 0
    } finally {
        if ($explicit) { $Context.Variables['ApplicationGUID'] = '' }
    }
}

function Complete-RdtOptionalApplications {
    param([hashtable]$Context)

    $vars = $Context.Variables
    $held = @((Get-RdtVariable $vars 'RdtHeldApplications').Split(' ', [StringSplitOptions]::RemoveEmptyEntries))
    $failed = @(Get-RdtListVariable $vars 'RdtOptionalApplicationFailures' | Where-Object { $_ -notin $held })
    if (-not $failed.Count -or $Context.Simulate) { return }
    $appsPath = Get-RdtCatalogFile $vars 'Applications.xml'
    $names = @{}
    try {
        $catalog = [xml](Get-Content -LiteralPath $appsPath -Raw -ErrorAction Stop)
        foreach ($app in $catalog.SelectNodes('//application')) { $names[[string]$app.guid] = $app.SelectSingleNode('Name')?.InnerText }
    } catch { Write-RdtLog -Message "cannot read optional application names: $_" -Level WARN -Path $Context.LogPath }
    $report = foreach ($id in $failed) { if ($names[$id]) { "$($names[$id]) ($id)" } else { $id } }
    Write-RdtLog -Message "failed optional applications: $($report -join ', ')" -Level WARN -Path $Context.LogPath
    $retry = Get-RdtVariable $vars 'RetryOptionalApplications'
    Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message "Failed optional applications: $($report -join ', ')"
    if (-not $retry -and [Environment]::UserInteractive -and -not (Test-RdtYes $vars 'SkipWizard')) {
        if ($env:RDT_PROGRESS -and $IsWindows -and (Get-Process -Id $PID).SessionId -ne 0) {
            # Do not leave an unattended machine waiting for a technician.
            try {
                $shell = New-Object -ComObject WScript.Shell
                $prompt = "Retry these optional applications once?`n`n$($report -join [Environment]::NewLine)"
                if ($shell.Popup($prompt, 60, 'RDT deployment', 0x40134) -eq 6) { $retry = 'YES' }
            } catch { Write-RdtLog -Message 'Could not display the retry offer.' -Level WARN -Path $Context.LogPath }
        } elseif (-not $env:RDT_PROGRESS -and -not [Console]::IsInputRedirected) {
            $answer = Read-Host 'Retry failed optional applications once? [y/N]'
            if ($answer -in 'y', 'yes') { $retry = 'YES' }
        }
    }
    $vars['RdtOptionalApplicationsOffered'] = 'YES'
    if ($retry -ine 'YES') {
        if (-not $retry) {
            Write-RdtLog -Message 'Set RetryOptionalApplications=YES in deployment settings to retry this group automatically once' -Path $Context.LogPath
        }
        return
    }
    $installed = @(Get-RdtListVariable $vars 'InstalledApplications')
    $restarting = $false
    $remaining = @(foreach ($id in $failed) {
        # The installer before this one is restarting the PC: the rest gets its retry after that.
        if ($restarting) { $id; continue }
        $name = if ($names[$id]) { [string]$names[$id] } else { $id }
        Update-RdtFinishRecord -Context $Context -Items @([ordered]@{ Name = $name; Status = 'running' })
        $code = Install-RdtApplication -Guid $id -Context $Context
        $ok = $code -in 0, 3010, 1641
        Update-RdtFinishRecord -Context $Context -Items @([ordered]@{ Name = $name; Status = $(if ($ok) { 'done' } else { 'failed' }) })
        if ($code -in 3010, 1641) { $vars['RdtApplicationRebootPending'] = 'YES' }
        $restarting = $code -eq 1641
        if (-not $ok) { $id }
        elseif ($installed -notcontains $id) { $installed += $id }
    })
    if ($restarting -and $remaining.Count) { $vars['RdtOptionalApplicationsOffered'] = '' }
    Set-RdtListVariable -Variables $vars -Name 'InstalledApplications' -Values $installed
    Set-RdtListVariable -Variables $vars -Name 'RdtOptionalApplicationFailures' -Values @($remaining + @(Get-RdtListVariable $vars 'RdtOptionalApplicationFailures' | Where-Object { $_ -in $held }))
    if ($remaining.Count) { Write-RdtLog -Message "optional applications still failing after retry: $($remaining -join ', ')" -Level WARN -Path $Context.LogPath }
}

function Get-RdtSystemModulePath {
    <#
        The module folders for programs that RDT starts. With those of PowerShell 7, which cmd.exe hands on, Windows
        PowerShell finds modules it cannot load. PowerShell 7 adds its own folders again when it starts.
    #>
    [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine')
}

function Invoke-RdtInstallerProcess {
    <# Runs one installer; past TimeoutSeconds (0: no limit) it ends the installer with every process it started. #>
    param([System.Diagnostics.ProcessStartInfo]$StartInfo, [int]$TimeoutSeconds = 0, [string]$LogPath)

    if ($modules = Get-RdtSystemModulePath) { $StartInfo.EnvironmentVariables['PSModulePath'] = $modules }
    $process = [System.Diagnostics.Process]::Start($StartInfo)
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $timedOut = $false
        $exitedAt = $null
        $streams = foreach ($reader in $process.StandardOutput, $process.StandardError) {
            $buffer = [char[]]::new(8192)
            @{ Reader = $reader; Buffer = $buffer; Read = $reader.ReadAsync($buffer, 0, $buffer.Length); Tail = ''; Pending = '' }
        }
        while ($streams[0].Read -or $streams[1].Read -or -not $process.HasExited) {
            if ($process.HasExited) {
                if ($null -eq $exitedAt) { $exitedAt = $timer.Elapsed.TotalSeconds }
                # Stop waiting if a detached grandchild keeps stdout/stderr open after exit.
                elseif ($timer.Elapsed.TotalSeconds - $exitedAt -ge 5) { break }
            }
            if ($TimeoutSeconds -gt 0 -and $timer.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
                $timedOut = $true
                if (-not $process.HasExited) {
                    try { $process.Kill($true) } catch { Write-Warning "could not stop the installer: $_" }
                    $null = $process.WaitForExit(10000)
                }
                break
            }
            $idle = $true
            foreach ($s in $streams) {
                if (-not $s.Read -or -not $s.Read.IsCompleted) { continue }
                $idle = $false
                $count = $s.Read.GetAwaiter().GetResult()
                $s.Read = $null
                if ($count) {
                    $chunk = [string]::new($s.Buffer, 0, $count)
                    $s.Read = $s.Reader.ReadAsync($s.Buffer, 0, $s.Buffer.Length)
                    $s.Tail += $chunk
                    if ($s.Tail.Length -gt 8192) { $s.Tail = $s.Tail.Substring($s.Tail.Length - 8192) }
                } else { $chunk = "`n" }
                if (-not $LogPath) { continue }
                $first = $true
                foreach ($part in $chunk.Split("`n")) {
                    if ($first) { $first = $false }
                    elseif ($null -ne $s.Pending) {
                        if ($s.Pending) { Write-RdtLog -Message "[install application] $($s.Pending.TrimEnd())" -Path $LogPath }
                        $s.Pending = ''
                    } else { $s.Pending = '' }
                    if ($null -ne $s.Pending) {
                        $s.Pending += $part
                        if ($s.Pending.Length -gt 65536) {
                            Write-RdtLog -Message '[install application] omitted line longer than 64 KiB' -Path $LogPath
                            $s.Pending = $null
                        }
                    }
                }
            }
            if ($idle) {
                $pending = foreach ($stream in $streams) { if ($stream.Read) { $stream.Read } }
                if ($pending) { $null = [Threading.Tasks.Task]::WaitAny([Threading.Tasks.Task[]]$pending, 100) }
                else { $null = $process.WaitForExit(100) }
            }
        }
        if ($LogPath) {
            foreach ($s in $streams) {
                if ($s.Pending) { Write-RdtLog -Message "[install application] $($s.Pending.TrimEnd())" -Path $LogPath }
            }
        }
        [pscustomobject]@{
            ExitCode = if ($process.HasExited) { $process.ExitCode }
            StandardOutput = $streams[0].Tail
            StandardError = $streams[1].Tail
            TimedOut = $timedOut
        }
    } finally { $process.Dispose() }
}

function ConvertTo-RdtExitCode {
    <# An exit code of a list as Windows reports it, or nothing when it is no number. Lists may write 4294967295 for -1. #>
    param([AllowNull()]$Value)
    if ("$Value" -notmatch '\A(-?\d{1,10}|0x[0-9a-fA-F]{1,8})\z') { return }
    $number = [long]"$Value"
    if ($number -gt [int]::MaxValue) { $number -= 4294967296 }
    if ($number -ge [int]::MinValue -and $number -le [int]::MaxValue) { [int]$number }
}

function Get-RdtApplicationSuccessCodes {
    <# <SuccessCodes> of the application, exactly as listed; or else 0, 3010 and 1641 and what the step names (ApplicationSuccessCodes). #>
    param([Parameter(Mandatory)][Xml.XmlElement]$App, [Parameter(Mandatory)][hashtable]$Context)
    $own = ([string]$App.SelectSingleNode('SuccessCodes')?.InnerText).Trim()
    $raw = if ($own) { $own } else { Get-RdtVariable $Context.Variables 'ApplicationSuccessCodes' }
    $codes = @(foreach ($text in $raw -split '[,;\s]+' | Where-Object { $_ }) {
            $code = ConvertTo-RdtExitCode $text
            if ($null -ne $code) { $code }
            else { Write-RdtLog -Message "install application: success code '$text' is not a number and is ignored" -Level WARN -Path $Context.LogPath }
        })
    if ($own -and $codes.Count) { return $codes }
    @(0, 3010, 1641) + $codes
}

function Get-RdtNetworkDrives {
    <# The mapped drive letters and the share each one leads to. #>
    $map = @{}
    foreach ($drive in Get-PSDrive -PSProvider FileSystem) { if ("$($drive.DisplayRoot)" -like '\\*') { $map["$($drive.Name):"] = $drive.DisplayRoot.TrimEnd('\') } }
    $map
}

function Remove-RdtNetworkDrive {
    <# Not by force: a letter with open files stays. #>
    param([Parameter(Mandatory)][string]$Letter)
    if (-not ('RdtDriveLetter' -as [type])) {
        Add-Type -Name RdtDriveLetter -Namespace '' -MemberDefinition '[DllImport("mpr.dll", CharSet = CharSet.Unicode)] public static extern int WNetCancelConnection2(string name, int flags, bool force);'
    }
    [void][RdtDriveLetter]::WNetCancelConnection2($Letter, 0, $false)
}

function Remove-RdtPushedDrive {
    <# pushd maps the share of a working folder to the first free letter from Z: down, and nothing gives it back when cmd ends:
       after some twenty applications there is none left. Only that one letter goes. #>
    param([Parameter(Mandatory)][string]$WorkDir, [Parameter(Mandatory)][hashtable]$Before)
    if ($WorkDir -notmatch '\A\\\\[^\\]+\\[^\\]+') { return }
    $share = $Matches[0]
    try {
        $now = Get-RdtNetworkDrives
        $letter = $now.Keys | Where-Object { -not $Before.ContainsKey($_) -and $now[$_] -ieq $share } | Sort-Object -Descending | Select-Object -First 1
        if ($letter) { Remove-RdtNetworkDrive $letter }
    } catch { Write-Verbose "drive letter of the working folder: $($_.Exception.Message)" }  # never the fault of the application
}

function Expand-RdtSourceCommand {
    <# A command that begins with .\ as the quoted file in $Folder: cmd.exe /c splits an unquoted program path at the first space. #>
    param([string]$Command, [string]$Folder)
    if ($Folder -and ($Command -match '^"\.\\([^"]+)"(.*)$' -or $Command -match '^\.\\([^\s<>|&]+)(.*)$')) {
        return "`"$(Join-Path $Folder $Matches[1])`"$($Matches[2])"
    }
    $Command
}

function Get-RdtInstallerMinutes {
    <# Every installer gets a time limit, so a prompt nobody answers cannot stall the deployment. #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $minutes = 60
    $rawLimit = Get-RdtVariable $Context.Variables 'ApplicationTimeoutMinutes'
    if ($rawLimit -and -not ([int]::TryParse($rawLimit, [ref]$minutes) -and $minutes -ge 0)) {
        Write-RdtLog -Message "install application: ApplicationTimeoutMinutes '$rawLimit' is not a number of minutes, using 60" -Level WARN -Path $Context.LogPath
        $minutes = 60
    }
    $minutes
}

function Install-RdtApplication {
    <#
        Installs one application from Control/Applications.xml metadata:
        runs the command line and checks success codes. -LocalFolder is
        a copy of its source folder on this PC (ApplicationPreload.ps1).
    #>
    param([string]$Guid, [hashtable]$Context, [Xml.XmlElement]$App, [string]$LocalFolder)

    $appGuid = $Guid
    $shareRoot = Get-RdtVariable $Context.Variables 'DEPLOYROOT'
    if (-not $App) {
        $appsPath = Get-RdtCatalogFile $Context.Variables 'Applications.xml'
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

    }
    $cmdLine = $app.SelectSingleNode('CommandLine')?.InnerText
    $workDir = $app.SelectSingleNode('WorkingDirectory')?.InnerText
    if (-not $cmdLine) {
        # A bundle (customer profile) only lists its applications.
        Write-RdtLog -Message "install application: no CommandLine for $appGuid" -Level $(if ($app.SelectNodes('Dependency').Count) { 'INFO' } else { 'WARN' }) -Path $Context.LogPath
        if (-not $app.SelectNodes('Dependency').Count) { return 1 }
        return 0
    }

    # Resolve relative paths against the application source directory
    $sourceDir = $app.SelectSingleNode('Source')?.InnerText
    if ($sourceDir -and $sourceDir.StartsWith('.\')) {
        $sourceDir = $sourceDir.Substring(2)
    }
    $fullSource = if ($LocalFolder) { $LocalFolder } elseif ($sourceDir) { Join-Path $shareRoot $sourceDir } else { '' }
    $cmdLine = Expand-RdtSourceCommand -Command $cmdLine -Folder $fullSource
    # Like <Source>, a .\ working directory is share-relative (.\Applications\<name>), not source-relative.
    if ($workDir -and $workDir.StartsWith('.\')) {
        # Only a working directory in the source folder is ever copied with it (Get-RdtShareNeed).
        $workDir = if ($LocalFolder) { "$LocalFolder$($workDir.TrimEnd('\').Substring($sourceDir.TrimEnd('\').Length + 2))" }
            else { Join-Path $shareRoot $workDir.Substring(2) }
    }

    $name = [string]$app.SelectSingleNode('Name')?.InnerText
    $minutes = Get-RdtInstallerMinutes -Context $Context

    $isWinget = $cmdLine -match '^winget(\.exe)?\s'
    $cacheMode = if ($isWinget) { ([string]$app.SelectSingleNode('WingetCache')?.InnerText).Trim() }
    if ($cacheMode) {
        try { $code = Install-RdtWingetCache -Context $Context -App $app -Folder $fullSource -Mode $cacheMode -Minutes $minutes -Copy:([bool]$LocalFolder) }
        catch {
            Write-RdtLog -Message "install application: $_" -Level ERROR -Path $Context.LogPath
            return 1
        }
        if ($code -eq 'copy') {
            Remove-RdtPreloadedFolder -Context $Context -Guid $appGuid -Folder $LocalFolder
            return Install-RdtApplication -Guid $Guid -Context $Context -App $app
        }
        if ($null -ne $code) { return $code }
    }
    if ($isWinget -and -not $Context.Simulate) {
        $winget = Resolve-RdtWingetPath
        if (-not $winget) {
            Write-RdtLog -Message "install application: winget.exe not found on PATH or under $env:ProgramFiles\WindowsApps (App Installer missing); cannot run: $cmdLine" -Level ERROR -Path $Context.LogPath
            return 1
        }
        # Pin the community source: without it a package also in msstore is ambiguous,
        # and msstore can fail outright (certificate pinning) on fresh installs.
        if ($cmdLine -notmatch '\s(--source|-s)[\s=]') { $cmdLine = $cmdLine -replace '^winget(\.exe)?\s+(\S+)', 'winget $2 --source winget' }
        $cmdLine = "`"$winget`"" + ($cmdLine -replace '^winget(\.exe)?', '')
        $wingetPath = (Get-RdtWingetSearchPath -WingetPath $winget) -join ';'
    }

    Write-RdtLog -Message "install application: $cmdLine" -Path $Context.LogPath
    if ($Context.Simulate) {
        return 0
    }

    try {
        if (-not $isWinget -and -not (Confirm-RdtInstaller -Context $Context -Name $name -Folder $fullSource -Copy:([bool]$LocalFolder))) {
            if (-not $LocalFolder) { return 1 }
            # The share can still be good.
            Remove-RdtPreloadedFolder -Context $Context -Guid $appGuid -Folder $LocalFolder
            return Install-RdtApplication -Guid $Guid -Context $Context -App $app
        }
        Remove-RdtReplacedVersions -App $app -Context $Context -Minutes $minutes
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $env:ComSpec
        $drives = $null
        if ($workDir -and $workDir.StartsWith('\\')) {
            $drives = Get-RdtNetworkDrives
            $psi.Arguments = "/d /c `"pushd `"$workDir`" && $cmdLine`""
        } else {
            $psi.Arguments = "/d /c `"$cmdLine`""
            if ($workDir) { $psi.WorkingDirectory = $workDir }
        }
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        if ($isWinget -and $wingetPath) { $psi.EnvironmentVariables['PATH'] = "$wingetPath;$env:PATH" }

        try { $result = Invoke-RdtInstallerProcess -StartInfo $psi -TimeoutSeconds ($minutes * 60) -LogPath $Context.LogPath }
        finally { if ($null -ne $drives) { Remove-RdtPushedDrive -WorkDir $workDir -Before $drives } }
        $exitCode = $result.ExitCode

        if ($result.TimedOut) {
            Write-RdtLog -Message "install application: $($app.SelectSingleNode('Name')?.InnerText) did not finish within $minutes min, probably waiting for an answer in a window: stopped it and every process it started (ApplicationTimeoutMinutes sets the limit, 0 turns it off)" -Level ERROR -Path $Context.LogPath
            return 1
        }

        $successCodes = @(Get-RdtApplicationSuccessCodes -App $app -Context $Context)
        if ($isWinget) {
            $successCodes += $script:RdtWingetSuccessCodes
        }

        if ($successCodes -notcontains $exitCode) {
            Write-RdtLog -Message "install application: exited $exitCode (success: $($successCodes -join ', '))" -Level ERROR -Path $Context.LogPath
            Set-RdtStepError -Context $Context -Source (Get-RdtErrorSource $cmdLine) -Code $exitCode
            return 1
        }

        if ($exitCode -eq 1641) { return 1641 }
        if ($exitCode -in 3010, -1978334967 -or $app.SelectSingleNode('Reboot')?.InnerText -in 'TRUE', 'YES', '1') { return 3010 }
        return 0
    } catch {
        Write-RdtLog -Message "install application: $_" -Level ERROR -Path $Context.LogPath
        return 1
    }
}
