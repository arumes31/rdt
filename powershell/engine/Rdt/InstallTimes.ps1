# How long applications take to install, as the server learned it from finished deployments. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtInstallTimes {
    <#
        Control\InstallTimes.json as application GUID = seconds. The server writes it from its statistics.
        Without it, or when it cannot be read, the table is empty: an estimate never stops a deployment.
    #>
    param([string]$DeployRoot)
    $times = @{}
    if (-not $DeployRoot) { return $times }
    try {
        $path = Join-Path $DeployRoot 'Control\InstallTimes.json'
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return $times }
        $learned = Get-Content -LiteralPath $path -Raw -ErrorAction Stop | ConvertFrom-Json -AsHashtable -ErrorAction Stop
        foreach ($guid in @($learned['applications'].Keys)) {
            $seconds = 0
            # More than a day is a broken file, not an installer.
            if ([int]::TryParse([string]$learned['applications'][$guid]['seconds'], [ref]$seconds) -and $seconds -gt 0 -and $seconds -le 86400) {
                $times[[string]$guid] = $seconds
            }
        }
    } catch { Write-Verbose "install times: $($_.Exception.Message)" }
    $times
}

function Get-RdtInstallSeconds {
    <# The time an application of the catalog needs: what its entry says, or else what the server learned, or else 0. #>
    param([Parameter(Mandatory)][Xml.XmlElement]$App, [hashtable]$Times = @{})
    $seconds = 0
    if ([int]::TryParse([string]$App.SelectSingleNode('EstimatedInstallSeconds')?.InnerText, [ref]$seconds) -and $seconds -gt 0) { return $seconds }
    $guid = $App.GetAttribute('guid')
    if ($Times.ContainsKey($guid)) { return [int]$Times[$guid] }
    0
}
