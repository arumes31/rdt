# The application catalog.

function Get-RdtApplication {
    <#
    .SYNOPSIS
    Lists the applications of the catalog.
    .EXAMPLE
    Get-RdtApplication *editor* | Format-List *
    #>
    [CmdletBinding(DefaultParameterSetName = 'Search')]
    param(
        [Parameter(Position = 0, ParameterSetName = 'Search')][SupportsWildcards()][string]$Name = '*',
        [Parameter(Mandatory, ParameterSetName = 'Guid', ValueFromPipelineByPropertyName)][string]$Guid
    )
    process {
        $key = "$Guid".Trim('{', '}', ' ')
        $found = foreach ($application in Invoke-RdtAdminCall GET '/api/applications') {
            $fits = if ($key) { $application.guid.Trim('{', '}', ' ') -eq $key } else { $application.name -like $Name }
            if ($fits) { ConvertTo-RdtAdminObject $application 'Rdt.Application' }
        }
        if ($key -and -not $found) { throw "There is no application $Guid." }
        $found
    }
}

function Update-RdtAdminApplicationBody {
    # The fields a caller named, by their names in the API.
    param([System.Collections.IDictionary]$Body, [hashtable]$Given)
    foreach ($field in 'Name', 'ShortName', 'Version', 'Publisher', 'Language', 'CommandLine', 'WorkingDirectory', 'UninstallKey', 'Comments') {
        if ($Given.Contains($field)) { $Body[$field.Substring(0, 1).ToLowerInvariant() + $field.Substring(1)] = [string]$Given[$field] }
    }
    if ($Given.Contains('Reboot')) { $Body.reboot = [bool]$Given.Reboot }
    $lists = @{ Platform = 'platforms'; Dependency = 'dependencies'; ContentPath = 'contentPaths' }
    foreach ($field in $lists.Keys) {
        if ($Given.Contains($field)) { $Body[$lists[$field]] = [string[]]@($Given[$field] | Where-Object { $_ }) }
    }
}

function New-RdtApplication {
    <#
    .SYNOPSIS
    Adds an application to the catalog. Copy its files to the share first: this does not upload them.
    .PARAMETER Dependency
    GUIDs of applications to install before this one.
    .PARAMETER ContentPath
    Further folders of the share it reads. Agents of other sites fetch them with the application.
    .EXAMPLE
    New-RdtApplication 7-Zip -CommandLine '7z.exe /S' -WorkingDirectory '.\Applications\7-Zip' -Version 24.08 -Publisher 'Igor Pavlov'
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Name,
        [Parameter(ValueFromPipelineByPropertyName)][string]$CommandLine,
        [Parameter(ValueFromPipelineByPropertyName)][string]$WorkingDirectory,
        [Parameter(ValueFromPipelineByPropertyName)][string]$Version,
        [Parameter(ValueFromPipelineByPropertyName)][string]$Publisher,
        [Parameter(ValueFromPipelineByPropertyName)][string]$ShortName,
        [Parameter(ValueFromPipelineByPropertyName)][string]$Language,
        [Parameter(ValueFromPipelineByPropertyName)][string]$UninstallKey,
        [Parameter(ValueFromPipelineByPropertyName)][string]$Comments,
        [switch]$Reboot,
        [ValidateSet('x86', 'x64')][string[]]$Platform,
        [string[]]$Dependency,
        [string[]]$ContentPath
    )
    process {
        $body = @{}
        Update-RdtAdminApplicationBody $body $PSBoundParameters
        if ($PSCmdlet.ShouldProcess($Name, 'Add the application')) {
            ConvertTo-RdtAdminObject (Invoke-RdtAdminCall POST '/api/applications' $body) 'Rdt.Application'
        }
    }
}

function Set-RdtApplication {
    <#
    .SYNOPSIS
    Changes the named fields of an application and keeps the others.
    .EXAMPLE
    Get-RdtApplication 7-Zip | Set-RdtApplication -Version 24.09
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Guid,
        [string]$Name,
        [string]$CommandLine,
        [string]$WorkingDirectory,
        [string]$Version,
        [string]$Publisher,
        [string]$ShortName,
        [string]$Language,
        [string]$UninstallKey,
        [string]$Comments,
        [bool]$Reboot,
        [ValidateSet('x86', 'x64')][string[]]$Platform,
        [string[]]$Dependency,
        [string[]]$ContentPath
    )
    process {
        $now = Get-RdtApplication -Guid $Guid
        $body = @{}
        foreach ($property in $now.PSObject.Properties) {
            $value = $property.Value
            if ($value -is [array]) { $value = [string[]]$value }
            $body[$property.Name.Substring(0, 1).ToLowerInvariant() + $property.Name.Substring(1)] = $value
        }
        Update-RdtAdminApplicationBody $body $PSBoundParameters
        if ($PSCmdlet.ShouldProcess($now.Name, 'Change the application')) {
            $path = "/api/applications/$(Get-RdtAdminPathPart $now.Guid)"
            ConvertTo-RdtAdminObject (Invoke-RdtAdminCall PUT $path $body) 'Rdt.Application'
        }
    }
}

function Remove-RdtApplication {
    <#
    .SYNOPSIS
    Removes applications from the catalog. Their files stay on the share.
    .PARAMETER Detach
    Also take them out of the task sequences and machine records that use them. Without it, the server refuses an application in use.
    .EXAMPLE
    Get-RdtApplication 'Old*' | Remove-RdtApplication -Detach
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Guid,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$Name,
        [switch]$Detach
    )
    process {
        $what = if ($Detach) { 'Remove the application, also from sequences and machine records' } else { 'Remove the application' }
        if ($PSCmdlet.ShouldProcess("$Name $Guid".Trim(), $what)) {
            $null = Invoke-RdtAdminCall POST '/api/applications/remove' @{ guids = [string[]]@($Guid); detach = [bool]$Detach }
        }
    }
}

function Add-RdtApplication {
    <#
    .SYNOPSIS
    Appends applications to task sequences that the guided editor made.
    .EXAMPLE
    Get-RdtApplication 7-Zip | Add-RdtApplication -TaskSequenceId W11, W11-LAB
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string[]]$Guid,
        [Parameter(Mandatory, Position = 1)][string[]]$TaskSequenceId
    )
    begin { $all = [System.Collections.Generic.List[string]]::new() }
    process { $all.AddRange($Guid) }
    end {
        # In one call: all sequences change, or none.
        if ($PSCmdlet.ShouldProcess($TaskSequenceId -join ', ', "Append $($all.Count) application(s)")) {
            Invoke-RdtAdminCall POST '/api/applications/sequences' @{ guids = $all.ToArray(); sequences = $TaskSequenceId }
        }
    }
}
