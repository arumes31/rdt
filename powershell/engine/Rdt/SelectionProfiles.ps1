# Selection profiles (Control\SelectionProfiles.xml) for drivers and packages. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Select-RdtProfileItems {
    <#
        Keeps the Drivers.xml/Packages.xml items a selection profile selects,
        with rdt-core's Profile::is_included rules: <Definition> holds
        <Include path>/<Exclude path> folder rules, the last rule naming the
        item's folder or one of its parents decides, no rule excludes. An
        item's folder is its <Source> (.\Out-of-Box Drivers\Print\HP).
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
                $folder = $rule.GetAttribute('path').Replace('/', '\').TrimEnd('\')
                if ($folder -and $rule.LocalName -in 'Include', 'Exclude') { [pscustomobject]@{ Path = $folder; Include = $rule.LocalName -eq 'Include' } }
            })
        }
    }
    if ($null -eq $rules) {
        if ($ProfileName -ne 'Nothing') {
            Write-RdtLog -Message "selection profile '$ProfileName' is not in $path; no $($Kind.ToLower()) selected" -Level WARN -Path $LogPath
        }
        return
    }
    foreach ($item in $Items) {
        $source = ([string]$item.SelectSingleNode('Source')?.InnerText).Replace('/', '\').TrimEnd('\')
        if ($source.StartsWith('.\')) { $source = $source.Substring(2) }
        $included = $false
        foreach ($rule in $rules) {
            if ($source -ieq $rule.Path -or $source.StartsWith("$($rule.Path)\", 'OrdinalIgnoreCase')) { $included = $rule.Include }
        }
        if ($included) { $item }
    }
}
