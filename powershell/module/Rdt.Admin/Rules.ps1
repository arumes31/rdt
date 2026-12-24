# CustomSettings.ini and Bootstrap.ini, one rule at a time.

function Get-RdtAdminRuleLine {
    # What a line of a rule file is: a section, a rule or neither.
    param([string]$Line)
    $text = $Line.Trim()
    # As on a PC: with text behind the bracket it is no section.
    if ($text -match '^\[(.+)\]$') { return @{ Section = $Matches[1].Trim() } }
    if ($text -match '^[;#\[]' -or -not $text.Contains('=')) { return @{} }
    $name, $value = $text -split '=', 2
    return @{ Name = $name.Trim(); Value = $value.Trim() }
}

function Edit-RdtAdminRuleText {
    # The text with one rule set, or without it for $null. Every other line stays.
    param([string]$Text, [string]$Section, [string]$Name, $Value)
    if ($Section -notmatch '^[^\[\]\r\n]+$') { throw 'The section is a name without brackets, such as Default.' }
    if ($Name -notmatch '^[^=\[\];#\r\n]+$') { throw 'The name of a rule has no brackets, no comment signs and no equals sign.' }
    if ("$Value" -match '[\r\n]') { throw 'A value has one line.' }
    $out = [System.Collections.Generic.List[string]]::new()
    $inside = $false
    $at = -1
    $end = -1
    $found = $false
    $text = $Text.TrimStart([char]0xFEFF) -replace "`r?`n\z"
    foreach ($line in $(if ($text) { $text -split "`r?`n" })) {
        $rule = Get-RdtAdminRuleLine $line
        if ($rule.ContainsKey('Section')) {
            $inside = $rule.Section -eq $Section
        } elseif ($inside -and $rule.ContainsKey('Name') -and $rule.Name -eq $Name) {
            $found = $true
            if ($null -eq $Value) { continue }
            # Of two equal names, the last one counts.
            $at = $out.Count
        }
        $out.Add($line)
        if ($inside -and $line.Trim()) { $end = $out.Count }
    }
    if ($null -eq $Value) {
        if (-not $found) { throw "[$Section] has no rule $Name." }
    } elseif ($at -ge 0) {
        $out[$at] = "$Name=$Value"
    } elseif ($end -ge 0) {
        $out.Insert($end, "$Name=$Value")
    } else {
        if ($out.Count -and $out[$out.Count - 1].Trim()) { $out.Add('') }
        $out.Add("[$Section]")
        $out.Add("$Name=$Value")
    }
    return ($out -join "`r`n") + "`r`n"
}

function Save-RdtAdminRule {
    param([string]$File, [string]$Section, [string]$Name, $Value)
    $path = "/api/settings/$($File.ToLowerInvariant())"
    $text = (Invoke-RdtAdminCall GET $path).content
    $content = Edit-RdtAdminRuleText $text $Section $Name $Value
    # With the text it started from: the server refuses when somebody else saved meanwhile.
    Invoke-RdtAdminCall PUT $path @{ content = $content; base = $text }
}

function Get-RdtRule {
    <#
    .SYNOPSIS
    Lists the rules of CustomSettings.ini or Bootstrap.ini.
    .PARAMETER ShowSecret
    Show passwords, keys and tokens instead of (hidden).
    .EXAMPLE
    Get-RdtRule -Section Default
    #>
    [CmdletBinding()]
    param(
        [Parameter(Position = 0)][SupportsWildcards()][string]$Name = '*',
        [SupportsWildcards()][string]$Section = '*',
        [ValidateSet('CustomSettings', 'Bootstrap')][string]$File = 'CustomSettings',
        [switch]$ShowSecret
    )
    $text = (Invoke-RdtAdminCall GET "/api/settings/$($File.ToLowerInvariant())").content
    $current = ''
    foreach ($line in $text -split "`r?`n") {
        $rule = Get-RdtAdminRuleLine $line
        if ($rule.ContainsKey('Section')) { $current = $rule.Section }
        if (-not $rule.ContainsKey('Name') -or $rule.Name -notlike $Name -or $current -notlike $Section) { continue }
        $hide = -not $ShowSecret -and $rule.Value -and (Test-RdtAdminSecretName $rule.Name)
        [pscustomobject]@{
            PSTypeName = 'Rdt.Rule'
            File       = $File
            Section    = $current
            Name       = $rule.Name
            Value      = if ($hide) { '(hidden)' } else { $rule.Value }
        }
    }
}

