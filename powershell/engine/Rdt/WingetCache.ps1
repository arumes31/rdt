# winget applications whose installers are kept on the share: Applications\<name>\winget\cache.json, written by the server
# (crates/rdt-ui/src/apps/winget_cache.rs). The PC starts the installers itself, so it needs neither winget nor the
# internet, and it works for SYSTEM too, where winget often does not. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtWingetCachePlan {
    <# The installers for this PC in order, or Problem with the reason. Paths in the list stay below its folder. #>
    param([Parameter(Mandatory)][string]$Folder, [string]$Architecture = (Get-RdtWingetArch))
    $problem = { param($text) [pscustomobject]@{ Entries = @(); Version = ''; Problem = $text } }
    $root = Join-Path $Folder 'winget'
    $file = Join-Path $root 'cache.json'
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { return & $problem 'its installer was not downloaded to the share yet' }
    try {
        $cache = Get-Content -LiteralPath $file -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
        $entries = @($cache.architectures.PSObject.Properties[$Architecture]?.Value)
        if (-not $entries.Count) { return & $problem "the share has no installer for $Architecture (setting of the job 'winget installers on the share')" }
        $entries = @(foreach ($entry in $entries) {
                if ([string]$entry.file -match '(^|[\\/])\.\.([\\/]|$)|:|^[\\/]') { throw "'$($entry.file)' is no path in the folder" }
                if ([string]$entry.start -notin 'exe', 'msi', 'msix') { throw "'$($entry.start)' is no known kind of installer" }
                [pscustomobject]@{ Id = [string]$entry.id; Version = [string]$entry.version; Path = Join-Path $root $entry.file; File = [string]$entry.file; Start = [string]$entry.start
                    Arguments = [string]$entry.arguments; Success = @($entry.success | ForEach-Object { ConvertTo-RdtExitCode $_ }); Restart = @($entry.restart | ForEach-Object { ConvertTo-RdtExitCode $_ }) }
            })
        [pscustomobject]@{ Entries = $entries; Version = [string]$cache.version; Problem = '' }
    } catch { & $problem "$file cannot be used: $($_.Exception.Message)" }
}

function Get-RdtWingetCacheCommand {
    <# Program and arguments of one kept installer. #>
    param([Parameter(Mandatory)]$Entry)
    switch ($Entry.Start) {
        'msi' { [pscustomobject]@{ Program = 'msiexec.exe'; Arguments = "/i `"$($Entry.Path)`" $($Entry.Arguments)".Trim() } }
        'msix' { [pscustomobject]@{ Program = 'dism.exe'; Arguments = "/Online /Add-ProvisionedAppxPackage /PackagePath:`"$($Entry.Path)`" /SkipLicense" } }
        default { [pscustomobject]@{ Program = $Entry.Path; Arguments = $Entry.Arguments } }
    }
}

function Install-RdtWingetCache {
    <#
        Installs the kept installers of an application. Returns the exit code for the step (0, 1, 3010 or 1641), or $null
        when winget shall do it: a file is missing or damaged and the application allows the internet (prefer).
        -Copy: $Folder is on this PC. When it is damaged the answer is 'copy', and the share can still be used.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][Xml.XmlElement]$App, [Parameter(Mandatory)][string]$Folder, [string]$Mode, [int]$Minutes = 60, [switch]$Copy)
    $name = [string]$App.SelectSingleNode('Name')?.InnerText
    $plan = Get-RdtWingetCachePlan -Folder $Folder
    $problem = $plan.Problem
    # Always checked: these files came from the internet, and their hashes are known.
    if (-not $problem -and -not $Context.Simulate) { $problem = Get-RdtInstallerProblem -Folder $Folder -Files @($plan.Entries | ForEach-Object Path) -LogPath $Context.LogPath }
    if ($problem) {
        if ($Copy) { Write-RdtLog -Message "install application: ${Name}: the copy on this PC is not used: $problem" -Level WARN -Path $Context.LogPath; return 'copy' }
        if ($Mode -ine 'only') {
            Write-RdtLog -Message "install application: ${Name}: $problem. winget downloads it from the internet." -Level WARN -Path $Context.LogPath
            return $null
        }
        Write-RdtLog -Message "install application: ${Name}: $problem, and it is set to install from the share only" -Level ERROR -Path $Context.LogPath
        Set-RdtStepError -Context $Context -Source 'rdt' -Code 10953
        return 1
    }
    if (-not $Context.Simulate) { Remove-RdtReplacedVersions -App $App -Context $Context -Minutes $Minutes }
    $outcome = 0
    for ($i = 0; $i -lt $plan.Entries.Count; $i++) {
        Assert-RdtStepTime
        $entry = $plan.Entries[$i]
        $last = $i -eq $plan.Entries.Count - 1
        $command = Get-RdtWingetCacheCommand $entry
        Write-RdtLog -Message "install application: $($entry.Id) $($entry.Version) from the share: $($command.Program) $($command.Arguments)" -Path $Context.LogPath
        if ($Context.Simulate) { continue }
        $psi = [Diagnostics.ProcessStartInfo]@{ FileName = $command.Program; Arguments = $command.Arguments; WorkingDirectory = (Split-Path -Parent $entry.Path)
            UseShellExecute = $false; RedirectStandardOutput = $true; RedirectStandardError = $true }
        $result = Invoke-RdtInstallerProcess -StartInfo $psi -TimeoutSeconds ($Minutes * 60) -LogPath $Context.LogPath
        if ($result.TimedOut) {
            Write-RdtLog -Message "install application: $($entry.Id) did not finish within $Minutes min: stopped it and every process it started (ApplicationTimeoutMinutes sets the limit, 0 turns it off)" -Level ERROR -Path $Context.LogPath
            return 1
        }
        $code = $result.ExitCode
        if ($code -eq 1641 -and $last) { return 1641 }
        if ($code -in 3010, 1641 -or $code -in $entry.Restart) { $outcome = 3010; continue }
        # 1638: a needed runtime is there in a newer version.
        if ($code -eq 0 -or $code -in $entry.Success -or (-not $last -and $code -eq 1638)) { continue }
        Write-RdtLog -Message "install application: $($entry.Id) exited $code" -Level ERROR -Path $Context.LogPath
        Set-RdtStepError -Context $Context -Source (Get-RdtErrorSource "$($command.Program) $($command.Arguments)") -Code $code
        return 1
    }
    $outcome
}
