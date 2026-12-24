# Task sequence XML and step conditions. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Import-RdtTaskSequence {
    param([Parameter(Mandatory)][string]$Path)

    $doc = [System.Xml.XmlDocument]::new()
    $doc.Load($Path)
    if ($null -eq $doc.DocumentElement -or $doc.DocumentElement.LocalName -ne 'sequence') {
        throw "not a task sequence (root <sequence>): $Path"
    }
    return $doc
}

function Get-RdtChildElements {
    param($Node)

    @($Node.ChildNodes | Where-Object { $_.NodeType -eq [System.Xml.XmlNodeType]::Element })
}

function Compare-RdtValues {
    param([string]$Left, [string]$Right)

    $l = 0.0
    $r = 0.0
    $style = [System.Globalization.NumberStyles]::Float
    $culture = [System.Globalization.CultureInfo]::InvariantCulture
    if ([double]::TryParse($Left, $style, $culture, [ref]$l) -and
        [double]::TryParse($Right, $style, $culture, [ref]$r)) {
        return $l.CompareTo($r)
    }
    return [string]::CompareOrdinal($Left, $Right)
}

function Get-RdtConditionFields {
    <#
        legacy TS XML v3 stores expression data as child elements:
        <variable name="Variable|Operator|Value|KeyPath|Data|Type">...</variable>
    #>
    param($Expression)

    $fields = @{}
    foreach ($child in (Get-RdtChildElements $Expression)) {
        if ($child.LocalName -ieq 'variable') {
            $name = $child.GetAttribute('name')
            if ($name) { $fields[$name.ToLowerInvariant()] = [string]$child.InnerText }
        }
    }
    return $fields
}

function Get-RdtRegistryValue {
    param([string]$KeyPath, [string]$Name)

    if (-not $IsWindows -or -not $KeyPath -or -not $Name) { return $null }
    $hives = @{
        'HKEY_LOCAL_MACHINE'  = [Microsoft.Win32.Registry]::LocalMachine
        'HKLM'                = [Microsoft.Win32.Registry]::LocalMachine
        'HKEY_CURRENT_USER'   = [Microsoft.Win32.Registry]::CurrentUser
        'HKCU'                = [Microsoft.Win32.Registry]::CurrentUser
        'HKEY_USERS'          = [Microsoft.Win32.Registry]::Users
        'HKU'                 = [Microsoft.Win32.Registry]::Users
        'HKEY_CLASSES_ROOT'   = [Microsoft.Win32.Registry]::ClassesRoot
        'HKCR'                = [Microsoft.Win32.Registry]::ClassesRoot
        'HKEY_CURRENT_CONFIG' = [Microsoft.Win32.Registry]::CurrentConfig
        'HKCC'                = [Microsoft.Win32.Registry]::CurrentConfig
    }
    $parts = $KeyPath -split '\\', 2
    $hive = $hives[$parts[0].ToUpperInvariant()]
    if (-not $hive) { return $null }
    $subKey = if ($parts.Count -gt 1) { $parts[1] } else { '' }
    try {
        $key = $hive.OpenSubKey($subKey)
        if ($null -eq $key) { return $null }
        try { return $key.GetValue($Name, $null) }
        finally { $key.Dispose() }
    } catch {
        return $null
    }
}

function Compare-RdtConditionValues {
    param([string]$Left, [string]$Right, [string]$Type)

    if ($Type -ieq 'REG_DWORD') {
        $l = 0
        $r = 0
        if ([int]::TryParse($Left, [ref]$l) -and [int]::TryParse($Right, [ref]$r)) {
            return $l.CompareTo($r)
        }
    }
    if ($Type -in @('REG_SZ', 'REG_EXPAND_SZ')) {
        return [string]::Compare($Left, $Right, [System.StringComparison]::OrdinalIgnoreCase)
    }
    return Compare-RdtValues $Left $Right
}

function Test-RdtWmiCondition {
    <# A WMI query of MDT, such as the maker of the PC: met when it finds something. A query that fails is not met, and the log says so. #>
    param([string]$Namespace, [string]$Query, $Variables)
    if (-not $IsWindows -or -not $Query) { return $false }
    try {
        return @(Get-CimInstance -Namespace $(if ($Namespace) { $Namespace } else { 'root/cimv2' }) -Query $Query -OperationTimeoutSec 60 -ErrorAction Stop).Count -gt 0
    } catch {
        $dir = Get-RdtVariable $Variables 'LOGPATH'
        Write-RdtLog -Level WARN -Path $(if ($dir) { Join-Path $dir 'RDT.log' } else { '' }) -Message "the condition '$Query' counts as not met: $($_.Exception.Message)"
        return $false
    }
}

