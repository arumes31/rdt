# INI parsing, rules resolution and variable access. Part of the Rdt module: dot-sourced by Rdt.psm1.

function New-RdtOrderedMap {
    [System.Collections.Specialized.OrderedDictionary]::new(
        [System.StringComparer]::OrdinalIgnoreCase
    )
}

function New-RdtVariableTable {
    param($Initial)

    $table = [System.Collections.Generic.Dictionary[string, string]]::new(
        [System.StringComparer]::OrdinalIgnoreCase
    )
    if ($null -ne $Initial) {
        foreach ($key in $Initial.Keys) {
            $table[[string]$key] = [string]$Initial[$key]
        }
    }
    return $table
}

function ConvertFrom-RdtIniText {
    <#
        Parse legacy-style INI text. Section and key names are case-insensitive,
        the last duplicate key wins, and `;`/`#` start comments.
    #>
    param(
        [Parameter(Mandatory)][AllowEmptyString()][string]$Text,
        [string]$Source = '<text>'
    )

    $sections = New-RdtOrderedMap
    $current = $null
    $lineNo = 0

    foreach ($raw in ($Text -split "`r?`n")) {
        $lineNo++
        $line = $raw.Trim()
        if ($line.Length -eq 0 -or $line.StartsWith(';') -or $line.StartsWith('#')) {
            continue
        }
        if ($line -match '^\[(.+)\]$') {
            $name = $Matches[1].Trim()
            if (-not $sections.Contains($name)) {
                $sections[$name] = New-RdtOrderedMap
            }
            $current = $sections[$name]
            continue
        }
        $eq = $line.IndexOf('=')
        if ($eq -lt 1 -or $null -eq $current) {
            continue
        }
        $key = $line.Substring(0, $eq).Trim()
        $value = $line.Substring($eq + 1).Trim()
        $current[$key] = $value
    }

    [pscustomobject]@{ Source = $Source; Sections = $sections }
}

function Read-RdtIni {
    param([Parameter(Mandatory)][string]$Path)

    $text = Get-Content -LiteralPath $Path -Raw -ErrorAction Stop
    ConvertFrom-RdtIniText -Text $text -Source $Path
}

function Expand-RdtVariables {
    <#
        Expand %VARIABLE% references against a variable table, repeating
        until stable so chained values resolve. Unknown references are left
        alone, matching the behaviour for not-yet-gathered properties.
    #>
    param(
        [AllowNull()][AllowEmptyString()][string]$Text,
        $Variables,
        [int]$Passes = 10
    )

    if ([string]::IsNullOrEmpty($Text) -or $null -eq $Variables) {
        return $Text
    }

    $current = $Text
    for ($pass = 0; $pass -lt $Passes; $pass++) {
        $next = [regex]::Replace($current, '%([^%]+)%', {
            param($match)
            $name = $match.Groups[1].Value
            if ($Variables.ContainsKey($name)) {
                return [string]$Variables[$name]
            }
            return $match.Value
        })
        if ($next -ceq $current) {
            break
        }
        $current = $next
    }
    return $current
}

function Invoke-RdtUserExit {
    <#
        .SYNOPSIS
            Run a UserExit hook script for a rules section (legacy parity).
        .DESCRIPTION
            the ZTIGather calls a section's `UserExit` VBS routine before and
            after the section is applied, passing the section name and a `bSkip`
            flag. This is the PowerShell equivalent: the script is dot-sourced
            with `$RdtUserExitContext` (Section, Phase = Before|After, Variables)
            in scope and may set `$RdtUserExitSkip = $true` to skip applying the
            section. Throwing from the script is reported as a hook failure for
            the section; the caller skips the section on a Before failure and
            ignores an After failure, mirroring the rdt-core engine contract.
        .OUTPUTS
            $true when the hook asked to skip the section, $false otherwise.
    #>
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Section,
        [Parameter(Mandatory)][ValidateSet('Before', 'After')][string]$Phase,
        [Parameter(Mandatory)]$Variables
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "UserExit script not found: $Path"
    }

    $RdtUserExitContext = @{ Section = $Section; Phase = $Phase; Variables = $Variables }
    $RdtUserExitSkip = $false
    try {
        $null = . $Path
    } catch {
        throw "UserExit script '$Path' failed for section '$Section' ($Phase): $($_.Exception.Message)"
    }

    return [bool]$RdtUserExitSkip
}

