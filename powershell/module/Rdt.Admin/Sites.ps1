# Other sites with an rdt-anywhere agent.

function ConvertTo-RdtAdminSite {
    param($Record)
    $status = $Record.status
    $state = if ($Record.blocked) { 'Blocked' }
    elseif (-not $Record.approved) { 'WaitsForApproval' }
    elseif (-not $Record.online) { 'Offline' }
    elseif (@($status.problems).Count) { 'Attention' }
    else { 'Online' }
    [pscustomobject]@{
        PSTypeName  = 'Rdt.Site'
        Id          = $Record.id
        Name        = $Record.name
        State       = $state
        Version     = $status.version
        Address     = $status.address
        LastSeen    = Get-RdtAdminTime $Record.lastSeen
        JoinedFrom  = $Record.joinedFrom
        Joined      = Get-RdtAdminTime $Record.created
        Problem     = [string[]]@($status.problems)
        Running     = [string[]]@($status.running)
        FreeBytes   = $status.freeBytes
        CachedBytes = $status.cachedBytes
        Setting     = ConvertTo-RdtAdminObject $Record.settings
        Cache       = @(foreach ($item in $status.cache) { ConvertTo-RdtAdminObject $item })
    }
}

function Get-RdtAdminSiteRecord {
    $all = Invoke-RdtAdminCall GET '/api/sites'
    if (-not $all.enabled) { throw 'This server has no sites. Set RDT_SITES_BIND to use rdt-anywhere.' }
    return $all.sites
}

function Get-RdtSite {
    <#
    .SYNOPSIS
    Lists the sites with their state, version, problems, settings and cached content.
    .EXAMPLE
    Get-RdtSite | Where-Object State -ne Online
    #>
    [CmdletBinding()]
    param([Parameter(Position = 0)][SupportsWildcards()][string]$Name = '*')
    foreach ($record in Get-RdtAdminSiteRecord) {
        if ($record.name -like $Name) { ConvertTo-RdtAdminSite $record }
    }
}

function New-RdtSite {
    <#
    .SYNOPSIS
    Makes a one-time code for a new agent, and the command that installs it.
    .DESCRIPTION
    Run the property Install on the new device within 15 minutes, then approve the agent with Approve-RdtSite.
    .PARAMETER Dhcp
    proxy: the site has a DHCP server. on: the agent assigns the addresses of -DhcpRange.
    .EXAMPLE
    (New-RdtSite 'Branch office').Install
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)][string]$Name,
        [ValidateSet('on', 'proxy', 'off')][string]$Dhcp = 'proxy',
        [string]$DhcpRange = '',
        [string]$Interface = '',
        [switch]$KeepAdminPassword
    )
    $body = @{
        name     = $Name
        settings = @{ keepAdminPassword = [bool]$KeepAdminPassword }
        install  = @{ dhcp = $Dhcp; range = $DhcpRange; interface = $Interface }
    }
    if ($PSCmdlet.ShouldProcess($Name, 'Make a code for a new agent')) {
        $new = Invoke-RdtAdminCall POST '/api/sites' $body
        [pscustomobject]@{
            PSTypeName = 'Rdt.SiteCode'
            Name       = $Name
            Install    = $new.install
            Join       = $new.command
            Expires    = Get-RdtAdminTime $new.expires
        }
    }
}

function Set-RdtSite {
    <#
    .SYNOPSIS
    Changes the named settings of a site and keeps the others.
    .PARAMETER LimitKbps
    Kilobytes per second for downloads from the server, 0 for no limit.
    .PARAMETER Update
    Whether the agent updates itself: off, signed (releases of the project) or any (whatever the server has).
    .PARAMETER Pin
    Content that is always there, such as 'DriverPacks\Lenovo\21AB'. Replaces the list.
    .PARAMETER Preload
    Content to fetch now. Replaces the list.
    .EXAMPLE
    Get-RdtSite | Set-RdtSite -LimitKbps 2000 -LimitFrom 7 -LimitTo 18
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [ValidateRange(0, [int]::MaxValue)][int]$LimitKbps,
        [ValidateRange(0, 24)][int]$LimitFrom,
        [ValidateRange(0, 24)][int]$LimitTo,
        [bool]$KeepAdminPassword,
        [ValidateSet('off', 'signed', 'any')][string]$Update,
        [AllowEmptyCollection()][string[]]$Pin,
        [AllowEmptyCollection()][string[]]$Preload
    )
    process {
        $record = Get-RdtAdminSiteRecord | Where-Object { $_.id -eq $Id }
        if (-not $record) { throw "There is no site $Id." }
        $body = @{}
        foreach ($property in $record.settings.PSObject.Properties) { $body[$property.Name] = $property.Value }
        $body.pins = [string[]]@($record.settings.pins)
        $body.preload = [string[]]@($record.settings.preload)
        $names = @{ LimitKbps = 'limitKbps'; LimitFrom = 'limitFrom'; LimitTo = 'limitTo'; KeepAdminPassword = 'keepAdminPassword'; Update = 'update'; Pin = 'pins'; Preload = 'preload' }
        foreach ($name in $names.Keys) {
            if ($PSBoundParameters.ContainsKey($name)) { $body[$names[$name]] = $PSBoundParameters[$name] }
        }
        if ($PSCmdlet.ShouldProcess($record.name, 'Change the settings of the site')) {
            Invoke-RdtAdminCall PUT "/api/sites/$(Get-RdtAdminPathPart $Id)" $body
        }
    }
}

