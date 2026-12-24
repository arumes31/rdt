# Machine records: rules and applications for single PCs.

function ConvertTo-RdtAdminMachine {
    param($Record, [switch]$ShowSecret)
    $variables = [ordered]@{}
    foreach ($variable in $Record.variables) {
        $hide = -not $ShowSecret -and $variable.value -and (Test-RdtAdminSecretName $variable.name)
        $variables[$variable.name] = if ($hide) { '(hidden)' } else { $variable.value }
    }
    $named = { param($name) if ($variables.Contains($name)) { $variables[$name] } else { '' } }
    [pscustomobject]@{
        PSTypeName     = 'Rdt.Machine'
        Guid           = $Record.guid
        ComputerName   = & $named 'OSDComputerName'
        TaskSequenceId = & $named 'TaskSequenceID'
        Description    = $Record.description
        SerialNumber   = $Record.serialNumber
        Uuid           = $Record.uuid
        AssetTag       = $Record.assetTag
        MacAddress     = [string[]]@($Record.macAddresses)
        Application    = [string[]]@($Record.applications)
        Variable       = $variables
    }
}

function Get-RdtMachine {
    <#
    .SYNOPSIS
    Lists the machine records, or finds some of them.
    .PARAMETER ComputerName
    Computer name in the record. Wildcards work.
    .PARAMETER ShowSecret
    Show the passwords in a record instead of (hidden).
    .EXAMPLE
    Get-RdtMachine PC-* | Format-Table ComputerName, SerialNumber, MacAddress
    .EXAMPLE
    Get-RdtMachine -SerialNumber PF123456
    #>
    [CmdletBinding(DefaultParameterSetName = 'Search')]
    param(
        [Parameter(Position = 0, ParameterSetName = 'Search')][SupportsWildcards()][string]$ComputerName = '*',
        [Parameter(ParameterSetName = 'Search')][SupportsWildcards()][string]$SerialNumber = '*',
        [Parameter(Mandatory, ParameterSetName = 'Guid', ValueFromPipelineByPropertyName)][string]$Guid,
        [switch]$ShowSecret
    )
    process {
        if ($Guid) {
            $record = Invoke-RdtAdminCall GET "/api/machines/$(Get-RdtAdminPathPart $Guid)"
            return ConvertTo-RdtAdminMachine $record -ShowSecret:$ShowSecret
        }
        foreach ($record in Invoke-RdtAdminCall GET '/api/machines') {
            $machine = ConvertTo-RdtAdminMachine $record -ShowSecret:$ShowSecret
            if ($machine.ComputerName -like $ComputerName -and $machine.SerialNumber -like $SerialNumber) { $machine }
        }
    }
}

function Set-RdtAdminVariable {
    # Put a variable into a list of the API. $null removes it.
    param([System.Collections.Generic.List[object]]$List, [string]$Name, $Value)
    for ($i = $List.Count - 1; $i -ge 0; $i--) {
        if ($List[$i].name -eq $Name) { $List.RemoveAt($i) }
    }
    if ($null -ne $Value) { $List.Add(@{ name = $Name; value = [string]$Value }) }
}

function Update-RdtAdminMachineBody {
    # The fields a caller named, over those the record has.
    param([System.Collections.IDictionary]$Body, [hashtable]$Given)
    foreach ($field in 'Description', 'SerialNumber', 'Uuid', 'AssetTag') {
        if ($Given.Contains($field)) { $Body[$field.Substring(0, 1).ToLowerInvariant() + $field.Substring(1)] = [string]$Given[$field] }
    }
    if ($Given.Contains('MacAddress')) { $Body.macAddresses = [string[]]@($Given.MacAddress | Where-Object { $_ }) }
    if ($Given.Contains('Application')) { $Body.applications = [string[]]@($Given.Application | Where-Object { $_ }) }
    $list = [System.Collections.Generic.List[object]]::new()
    foreach ($variable in $Body.variables) { $list.Add(@{ name = $variable.name; value = $variable.value }) }
    if ($Given.Contains('Variable')) {
        foreach ($name in $Given.Variable.Keys) { Set-RdtAdminVariable $list $name $Given.Variable[$name] }
    }
    if ($Given.Contains('ComputerName')) { Set-RdtAdminVariable $list 'OSDComputerName' $Given.ComputerName }
    if ($Given.Contains('TaskSequenceId')) { Set-RdtAdminVariable $list 'TaskSequenceID' $Given.TaskSequenceId }
    $Body.variables = $list.ToArray()
}