function Set-RdtRule {
    <#
    .SYNOPSIS
    Sets one rule. Every other line of the file stays as it is.
    .PARAMETER SecureValue
    The value of a password, key or token.
    .EXAMPLE
    Set-RdtRule TimeZoneName 'W. Europe Standard Time'
    .EXAMPLE
    Set-RdtRule AdminPassword -SecureValue (Read-Host 'Password' -AsSecureString)
    #>
    [CmdletBinding(SupportsShouldProcess, DefaultParameterSetName = 'Text')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Name,
        [Parameter(Mandatory, Position = 1, ParameterSetName = 'Text', ValueFromPipelineByPropertyName)][AllowEmptyString()][string]$Value,
        [Parameter(Mandatory, ParameterSetName = 'Secure')][securestring]$SecureValue,
        [Parameter(ValueFromPipelineByPropertyName)][string]$Section = 'Default',
        [Parameter(ValueFromPipelineByPropertyName)][ValidateSet('CustomSettings', 'Bootstrap')][string]$File = 'CustomSettings'
    )
    process {
        $new = if ($SecureValue) { [System.Net.NetworkCredential]::new('', $SecureValue).Password } else { $Value }
        if (-not $SecureValue -and $new -and (Test-RdtAdminSecretName $Name)) {
            throw "$Name is a secret. Use -SecureValue, so that it does not stay in the history of the console."
        }
        if ($PSCmdlet.ShouldProcess("$File [$Section] $Name", 'Set the rule')) { Save-RdtAdminRule $File $Section $Name $new }
    }
}

function Remove-RdtRule {
    <#
    .SYNOPSIS
    Removes one rule from its section.
    .EXAMPLE
    Get-RdtRule JoinDomain -Section 'PC-1' | Remove-RdtRule
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)][string]$Name,
        [Parameter(Mandatory, ValueFromPipelineByPropertyName)][string]$Section,
        [Parameter(ValueFromPipelineByPropertyName)][ValidateSet('CustomSettings', 'Bootstrap')][string]$File = 'CustomSettings'
    )
    process {
        if ($PSCmdlet.ShouldProcess("$File [$Section] $Name", 'Remove the rule')) { Save-RdtAdminRule $File $Section $Name $null }
    }
}

function Test-RdtRule {
    <#
    .SYNOPSIS
    Resolves CustomSettings.ini for one PC and lists the resulting variables. The server hides passwords.
    .PARAMETER Fact
    What the PC reports.
    .PARAMETER Path
    A file with rules to try. Without it, the saved rules.
    .PARAMETER Trace
    Return the steps of the resolution instead.
    .EXAMPLE
    Test-RdtRule @{ Make = 'LENOVO'; Model = '21AB'; SerialNumber = 'PF123456' }
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory, Position = 0)][System.Collections.IDictionary]$Fact,
        [string]$Path,
        [switch]$Trace
    )
    $content = if ($Path) {
        [System.IO.File]::ReadAllText($PSCmdlet.GetUnresolvedProviderPathFromPSPath($Path))
    } else {
        (Invoke-RdtAdminCall GET '/api/settings/customsettings').content
    }
    $facts = @{}
    foreach ($name in $Fact.Keys) { $facts["$name"] = "$($Fact[$name])" }
    $result = Invoke-RdtAdminCall POST '/api/settings/simulate' @{ content = $content; facts = $facts }
    if ($Trace) { return $result.trace }
    foreach ($variable in $result.variables) {
        [pscustomobject]@{ PSTypeName = 'Rdt.Variable'; Name = $variable.key; Value = $variable.value }
    }
}
