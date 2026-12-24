#Requires -Version 5.1
<#
    Commands for administrators of an RDT server. They use the web API of a running server.
    The deployment engine is another module (powershell/engine/Rdt.psm1) and shares no command names with this one.
#>
Set-StrictMode -Version Latest

$script:Connection = $null
$script:LastUndo = $null

# One file per job. They share this module's scope.
foreach ($part in 'Connection', 'Server', 'Machines', 'Sequences', 'Applications', 'Deployments', 'Sites', 'Rules') {
    . (Join-Path $PSScriptRoot "$part.ps1")
}

# What a list shows. All other properties are there as well: ... | Format-List *
$views = @{
    'Rdt.Machine'           = 'ComputerName', 'SerialNumber', 'TaskSequenceId', 'Description'
    'Rdt.TaskSequence'      = 'Id', 'Name', 'OsName', 'ApplicationCount'
    'Rdt.OperatingSystem'   = 'Name', 'Platform', 'ImageIndex', 'Guid'
    'Rdt.Application'       = 'Name', 'Version', 'Publisher', 'Guid'
    'Rdt.Deployment'        = 'ComputerName', 'Status', 'Percent', 'StepName'
    'Rdt.DeploymentHistory' = 'ComputerName', 'Result', 'Received', 'TaskSequence'
    'Rdt.Site'              = 'Name', 'State', 'Version', 'LastSeen'
    'Rdt.Rule'              = 'Section', 'Name', 'Value'
    'Rdt.AuditEntry'        = 'Time', 'Role', 'Method', 'Path'
}
foreach ($type in $views.Keys) {
    Update-TypeData -TypeName $type -DefaultDisplayPropertySet $views[$type] -Force
}