function New-RdtMachine {
    <#
    .SYNOPSIS
    Adds a machine record.
    .DESCRIPTION
    A record needs at least one of serial number, UUID, asset tag and MAC address: the engine finds the PC by it.
    .PARAMETER Variable
    Further rules for this PC, such as @{ JoinDomain = 'example.com' }
    .PARAMETER Application
    GUIDs of applications to install in addition.
    .EXAMPLE
    New-RdtMachine -ComputerName PC-1 -SerialNumber PF123456 -TaskSequenceId W11
    .EXAMPLE
    Import-Csv pcs.csv | New-RdtMachine -TaskSequenceId W11
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Position = 0, ValueFromPipelineByPropertyName)][string]$ComputerName,
        [Parameter(ValueFromPipelineByPropertyName)][string]$SerialNumber,
        [Parameter(ValueFromPipelineByPropertyName)][string]$Uuid,
        [Parameter(ValueFromPipelineByPropertyName)][string]$AssetTag,
        [Parameter(ValueFromPipelineByPropertyName)][string[]]$MacAddress,
        [Parameter(ValueFromPipelineByPropertyName)][string]$Description,
        [Parameter(ValueFromPipelineByPropertyName)][string]$TaskSequenceId,
        [Parameter(ValueFromPipelineByPropertyName)][string[]]$Application,
        [System.Collections.IDictionary]$Variable
    )
    process {
        $body = @{ variables = @() }
        Update-RdtAdminMachineBody $body $PSBoundParameters
        $target = @($ComputerName, $SerialNumber, $Uuid, $AssetTag, 'a PC') | Where-Object { $_ } | Select-Object -First 1
        if ($PSCmdlet.ShouldProcess($target, 'Add a machine record')) {
            ConvertTo-RdtAdminMachine (Invoke-RdtAdminCall POST '/api/machines' $body)
        }
    }
}

function Set-RdtMachine {
    <#
    .SYNOPSIS
    Changes the named fields of a machine record and keeps the others.
    .PARAMETER Variable
    Rules to set. The value $null removes one: @{ JoinDomain = $null }
    .EXAMPLE
    Get-RdtMachine PC-1 | Set-RdtMachine -TaskSequenceId W11-24H2
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Guid,
        [string]$ComputerName,
        [string]$SerialNumber,
        [string]$Uuid,
        [string]$AssetTag,
        [string[]]$MacAddress,
        [string]$Description,
        [string]$TaskSequenceId,
        [string[]]$Application,
        [System.Collections.IDictionary]$Variable
    )
    process {
        $path = "/api/machines/$(Get-RdtAdminPathPart $Guid)"
        $record = Invoke-RdtAdminCall GET $path
        $body = @{}
        foreach ($property in $record.PSObject.Properties) { $body[$property.Name] = $property.Value }
        # Windows PowerShell writes a list from JSON as an object unless it is made new.
        $body.macAddresses = [string[]]@($record.macAddresses)
        $body.applications = [string[]]@($record.applications)
        Update-RdtAdminMachineBody $body $PSBoundParameters
        $name = (ConvertTo-RdtAdminMachine $record).ComputerName
        if ($PSCmdlet.ShouldProcess("$name $Guid".Trim(), 'Change the machine record')) {
            ConvertTo-RdtAdminMachine (Invoke-RdtAdminCall PUT $path $body)
        }
    }
}

function Remove-RdtMachine {
    <#
    .SYNOPSIS
    Removes a machine record.
    .EXAMPLE
    Get-RdtMachine OLD-* | Remove-RdtMachine -WhatIf
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Guid,
        [Parameter(ValueFromPipelineByPropertyName, DontShow)][string]$ComputerName
    )
    process {
        if ($PSCmdlet.ShouldProcess("$ComputerName $Guid".Trim(), 'Remove the machine record')) {
            Invoke-RdtAdminCall DELETE "/api/machines/$(Get-RdtAdminPathPart $Guid)"
        }
    }
}

function Import-RdtMachine {
    <#
    .SYNOPSIS
    Adds the machine records of a CSV file in one go.
    .DESCRIPTION
    Columns are ComputerName, SerialNumber, UUID, AssetTag, MacAddresses, Description, TaskSequenceID and any other rule by its name.
    .PARAMETER UpdateExisting
    Change the record of a PC that is there already. Without it, such a line is skipped.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)][string]$Path,
        [switch]$UpdateExisting
    )
    $file = $PSCmdlet.GetUnresolvedProviderPathFromPSPath($Path)
    $csv = [System.IO.File]::ReadAllText($file)
    if ($PSCmdlet.ShouldProcess($file, 'Import machine records')) {
        $result = Invoke-RdtAdminCall POST '/api/machines/import' @{ csv = $csv; updateExisting = [bool]$UpdateExisting }
        ConvertTo-RdtAdminObject $result 'Rdt.MachineImport'
    }
}

function Export-RdtMachine {
    <#
    .SYNOPSIS
    Writes all machine records to a CSV file that Import-RdtMachine reads. Passwords are not in it.
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param([Parameter(Mandatory, Position = 0)][string]$Path)
    $file = $PSCmdlet.GetUnresolvedProviderPathFromPSPath($Path)
    if ($PSCmdlet.ShouldProcess($file, 'Write machine records')) {
        $csv = Invoke-RdtAdminCall GET '/api/machines/export.csv'
        [System.IO.File]::WriteAllText($file, $csv, [System.Text.UTF8Encoding]::new($true))
        Get-Item -LiteralPath $file
    }
}