function Approve-RdtSite {
    <#
    .SYNOPSIS
    Lets a new agent in. It then gets the files of the share and the passwords of the rules.
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$Name,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$JoinedFrom
    )
    process {
        if ($PSCmdlet.ShouldProcess("$Name $Id $JoinedFrom".Trim(), 'Give files and passwords to this agent')) {
            Invoke-RdtAdminCall POST "/api/sites/$(Get-RdtAdminPathPart $Id)/approve"
        }
    }
}

function Set-RdtAdminSiteBlock {
    param([string]$Id, [bool]$Blocked)
    Invoke-RdtAdminCall POST "/api/sites/$(Get-RdtAdminPathPart $Id)/blocked" @{ blocked = $Blocked }
}

function Block-RdtSite {
    <#
    .SYNOPSIS
    Ends the access of an agent, for example after a theft. What it has stays on it.
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$Name
    )
    process {
        if ($PSCmdlet.ShouldProcess("$Name $Id".Trim(), 'Block the agent')) { Set-RdtAdminSiteBlock $Id $true }
    }
}

function Unblock-RdtSite {
    <#
    .SYNOPSIS
    Lets a blocked agent in again.
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$Name
    )
    process {
        if ($PSCmdlet.ShouldProcess("$Name $Id".Trim(), 'Unblock the agent')) { Set-RdtAdminSiteBlock $Id $false }
    }
}

function Remove-RdtSite {
    <#
    .SYNOPSIS
    Removes a site. Its agent must join again with a new code.
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$Name
    )
    process {
        if ($PSCmdlet.ShouldProcess("$Name $Id".Trim(), 'Remove the site')) {
            Invoke-RdtAdminCall DELETE "/api/sites/$(Get-RdtAdminPathPart $Id)"
        }
    }
}

function Set-RdtAvailability {
    <#
    .SYNOPSIS
    Sets which other sites get applications and task sequences. The main share always has them.
    .DESCRIPTION
    A new application or task sequence is on the main share only. The command warns about applications that a site does not
    get although something it gets needs them.
    .PARAMETER Site
    Names or IDs of sites, All for every site, or Master for the main share only.
    .PARAMETER Add
    Keep the sites the entries have.
    .EXAMPLE
    Get-RdtTaskSequence 'Windows 11*' | Set-RdtAvailability -Site All
    .EXAMPLE
    Get-RdtApplication 7-Zip | Set-RdtAvailability -Site 'Branch office' -Add
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(ValueFromPipelineByPropertyName)][string]$Guid,
        [Parameter(ValueFromPipelineByPropertyName)][Alias('TaskSequenceId')][string]$Id,
        [Parameter(Mandatory, Position = 0)][string[]]$Site,
        [switch]$Add
    )
    begin {
        $applications = [System.Collections.Generic.List[string]]::new()
        $sequences = [System.Collections.Generic.List[string]]::new()
    }
    process {
        if ($Guid) { $applications.Add($Guid) }
        if ($Id) { $sequences.Add($Id) }
    }
    end {
        if (-not ($applications.Count + $sequences.Count)) { return }
        $known = @((Invoke-RdtAdminCall GET '/api/site-content').sites)
        $wanted = foreach ($name in $Site) {
            if ($name -eq 'All') { 'all'; continue }
            if ($name -eq 'Master') { continue }
            $found = @($known | Where-Object { $_.id -eq $name -or $_.name -eq $name })
            if ($found.Count -ne 1) { throw "There are $($found.Count) sites '$name'. Get-RdtSite lists them." }
            $found[0].id
        }
        if (-not $PSCmdlet.ShouldProcess("$(@($applications) + @($sequences))", "Make available at $($Site -join ', ')")) { return }
        # In one call: all entries change, or none.
        $body = @{ applications = $applications.ToArray(); sequences = $sequences.ToArray(); sites = [string[]]@($wanted | Where-Object { $_ }); add = [bool]$Add }
        foreach ($gap in (Invoke-RdtAdminCall POST '/api/site-content' $body).gaps) {
            $names = foreach ($id in $gap.sites) { ($known | Where-Object id -EQ $id).name }
            Write-Warning "$($gap.name) needs applications that are not available at $($names -join ', '): $(@($gap.applications | ForEach-Object name) -join ', ')"
        }
    }
}
