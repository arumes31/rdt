# Task sequences, and the operating systems they install.

function Get-RdtTaskSequence {
    <#
    .SYNOPSIS
    Lists the task sequences, or reads one with its steps and its XML.
    .PARAMETER Id
    ID of one sequence. The result then has the properties Xml and Request (the settings of the guided editor).
    .PARAMETER Name
    Name of the sequence. Wildcards work.
    .EXAMPLE
    (Get-RdtTaskSequence -Id W11).Xml | Set-Content W11.xml
    #>
    [CmdletBinding(DefaultParameterSetName = 'Search')]
    param(
        [Parameter(Position = 0, ParameterSetName = 'Search')][SupportsWildcards()][string]$Name = '*',
        [Parameter(Mandatory, ParameterSetName = 'Id', ValueFromPipelineByPropertyName)][string]$Id
    )
    process {
        if ($Id) {
            $sequence = Invoke-RdtAdminCall GET "/api/task-sequences/$(Get-RdtAdminPathPart $Id)"
            return ConvertTo-RdtAdminObject $sequence 'Rdt.TaskSequence'
        }
        foreach ($sequence in Invoke-RdtAdminCall GET '/api/task-sequences') {
            if ($sequence.name -like $Name) { ConvertTo-RdtAdminObject $sequence 'Rdt.TaskSequence' }
        }
    }
}

function New-RdtTaskSequence {
    <#
    .SYNOPSIS
    Creates a task sequence from the standard client template.
    .PARAMETER OperatingSystem
    GUID from Get-RdtOperatingSystem.
    .PARAMETER Application
    GUIDs from Get-RdtApplication, in the order of installation.
    .PARAMETER DriverProfile
    'All Drivers' or a selection profile. Without it, the sequence injects no drivers.
    .EXAMPLE
    $os = Get-RdtOperatingSystem '*24H2*' | Select-Object -First 1
    New-RdtTaskSequence -Name 'Windows 11' -Id W11 -OperatingSystem $os.Guid -DriverProfile 'All Drivers' -OnlineUpdates
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)][string]$Name,
        [Parameter(Mandatory)][string]$OperatingSystem,
        [string]$Id,
        [string]$Description,
        [string[]]$Application,
        [string]$DriverProfile,
        [switch]$OfflineUpdates,
        [switch]$OnlineUpdates,
        [switch]$Capture
    )
    $body = @{
        name           = $Name
        id             = $Id
        description    = $Description
        osGuid         = $OperatingSystem
        applications   = [string[]]@($Application | Where-Object { $_ })
        driverProfile  = if ($DriverProfile) { $DriverProfile } else { $null }
        offlineUpdates = [bool]$OfflineUpdates
        onlineUpdates  = [bool]$OnlineUpdates
        capture        = [bool]$Capture
    }
    if ($PSCmdlet.ShouldProcess($Name, 'Create the task sequence')) {
        ConvertTo-RdtAdminObject (Invoke-RdtAdminCall POST '/api/task-sequences' $body) 'Rdt.TaskSequence'
    }
}

function Set-RdtTaskSequence {
    <#
    .SYNOPSIS
    Replaces the XML of a task sequence. The server checks it before it saves.
    .EXAMPLE
    Get-Content W11.xml -Raw | Set-RdtTaskSequence -Id W11
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'Medium')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [Parameter(Mandatory, Position = 1, ValueFromPipeline, ValueFromPipelineByPropertyName)][string]$Xml
    )
    process {
        if ($PSCmdlet.ShouldProcess($Id, 'Replace the XML of the task sequence')) {
            $path = "/api/task-sequences/$(Get-RdtAdminPathPart $Id)/xml"
            ConvertTo-RdtAdminObject (Invoke-RdtAdminCall PUT $path @{ xml = $Xml }) 'Rdt.TaskSequence'
        }
    }
}

function Remove-RdtTaskSequence {
    <#
    .SYNOPSIS
    Deletes a task sequence and its folder.
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param([Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id)
    process {
        if ($PSCmdlet.ShouldProcess($Id, 'Delete the task sequence and its folder')) {
            Invoke-RdtAdminCall DELETE "/api/task-sequences/$(Get-RdtAdminPathPart $Id)"
        }
    }
}

function Get-RdtOperatingSystem {
    <#
    .SYNOPSIS
    Lists the Windows images of the share.
    #>
    [CmdletBinding()]
    param([Parameter(Position = 0)][SupportsWildcards()][string]$Name = '*')
    foreach ($system in Invoke-RdtAdminCall GET '/api/operating-systems') {
        if ($system.name -like $Name) { ConvertTo-RdtAdminObject $system 'Rdt.OperatingSystem' }
    }
}
