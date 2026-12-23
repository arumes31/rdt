# Running deployments, and the summaries of finished ones.

function ConvertTo-RdtAdminDeployment {
    param($Record)
    $result = ConvertTo-RdtAdminObject $Record 'Rdt.Deployment'
    foreach ($name in 'Started', 'StepStarted', 'LastSeen') { $result.$name = Get-RdtAdminTime $result.$name }
    foreach ($entry in $result.Events) { $entry.Time = Get-RdtAdminTime $entry.Time }
    return $result
}

function Get-RdtDeployment {
    <#
    .SYNOPSIS
    Lists the deployments the server heard from, the newest first.
    .EXAMPLE
    Get-RdtDeployment -Status Failed | Select-Object ComputerName, StepName, LastSeen
    .EXAMPLE
    while (Get-RdtDeployment PC-1 -Status Running) { Start-Sleep 30 }
    #>
    [CmdletBinding()]
    param(
        [Parameter(Position = 0)][SupportsWildcards()][string]$ComputerName = '*',
        [ValidateSet('Running', 'Success', 'Failed')][string[]]$Status,
        [SupportsWildcards()][string]$Site = '*'
    )
    foreach ($record in Invoke-RdtAdminCall GET '/api/monitoring') {
        if ($record.computerName -notlike $ComputerName -or $record.site -notlike $Site) { continue }
        if ($Status -and $record.status -notin $Status) { continue }
        ConvertTo-RdtAdminDeployment $record
    }
}

function Remove-RdtDeployment {
    <#
    .SYNOPSIS
    Takes a deployment off the monitoring list. The PC is not affected.
    .EXAMPLE
    Get-RdtDeployment -Status Success | Remove-RdtDeployment
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'Medium')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$ComputerName
    )
    process {
        if ($PSCmdlet.ShouldProcess("$ComputerName $Id".Trim(), 'Take off the monitoring list')) {
            Invoke-RdtAdminCall DELETE "/api/monitoring/$(Get-RdtAdminPathPart $Id)"
        }
    }
}

function Get-RdtDeploymentHistory {
    <#
    .SYNOPSIS
    Lists the finished deployments the server keeps, the newest first.
    .PARAMETER Since
    Only those that ended after this time.
    .EXAMPLE
    Get-RdtDeploymentHistory -Since (Get-Date).AddDays(-7) | Group-Object Result
    #>
    [CmdletBinding()]
    param(
        [Parameter(Position = 0)][SupportsWildcards()][string]$ComputerName = '*',
        [SupportsWildcards()][string]$Result = '*',
        [SupportsWildcards()][string]$Site = '*',
        [datetime]$Since = [datetime]::MinValue
    )
    foreach ($record in Invoke-RdtAdminCall GET '/api/finish') {
        if ($record.computerName -notlike $ComputerName -or $record.result -notlike $Result -or $record.site -notlike $Site) { continue }
        $run = ConvertTo-RdtAdminObject $record 'Rdt.DeploymentHistory'
        $run.Received = Get-RdtAdminTime $record.received
        if ($run.Received -lt $Since) { continue }
        $run | Add-Member -NotePropertyName Duration -NotePropertyValue ([TimeSpan]::FromSeconds($record.activeSeconds))
        $run
    }
}

function Get-RdtDeploymentLog {
    <#
    .SYNOPSIS
    Reads the log of a finished deployment, line by line.
    .PARAMETER Summary
    Return the summary with steps and times instead of the log.
    .EXAMPLE
    Get-RdtDeploymentHistory PC-1 | Select-Object -First 1 | Get-RdtDeploymentLog | Select-String error
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Id,
        [switch]$Summary
    )
    process {
        $run = Invoke-RdtAdminCall GET "/api/finish/$(Get-RdtAdminPathPart $Id)/data"
        if ($Summary) { return ConvertTo-RdtAdminObject $run.summary 'Rdt.DeploymentSummary' }
        $run.log -split "`r?`n"
    }
}
