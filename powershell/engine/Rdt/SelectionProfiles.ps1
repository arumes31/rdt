# Selection profiles (Control\SelectionProfiles.xml) for drivers and packages. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Select-RdtProfileItems {
    <#
        Keeps the Drivers.xml/Packages.xml items a selection profile selects,
        with rdt-core's Profile::is_included rules: <Definition> holds
        <Include path>/<Exclude path> folder rules, the last rule naming the
        item's folder or one of its parents decides, no rule excludes. An
        item's folder is its <Source> (.\Out-of-Box Drivers\Print\HP).
        MDT drivers can also be organized in logical DriverGroups.xml folders.
        Everything and All Drivers/All Packages keep every item, also without
        SelectionProfiles.xml (rdt offers them without one). A profile that
        is not in the file (Nothing on a bare share) selects nothing.
    #>
    param(
        [Parameter(Mandatory)][string]$Root,
        [Parameter(Mandatory)][string]$ProfileName,
        [Parameter(Mandatory)][ValidateSet('Drivers', 'Packages')][string]$Kind,
        [AllowEmptyCollection()][object[]]$Items,
        [string]$LogPath = ''
    )

    # The UI promises that All Drivers offers every registered driver, wherever its folder is.
    if ($ProfileName -in 'Everything', 'All Drivers and Packages', "All $Kind") { return $Items }
    $rules = $null
    $path = Join-Path $Root 'Control\SelectionProfiles.xml'
    if (Test-Path -LiteralPath $path) {
        [xml]$profiles = Get-Content -LiteralPath $path -Raw
        $node = @($profiles.SelectNodes('//selectionProfile') | Where-Object { [string]$_.SelectSingleNode('Name')?.InnerText -ieq $ProfileName }) | Select-Object -First 1
        if ($node) {
            [xml]$definition = [string]$node.SelectSingleNode('Definition')?.InnerText
            $rules = @(foreach ($rule in @(${definition}?.SelectNodes('/*/*'))) {
                $folder = ($rule.GetAttribute('path').Replace('/', '\') -replace '^\.\\', '').Trim('\')
                if ($rule.LocalName -in 'Include', 'Exclude') { [pscustomobject]@{ Path = $folder; Include = $rule.LocalName -eq 'Include' } }
            })
        }
    }
    if ($null -eq $rules) {
        if ($ProfileName -ne 'Nothing') {
            Write-RdtLog -Message "selection profile '$ProfileName' is not in $path; no $($Kind.ToLower()) selected" -Level WARN -Path $LogPath
        }
        return
    }
    $driverFolders = @{}
    $groupsPath = Join-Path $Root 'Control\DriverGroups.xml'
    if ($Kind -eq 'Drivers' -and (Test-Path -LiteralPath $groupsPath -PathType Leaf)) {
        [xml]$groups = Get-Content -LiteralPath $groupsPath -Raw
        foreach ($group in $groups.SelectNodes('/groups/group')) {
            $name = ([string]$group.SelectSingleNode('Name')?.InnerText).Trim()
            if (!$name) { continue }
            $folderPath = 'Out-of-Box Drivers\' + $name.Replace('/', '\').Trim('\')
            foreach ($member in $group.SelectNodes('Member')) {
                $id = $member.InnerText.Trim()
                if (!$driverFolders.ContainsKey($id)) {
                    $driverFolders[$id] = [System.Collections.Generic.List[string]]::new()
                }
                $driverFolders[$id].Add($folderPath)
            }
        }
    }
    # The last rule that names the folder or one of its parents decides.
    $ruleFor = {
        param([string]$Folder)
        $rules | Where-Object {
            !$_.Path -or $_.Path -eq '.' -or $Folder -ieq $_.Path -or $Folder.StartsWith("$($_.Path)\", 'OrdinalIgnoreCase')
        } | Select-Object -Last 1
    }
    foreach ($item in $Items) {
        $source = (([string]$item.SelectSingleNode('Source')?.InnerText).Replace('/', '\') -replace '^\.\\', '').Trim('\')
        $deciding = & $ruleFor $source
        $folders = $driverFolders[$item.GetAttribute('guid')]
        # As in MDT, a driver is in when one of its logical folders is: excluding one of them must not
        # drop a driver that another one brings. A rule below the root can still name the source folder.
        if ($folders -and [string]${deciding}?.Path -notlike '*\*') {
            $deciding = $folders | ForEach-Object { & $ruleFor $_ } | Where-Object Include | Select-Object -First 1
        }
        if (${deciding}?.Include) { $item }
    }
}
