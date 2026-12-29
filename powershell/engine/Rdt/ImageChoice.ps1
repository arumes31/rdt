# Several Windows images in one task sequence: the wizard or the rules choose edition and language.
# Part of the Rdt module: dot-sourced by Rdt.psm1.
# The sequence installs the image of OSGUID. ImageChoices names more, by their GUIDs in OperatingSystems.xml.

$script:RdtEditionNames = @{
    Core = 'Home'; CoreN = 'Home N'; CoreSingleLanguage = 'Home Single Language'; Professional = 'Pro'; ProfessionalN = 'Pro N'
    ProfessionalEducation = 'Pro Education'; ProfessionalWorkstation = 'Pro for Workstations'; EnterpriseS = 'Enterprise LTSC'; IoTEnterprise = 'IoT Enterprise'
    ServerStandard = 'Standard (Desktop Experience)'; ServerStandardCore = 'Standard'; ServerDatacenter = 'Datacenter (Desktop Experience)'; ServerDatacenterCore = 'Datacenter'
}

function Get-RdtLanguageName {
    <# 'German (Germany)' for de-DE, in the language of the wizard. #>
    param([string]$Tag)
    $before = [cultureinfo]::CurrentUICulture
    try {
        if ($script:RdtLanguage) { [cultureinfo]::CurrentUICulture = [cultureinfo]::GetCultureInfo($script:RdtLanguage) }
        [cultureinfo]::GetCultureInfo($Tag).DisplayName
    } catch { $Tag } finally { [cultureinfo]::CurrentUICulture = $before }
}