function Invoke-RdtHook {
    <#
        .SYNOPSIS
            Run an engine-level hook script for a fixed deployment moment.
        .DESCRIPTION
            Dispatches the Gather/Apply/PostApply hook points. A hook is a
            PowerShell script declared under the conventional variable
            Hook<Name><Phase> (for example HookGatherBefore) in the
            deployment INI that is in scope at that moment: Gather hooks are
            read from Bootstrap.ini (before rules resolution), Apply and
            PostApply hooks from the resolved CustomSettings.ini. The value
            is a script path resolved against the Scripts folder like
            UserExit. The script is dot-sourced with
            $RdtUserExitContext (Section = hook name, Phase = Before|After,
            Variables) in scope and may set $RdtUserExitSkip = $true to skip
            the guarded operation. A Before hook that skips or fails prevents
            the operation ($false); an After hook failure is reported and
            ignored ($true), mirroring the rdt-core hook contract.
        .OUTPUTS
            $true when the guarded operation should run, $false when a Before
            hook skipped or failed.
    #>
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][ValidateSet('Before', 'After')][string]$Phase,
        [Parameter(Mandatory)]$Variables,
        [string]$ScriptRoot = ''
    )

    $key = "Hook$Name$Phase"
    $dict = $Variables -as [System.Collections.IDictionary]
    if ($null -eq $dict -or -not $dict.ContainsKey($key)) {
        return $true
    }
    $path = [string]$dict[$key]
    if ([string]::IsNullOrWhiteSpace($path)) {
        return $true
    }

    $path = Expand-RdtVariables -Text $path -Variables $Variables
    if (-not [System.IO.Path]::IsPathRooted($path) -and $ScriptRoot) {
        $path = Join-Path $ScriptRoot $path
    }

    try {
        $skip = Invoke-RdtUserExit -Path $path -Section $Name -Phase $Phase -Variables $Variables
        if ($Phase -eq 'Before' -and $skip) {
            return $false
        }
        return $true
    } catch {
        if ($Phase -eq 'Before') {
            Write-Warning "Rdt: hook '$path' failed for $Name/$Phase; operation skipped: $($_.Exception.Message)"
            return $false
        }
        Write-Warning "Rdt: hook '$path' failed for $Name/$Phase (ignored): $($_.Exception.Message)"
        return $true
    }
}

function Resolve-RdtSettings {
    <#
        .SYNOPSIS
            Resolve a CustomSettings.ini/Bootstrap.ini rule set.
        .DESCRIPTION
            Sections named by `Priority` are applied in order with the legacy format's
            first-wins semantics: a key that already has a non-empty value (from
            gathered data, an earlier section, or a duplicate) is never
            overwritten. `Subsection=` pulls another section in before the
            current section's own keys (recursively, cycle-guarded), and
            `UserExit=` runs a PowerShell hook script Before/After each section.
            `Include`/`Properties`/`SQLServer`-style directive keys are not
            exported as variables.
    #>
    param(
        [Parameter(Mandatory)]$Ini,
        [string[]]$Priority,
        $Variables = @{},
        [switch]$IncludeEnvironment,
        [string]$ScriptRoot = ''
    )

    $vars = New-RdtVariableTable -Initial $Variables

    if ($IncludeEnvironment) {
        foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
            if (-not $vars.ContainsKey([string]$key)) {
                $vars[[string]$key] = [string][Environment]::GetEnvironmentVariable([string]$key)
            }
        }
    }

    if (-not $Priority -or $Priority.Count -eq 0) {
        $text = ''
        if ($Ini.Sections.Contains('Settings') -and $Ini.Sections['Settings'].Contains('Priority')) {
            $text = [string]$Ini.Sections['Settings']['Priority']
        }
        $Priority = @($text -split '[;,]' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    }

    foreach ($rule in $Priority) {
        # As rdt-core's Engine::resolve (ZTIGather ProcessRules): a list variable
        # (Role001...) names one section per item, a variable's value (Make=LENOVO)
        # names its section, anything else is a literal section name.
        # shortcut: a declared but empty list property (Properties=X(*)) falls through to [X]; Rust skips it.
        if ($rule -ieq 'DefaultGateway') { continue }
        $names = @(Get-RdtListVariable $vars $rule)
        if (-not $names) { $names = @(Get-RdtVariable $vars $rule (Expand-RdtVariables -Text $rule -Variables $vars)) }
        foreach ($sectionName in $names) {
            if (-not $Ini.Sections.Contains($sectionName)) { continue }
            # Cycle guard: a Subsection chain that revisits a section already on
            # the current path is skipped instead of looping forever.
            Invoke-RdtSection -Ini $Ini -Name $sectionName -Vars $vars -Path @() -ScriptRoot $ScriptRoot
        }
    }

    return $vars
}

