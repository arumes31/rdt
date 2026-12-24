# Applications that another one replaces: <ReplacedBy> in Control\Applications.xml. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtApplicationPlatforms {
    param([Parameter(Mandatory)][Xml.XmlElement]$Node)
    foreach ($platform in $Node.SelectNodes('SupportedPlatform')) {
        switch ($platform.InnerText.Trim()) {
            'All x64 Windows 7 and Newer' { 'x64' }
            'All x86 Windows 7 and Newer' { 'x86' }
            default { ConvertTo-RdtArchitecture $_ }
        }
    }
}

function Get-RdtApplicationArchitecture {
    <# Of the Windows that applications are installed in. #>
    param($Variables)
    $arch = ConvertTo-RdtArchitecture (Get-RdtVariable $Variables 'ImageProcessor' (Get-RdtVariable $Variables 'Architecture'))
    if ($arch) { $arch } else { ConvertTo-RdtArchitecture ([string][Runtime.InteropServices.RuntimeInformation]::OSArchitecture) }
}

function Resolve-RdtReplacedApplication {
    <# The application to install where $Node is named: the last of the chain of replacements. A replacement that is
       missing, disabled or not for this architecture does not count, so the PC keeps getting the old one. #>
    param([Parameter(Mandatory)][Xml.XmlElement]$Node, [Parameter(Mandatory)][hashtable]$ByGuid, [string]$Architecture)
    $seen = @{}
    while ($true) {
        $seen[$Node.GetAttribute('guid').Trim('{}')] = $true
        $next = ([string]$Node.SelectSingleNode('ReplacedBy')?.InnerText).Trim().Trim('{}')
        if (-not $next -or $seen.ContainsKey($next) -or -not $ByGuid.ContainsKey($next)) { return $Node }
        $candidate = $ByGuid[$next]
        $platforms = @(Get-RdtApplicationPlatforms $candidate)
        if ($candidate.GetAttribute('enable') -eq 'False' -or ($Architecture -and $platforms.Count -and $Architecture -notin $platforms)) { return $Node }
        $Node = $candidate
    }
}

function Get-RdtUninstallEntry {
    <# What Windows knows about an installed program by the name of its key: 64-bit first, then 32-bit. #>
    param([string]$Key)
    if (-not $Key -or $Key -match '[\\/*?]') { return $null }
    foreach ($root in 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall') {
        $entry = Get-ItemProperty -LiteralPath (Join-Path $root $Key) -ErrorAction SilentlyContinue
        if ($entry) { return $entry }
    }
    $null
}

function Get-RdtUninstallPlan {
    <#
        How to remove an old version: Command, or Skip with the reason. $Entry is its key in Windows, $null when it is not
        installed. UninstallCommand of the catalog wins, then the silent command Windows knows, then Windows Installer.
    #>
    param([Parameter(Mandatory)][Xml.XmlElement]$Node, $Entry, [string]$Folder)
    $key = ([string]$Node.SelectSingleNode('UninstallKey')?.InnerText).Trim()
    $own = ([string]$Node.SelectSingleNode('UninstallCommand')?.InnerText).Trim()
    if ($key -and -not $Entry) { return [pscustomobject]@{ Command = ''; Skip = 'it is not installed'; Known = $true } }
    $command = if ($own) { Expand-RdtSourceCommand -Command $own -Folder $Folder }
    elseif ($Entry -and $Entry.PSObject.Properties['QuietUninstallString']?.Value) { [string]$Entry.QuietUninstallString }
    elseif ($Entry -and ($key -match '\A\{[0-9a-fA-F-]{36}\}\z')) { "msiexec.exe /x $key /qn /norestart" }
    if ($command) { return [pscustomobject]@{ Command = $command; Skip = ''; Known = $true } }
    [pscustomobject]@{ Command = ''; Known = $false
        Skip = if ($key) { 'Windows knows no silent way to remove it: enter an uninstall command in the catalog' } else { 'the catalog has neither its uninstall key nor an uninstall command' } }
}

function Get-RdtReplacedNodes {
    <# The applications to remove first where one of $Guids is installed. #>
    param([Parameter(Mandatory)][xml]$Catalog, [string[]]$Guids, [string]$Architecture)
    $wanted = @($Guids | ForEach-Object { $_.Trim('{}') })
    $byGuid = @{}
    foreach ($node in $Catalog.SelectNodes('//application')) { $byGuid[$node.GetAttribute('guid').Trim('{}')] = $node }
    foreach ($old in $byGuid.Values) {
        if ([string]$old.SelectSingleNode('UninstallReplaced')?.InnerText -notin 'TRUE', 'YES', '1') { continue }
        # As in the queue: a newer one for another architecture does not end the chain here.
        $newest = Resolve-RdtReplacedApplication -Node $old -ByGuid $byGuid -Architecture $Architecture
        if ($newest -ne $old -and $newest.GetAttribute('guid').Trim('{}') -in $wanted) { $old }
    }
}

function Remove-RdtReplacedVersions {
    <# Before the new application is installed: remove the versions it replaces, where the catalog asks for it. A version
       that cannot be removed is a warning: the new installer often deals with it. #>
    param([Parameter(Mandatory)][Xml.XmlElement]$App, [Parameter(Mandatory)][hashtable]$Context, [int]$Minutes = 60)
    $root = Get-RdtVariable $Context.Variables 'DEPLOYROOT'
    foreach ($old in Get-RdtReplacedNodes -Catalog $App.OwnerDocument -Guids $App.GetAttribute('guid') -Architecture (Get-RdtApplicationArchitecture $Context.Variables)) {
        $name = [string]$old.SelectSingleNode('Name')?.InnerText
        $source = ([string]$old.SelectSingleNode('Source')?.InnerText) -replace '^\.\\'
        $plan = Get-RdtUninstallPlan -Node $old -Entry (Get-RdtUninstallEntry ([string]$old.SelectSingleNode('UninstallKey')?.InnerText).Trim()) -Folder $(if ($source) { Join-Path $root $source })
        if ($plan.Skip) {
            Write-RdtLog -Message "remove old version: $name skipped, $($plan.Skip)" -Level $(if ($plan.Known) { 'INFO' } else { 'WARN' }) -Path $Context.LogPath
            continue
        }
        Write-RdtLog -Message "remove old version: ${name}: $($plan.Command)" -Path $Context.LogPath
        try {
            $psi = [Diagnostics.ProcessStartInfo]@{ FileName = $env:ComSpec; Arguments = "/d /c `"$($plan.Command)`""; UseShellExecute = $false; RedirectStandardOutput = $true; RedirectStandardError = $true }
            $result = Invoke-RdtInstallerProcess -StartInfo $psi -TimeoutSeconds ($Minutes * 60) -LogPath $Context.LogPath
            if ($result.TimedOut) { Write-RdtLog -Message "remove old version: $name did not finish within $Minutes min and was stopped" -Level WARN -Path $Context.LogPath }
            elseif ($result.ExitCode -in 3010, 1641) { $Context.Variables['RdtApplicationRebootPending'] = 'YES' }
            # 1605: Windows Installer does not know it, so it is gone already.
            elseif ($result.ExitCode -notin 0, 1605) { Write-RdtLog -Message "remove old version: $name exited $($result.ExitCode), the new version is installed anyway" -Level WARN -Path $Context.LogPath }
        } catch { Write-RdtLog -Message "remove old version: ${name}: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
    }
}