function Resolve-RdtCatalogImage {
    <# The image file of an entry of OperatingSystems.xml as a full path. #>
    param([Parameter(Mandatory)][string]$DeployRoot, $Entry)
    $file = [string]$Entry.SelectSingleNode('ImageFile')?.InnerText
    if (-not $file) { return '' }
    if ($file.StartsWith('.\')) { return Join-Path $DeployRoot $file.Substring(2) }
    if ([IO.Path]::IsPathRooted($file)) { $file } else { Join-Path $DeployRoot $file }
}

function Get-RdtImageChoices {
    <#
        The images a sequence offers, its own first; nothing when it has only one. Edition and language come from the
        image itself, else from its catalog entry (Flags and Language, as MDT fills them). An entry that is gone is left out.
    #>
    param([Parameter(Mandatory)][string]$DeployRoot, [Parameter(Mandatory)][xml]$Sequence, [xml]$OsCatalog, [hashtable]$Cache = @{})
    $more = @($Sequence.SelectNodes("//variable[@name='ImageChoices' or @property='ImageChoices']") | ForEach-Object { $_.InnerText -split '[,;\s]+' } | Where-Object { $_ })
    if (-not $more.Count) { return }
    if (-not $OsCatalog) {
        $path = Join-Path $DeployRoot 'Control/OperatingSystems.xml'
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return }
        $OsCatalog = [xml](Get-Content -LiteralPath $path -Raw)
    }
    $own = [string]$Sequence.SelectSingleNode("//*[@name='OSGUID']")?.InnerText
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $found = @(foreach ($guid in @($own) + $more) {
            $guid = $guid.Trim()
            if (-not $guid -or -not $seen.Add($guid)) { continue }
            $entry = $OsCatalog.SelectNodes('//os') | Where-Object { $_.GetAttribute('guid') -ieq $guid } | Select-Object -First 1
            if (-not $entry) { continue }
            $file = Resolve-RdtCatalogImage -DeployRoot $DeployRoot -Entry $entry
            $index = [string]$entry.SelectSingleNode('ImageIndex')?.InnerText
            if (-not $index) { $index = '1' }
            $facts = if ($file) { Get-RdtWimImageEditions -Path $file -Cache $Cache | Where-Object { [string]$_.Index -eq $index } | Select-Object -First 1 }
            $edition = if ($facts) { [string]$facts.PSObject.Properties['Edition']?.Value } else { '' }
            if (-not $edition) { $edition = [string]$entry.SelectSingleNode('Flags')?.InnerText }
            $language = if ($facts) { [string]$facts.PSObject.Properties['Language']?.Value } else { '' }
            if (-not $language) { $language = [string](([string]$entry.SelectSingleNode('Language')?.InnerText) -split '[,;\s]+' | Where-Object { $_ } | Select-Object -First 1) }
            [pscustomobject]@{
                Guid = $guid; Name = [string]$entry.SelectSingleNode('Name')?.InnerText; ImageFile = $file; ImageIndex = $index; Edition = $edition; Language = $language
                EditionName = if ($edition) { [string]($script:RdtEditionNames[$edition] ?? $edition) } else { '' }
                LanguageName = if ($language) { Get-RdtLanguageName $language } else { '' }
            }
        })
    if ($found.Count -gt 1) { $found }
}

function Test-RdtImageChoicesClear {
    <# Whether edition and language alone tell the images apart. If not, the wizard lists the images by name. #>
    param([object[]]$Images)
    $keys = @($Images | ForEach-Object { if ($_.Edition -and $_.Language) { "$($_.Edition)|$($_.Language)" } } | Select-Object -Unique)
    $keys.Count -eq @($Images).Count
}

function Select-RdtImageChoice {
    <#
        The image the rules WindowsEdition and WindowsLanguage ask for, or the sequence's own without them. A language may be
        de-DE or de, an edition Enterprise or its name in the wizard. -Strict: throw when the sequence does not offer it.
    #>
    param([Parameter(Mandatory)][object[]]$Images, [Parameter(Mandatory)]$Variables, [switch]$Strict)
    $edition = (Get-RdtVariable $Variables 'WindowsEdition').Trim(); $language = (Get-RdtVariable $Variables 'WindowsLanguage').Trim()
    if (-not $edition -and -not $language) { return $Images[0] }
    # What only one of the two rules leaves open comes from the sequence's own image, when it can.
    $fits = @($Images | Where-Object {
            (-not $edition -or $edition -in $_.Edition, $_.EditionName) -and (-not $language -or $_.Language -ieq $language -or $_.Language -like "$language-*") } |
            Sort-Object -Stable { if ($_.Edition -eq $Images[0].Edition) { 0 } else { 1 } }, { if ($_.Language -eq $Images[0].Language) { 0 } else { 1 } })
    if ($fits.Count) { return $fits[0] }
    if ($Strict) {
        $offer = @($Images | ForEach-Object { if ($_.Edition -and $_.Language) { "$($_.EditionName) $($_.Language)" } else { $_.Name } }) -join ', '
        throw "The rules ask for Windows $("$edition $language".Trim()), but the task sequence does not offer it. It has: $offer."
    }
    $Images[0]
}

function Set-RdtImageChoice {
    <# The chosen image wins over OSGUID of the sequence and its steps, as a chosen edition does. Windows then speaks the language of the image. #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][string]$Guid, [Parameter(Mandatory)][string]$ImageIndex, [string]$Language)
    $Variables['OSGUID'] = $Guid; $Variables['RdtWizardOsGuid'] = $Guid
    $Variables['ImageIndex'] = $ImageIndex; $Variables['RdtWizardImageIndex'] = $ImageIndex
    if ($Language) { $Variables['UILanguage'] = $Language }
}

function Test-RdtImageChosen {
    <# Whether a default of the sequence named $Name must stay behind what the wizard or the rules chose. #>
    param([string]$Name, [Parameter(Mandatory)]$Variables)
    ($Name -eq 'ImageIndex' -and (Get-RdtVariable $Variables 'RdtWizardImageIndex')) -or ($Name -eq 'OSGUID' -and (Get-RdtVariable $Variables 'RdtWizardOsGuid'))
}

function Initialize-RdtImageChoice {
    <# Without an answer of the wizard: WindowsEdition and WindowsLanguage of the rules or the machine record choose. #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][string]$DeployRoot, [Parameter(Mandatory)][string]$TaskSequencePath, [string]$LogPath)
    if (Get-RdtVariable $Variables 'RdtWizardOsGuid') { return }
    if (-not (Get-RdtVariable $Variables 'WindowsEdition') -and -not (Get-RdtVariable $Variables 'WindowsLanguage')) { return }
    $images = @(Get-RdtImageChoices -DeployRoot $DeployRoot -Sequence (Import-RdtTaskSequence -Path $TaskSequencePath))
    if (-not $images.Count) { return }
    $chosen = Select-RdtImageChoice -Images $images -Variables $Variables -Strict
    Set-RdtImageChoice -Variables $Variables -Guid $chosen.Guid -ImageIndex $chosen.ImageIndex -Language $chosen.Language
    Write-RdtLog -Message "Windows image from the rules: $($chosen.Name)" -Path $LogPath
}

function Read-RdtImageChoice {
    <# The question of the console wizard. #>
    param([Parameter(Mandatory)][object[]]$Images, [Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][scriptblock]$Reader, [Parameter(Mandatory)][scriptblock]$Writer)
    $clear = Test-RdtImageChoicesClear $Images
    $default = [Array]::IndexOf($Images, (Select-RdtImageChoice -Images $Images -Variables $Variables)) + 1
    for ($i = 0; $i -lt $Images.Count; $i++) {
        & $Writer ('  {0,3}) {1}' -f ($i + 1), $(if ($clear) { "$($Images[$i].EditionName), $($Images[$i].LanguageName)" } else { $Images[$i].Name }))
    }
    while ($true) {
        $answer = ([string](& $Reader (Get-RdtText 'Windows image') "$default" $false)).Trim()
        $number = $default
        if (-not $answer -or ([int]::TryParse($answer, [ref]$number) -and $number -ge 1 -and $number -le $Images.Count)) { break }
        & $Writer "  $(Get-RdtText 'Select an available option for {0}.' (Get-RdtText 'Windows image'))"
    }
    $chosen = $Images[$number - 1]
    Set-RdtImageChoice -Variables $Variables -Guid $chosen.Guid -ImageIndex $chosen.ImageIndex -Language $chosen.Language
}

function New-RdtImagePicker {
    <#
        Windows edition and language under the list of task sequences. Returns the Panel for the page, Sync (the images of the
        selected sequence, and its ID) and Chosen. When edition and language do not tell the images apart, one list has their names.
    #>
    param($Variables)
    $combo = { param($name) $box = [Windows.Forms.ComboBox]@{ Name = $name; DropDownStyle = 'DropDownList'; Font = [Drawing.Font]::new((Get-RdtUiFontFamily), 11) }; Set-RdtUiCombo -Box $box; $box }
    $edition = & $combo 'windows-edition'; $language = & $combo 'windows-language'; $image = & $combo 'windows-image'
    $pair = New-RdtUiRow -Cells @((New-RdtUiCell -Caption (Get-RdtText 'Windows edition') -Frame (New-RdtUiFrame -Inner $edition)), (New-RdtUiCell -Caption (Get-RdtText 'Windows language') -Frame (New-RdtUiFrame -Inner $language)))
    $single = New-RdtUiRow -Cells @((New-RdtUiCell -Caption (Get-RdtText 'Windows image') -Frame (New-RdtUiFrame -Inner $image)))
    $panel = [Windows.Forms.Panel]@{ Name = 'image-choice'; Margin = '0,14,0,0'; Width = 600; Visible = $false; BackColor = Get-RdtUiColor Back }
    $panel.Controls.AddRange(@($pair, $single))
    $state = @{ Images = @(); Chosen = $null; BySequence = @{}; Sequence = ''; Busy = $false; Clear = $true; Editions = @(); Languages = @() }
    $place = {
        $row = if ($state.Clear) { $pair } else { $single }
        foreach ($other in $pair, $single) { if ($other -ne $row) { $other.Visible = $false } }
        $row.Visible = $true; $row.SetBounds(0, 0, $panel.Width, $row.Height)
        if ($panel.Height -ne $row.Height) { $panel.Height = $row.Height }
    }.GetNewClosure()
    $panel.Add_SizeChanged($place); $pair.Add_SizeChanged($place); $single.Add_SizeChanged($place)
    # Shows $state.Chosen: all editions, and the languages there are for this one.
    $show = {
        $state.Busy = $true
        try {
            if ($state.Clear) {
                $known = @{}
                $state.Editions = @(foreach ($entry in $state.Images) { if (-not $known[$entry.Edition]) { $known[$entry.Edition] = $true; $entry } })
                $state.Languages = @($state.Images | Where-Object Edition -EQ $state.Chosen.Edition)
                $edition.Items.Clear(); foreach ($entry in $state.Editions) { [void]$edition.Items.Add([string]$entry.EditionName) }
                $language.Items.Clear(); foreach ($entry in $state.Languages) { [void]$language.Items.Add([string]$entry.LanguageName) }
                $edition.SelectedIndex = [Array]::IndexOf(@($state.Editions.Edition), $state.Chosen.Edition)
                $language.SelectedIndex = [Array]::IndexOf(@($state.Languages.Language), $state.Chosen.Language)
            } else {
                $image.Items.Clear(); foreach ($entry in $state.Images) { [void]$image.Items.Add([string]$entry.Name) }
                $image.SelectedIndex = [Array]::IndexOf(@($state.Images.Guid), $state.Chosen.Guid)
            }
        } finally { $state.Busy = $false }
    }.GetNewClosure()
    $choose = { param($entry) $state.Chosen = $entry; $state.BySequence[$state.Sequence] = $entry; & $show }.GetNewClosure()
    $edition.Add_SelectedIndexChanged({
            if ($state.Busy -or $edition.SelectedIndex -lt 0) { return }
            # Another edition keeps the language, if there is one in it.
            $ofEdition = @($state.Images | Where-Object Edition -EQ $state.Editions[$edition.SelectedIndex].Edition)
            $same = $ofEdition | Where-Object Language -EQ $state.Chosen.Language | Select-Object -First 1
            & $choose $(if ($same) { $same } else { $ofEdition[0] })
        }.GetNewClosure())
    $language.Add_SelectedIndexChanged({ if (-not $state.Busy -and $language.SelectedIndex -ge 0) { & $choose $state.Languages[$language.SelectedIndex] } }.GetNewClosure())
    $image.Add_SelectedIndexChanged({ if (-not $state.Busy -and $image.SelectedIndex -ge 0) { & $choose $state.Images[$image.SelectedIndex] } }.GetNewClosure())
    $isClear = ${function:Test-RdtImageChoicesClear}; $select = ${function:Select-RdtImageChoice}
    $sync = { param([object[]]$Images, [string]$Sequence)
        $state.Images = @($Images | Where-Object { $_ }); $state.Sequence = $Sequence
        if ($state.Images.Count -lt 2) { $state.Chosen = $null; $panel.Visible = $false; return }
        $state.Clear = & $isClear $state.Images
        $state.Chosen = if ($state.BySequence.ContainsKey($Sequence)) { $state.BySequence[$Sequence] } else { & $select -Images $state.Images -Variables $Variables }
        & $show; & $place; $panel.Visible = $true
    }.GetNewClosure()
    [pscustomobject]@{ Panel = $panel; Sync = $sync; Chosen = { $state.Chosen }.GetNewClosure() }
}
