# Disk and profile choices used by both variants of the deployment wizard.

function Get-RdtProfileApplicationNames {
    <# The applications a profile installs, in install order: their preview text, or with -Ids their application IDs. #>
    param($Bundle, [hashtable]$Catalog, [switch]$Ids)
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    [void]$seen.Add($Bundle.Value)
    $visit = { param($Bundle)
        foreach ($id in $Bundle.Dependencies) {
            if (-not $seen.Add($id)) { continue }
            $app = $Catalog[$id]
            if (-not $app) { if ($Ids) { $id } else { "$id [missing]" } }
            else {
                if ($app.Enabled -and $app.Dependencies.Count) { & $visit $app }
                if (-not $app.Bundle -or -not $app.Enabled) { if ($Ids) { $app.Value } else { Get-RdtWizardChoiceText $app } }
            }
        }
    }
    & $visit $Bundle
}

function Get-RdtWizardDiskTargets {
    param($Variables, $Disks)
    $root = Get-RdtVariable $Variables 'DeployRoot'
    $media = Get-RdtVariable $Variables 'ResourceRoot'
    $allowUsb = (Get-RdtVariable $Variables 'OSDAllowUsbDisk') -ieq 'YES'
    $requested = Get-RdtRequestedDiskIndex $Variables
    $choices = @(foreach ($disk in $Disks | Where-Object { $null -ne $_.Index }) {
            $preview = @(Get-RdtDiskPreview $disk | ForEach-Object { Get-RdtText $_ })
            $reason = Test-RdtPartitionTarget -DiskIndex $disk.Index -Disks $Disks -DeployRoot $root -ResourceRoot $media -AllowUsb:$allowUsb
            [pscustomobject]@{ Value = [string]$disk.Index; Label = $preview[0]; Note = @($preview | Select-Object -Skip 1 | ForEach-Object { $_.Trim() } | Where-Object { -not $_.StartsWith('\\?\') }) -join "  $([char]0x00B7)  "; Details = $preview; DisabledReason = $reason
                Default = [string]$disk.Index -eq $requested; Identity = $disk.PSObject.Properties['Identity']?.Value }
        })
    if ($requested) { $choices = @($choices | Sort-Object -Stable { $_.Value -ne $requested }) }
    if (-not $choices.Count) { $choices = @([pscustomobject]@{ Value = ''; Label = Get-RdtText 'No target disk'; Details = @(); DisabledReason = 'No disks could be inventoried.' }) }
    $notice = @(foreach ($disk in $Disks) {
            foreach ($volume in $disk.Volumes | Where-Object Locked) {
                $location = if ($null -ne $disk.Index) { Get-RdtText 'disk {0}' $disk.Index } else { Get-RdtText 'unknown disk' }
                Get-RdtText 'BitLocker locked: {0} ({1})' $volume.Name, $location
            }
        })
    [pscustomobject]@{ Choices = $choices; Notice = $notice }
}

function Format-RdtRequirementChecks {
    <# Render target requirement checks as ✓/✗ lines, appending any extra reason not already covered. #>
    param([object[]]$Checks = @(), [string[]]$Reasons = @())
    $lines = [System.Collections.Generic.List[string]]::new()
    $covered = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($c in @($Checks | Where-Object { $_ })) {
        $mark = if ($c.Ok) { [char]0x2713 } else { [char]0x2717 }
        $detail = [string]$c.Detail
        $lines.Add("$mark $(Get-RdtText $c.Name): $(Get-RdtText $detail)")
        if ($detail) { [void]$covered.Add($detail) }
    }
    foreach ($r in @($Reasons | Where-Object { $_ })) {
        if (-not $covered.Contains([string]$r)) { $lines.Add("$([char]0x2717) $(Get-RdtText $r)") }
    }
    return @($lines)
}

function Add-RdtWizardChoiceList {
    param($Flow, $Field, [hashtable]$Read, $Variables)
    $toItem = {
        param($c, [bool]$forceDisabled)
        $reason = [string]$c.PSObject.Properties['DisabledReason']?.Value
        $details = @($c.PSObject.Properties['Details']?.Value | Where-Object { $_ })
        $checks = @($c.PSObject.Properties['Checks']?.Value | Where-Object { $_ })
        if (-not $details.Count -and $checks.Count) {
            $details = @(Format-RdtRequirementChecks -Checks $checks -Reasons $(if ($reason) { @($reason) } else { @() }))
        }
        [pscustomobject]@{
            Value      = [string]$c.Value
            Name       = [string]$c.Label
            Text       = Get-RdtWizardChoiceText $c
            # What the row shows: a disabled one says why instead of what it is.
            Title      = [string]($c.PSObject.Properties['Title']?.Value ?? $c.Label)
            Note       = if ($reason) { Get-RdtText $reason } else { [string]$c.PSObject.Properties['Note']?.Value }
            Tag        = [string]$c.PSObject.Properties['Tag']?.Value
            Disabled   = ($forceDisabled -or [bool]$reason)
            Reason     = Get-RdtText $reason
            Details    = $details
            Default    = [bool]$c.PSObject.Properties['Default']?.Value
            Editions   = @($c.PSObject.Properties['Editions']?.Value | Where-Object { $_ })
            ImageIndex = [string]($c.PSObject.Properties['ImageIndex']?.Value ?? '1')
            Images     = @($c.PSObject.Properties['Images']?.Value | Where-Object { $_ })
        }
    }
    $items = @($Field.Choices | ForEach-Object { & $toItem $_ $false })
    $disabledItems = @($Field.PSObject.Properties['DisabledChoices']?.Value | Where-Object { $_ } | ForEach-Object { & $toItem $_ $true })

    $filter = [Windows.Forms.TextBox]@{ PlaceholderText = Get-RdtText $(if ($Field.Name -eq 'TaskSequenceID') { 'Search task sequences' } else { 'Type to filter...' }); Name = "filter-$($Field.Name)"; Font = [Drawing.Font]::new((Get-RdtUiFontFamily), 11) }
    # A PC has few disks: a search would only be in the way there.
    if ($Field.Name -ne 'OSDTargetDiskIndex') {
        $filterFrame = New-RdtUiFrame -Inner $filter -Icon ([string][char]0xE721)
        $filterFrame.Margin = '0,0,0,10'
        $Flow.Controls.Add($filterFrame)
    }

    $showDisabledBox = $null
    if ($disabledItems.Count) {
        $showDisabledBox = [Windows.Forms.CheckBox]@{
            Text      = Get-RdtText 'Show disabled ({0})' $disabledItems.Count
            AutoSize  = $true
            ForeColor = Get-RdtUiColor Muted
            Margin    = '0,0,0,8'
        }
        $Flow.Controls.Add($showDisabledBox)
    }

    # Disabled choices are grey, the selection is a tinted row. As high as its rows, up to eight of them.
    $list = [Windows.Forms.ListBox]@{ DisplayMember = 'Text'; Font = [Drawing.Font]::new((Get-RdtUiFontFamily), 10.5) }
    Set-RdtUiChoiceList -List $list
    $listFrame = New-RdtUiListScroll -List $list
    $listFrame.Height = $list.ItemHeight * [Math]::Max(1, [Math]::Min(8, $items.Count + $disabledItems.Count)) + 2
    $details = if ($Field.Name -eq 'TaskSequenceID') { New-RdtUiFacts -Good (Get-RdtText 'This PC fits') -Bad (Get-RdtText 'This PC does not fit') } else { New-RdtUiFacts }

    $editionLabel = $null
    $editionBox = $null
    $picker = if ($Field.Name -eq 'TaskSequenceID') { New-RdtImagePicker -Variables $Variables }
    $editionValues = @{ List = @(); Selected = ''; Active = $false; ByTs = @{}; LastTs = ''; Syncing = $false }
    $getVar = ${function:Get-RdtVariable}
    if ($Field.Name -eq 'TaskSequenceID') {
        $editionBox = [Windows.Forms.ComboBox]@{ DropDownStyle = 'DropDownList'; Font = [Drawing.Font]::new((Get-RdtUiFontFamily), 11) }
        Set-RdtUiCombo -Box $editionBox
        $editionLabel = New-RdtUiCell -Caption (Get-RdtText 'Image edition') -Frame (New-RdtUiFrame -Inner $editionBox)
        $editionLabel.Name = 'edition'; $editionLabel.Margin = '0,14,0,0'; $editionLabel.Visible = $false
        $editionBox.Add_SelectedIndexChanged({
                if ($editionBox.SelectedIndex -ge 0 -and $editionBox.SelectedIndex -lt $editionValues.List.Count) {
                    $editionValues.Selected = [string]$editionValues.List[$editionBox.SelectedIndex]
                    if (-not $editionValues.Syncing -and $editionValues.LastTs) {
                        $editionValues.ByTs[$editionValues.LastTs] = $editionValues.Selected
                    }
                }
            }.GetNewClosure())
        if ($null -ne $Read) {
            $Read['ImageIndex'] = { $chosen = & $picker.Chosen; if ($chosen) { $chosen.ImageIndex } elseif ($editionValues.Active -and $editionValues.Selected) { $editionValues.Selected } else { '' } }.GetNewClosure()
            $Read['OSGUID'] = { $chosen = & $picker.Chosen; if ($chosen) { $chosen.Guid } else { '' } }.GetNewClosure()
            $Read['WindowsLanguage'] = { $chosen = & $picker.Chosen; if ($chosen) { $chosen.Language } else { '' } }.GetNewClosure()
        }
    }

    $syncEditions = {
        param($item)
        if (-not $editionBox) { return }
        $tsId = if ($item) { [string]$item.Value } else { '' }
        & $picker.Sync $(if ($item) { $item.Images } else { @() }) $tsId
        $editionValues.LastTs = $tsId
        $editionValues.Syncing = $true
        try {
            if ($item -and $item.Images.Count -lt 2 -and $item.Editions.Count -gt 1) {
                $editionValues.Active = $true
                $editionBox.BeginUpdate()
                $editionBox.Items.Clear()
                $editionValues.List = @()
                $want = if ($tsId -and $editionValues.ByTs.ContainsKey($tsId)) {
                    [string]$editionValues.ByTs[$tsId]
                } elseif ($Variables -and (& $getVar $Variables 'ImageIndex')) {
                    [string](& $getVar $Variables 'ImageIndex')
                } else {
                    [string]$item.ImageIndex
                }
                $hit = 0
                for ($i = 0; $i -lt $item.Editions.Count; $i++) {
                    $ed = $item.Editions[$i]
                    $editionValues.List += [string]$ed.Index
                    [void]$editionBox.Items.Add("$($ed.Index) $([char]0x00B7) $($ed.Name)")
                    if ([string]$ed.Index -eq $want) { $hit = $i }
                }
                $editionBox.SelectedIndex = $hit
                $editionValues.Selected = [string]$editionValues.List[$hit]
                $editionBox.EndUpdate()
                $editionLabel.Visible = $true
            } else {
                $editionValues.Active = $false
                $editionLabel.Visible = $false
                $editionValues.List = @()
                $editionValues.Selected = if ($item) { [string]$item.ImageIndex } else { '' }
            }
        } finally {
            $editionValues.Syncing = $false
        }
    }.GetNewClosure()

    $selected = @{ Value = [string]$Field.Current }
    $needsExplicitChoice = $Field.Name -eq 'OSDTargetDiskIndex' -and @($items | Where-Object { -not $_.Disabled }).Count -gt 1
    $list.Add_SelectedIndexChanged({
            $item = $list.SelectedItem
            if (-not $item) {
                $details.Visible = $false
                & $syncEditions $null
                return
            }
            if (-not $item.Disabled) { $selected.Value = $item.Value }
            $lines = [System.Collections.Generic.List[string]]::new()
            if ($item.Details.Count) {
                foreach ($dl in $item.Details) { $lines.Add([string]$dl) }
            } elseif ($item.Disabled -and $item.Text) {
                $lines.Add([string]$item.Text)
            }
            if ($item.Disabled -and $item.Reason -and -not ($lines | Where-Object { $_ -like "*$($item.Reason)*" })) {
                $lines.Insert(0, "$([char]0x2717) $($item.Reason)")
            }
            # The row of a disk names its volumes already, as long as there are few. One without a letter stands only here.
            $details.Text = if ($Field.Name -eq 'OSDTargetDiskIndex' -and -not $item.Disabled -and $item.Details.Count -le 3 -and -not ($item.Details -like '*\\[?]\*')) { '' } else { $lines -join "`r`n" }
            $details.Visible = [bool]$details.Text
            & $syncEditions $item
        }.GetNewClosure())

    $fill = { param($text)
        $pool = @($items)
        if ($showDisabledBox -and $showDisabledBox.Checked) { $pool += @($disabledItems) }
        $list.BeginUpdate()
        $list.Items.Clear()
        foreach ($item in $pool) {
            if (-not $text -or $item.Text.IndexOf($text, [StringComparison]::CurrentCultureIgnoreCase) -ge 0) { [void]$list.Items.Add($item) }
        }
        $selectedIndex = -1
        for ($i = 0; $i -lt $list.Items.Count; $i++) {
            if ($list.Items[$i].Disabled) { continue }
            if ($list.Items[$i].Value -eq $selected.Value) { $selectedIndex = $i; break }
            if ($selectedIndex -eq -1 -and -not $text -and ($list.Items[$i].Default -or -not $needsExplicitChoice)) { $selectedIndex = $i }
        }
        $list.SelectedIndex = $selectedIndex
        $list.EndUpdate()
    }.GetNewClosure()

    $filter.Add_TextChanged({ & $fill $filter.Text }.GetNewClosure())
    $list.Add_KeyPress({
            param($s, $e)
            if ($e.KeyChar -eq [char]8) {
                if ($filter.Text.Length -gt 0) { $filter.Text = $filter.Text.Substring(0, $filter.Text.Length - 1) }
                $e.Handled = $true
            } elseif (-not [char]::IsControl($e.KeyChar)) {
                $filter.Text += $e.KeyChar
                $filter.SelectionStart = $filter.Text.Length
                $e.Handled = $true
            }
        }.GetNewClosure())
    if ($showDisabledBox) {
        $showDisabledBox.Add_CheckedChanged({ & $fill $filter.Text }.GetNewClosure())
    }

    $Flow.Controls.Add($listFrame)
    # The keyboard starts in the list; what is typed there goes to the search.
    if ($Field.Name -ne 'OSDTargetDiskIndex') { $filterFrame.TabIndex = 999 }
    $Flow.Controls.Add($details)
    if ($editionLabel) { $Flow.Controls.Add($editionLabel) }
    if ($picker) { $Flow.Controls.Add($picker.Panel) }
    & $fill ''
    return { if ($list.SelectedItem -and $list.SelectedItem.Disabled) { $list.SelectedItem.Value } else { $selected.Value } }.GetNewClosure()
}