function Invoke-RdtSection {
    <#
        .SYNOPSIS
            Apply one rules section: UserExit hook, Subsection recursion, keys.
        .DESCRIPTION
            Mirrors ZTIGather's GetIniGenericSettings order: the section's
            `UserExit` script runs first (a skip there drops the whole section),
            `Subsection` is processed before this section's own keys so the
            parent can fall back to subsection values, then the keys are
            applied first-wins, then UserExit runs again as the After hook.
    #>
    param(
        [Parameter(Mandatory)]$Ini,
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)]$Vars,
        [string[]]$Path = @(),
        [string]$ScriptRoot = ''
    )

    if ($Path -contains $Name) {
        return
    }
    $section = $Ini.Sections[$Name]
    $nextPath = @($Path + $Name)

    $userExit = $null
    if ($section.Contains('UserExit')) {
        $userExit = Expand-RdtVariables -Text ([string]$section['UserExit']) -Variables $Vars
        # legacy resolves UserExit relative to the share's Scripts folder.
        if ($userExit -and -not [System.IO.Path]::IsPathRooted($userExit) -and $ScriptRoot) {
            $userExit = Join-Path $ScriptRoot $userExit
        }
    }

    if ($userExit) {
        try {
            $skip = Invoke-RdtUserExit -Path $userExit -Section $Name -Phase Before -Variables $Vars
            if ($skip) {
                return
            }
        } catch {
            Write-Warning "Rdt: UserExit '$userExit' failed for section '$Name' (Before); section skipped: $($_.Exception.Message)"
            return
        }
    }

    if ($section.Contains('Subsection')) {
        $sub = Expand-RdtVariables -Text ([string]$section['Subsection']) -Variables $Vars
        if ($sub -and $Ini.Sections.Contains($sub)) {
            Invoke-RdtSection -Ini $Ini -Name $sub -Vars $Vars -Path $nextPath -ScriptRoot $ScriptRoot
        }
    }

    foreach ($key in @($section.Keys)) {
        # deployment controls and directive keys are not variables.
        # shortcut: Include chaining is not executed yet; add when
        # multi-file rule sets are imported.
        if ($key -in @('Priority', 'Properties', 'Include', 'UserExit', 'UserExitSection', 'Subsection', 'SQLServer', 'SQLDefault', 'WebService')) {
            continue
        }
        # NOTE: not $name - PowerShell is case-insensitive and would clobber the $Name param.
        $varName = [string]$key
        if ($Vars.ContainsKey($varName) -and -not [string]::IsNullOrEmpty($Vars[$varName])) {
            continue
        }
        $value = Expand-RdtVariables -Text ([string]$section[$key]) -Variables $Vars
        # legacy never assigns an empty value; mirror rdt-core (trim-based skip).
        if ([string]::IsNullOrWhiteSpace($value)) {
            continue
        }
        $Vars[$varName] = [string]$value
    }

    if ($userExit) {
        # rdt-core ignores the After hook's outcome; a failure is not fatal.
        try {
            $null = Invoke-RdtUserExit -Path $userExit -Section $Name -Phase After -Variables $Vars
        } catch {
            Write-Verbose "Rdt: UserExit '$userExit' failed for section '$Name' (After): $($_.Exception.Message)"
        }
    }
}

function Get-RdtVariable {
    param($Variables, [string]$Name, [string]$Default = '')

    if ($Variables.ContainsKey($Name) -and $Variables[$Name]) {
        return [string]$Variables[$Name]
    }
    return $Default
}

function Get-RdtListVariable {
    <#
        Read legacy list variables (Name001, Name002, ... with Name1 fallback),
        stopping at the first missing entry and de-duplicating like ListItem.
    #>
    param(
        $Variables,
        [Parameter(Mandatory)][string]$Name
    )

    $result = [System.Collections.Generic.List[string]]::new()
    for ($i = 1; $i -le 999; $i++) {
        $padded = '{0}{1:000}' -f $Name, $i
        $value = Get-RdtVariable $Variables $padded
        if (-not $value) { $value = Get-RdtVariable $Variables ("$Name$i") }
        if (-not $value) { break }
        if (-not $result.Contains($value)) { $result.Add($value) }
    }
    return @($result)
}