function Test-RdtExpression {
    param($Expression, $Variables)

    $type = $Expression.GetAttribute('type')
    $fields = Get-RdtConditionFields -Expression $Expression

    if ($type -ieq 'SMS_TaskSequence_RegistryConditionExpression') {
        $keyPath = $fields['keypath']
        $valueName = $fields['value']
        $operator = [string]$fields['operator']
        if (-not $operator) { return $false }
        $expected = if ($fields.ContainsKey('data')) { $fields['data'] } else { '' }
        $expected = Expand-RdtVariables -Text $expected -Variables $Variables
        $actual = Get-RdtRegistryValue -KeyPath $keyPath -Name $valueName
        if ($null -eq $actual) {
            # A missing value is not equal to anything, including empty.
            return ($operator.ToLowerInvariant() -eq 'notequals')
        }
        $actual = [string]$actual
        $comparison = Compare-RdtConditionValues -Left $actual -Right $expected -Type $fields['type']
        switch ($operator.ToLowerInvariant()) {
            'equals' { return $comparison -eq 0 }
            'notequals' { return $comparison -ne 0 }
            'greaterthan' { return $comparison -gt 0 }
            'lessthan' { return $comparison -lt 0 }
            'greaterthanorequals' { return $comparison -ge 0 }
            'lessthanorequals' { return $comparison -le 0 }
            default { return $false }
        }
    }

    if ($type -ieq 'SMS_TaskSequence_WMIConditionExpression') { return Test-RdtWmiCondition -Namespace $fields['namespace'] -Query $fields['query'] -Variables $Variables }
    if ($type -and $type -ine 'SMS_TaskSequence_VariableConditionExpression') {
        return $false
    }

    $name = $Expression.GetAttribute('variable')
    $operator = [string]$Expression.GetAttribute('operator')
    $expected = $Expression.GetAttribute('value')
    if (-not $name) { $name = $fields['variable'] }
    if (-not $operator) { $operator = [string]$fields['operator'] }
    if (-not $operator) { return $false }
    if (-not $expected -and $fields.ContainsKey('value')) { $expected = $fields['value'] }

    $actual = ''
    if ($name -and $Variables.ContainsKey($name)) {
        $actual = [string]$Variables[$name]
    }

    switch ($operator.ToLowerInvariant()) {
        'equals' { return $actual -ieq $expected }
        'notequals' { return $actual -ine $expected }
        'greaterthan' { return (Compare-RdtValues $actual $expected) -gt 0 }
        'lessthan' { return (Compare-RdtValues $actual $expected) -lt 0 }
        'greaterthanorequals' { return (Compare-RdtValues $actual $expected) -ge 0 }
        'lessthanorequals' { return (Compare-RdtValues $actual $expected) -le 0 }
        default { return $false }
    }
}

function Get-RdtUnknownConditions {
    <# Enabled steps and groups whose condition uses something Test-RdtExpression and Test-RdtConditionItem do not know (a file, "none of"). It counts as not met there. #>
    param([Parameter(Mandatory)][xml]$Sequence)
    $operators = 'equals', 'notequals', 'greaterthan', 'lessthan', 'greaterthanorequals', 'lessthanorequals'
    foreach ($node in $Sequence.SelectNodes("//*[(self::group or self::step) and condition]$script:RdtEnabledStep")) {
        $types = @(foreach ($item in $node.SelectNodes('condition//*[not(self::variable)]')) {
                $type = $item.GetAttribute('type')
                switch ($item.LocalName) {
                    'expression' {
                        if ($type -ieq 'SMS_TaskSequence_WMIConditionExpression') { break }
                        if ($type -and $type -notin 'SMS_TaskSequence_VariableConditionExpression', 'SMS_TaskSequence_RegistryConditionExpression') { $type; break }
                        $operator = $item.GetAttribute('operator')
                        if (-not $operator) { $operator = [string](Get-RdtConditionFields $item)['operator'] }
                        if ($operator -notin $operators) { "the operator '$operator'" }
                    }
                    'operator' { if ($type -notin 'and', 'or') { "the group '$type'" } }
                    { $_ -in 'and', 'or' } { }
                    default { "<$_>" }
                }
            })
        if ($types) { [pscustomobject]@{ Name = $node.GetAttribute('name'); Types = @($types | Select-Object -Unique) } }
    }
}

function Test-RdtConditionItem {
    param($Item, $Variables)

    $name = $Item.LocalName.ToLowerInvariant()
    if ($name -eq 'expression') {
        return [bool](Test-RdtExpression -Expression $Item -Variables $Variables)
    }
    if ($name -eq 'operator' -or $name -eq 'or' -or $name -eq 'and') {
        $type = if ($name -eq 'operator') { $Item.GetAttribute('type') } else { $name }
        $children = @(Get-RdtChildElements $Item)
        if ($type -ieq 'or') {
            foreach ($child in $children) {
                if (Test-RdtConditionItem -Item $child -Variables $Variables) { return $true }
            }
            return $false
        }
        if ($type -ieq 'and') {
            foreach ($child in $children) {
                if (-not (Test-RdtConditionItem -Item $child -Variables $Variables)) { return $false }
            }
            return $true
        }
    }
    # Unknown condition items are false, never silently true.
    return $false
}

function Test-RdtCondition {
    <#
        Evaluate a TS <condition> in legacy XML v3 format. Direct children are
        ANDed; <operator type="or|and"> groups nest; expressions carry their
        fields as attributes (simplified form) or <variable> children (legacy).
    #>
    param($Condition, $Variables)

    if ($null -eq $Condition) {
        return $true
    }

    foreach ($child in (Get-RdtChildElements $Condition)) {
        if (-not (Test-RdtConditionItem -Item $child -Variables $Variables)) {
            return $false
        }
    }
    return $true
}
