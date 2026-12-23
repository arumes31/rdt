# Offline updates, Windows Update and language packs. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Invoke-RdtInstallUpdatesOffline {
    <#
        ZTIPatches replacement: adds the .msu/.cab files of the Packages.xml
        packages that PackageSelectionProfile selects to the Windows the apply
        step wrote (OSDisk; ImageMountPoint for a mounted image) with DISM.
        A selected package needs an offline target and a successful DISM result.
    #>
    param([hashtable]$Context, [Xml.XmlElement]$Step)

    $v = $Context.Variables
    $shareRoot = Get-RdtVariable $v 'DEPLOYROOT'
    $packagesPath = Join-Path $shareRoot 'Control\Packages.xml'
    if (-not (Test-Path -LiteralPath $packagesPath)) {
        Write-RdtLog -Message "install offline updates: $packagesPath not found" -Level WARN -Path $Context.LogPath
        return 0
    }
    [xml]$packages = Get-Content -LiteralPath $packagesPath -Raw
    $packageList = @($packages.SelectNodes('//package') | Where-Object { $_.GetAttribute('enable') -ne 'False' })
    $selectionName = Get-RdtVariable $v 'PackageSelectionProfile'
    if ($selectionName) {
        $packageList = @(Select-RdtProfileItems -Root $shareRoot -ProfileName $selectionName -Kind Packages -Items $packageList -LogPath $Context.LogPath)
    }
    if (-not $packageList.Count) {
        Write-RdtLog -Message "install offline updates: no packages selected for profile '$selectionName'" -Path $Context.LogPath
        return 0
    }

    # OSDisk only from WinPE: in the full OS it is the running Windows, which DISM /Image cannot service.
    $osDisk = if ((Get-RdtVariable $v 'OSVersion') -eq 'WinPE') { Get-RdtVariable $v 'OSDisk' }
    $target = ([string]$(if ($osDisk) { $osDisk } else { Get-RdtVariable $v 'ImageMountPoint' })).TrimEnd('\')
    # Legacy templates run a Preinstall patch step before BDD_InstallOS and a Postinstall patch step after it;
    # defer only when an enabled apply step and a later enabled patches step both follow.
    $following = [string[]]@(if ($Step -and (Get-RdtVariable $v 'OSVersion') -eq 'WinPE') {
        $Step.SelectNodes("following::step$script:RdtEnabledStep") | ForEach-Object {
            Get-RdtNativeHandler -Type $_.GetAttribute('type') -Action ([string]$_.SelectSingleNode('action')?.InnerText)
        }
    })
    $applyAt = if ($following.Count) { [array]::IndexOf($following, 'apply') } else { -1 }
    $beforeApply = $applyAt -ge 0 -and ([array]::IndexOf($following, 'patches', $applyAt + 1) -ge 0)
    if ($beforeApply -and (-not $target -or -not (Test-Path -LiteralPath "$target\Windows\System32"))) {
        Write-RdtLog -Message "install offline updates: no applied OS on '$target' yet, deferred until after image apply" -Path $Context.LogPath
        $Context.StepSkipped = $true
        return 0
    }
    if (-not $target -or (-not $Context.Simulate -and -not (Test-Path -LiteralPath "$target\Windows\System32"))) {
        Write-RdtLog -Message "install offline updates: no applied OS on '$target'" -Level ERROR -Path $Context.LogPath
        return 1
    }
    try {
        $allFiles = @(foreach ($package in $packageList) {
            $source = [string]$package.SelectSingleNode('Source')?.InnerText
            if (-not $source) { throw 'Package has no source folder' }
            $full = [IO.Path]::GetFullPath((Join-Path $shareRoot $source))
            if (-not (Test-Path -LiteralPath $full -PathType Container)) { throw "Missing package folder $full" }
            $files = @(Get-ChildItem -LiteralPath $full -Recurse -File -ErrorAction Stop | Where-Object Extension -in '.msu', '.cab' | Sort-Object FullName)
            if (-not $files.Count) { throw "No CAB or MSU in $full" }
            $files
        })
        $commands = @(for ($i = 0; $i -lt $allFiles.Count; $i += 16) {
            $end = [Math]::Min($i + 15, $allFiles.Count - 1)
            $chunk = @($allFiles[$i..$end])
            $pkgArgs = @("/Image:$target\", '/Add-Package') + @($chunk | ForEach-Object { "/PackagePath:$($_.FullName)" }) + @("/ScratchDir:$target\Windows\Temp")
            New-RdtCommand 'dism.exe' $pkgArgs "adding $($chunk.Count) package file(s)"
        })
    } catch {
        Write-RdtLog -Message "install offline updates: $_" -Level ERROR -Path $Context.LogPath
        return 1
    }
    Write-RdtLog -Message "install offline updates: servicing $target with $($allFiles.Count) file(s) of $($packageList.Count) package(s) in $($commands.Count) batch(es)" -Path $Context.LogPath
    # 3010 (restart needed) must not skip the files after it: the step reports it once all are added.
    $result = 0
    foreach ($command in $commands) {
        $exit = Invoke-RdtCommandPlan -Commands @($command) -Context $Context -StepName 'install offline updates'
        if ($exit -eq 3010) { $result = 3010 } elseif ($exit) { return $exit }
    }
    return $result
}

function Invoke-RdtUpdateDownload {
    param($Downloader, $Updates, [scriptblock]$Progress, [timespan]$Timeout = [timespan]::FromHours(2))

    # WUA accepts automation callbacks with DISPID 0. Poll the job on this
    # PowerShell thread instead of entering its runspace from COM callbacks.
    if (-not ('RdtDownloadCallback' -as [type])) {
        Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;

[ComVisible(true), InterfaceType(ComInterfaceType.InterfaceIsIDispatch)]
public interface IRdtDownloadCallback {
    [DispId(0)] void Invoke(object job, object args);
}

[ComVisible(true), ClassInterface(ClassInterfaceType.None)]
[ComDefaultInterface(typeof(IRdtDownloadCallback))]
public sealed class RdtDownloadCallback : IRdtDownloadCallback {
    public void Invoke(object job, object args) {}
}
'@
    }
    $callback = [RdtDownloadCallback]::new()
    $job = $Downloader.BeginDownload($callback, $callback, 0)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $percentages = @{}
    try {
        while (-not $job.IsCompleted) {
            Assert-RdtStepTime
            if ($timer.Elapsed -ge $Timeout) { throw "Windows Update download timed out after $($Timeout.TotalHours) hours" }
            $current = $job.GetProgress()
            $index = [int]$current.CurrentUpdateIndex
            $percent = [int]$current.CurrentUpdatePercentComplete
            if ($index -ge 0 -and $index -lt $Updates.Count -and $percent -gt 0 -and
                (-not $percentages.ContainsKey($index) -or $percent -ge $percentages[$index] + 5)) {
                $percentages[$index] = $percent
                & $Progress $Updates.Item($index) ([Math]::Min(99, $percent))
            }
            Start-Sleep -Seconds 2
        }
        return $Downloader.EndDownload($job)
    } finally {
        # CleanUp waits for the job to finish, so an unfinished job is only aborted and left to WUA.
        if ($job.IsCompleted) { $job.CleanUp() } else { $job.RequestAbort() }
    }
}

function Get-RdtUpdateResult {
    param($Update, $Result, [string]$Stage)

    @{
        Id = [string]$Update.Identity.UpdateID
        Title = [string]$Update.Title
        ResultCode = [int]$Result.ResultCode
        HResult = [int]$Result.HResult
        Stage = $Stage
    }
}

function Invoke-RdtWuaJob {
    <# Runs one Windows Update Agent job. OnWait gets the job at every poll: its errors never end the job. #>
    param([Parameter(Mandatory)][scriptblock]$Start, [Parameter(Mandatory)][scriptblock]$Finish, [Parameter(Mandatory)][timespan]$Timeout, [string]$Label, [scriptblock]$OnWait)
    if (-not ('RdtDownloadCallback' -as [type])) {
        Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;

[ComVisible(true), InterfaceType(ComInterfaceType.InterfaceIsIDispatch)]
public interface IRdtDownloadCallback {
    [DispId(0)] void Invoke(object job, object args);
}

[ComVisible(true), ClassInterface(ClassInterfaceType.None)]
[ComDefaultInterface(typeof(IRdtDownloadCallback))]
public sealed class RdtDownloadCallback : IRdtDownloadCallback {
    public void Invoke(object job, object args) {}
}
'@
    }
    $callback = [RdtDownloadCallback]::new()
    $job = & $Start $callback
    $timer = [Diagnostics.Stopwatch]::StartNew()
    try {
        while (-not $job.IsCompleted) {
            Assert-RdtStepTime
            if ($timer.Elapsed -ge $Timeout) { throw "Windows Update $Label timed out after $($Timeout.TotalMinutes) minutes" }
            if ($OnWait) { try { & $OnWait $job } catch { Write-Verbose "Windows Update progress unavailable: $($_.Exception.Message)" } }
            Start-Sleep -Seconds 2
        }
        return & $Finish $job
    } finally {
        if ($job.IsCompleted) { $job.CleanUp() } else { $job.RequestAbort() }
    }
}

function Get-RdtInstallProgressReporter {
    <# OnWait block for an install job: reports the running update when it changes, gains 5 percent, or after a
       minute without either, so a long update never looks stuck. #>
    param($Updates, [scriptblock]$Progress, [timespan]$Quiet = [timespan]::FromMinutes(1))
    $last = @{ Index = -1; Percent = -1; Timer = [Diagnostics.Stopwatch]::StartNew() }
    return {
        param($job)
        $current = $job.GetProgress()
        $index = [int]$current.CurrentUpdateIndex
        $percent = [Math]::Clamp([int]$current.CurrentUpdatePercentComplete, 0, 99)
        if ($index -lt 0 -or $index -ge $Updates.Count) { return }
        if ($index -ne $last.Index -or $percent -ge $last.Percent + 5 -or $last.Timer.Elapsed -ge $Quiet) {
            $last.Index = $index; $last.Percent = $percent; $last.Timer.Restart()
            & $Progress $Updates.Item($index) $percent 'install' ($index + 1) $Updates.Count
        }
    }.GetNewClosure()
}

function Get-RdtWindowsUpdateApi {
    <# The Windows Update Agent calls Invoke-RdtWindowsUpdate needs; tests pass their own. #>
    @{
        RebootPending = { [bool](New-Object -ComObject Microsoft.Update.SystemInfo).RebootRequired }
        Search        = { param([scriptblock]$Waiting)
            $quiet = [Diagnostics.Stopwatch]::StartNew()
            $searcher = New-Object -ComObject Microsoft.Update.Searcher
            $res = Invoke-RdtWuaJob -Label 'search' -Timeout ([timespan]::FromMinutes(15)) `
                -OnWait { if ($Waiting -and $quiet.Elapsed.TotalSeconds -ge 60) { $quiet.Restart(); & $Waiting } } `
                -Start { param($cb) $searcher.BeginSearch("IsInstalled=0 and IsHidden=0 and Type='Software'", $cb, 0) } `
                -Finish { param($j) $searcher.EndSearch($j) }
            $res.Updates
        }
        Install       = { param($Updates, [scriptblock]$Progress)
            $download = New-Object -ComObject Microsoft.Update.UpdateColl
            $ready = New-Object -ComObject Microsoft.Update.UpdateColl
            foreach ($u in $Updates) {
                if (-not $u.EulaAccepted) { $u.AcceptEula() }
                if ($u.IsDownloaded) { [void]$ready.Add($u) }
                else {
                    [void]$download.Add($u)
                    & $Progress $u 0
                }
            }
            $session = New-Object -ComObject Microsoft.Update.Session
            $results = [System.Collections.Generic.List[hashtable]]::new()
            if ($download.Count) {
                $downloader = $session.CreateUpdateDownloader(); $downloader.Updates = $download
                $r = Invoke-RdtUpdateDownload -Downloader $downloader -Updates $download -Progress $Progress
                for ($i = 0; $i -lt $download.Count; $i++) {
                    $u = $download.Item($i)
                    if ($u.IsDownloaded) { [void]$ready.Add($u); & $Progress $u 100 }
                    else { $results.Add((Get-RdtUpdateResult -Update $u -Result $r.GetUpdateResult($i) -Stage 'download')) }
                }
            }
            $reboot = $false
            if ($ready.Count) {
                $installer = $session.CreateUpdateInstaller(); $installer.Updates = $ready
                $r = Invoke-RdtWuaJob -Label 'install' -Timeout ([timespan]::FromHours(2)) `
                    -OnWait (Get-RdtInstallProgressReporter -Updates $ready -Progress $Progress) `
                    -Start { param($cb) $installer.BeginInstall($cb, $cb, 0) } `
                    -Finish { param($j) $installer.EndInstall($j) }
                $reboot = [bool]$r.RebootRequired
                for ($i = 0; $i -lt $ready.Count; $i++) {
                    $results.Add((Get-RdtUpdateResult -Update $ready.Item($i) -Result $r.GetUpdateResult($i) -Stage 'install'))
                }
            }
            @{ RebootRequired = $reboot; Updates = @($results) }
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
    if ((Get-RdtVariable $v 'WindowsUpdate') -ieq 'NO') {
        & $log 'turned off (WindowsUpdate=NO)'
        $Context.StepSkipped = $true
        return 0
    }
    if ($Context.Simulate) { & $log 'simulate mode, skipping actual update'; return 0 }
    # Going on without all updates: the admin sees it in Monitoring, because the log leaves with the cleanup.
    $giveUp = { param($why)
        & $log $why 'WARN'
        Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message "Windows Update: $why"
        # Failures stay: a later update step must still skip what failed here.
        $v['WindowsUpdateRound'] = ''
        0 }
    $restart = { param($why)
        & $log "$why, restarting and continuing afterwards"
        $v['SMSTSRebootRequested'] = 'true'; $v['SMSTSRetryRequested'] = 'true'
        0 }
    $downloadProgress = @{}
    $downloadTotal = @{ Count = 1 }
    $installing = @{ Id = ''; Timer = [Diagnostics.Stopwatch]::StartNew() }
    $progress = {
        param($update, [int]$percent, [string]$stage = 'download', [int]$number = 0, [int]$count = 0)
        $id = [string]$update.Identity.UpdateID
        if ($stage -eq 'install') {
            # Downloads fill the first half of the step, installing the second.
            Write-RdtProgress -Context $Context -StepPercent ([Math]::Min(99, [int](50 + 50 * ($number - 1 + $percent / 100) / [Math]::Max(1, $count))))
            if ($installing.Id -ne $id -or $installing.Timer.Elapsed.TotalSeconds -ge 60) {
                $installing.Id = $id; $installing.Timer.Restart()
                & $log "installing $number of ${count} ($percent%): $($update.Title)"
            }
            Send-RdtMonitorEvent -Context $Context -MessageId 41017 -Message "Windows Update $id install $percent%" -StepName 'Windows Update'
            return
        }
        $downloadProgress[$id] = [Math]::Max(0, [Math]::Min(100, $percent))
        $sum = 0
        foreach ($val in $downloadProgress.Values) { $sum += [int]$val }
        $overall = [Math]::Min(50, [int][Math]::Floor($sum / [Math]::Max(1, $downloadTotal.Count) / 2))
        Write-RdtProgress -Context $Context -StepPercent $overall
        $message = "Windows Update $id download $percent%"
        Send-RdtMonitorEvent -Context $Context -MessageId 41017 -Message $message -StepName 'Windows Update'
    }
    try {
        if (-not $Api) { $Api = Get-RdtWindowsUpdateApi }
        $failures = ConvertFrom-Json -AsHashtable -InputObject (Get-RdtVariable $v 'WindowsUpdateFailures' '{}')
        while ($true) {
            $round = 0; [void][int]::TryParse([string](Get-RdtVariable $v 'WindowsUpdateRound'), [ref]$round)
            # The count ends with the step, so a second update step starts its own.
            if ($round -ge 8) { return & $giveUp 'still not finished after 8 rounds, going on' }
            $v['WindowsUpdateRound'] = [string]($round + 1)
            if (& $Api.RebootPending) { return & $restart 'a restart is pending' }
            & $log "searching for updates (round $($round + 1))"
            $timer = [Diagnostics.Stopwatch]::StartNew()
            $updates = & $Api.Search { & $log "still searching, $([int]$timer.Elapsed.TotalMinutes) min so far" }
            & $log "search took $([int]$timer.Elapsed.TotalSeconds) s"
            if (-not $updates -or @($updates).Count -eq 0) { & $log 'Windows is up to date'; $v['WindowsUpdateRound'] = ''; return 0 }
            $eligible = @(foreach ($update in $updates) {
                $id = $update.PSObject.Properties['Identity']?.Value?.UpdateID
                if ($id -and [int]$failures[$id] -ge 2) {
                    $warning = "skipping repeatedly failed update $id ($($update.Title))"
                    & $log $warning 'WARN'
                    Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message $warning
                } else { $update }
            })
            if (-not $eligible.Count) { $v['WindowsUpdateRound'] = ''; return 0 }
            & $log "installing $($eligible.Count) update(s)"
            $downloadTotal.Count = $eligible.Count
            $downloadProgress.Clear()
            foreach ($u in $eligible) {
                $uid = [string]$u.PSObject.Properties['Identity']?.Value?.UpdateID
                if ($uid -and $u.PSObject.Properties['IsDownloaded']?.Value) { $downloadProgress[$uid] = 100 }
            }
            $installing.Id = ''
            $timer.Restart()
            $r = & $Api.Install $eligible $progress
            & $log "download and installation took $([Math]::Round($timer.Elapsed.TotalMinutes, 1)) min"
            if ($r.ContainsKey('Updates')) {
                foreach ($result in $r.Updates) {
                    if ($result.ResultCode -eq 2) { [void]$failures.Remove($result.Id); continue }
                    $count = [int]$failures[$result.Id] + 1
                    $failures[$result.Id] = $count
                    & $log "$($result.Stage) failed for update $($result.Id) ($($result.Title)), attempt $count, HRESULT $($result.HResult)" 'WARN'
                    Set-RdtStepError -Context $Context -Source windowsupdate -Code $result.HResult
                }
                $v['WindowsUpdateFailures'] = ConvertTo-Json -InputObject $failures -Compress
            } elseif ($r.Stage -eq 'install' -and $r.ResultCode -in 4, 5) {
                if ($r.RebootRequired) { $v['SMSTSRebootRequested'] = 'true' }
                return & $giveUp "$($eligible.Count) update(s) could not be installed (result code $($r.ResultCode)), going on without them"
            } elseif ($r.ResultCode -notin 2, 3) {
                & $log "$($r.Stage) failed with result code $($r.ResultCode)" 'ERROR'
                $v['WindowsUpdateRound'] = ''; return 1
            } elseif ($r.ResultCode -eq 3) {
                & $log 'some updates failed; they are tried again in the next round' 'WARN'
            }
            if ($r.RebootRequired) { return & $restart 'the updates need a restart' }
        }
    } catch {
        & $log "$_" 'ERROR'
        Set-RdtStepError -Context $Context -Source windowsupdate -Code $_.Exception.GetBaseException().HResult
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

    $scanRoot = [string](Get-RdtVariable $Context.Variables 'LanguagePackPath')
    if (-not $scanRoot) {
        $deployRoot = [string](Get-RdtVariable $Context.Variables 'DEPLOYROOT')
        if ($deployRoot) { $scanRoot = Join-Path $deployRoot 'Packages\LanguagePacks' }
    }
    $folders = [System.Collections.Generic.List[string]]::new()
    if ($scanRoot -and (Test-Path -LiteralPath $scanRoot -PathType Container)) {
        try {
            $rootCabs = @(Get-ChildItem -LiteralPath $scanRoot -File -ErrorAction SilentlyContinue | Where-Object { $_.Extension -ieq '.CAB' })
            if ($rootCabs.Count) { $folders.Add($scanRoot) }
            foreach ($directory in @(Get-ChildItem -LiteralPath $scanRoot -Directory -ErrorAction Stop)) {
                $hasCab = $false
                foreach ($file in @(Get-ChildItem -LiteralPath $directory.FullName -File -ErrorAction SilentlyContinue)) {
                    if ($file.Extension -ieq '.CAB') { $hasCab = $true; break }
                }
                if ($hasCab) { $folders.Add($directory.FullName) }
            }
        }
        catch {
            Write-RdtLog -Message "langpacks: cannot scan '$scanRoot': $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
        }
    }

    $plan = Get-RdtLangPacksPlan -Variables $Context.Variables -Folders @($folders) -LpkSetupPath $lpkSetup
    if ($plan.Skipped) {
        Write-RdtLog -Message "langpacks: $($plan.SkipReason)" -Level ERROR -Path $Context.LogPath
        return 0
    }
    $failed = 0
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
            if ($exit -eq 3010) {
                $Context.Variables['SMSTSRebootRequested'] = 'true'
            } elseif ($exit -ne 0) {
                Write-RdtLog -Message "langpacks: lpksetup exited $exit for $($command.Arguments[3])" `
                    -Level ERROR -Path $Context.LogPath
                $failed = $exit
            }
        }
        catch {
            Write-RdtLog -Message "langpacks: cannot run lpksetup: $($_.Exception.Message)" `
                -Level ERROR -Path $Context.LogPath
            $failed = 1
        }
    }
    return $failed
}