function Set-RdtListVariable {
    param(
        $Variables,
        [Parameter(Mandatory)][string]$Name,
        [AllowEmptyCollection()][string[]]$Values
    )

    $index = 0
    foreach ($value in @($Values)) {
        $index++
        $Variables[('{0}{1:000}' -f $Name, $index)] = [string]$value
    }
    $Variables[('{0}{1:000}' -f $Name, ($index + 1))] = ''
    # The reader falls back to Name1, Name2, ...: an old unpadded entry must not extend the new list.
    if ($Variables.ContainsKey("$Name$($index + 1)")) { $Variables["$Name$($index + 1)"] = '' }
    if ($Variables.ContainsKey($Name)) { $Variables[$Name] = '' }
}

function Get-RdtIniValue {
    <#
        ZTIUtility.ReadIni: trimmed, case-insensitive lookup of item in a
        section. Returns empty when the file text is null or missing.
    #>
    param(
        [AllowNull()][AllowEmptyString()][string]$Text,
        [Parameter(Mandatory)][string]$Section,
        [Parameter(Mandatory)][AllowEmptyString()][string]$Item
    )

    if ($null -eq $Text) { return '' }
    $inSection = $false
    foreach ($raw in ($Text -split "\r?\n")) {
        $line = $raw.Trim()
        if (-not $inSection) {
            if ($line -ieq "[$Section]") { $inSection = $true }
            continue
        }
        if ($line.StartsWith('[')) { break }
        $eq = $line.IndexOf('=')
        if ($eq -gt 0 -and $line.Substring(0, $eq).Trim() -ieq $Item) {
            return $line.Substring($eq + 1).Trim()
        }
    }
    return ''
}

function Set-RdtIniValue {
    <#
        ZTIUtility.WriteIni: line-preserving INI edit. A blank Item wipes
        every line in the section; a blank Value removes the matching item
        line. Missing section is appended when Item is non-blank.
    #>
    param(
        [AllowNull()][AllowEmptyString()][string]$Text,
        [Parameter(Mandatory)][string]$Section,
        [Parameter(Mandatory)][AllowEmptyString()][string]$Item,
        [AllowEmptyString()][string]$Value = ''
    )

    if ($null -eq $Text) { return $null }
    $itemTrimmed = $Item.Trim()
    $myValue = $Value.Trim()
    $itemExists = (Get-RdtIniValue -Text $Text -Section $Section -Item $Item) -ne ''
    $lines = [System.Collections.Generic.List[string]]::new()
    foreach ($line in ($Text -split "\r?\n")) { $lines.Add($line) }
    if ($lines.Count -gt 0 -and $lines[$lines.Count - 1] -eq '' -and $Text.EndsWith("`n")) {
        $lines.RemoveAt($lines.Count - 1)
    }

    $out = [System.Collections.Generic.List[string]]::new()
    $inSection = $false
    $sectionExists = $false
    $wrote = $false
    foreach ($line in $lines) {
        if (-not $wrote) {
            if ($line -ieq "[$Section]") {
                $sectionExists = $true
                $inSection = $true
            }
            elseif ($line.StartsWith('[')) {
                $inSection = $false
            }
        }
        if ($inSection) {
            if ($itemTrimmed -eq '') {
                # wipe the section body (including the header line)
            }
            elseif (-not $itemExists) {
                $out.Add($line)
                if ($myValue -ne '') { $out.Add("$itemTrimmed=$myValue") }
                $wrote = $true
                $inSection = $false
            }
            else {
                $matched = $false
                $eq = $line.IndexOf('=')
                if ($eq -gt 0 -and $line.Substring(0, $eq).Trim() -ieq $itemTrimmed) {
                    if ($myValue -ne '') { $out.Add("$itemTrimmed=$myValue") }
                    $wrote = $true
                    $inSection = $false
                    $matched = $true
                }
                if (-not $matched) { $out.Add($line) }
            }
        }
        else {
            $out.Add($line)
        }
    }
    if (-not $sectionExists -and $itemTrimmed -ne '') {
        $out.Add('')
        $out.Add("[$Section]")
        if ($myValue -ne '') { $out.Add("$itemTrimmed=$myValue") }
    }
    return ($out -join "`n")
}

function Test-RdtYes { param($Variables, [string]$Name) (Get-RdtVariable $Variables $Name) -ieq 'YES' }
