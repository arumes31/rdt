# Tests for language and branding of the wizard and progress screen. Forms are built, never shown.
Write-Host "`n-- Language and branding --"
$lookModule = Get-Module Rdt
$lookTemp = New-TempDir
$lookEngine = Split-Path -Parent $PSScriptRoot
try {
    $use = { param($name) & $lookModule { param($n) Set-RdtLanguage $n } $name }
    $say = { param([object[]]$with) & $lookModule { param($a) Get-RdtText @a } $with }

    # Every text the code hands to Get-RdtText must be in every language file.
    $wanted = [Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
    $plain = { param($ast) $ast.FindAll({ param($n)
                # Only what an expression returns: not what an "if" compares with.
                ($n -is [Management.Automation.Language.StringConstantExpressionAst] -or $n -is [Management.Automation.Language.ExpandableStringExpressionAst]) -and
                ($n.Parent -is [Management.Automation.Language.CommandAst] -or $n.Parent -is [Management.Automation.Language.CommandExpressionAst]) }, $true) }
    foreach ($file in @(Get-ChildItem (Join-Path $lookEngine 'Rdt') -Filter '*.ps1') + (Get-Item (Join-Path $lookEngine 'Show-RdtProgress.ps1'))) {
        $ast = [Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$null, [ref]$null)
        foreach ($call in $ast.FindAll({ param($n) $n -is [Management.Automation.Language.CommandAst] }, $true)) {
            $name = $call.CommandElements[0].Extent.Text
            $at = if ($name -in 'Get-RdtText', '$say') { 1 } elseif ($file.Name -in 'Wizard.ps1' -and $name -in '$field', '$add') { 2 } elseif ($file.Name -eq 'WizardReview.ps1' -and $name -eq '$add') { 1 } else { 0 }
            if (-not $at -or $call.CommandElements.Count -le $at) { continue }
            foreach ($text in & $plain $call.CommandElements[$at]) {
                if ($text -is [Management.Automation.Language.StringConstantExpressionAst]) { if ($text.Value.Trim()) { [void]$wanted.Add($text.Value) } }
                # A dash or an ellipsis is written as a character code: such a text has no other expression in it.
                elseif (-not ($text.NestedExpressions | Where-Object { $_.Extent.Text -notmatch '^\$\(\[char\]0x[0-9A-F]{4}\)$' })) { [void]$wanted.Add((& ([scriptblock]::Create($text.Extent.Text)))) }
            }
        }
        if ($file.Name -ne 'WizardForm.ps1') { continue }
        foreach ($table in $ast.FindAll({ param($n) $n -is [Management.Automation.Language.HashtableAst] }, $true)) {
            foreach ($pair in $table.KeyValuePairs) { if ($pair.Item1.Extent.Text -in 'Title', 'Subtitle') { foreach ($text in & $plain $pair.Item2) { if ($text.Value) { [void]$wanted.Add($text.Value) } } } }
        }
    }
    Assert-Equal $true ($wanted.Count -gt 150) "the engine names its texts ($($wanted.Count))"
    $files = @(Get-ChildItem (Join-Path $lookEngine 'Rdt') -Filter 'Text.*.json')
    Assert-Equal $true ($files.Count -ge 1) 'a language file is there'
    foreach ($file in $files) {
        $texts = Get-Content -LiteralPath $file.FullName -Raw -Encoding utf8 | ConvertFrom-Json -AsHashtable
        $missing = @($wanted | Where-Object { -not $texts.ContainsKey($_) })
        Assert-Equal '' ($missing -join ' | ') "$($file.Name) has every text"
        $marks = { param($text) (@([regex]::Matches($text, '\{\d\}') | ForEach-Object Value | Sort-Object -Unique) -join '') }
        $broken = @($texts.Keys | Where-Object { -not $texts[$_].Trim() -or (& $marks $_) -ne (& $marks $texts[$_]) })
        Assert-Equal '' ($broken -join ' | ') "$($file.Name) keeps the values of every text"
    }

    # English is what the code says; German comes from the file; what is not in it stays as it is.
    Assert-Equal 'Step 2 of 9' (& $say @('Step {0} of {1}', @(2, 9))) 'English without a file'
    & $use 'de'
    Assert-Equal 'Schritt 2 von 9' (& $say @('Step {0} of {1}', @(2, 9))) 'a format is translated before it is filled'
    Assert-Equal 'Diese Tasksequenz verlangt TPM 2.0. Dieser Computer hat TPM 1.2.' (& $say @('This task sequence requires TPM 2.0. This computer has TPM 1.2.')) 'a finished sentence is recognized'
    Assert-Equal 'Disk {weird} [x' (& $say @('Disk {weird} [x')) 'an unknown text stays'
    Assert-Equal '  C: [Data], 100 GiB gesamt, 5 GiB belegt, MIT BITLOCKER GESPERRT' (& $say @('  C: [Data], 100 GiB total, 5 GiB used, BITLOCKER LOCKED')) 'the longest format wins'
    Assert-Equal '' (& $say @('')) 'nothing stays nothing'
    & $use 'xx'
    Assert-Equal 'Next' (& $say @('Next')) 'a language without a file is English'
    & $use '..\..\x'
    Assert-Equal 'Next' (& $say @('Next')) 'a path is no language'

    $languageOf = { param($vars) & $lookModule { param($v) Get-RdtScreenLanguage $v } $vars }
    foreach ($case in @(
            @(@{ RdtLanguage = 'en'; KeyboardLocale = 'de-DE' }, 'en', 'the rule goes first'),
            @(@{ KeyboardLocale = '0407:00000407'; UILanguage = 'en-US' }, 'de', 'a German keyboard'),
            @(@{ KeyboardLocale = '0807:00000807' }, 'de', 'a Swiss German keyboard'),
            @(@{ KeyboardLocale = 'de-AT' }, 'de', 'a keyboard by name'),
            @(@{ KeyboardLocalePE = '0x0407' }, 'de', 'the keyboard of the boot image'),
            @(@{ UILanguage = 'de-DE' }, 'de', 'German Windows'),
            @(@{ KeyboardLocale = 'nonsense!'; UILanguage = 'fr-FR' }, 'fr', 'an unreadable value is passed over'),
            @(@{}, 'en', 'English without a hint'))) {
        Assert-Equal $case[1] (& $languageOf $case[0]) $case[2]
    }

    # Branding: only checked values, readable on the dark screens, and no file from elsewhere.
    $share = Join-Path $lookTemp 'share'
    $brandOf = { & $lookModule { param($r) Get-RdtBranding $r } $share }
    Assert-Equal '||' ((& $brandOf).PSObject.Properties.Value -join '|') 'a share without branding'
    Write-TestFile (Join-Path $share 'Control\Branding.json') '{"name":" Example IT ","accent":"#7a0019","logo":"BrandingLogo.png"}'
    Copy-Item -LiteralPath (Join-Path $lookEngine 'Rdt\logo.png') -Destination (Join-Path $share 'Control\BrandingLogo.png')
    $brand = & $brandOf
    Assert-Equal 'Example IT|#7a0019' "$($brand.Name)|$($brand.Accent)" 'name and color'
    Assert-Equal (Join-Path $share 'Control\BrandingLogo.png') $brand.Logo 'the logo of the share'
    Write-TestFile (Join-Path $share 'Control\Branding.json') '{"name":"x","accent":"red","logo":"..\\..\\secret.png"}'
    Assert-Equal 'x||' ((& $brandOf).PSObject.Properties.Value -join '|') 'values written by hand are checked'
    Write-TestFile (Join-Path $share 'Control\Branding.json') '{broken'
    Assert-Equal '||' ((& $brandOf).PSObject.Properties.Value -join '|') 'a broken file is no branding'
    foreach ($accent in '#7a0019', '#000000', '#0f5ea8', '#767676') {
        $colors = & $lookModule { param($a) Get-RdtAccentColors $a } $accent
        $contrast = { param($a, $b) & $lookModule { param($x, $y) Get-RdtColorContrast $x $y } $a $b }
        Assert-Equal $true ((& $contrast $colors.Accent '#26272C') -ge 4.5 -and (& $contrast $colors.Selected '#FFFFFF') -ge 4.5) "$accent can be read on the dark screens"
    }
    Assert-Equal '#4CB8FF' (& $lookModule { (Get-RdtAccentColors '').Accent }) 'the default color stays'

    # The look reaches the progress file, with a copy of the logo beside it.
    Write-TestFile (Join-Path $share 'Control\Branding.json') '{"name":"Example IT","accent":"#7a0019","logo":"BrandingLogo.png"}'
    $oldProgress = $env:RDT_PROGRESS
    $env:RDT_PROGRESS = Join-Path $lookTemp 'progress\RDTProgress.json'
    try {
        New-Item -ItemType Directory -Force (Split-Path -Parent $env:RDT_PROGRESS) | Out-Null
        & $lookModule { param($r) Set-RdtLook -Variables @{ KeyboardLocale = 'de-DE' } -DeployRoot $r } $share
        Write-RdtStatus -Message 'Starting the network'
        $written = Get-Content -LiteralPath $env:RDT_PROGRESS -Raw | ConvertFrom-Json
        Assert-Equal 'de|Example IT|#7a0019' "$($written.Look.Language)|$($written.Look.Name)|$($written.Look.Accent)" 'the progress file has the look'
        Assert-Equal $true (Test-Path -LiteralPath $written.Look.Logo) 'the logo is beside the progress file'
        $view = & $lookModule { param($d) ConvertTo-RdtProgressView -Data $d } ([pscustomobject]@{
                State = 'running'; Phase = 'FullOS'; Current = 1; TaskSequence = 'S'; ComputerName = 'PC'; Message = ''; ActiveSeconds = 0; LogPath = 'x.log'
                Steps = @([pscustomobject]@{ Name = 'Configure'; Group = ''; Status = 'done' }, [pscustomobject]@{ Name = 'Install Studio'; Group = ''; Status = 'running' }, [pscustomobject]@{ Name = 'Own step'; Group = ''; Status = 'pending' }) })
        Assert-Equal 'Schritt 2 von 3|1 von 3 fertig|Studio installieren|Windows wird bereitgestellt' "$($view.Counter)|$($view.DoneText)|$($view.Current)|$($view.Title)" 'the progress screen speaks German'
        Assert-Equal 'Konfigurieren|Own step' "$($view.Rows[0].Name)|$($view.Rows[2].Name)" 'known steps are translated, own names stay'

        # The wizard in German with the branding of the share.
        $vars = @{ DeploymentType = 'NEWCOMPUTER'; DEPLOYROOT = $share; SkipBitLocker = 'YES'; SkipProductKey = 'YES' }
        $panes = @(Get-RdtWizardPanes -Variables $vars -TaskSequences @([pscustomobject]@{ Value = 'A'; Label = 'Windows 11' }))
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        $texts = & $lookModule { param($v, $p)
            $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
            try {
                $all = { param($c) foreach ($child in $c.Controls) { $child.Text; & $all $child } }
                $picture = [Drawing.Bitmap]::new($form.Width, $form.Height)
                try { $form.DrawToBitmap($picture, [Drawing.Rectangle]::new(0, 0, $form.Width, $form.Height)) } finally { $picture.Dispose() }
                @(& $all $form)
            } finally { $form.Dispose() }
        } $vars $panes
        foreach ($text in 'Weiter', 'Zurück', 'Abbrechen', 'COMPUTERNAME', 'Wählen Sie das Betriebssystem für diesen PC.') { Assert-Equal $true ($texts -ccontains $text) "the wizard shows '$text'" }
        Assert-Equal $true ([bool]($texts | Where-Object { $_ -like 'Computername: nur Buchstaben*' })) 'the hint below the computer name'
        Assert-Equal 'Computername: höchstens 15 Zeichen' (& $lookModule { Test-RdtWizardValue 'OSDComputerName' 'a-name-that-is-too-long' }) 'a problem is told in German'
        # The console wizard takes the German answer as well.
        $answers = [Collections.Queue]::new(@('J'))
        $console = @{ DeploymentType = 'NEWCOMPUTER'; SkipTaskSequence = 'YES'; SkipComputerName = 'YES'; SkipDomainMembership = 'YES'; SkipProductKey = 'YES'; SkipLocaleSelection = 'YES'; SkipTimeZone = 'YES'
            SkipAdminPassword = 'YES'; SkipBitLocker = 'YES'; SkipDriverSelection = 'YES'; SkipWindowsUpdate = 'YES'; SkipUserData = 'YES' }
        $result = Invoke-RdtWizard -Variables $console -Reader { param($Prompt, $Default, $Secret) $answers.Dequeue() }.GetNewClosure() -Writer { param($Text) }
        Assert-Equal 'NEWCOMPUTER' $result['DeploymentType'] 'J begins the deployment'
    } finally {
        $env:RDT_PROGRESS = $oldProgress
        & $lookModule { Set-RdtLook -Variables @{}; $script:RdtLook = $null }
    }
    Assert-Equal '#4CB8FF' (& $lookModule { $script:RdtUiColors.Accent }) 'without branding the default color is back'
} finally { Remove-Item -LiteralPath $lookTemp -Recurse -Force -ErrorAction SilentlyContinue }
