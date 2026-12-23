# Plain explanations for error codes (ErrorCodes.json, which the server reads too). Part of the Rdt module: dot-sourced by Rdt.psm1.

$script:RdtErrorTable = $null

function Format-RdtErrorCode {
    <# One code in the form of ErrorCodes.json and of the log: decimal up to 65535, else 0x and eight hex digits. '' for no number. #>
    param([AllowNull()]$Code)
    $text = "$Code".Trim()
    $number = 0L
    if ($text -match '\A0x([0-9a-fA-F]{1,8})\z') { $number = [Convert]::ToInt64($Matches[1], 16) }
    elseif (-not [long]::TryParse($text, [ref]$number) -or $number -lt [int]::MinValue -or $number -gt [uint32]::MaxValue) { return '' }
    # Exit codes are signed in .NET: WinGet's 0x8A150011 arrives as -1978335215.
    if ($number -lt 0) { $number += 4294967296 }
    if ($number -le 65535) { "$number" } else { '0x{0:X8}' -f $number }
}

function Get-RdtErrorTable {
    if ($script:RdtErrorTable) { return $script:RdtErrorTable }
    $codes = @{}
    $names = @{}
    try {
        $data = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'ErrorCodes.json') -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
        foreach ($source in $data.sources.PSObject.Properties) { $names[$source.Name] = [string]$source.Value }
        foreach ($entry in $data.codes) { foreach ($code in $entry.codes) { $codes["$($entry.source)|$code"] = $entry } }
    } catch { Write-Verbose "error codes: $($_.Exception.Message)" }  # an explanation is never worth a failed deployment
    $script:RdtErrorTable = @{ Names = $names; Codes = $codes }
    $script:RdtErrorTable
}

function Resolve-RdtErrorCode {
    <#
        Cause and action for a code of one source (a key of "sources" in ErrorCodes.json), or $null when nothing is known.
        Tools of Windows also return Windows' own codes, as they are or packed into an HRESULT (0x8007....).
        An unknown program is only explained by codes nobody uses by chance: many programs return 1 or 2 for anything.
    #>
    param([string]$Source, [AllowNull()]$Code)
    $shown = Format-RdtErrorCode $Code
    if (-not $shown -or $shown -eq '0') { return $null }
    $table = Get-RdtErrorTable
    $plain = if ($shown -match '\A0x8007([0-9A-F]{4})\z') { "$([Convert]::ToInt32($Matches[1], 16))" } else { $shown }
    $known = $table.Names.ContainsKey($Source)
    $candidates = @("$Source|$shown", "$Source|$plain")
    if ($Source -notin 'robocopy', 'bcdboot', 'diskpart', 'dell', 'hp', 'lenovo', 'rdt') {
        $distinct = $known -or $shown -like '0x*' -or [int]$plain -ge 1000
        if ($distinct) { $candidates += "windows|$shown", "windows|$plain", "msiexec|$plain" }
    } elseif ($shown -like '0x*') { $candidates += "windows|$shown", "windows|$plain" }
    $candidates += "$Source|*"
    foreach ($key in $candidates) {
        $entry = $table.Codes[$key]
        if ($entry) {
            return [pscustomobject]@{ Source = $Source; SourceName = $(if ($known) { $table.Names[$Source] } else { '' })
                Code = $shown; Cause = [string]$entry.cause; Action = [string]$entry.action }
        }
    }
    $null
}

function Get-RdtErrorSource {
    <# Which table explains the exit code of a program or command line; '' for a program of its own. #>
    param([string]$Command)
    switch -Regex ($Command) {
        '(?i)\bmsiexec(\.exe)?\b|\.msi\b' { return 'msiexec' }
        '(?i)\bwinget(\.exe)?\b' { return 'winget' }
        '(?i)\brobocopy(\.exe)?\b' { return 'robocopy' }
        '(?i)\bdism(\.exe)?\b' { return 'dism' }
        '(?i)\bbcdboot(\.exe)?\b' { return 'bcdboot' }
        '(?i)\bdiskpart(\.exe)?\b' { return 'diskpart' }
        '(?i)\bnet(\.exe)?["'']?\s+use\b' { return 'smb' }
        '(?i)\A\s*["'']?(?:[^"''\s]*\\)?(bcdedit|bootsect|format|pnputil|drvload|reg|sc|net|wusa|manage-bde)(\.exe)?(?=["''\s]|\z)' { return 'windows' }
    }
    ''
}

function Set-RdtStepError {
    <#
        Remembers the code a tool returned for the step that runs now: the step itself often ends with 1.
        Explains it in the log at once, so that a tool whose failure the step survives is explained too.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Source, [AllowNull()]$Code, [switch]$Quiet)
    $shown = Format-RdtErrorCode $Code
    if (-not $shown -or $shown -eq '0') { return }
    # Codes of .NET exceptions name no cause outside the engine.
    if ($shown -like '0x8013*' -and $shown -ne '0x80131700') { return }
    $Context.StepError = [ordered]@{ Source = $Source; Code = $shown }
    $why = Resolve-RdtErrorCode -Source $Source -Code $shown
    if ($why -and -not $Quiet) {
        Write-RdtLog -Message "what $(if ($why.SourceName) { "$($why.SourceName) " })$shown means: $($why.Cause) $($why.Action)" -Level WARN -Path $Context.LogPath
    }
}

function Get-RdtStepFailure {
    <# What the failure screen, monitoring and the summary say about the failed step: Source, Code, Cause and Action. #>
    param([Parameter(Mandatory)][hashtable]$Context, [AllowNull()]$ExitCode)
    $recorded = $Context['StepError']
    $source = if ($recorded) { [string]$recorded.Source } else { 'rdt' }
    $code = if ($recorded) { [string]$recorded.Code } else { Format-RdtErrorCode $ExitCode }
    $why = Resolve-RdtErrorCode -Source $source -Code $code
    [ordered]@{ Source = $source; SourceName = $(if ($why) { $why.SourceName } else { '' }); Code = $code
        Cause = $(if ($why) { $why.Cause } else { '' }); Action = $(if ($why) { $why.Action } else { '' }) }
}
