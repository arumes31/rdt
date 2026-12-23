# Language of the wizard, the progress screen and the failure screen. English is in the code; every other
# language is one file beside this one, Text.<language>.json, with the English text as the key. A text that is not in it
# stays English. Part of the Rdt module, and dot-sourced by Show-RdtProgress.ps1.

$script:RdtLanguage = 'en'
$script:RdtTexts = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::Ordinal)
$script:RdtTextPatterns = @()
$script:RdtTextCache = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::Ordinal)

function Set-RdtLanguage {
    <# Load the texts of a language. One without a file means English. #>
    param([string]$Language, [string]$Folder = $PSScriptRoot)
    $name = ([string]$Language).Trim().ToLowerInvariant()
    if ($name -eq $script:RdtLanguage) { return }
    $script:RdtTexts.Clear(); $script:RdtTextCache.Clear(); $script:RdtTextPatterns = @()
    $script:RdtLanguage = 'en'
    if ($name -notmatch '^[a-z]{2,3}$' -or $name -eq 'en') { return }
    $path = Join-Path $Folder "Text.$name.json"
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return }
    try {
        $doc = [Text.Json.JsonDocument]::Parse([IO.File]::ReadAllText($path))
        try { foreach ($entry in $doc.RootElement.EnumerateObject()) { $script:RdtTexts[$entry.Name] = $entry.Value.GetString() } } finally { $doc.Dispose() }
    } catch {
        # A broken file costs the translation, not the deployment.
        $script:RdtTexts.Clear()
        Write-Verbose "language $name unavailable: $($_.Exception.Message)"
        return
    }
    $script:RdtLanguage = $name
    # The longest first: "Step {0} of {1}" must not lose to a shorter one that also fits.
    $script:RdtTextPatterns = @($script:RdtTexts.Keys | Where-Object { $_ -match '\{\d\}' } | Sort-Object Length -Descending | ForEach-Object {
            [pscustomobject]@{ Match = [regex]::new('^' + ([regex]::Escape($_) -replace '\\\{\d}', '(.+?)') + '$', 'Singleline'); Text = $script:RdtTexts[$_] }
        })
}

function Get-RdtText {
    <#
        The text in the language of the screens. With -Values the text is a format such as 'Step {0} of {1}'. A finished
        sentence works too: it is compared with the formats, so messages can be made elsewhere, for the log.
    #>
    param([AllowNull()][AllowEmptyString()][string]$Text, [object[]]$Values)
    $found = $Text
    if ($script:RdtTexts.Count -and $Text) {
        $known = ''
        if ($script:RdtTexts.TryGetValue($Text, [ref]$known) -or $script:RdtTextCache.TryGetValue($Text, [ref]$known)) { $found = $known }
        elseif (-not $PSBoundParameters.ContainsKey('Values')) {
            foreach ($pattern in $script:RdtTextPatterns) {
                $hit = $pattern.Match.Match($Text)
                if (-not $hit.Success) { continue }
                $parts = @(for ($i = 1; $i -lt $hit.Groups.Count; $i++) { $hit.Groups[$i].Value })
                $found = $pattern.Text -f $parts
                break
            }
            if ($script:RdtTextCache.Count -gt 2000) { $script:RdtTextCache.Clear() }
            $script:RdtTextCache[$Text] = $found
        }
    }
    if ($PSBoundParameters.ContainsKey('Values')) { return $found -f $Values }
    return $found
}

function Get-RdtScreenLanguage {
    <#
        Language of the screens: RdtLanguage from the rules, else the language of the keyboard, else the one of Windows.
        The keyboard goes first because it tells who sits there: many PCs get an English Windows with a local keyboard.
    #>
    param($Variables)
    foreach ($name in 'RdtLanguage', 'KeyboardLocale', 'KeyboardLocalePE', 'UILanguage', 'UserLocale') {
        $value = ([string](Get-RdtVariable $Variables $name)).Trim()
        # 0407:00000407, 0x0407 or de-DE. The low ten bits of a Windows language number are the language.
        if ($value -match '^(?:0x)?([0-9a-fA-F]{4})(?::[0-9a-fA-F]{8})?(?:;|$)') {
            try { $value = [cultureinfo]::GetCultureInfo([Convert]::ToInt32($Matches[1], 16) -band 0x3ff).TwoLetterISOLanguageName } catch { continue }
        }
        if ($value -match '^([a-zA-Z]{2,3})(?:[-_]|$)') { return $Matches[1].ToLowerInvariant() }
    }
    return 'en'
}
