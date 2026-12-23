# Graphical wizard Install / Apps page: catalog details, ordered install list, time estimates, profile hygiene.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

function Format-RdtAppEstimate {
    <# Human-readable duration estimate for selected applications (e.g. "~12 min for 8 apps"). #>
    param([int]$Seconds, [int]$Count)
    if ($Count -le 0) { return '' }
    $label = Get-RdtText $(if ($Count -eq 1) { '{0} app' } else { '{0} apps' }) $Count
    if ($Seconds -le 0) { return $label }
    $dur = if ($Seconds -lt 60) { '< 1 min' } else { "~$([int][Math]::Ceiling($Seconds / 60.0)) min" }
    Get-RdtText '{0} for {1}' $dur, $label
}

function Format-RdtAppDetails {
    <# Multi-line metadata summary shown in the catalog details pane for the selected app. #>
    param($Item)
    if (-not $Item) { return Get-RdtText 'Select an application to inspect its command line, source, dependencies, and notes.' }
    $lines = [System.Collections.Generic.List[string]]::new()
    $head = [string]$Item.Label
    $est = 0
    if ($Item.PSObject.Properties['EstimatedSeconds']) { $est = [int]$Item.EstimatedSeconds }
    if ($est -gt 0) {
        $estText = if ($est -lt 60) { '< 1 min' } else { "~$([int][Math]::Ceiling($est / 60.0)) min" }
        $head += "  ($estText)"
    }
    $lines.Add($head)
    $cmd = [string]$Item.PSObject.Properties['CommandLine']?.Value
    if ($cmd) { $lines.Add((Get-RdtText 'Command: {0}' $cmd)) }
    $wingetId = [string]$Item.PSObject.Properties['WingetId']?.Value
    if ($wingetId) { $lines.Add((Get-RdtText 'winget ID: {0}' $wingetId)) }
    $src = [string]$Item.PSObject.Properties['Source']?.Value
    if ($src) { $lines.Add((Get-RdtText 'Source: {0}' $src)) }
    $deps = @($Item.PSObject.Properties['DependencyNames']?.Value | Where-Object { $_ })
    if (-not $deps.Count) { $deps = @($Item.PSObject.Properties['Dependencies']?.Value | Where-Object { $_ }) }
    if ($deps.Count) { $lines.Add((Get-RdtText 'Dependencies: {0}' ($deps -join ', '))) }
    $notes = [string]$Item.PSObject.Properties['Comments']?.Value
    if ($notes -and $notes -notlike 'winget:*') { $lines.Add((Get-RdtText 'Notes: {0}' $notes)) }
    return ($lines -join "`r`n")
}

function Move-RdtOrderedListItem {
    <# Move the entry at $Index by $Delta (-1 up, +1 down), returning the resulting index. #>
    param([Parameter(Mandatory)][AllowEmptyCollection()][Collections.Generic.List[string]]$List, [int]$Index, [int]$Delta)
    if ($List.Count -lt 2 -or $Index -lt 0 -or $Index -ge $List.Count) { return $Index }
    $target = [Math]::Max(0, [Math]::Min($List.Count - 1, $Index + $Delta))
    if ($target -eq $Index) { return $Index }
    $value = $List[$Index]
    $List.RemoveAt($Index)
    $List.Insert($target, $value)
    return $target
}

function Sync-RdtWizardAppOrder {
    <# Drop any manually selected app already delivered by the active customer profile, returning removed IDs. #>
    param([Parameter(Mandatory)][AllowEmptyCollection()][Collections.Generic.List[string]]$Order, [string[]]$ProfileIds = @())
    $inProfile = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($id in @($ProfileIds | Where-Object { $_ })) { [void]$inProfile.Add([string]$id) }
    $removed = [Collections.Generic.List[string]]::new()
    for ($i = $Order.Count - 1; $i -ge 0; $i--) {
        if ($inProfile.Contains($Order[$i])) {
            $removed.Insert(0, $Order[$i])
            $Order.RemoveAt($i)
        }
    }
    return @($removed)
}

function Add-RdtWizardAppsPage {
    <# Build the dual-list Install / Apps wizard page with details pane, move up/down ordering, estimates, and profile hygiene. #>
    param($Flow, $Wide, $Field, $State, $Font, $Style, $CatalogOf, $Colors)

    $items = @(foreach ($c in @($Field.Choices)) {
            $est = 0
            if ($c.PSObject.Properties['EstimatedSeconds']) { $est = [int]$c.EstimatedSeconds }
            elseif (-not ($c.PSObject.Properties['Bundle'] -and $c.Bundle)) { $est = 120 }
            [pscustomobject]@{
                Value            = [string]$c.Value
                Label            = [string]$c.Label
                Text             = Get-RdtWizardChoiceText $c
                Mandatory        = [bool]$c.PSObject.Properties['Mandatory']?.Value
                Enabled          = -not ($c.PSObject.Properties['Enabled'] -and -not $c.Enabled)
                CommandLine      = [string]$c.PSObject.Properties['CommandLine']?.Value
                WingetId         = [string]$c.PSObject.Properties['WingetId']?.Value
                Source           = [string]$c.PSObject.Properties['Source']?.Value
                Comments         = [string]$c.PSObject.Properties['Comments']?.Value
                Dependencies     = @($c.PSObject.Properties['Dependencies']?.Value | Where-Object { $_ })
                DependencyNames  = @($c.PSObject.Properties['DependencyNames']?.Value | Where-Object { $_ })
                EstimatedSeconds = $est
            }
        })
    $byId = [Collections.Generic.Dictionary[string, object]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($it in $items) { if ($it.Value -and -not $byId.ContainsKey($it.Value)) { $byId[$it.Value] = $it } }

    # Preserve exact saved order (excluding mandatory items, which always appear automatically).
    $order = [Collections.Generic.List[string]]::new()
    $hidden = [Collections.Generic.List[string]]::new()
    $seenInit = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($id in @($Field.Current | Where-Object { $_ })) {
        $s = [string]$id
        if (-not $seenInit.Add($s)) { continue }
        if ($byId.ContainsKey($s)) {
            if (-not $byId[$s].Mandatory) { $order.Add($s) }
        } else {
            $hidden.Add($s)
        }
    }

    $grid = [Windows.Forms.TableLayoutPanel]@{ ColumnCount = 3; RowCount = 5; Height = 490; Margin = '0,8,0,0' }
    foreach ($w in @(.47, 132, .53)) {
        [void]$grid.ColumnStyles.Add([Windows.Forms.ColumnStyle]::new($(if ($w -le 1) { 'Percent' } else { 'Absolute' }), $(if ($w -le 1) { 100 * $w } else { $w })))
    }
    foreach ($h in @(28, 38, 1, 22, 118)) {
        [void]$grid.RowStyles.Add([Windows.Forms.RowStyle]::new($(if ($h -eq 1) { 'Percent' } else { 'Absolute' }), $(if ($h -eq 1) { 100 } else { $h })))
    }

    $catalogHead = [Windows.Forms.Label]@{ Dock = 'Fill'; ForeColor = $Colors.Muted; Font = (& $Font 10 'Bold') }
    $pcHead = [Windows.Forms.Label]@{ Dock = 'Fill'; ForeColor = $Colors.Accent; Font = (& $Font 10 'Bold') }
    $search = [Windows.Forms.TextBox]@{ Dock = 'Fill'; PlaceholderText = Get-RdtText 'Search applications'; Name = "search-$($Field.Name)"; Font = (& $Font 11) }
    $hygiene = [Windows.Forms.Label]@{ Dock = 'Fill'; ForeColor = $Colors.Warn; Font = (& $Font 8.5); Text = '' }
    $catalog = [Windows.Forms.ListBox]@{ Dock = 'Fill'; IntegralHeight = $false; DisplayMember = 'Text'; SelectionMode = 'MultiExtended'; Font = (& $Font 10.5); Margin = '3,6,3,3' }
    $pc = [Windows.Forms.ListBox]@{ Dock = 'Fill'; IntegralHeight = $false; DisplayMember = 'Display'; SelectionMode = 'One'; Font = (& $Font 10.5); Margin = '3,6,3,3' }
    $detailsBox = [Windows.Forms.TextBox]@{
        Dock = 'Fill'; Multiline = $true; ReadOnly = $true; ScrollBars = 'Vertical'; WordWrap = $true
        BackColor = $Colors.Paper; ForeColor = $Colors.Ink; BorderStyle = 'FixedSingle'
        Font = (& $Font 9.5); Margin = '3,6,3,3'; Text = (Format-RdtAppDetails $null)
    }

    $buttons = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Fill'; FlowDirection = 'TopDown'; Padding = '10,48,0,0' }
    $add = [Windows.Forms.Button]@{ Text = "$(Get-RdtText 'Add')  $([char]0x203A)"; Width = 108; Height = 36; Font = (& $Font 10 'Bold'); Margin = '0,0,0,8' }
    $remove = [Windows.Forms.Button]@{ Text = "$([char]0x2039)  $(Get-RdtText 'Remove')"; Width = 108; Height = 36; Font = (& $Font 10); Margin = '0,0,0,18' }
    $moveUp = [Windows.Forms.Button]@{ Text = "$([char]0x25B2)  $(Get-RdtText 'Move up')"; Width = 108; Height = 34; Font = (& $Font 9.5); Margin = '0,0,0,8' }
    $moveDown = [Windows.Forms.Button]@{ Text = "$([char]0x25BC)  $(Get-RdtText 'Move down')"; Width = 108; Height = 34; Font = (& $Font 9.5) }
    Set-RdtUiButton -Button $add -Kind Primary
    Set-RdtUiButton -Button $remove
    Set-RdtUiButton -Button $moveUp
    Set-RdtUiButton -Button $moveDown
    $buttons.Controls.AddRange(@($add, $remove, $moveUp, $moveDown))
    & $Style $search; & $Style $catalog; & $Style $pc

    $brings = $State.Profile
    $bringsIds = $State.ProfileIds
    $summary = @{ Count = 0; Seconds = 0; Names = @() }
    $fmtDetails = ${function:Format-RdtAppDetails}
    $fmtEstimate = ${function:Format-RdtAppEstimate}
    $syncOrder = ${function:Sync-RdtWizardAppOrder}
    $moveItem = ${function:Move-RdtOrderedListItem}
    $say = ${function:Get-RdtText}

    $showItemDetails = {
        param($obj)
        if ($obj -and $obj.PSObject.Properties['Meta'] -and $obj.Meta) {
            $detailsBox.Text = & $fmtDetails $obj.Meta
        } elseif ($obj -and $obj.Value -and $byId.ContainsKey($obj.Value)) {
            $detailsBox.Text = & $fmtDetails $byId[$obj.Value]
        } else {
            $detailsBox.Text = & $fmtDetails $null
        }
    }.GetNewClosure()

    $refresh = {
        param([string]$KeepSelectedId = '')
        $profileIds = @(& $bringsIds | Where-Object { $_ })
        $profileNames = @(& $brings | Where-Object { $_ })
        $dropped = @(& $syncOrder -Order $order -ProfileIds $profileIds)
        if ($dropped.Count) {
            $hygiene.Text = & $say 'Dropped {0} app(s) already included in the selected customer profile.' $dropped.Count
        }

        $checkedSet = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($id in $order) { [void]$checkedSet.Add($id) }

        $catalog.BeginUpdate(); $catalog.Items.Clear()
        foreach ($i in & $CatalogOf -Items $items -Checked $checkedSet -InProfile $profileIds -Search $search.Text) {
            [void]$catalog.Items.Add($i)
        }
        $catalog.EndUpdate()
        $catalogHead.Text = "$(& $say 'Catalog')  $([char]0x00B7)  $(& $say '{0} applications' $catalog.Items.Count.ToString('N0', [cultureinfo]::InvariantCulture))"

        $pc.BeginUpdate(); $pc.Items.Clear()
        $totalSec = 0
        $allNames = [System.Collections.Generic.List[string]]::new()
        $seenDisplay = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        $reselect = -1
        for ($idx = 0; $idx -lt $order.Count; $idx++) {
            $id = $order[$idx]
            if (-not $byId.ContainsKey($id)) { continue }
            [void]$seenDisplay.Add($id)
            $meta = $byId[$id]
            $totalSec += $meta.EstimatedSeconds
            $allNames.Add($meta.Label)
            $estTag = if ($meta.EstimatedSeconds -gt 0) {
                if ($meta.EstimatedSeconds -lt 60) { ' (< 1m)' } else { " (~$([int][Math]::Ceiling($meta.EstimatedSeconds / 60.0))m)" }
            } else { '' }
            $row = [pscustomobject]@{
                Value    = $id
                Display  = "$($idx + 1). $($meta.Text)$estTag"
                Text     = $meta.Text
                Meta     = $meta
                Disabled = $false
                Editable = $true
            }
            [void]$pc.Items.Add($row)
            if ($KeepSelectedId -and $id -ieq $KeepSelectedId) { $reselect = $pc.Items.Count - 1 }
        }
        for ($p = 0; $p -lt $profileIds.Count; $p++) {
            $pidStr = [string]$profileIds[$p]
            if ((-not $pidStr) -or (-not $seenDisplay.Add($pidStr))) { continue }
            $pName = if ($p -lt $profileNames.Count) { [string]$profileNames[$p] } elseif ($byId.ContainsKey($pidStr)) { $byId[$pidStr].Label } else { $pidStr }
            $meta = if ($byId.ContainsKey($pidStr)) { $byId[$pidStr] } else { $null }
            if ($meta) { $totalSec += $meta.EstimatedSeconds }
            $allNames.Add($pName)
            $tag = if ($meta -and $meta.Mandatory) { 'required' } else { 'in profile' }
            [void]$pc.Items.Add([pscustomobject]@{ Value = $pidStr; Display = $pName; Text = $pName; Meta = $meta; Tag = & $say $tag; Disabled = $true; Editable = $false })
        }
        foreach ($m in @($items | Where-Object Mandatory)) {
            if (-not $seenDisplay.Add($m.Value)) { continue }
            $totalSec += $m.EstimatedSeconds
            $allNames.Add($m.Label)
            [void]$pc.Items.Add([pscustomobject]@{ Value = $m.Value; Display = $m.Text; Text = $m.Text; Meta = $m; Tag = & $say 'required'; Disabled = $true; Editable = $false })
        }
        if ($reselect -ge 0) { $pc.SelectedIndex = $reselect }
        $pc.EndUpdate()

        $summary.Count = $pc.Items.Count
        $summary.Seconds = $totalSec
        $summary.Names = @($allNames)
        $estText = & $fmtEstimate -Seconds $totalSec -Count $pc.Items.Count
        $pcHead.Text = if ($estText) { "$(& $say 'This PC')  $([char]0x00B7)  $estText" } else { "$(& $say 'This PC')  $([char]0x00B7)  $(& $say '{0} apps' 0)" }
        $hasSel = ($pc.SelectedItem -and $pc.SelectedItem.Editable)
        $moveUp.Enabled = $hasSel -and $pc.SelectedIndex -gt 0
        $moveDown.Enabled = $hasSel -and $pc.SelectedIndex -lt ($order.Count - 1)
    }.GetNewClosure()

    $updateMoveButtons = {
        $sel = $pc.SelectedItem
        $ok = ($sel -and $sel.Editable)
        $moveUp.Enabled = $ok -and $pc.SelectedIndex -gt 0
        $moveDown.Enabled = $ok -and $pc.SelectedIndex -lt ($order.Count - 1)
        & $showItemDetails $sel
    }.GetNewClosure()

    $addSelected = {
        foreach ($i in @($catalog.SelectedItems)) {
            if ($i.Value -and -not ($order | Where-Object { $_ -ieq $i.Value })) { $order.Add($i.Value) }
        }
        $hygiene.Text = ''
        & $refresh
    }.GetNewClosure()

    $removeSelected = {
        $sel = $pc.SelectedItem
        if ($sel -and $sel.Editable -and $sel.Value) {
            for ($k = $order.Count - 1; $k -ge 0; $k--) {
                if ($order[$k] -ieq $sel.Value) { $order.RemoveAt($k) }
            }
            $hygiene.Text = ''
            & $refresh
        }
    }.GetNewClosure()

    $shiftSelected = {
        param([int]$delta)
        $sel = $pc.SelectedItem
        if (-not ($sel -and $sel.Editable)) { return }
        $idx = $pc.SelectedIndex
        $null = & $moveItem -List $order -Index $idx -Delta $delta
        & $refresh -KeepSelectedId $sel.Value
    }.GetNewClosure()

    $add.Add_Click($addSelected)
    $remove.Add_Click($removeSelected)
    $moveUp.Add_Click({ & $shiftSelected -1 }.GetNewClosure())
    $moveDown.Add_Click({ & $shiftSelected 1 }.GetNewClosure())
    $catalog.Add_DoubleClick($addSelected)
    $pc.Add_DoubleClick($removeSelected)
    $catalog.Add_SelectedIndexChanged({ & $showItemDetails $catalog.SelectedItem }.GetNewClosure())
    $pc.Add_SelectedIndexChanged($updateMoveButtons)
    $search.Add_TextChanged({ & $refresh }.GetNewClosure())

    $grid.Controls.Add($catalogHead, 0, 0)
    $grid.Controls.Add($pcHead, 2, 0)
    $grid.Controls.Add($search, 0, 1)
    $grid.Controls.Add($hygiene, 2, 1)
    $grid.Controls.Add($catalog, 0, 2)
    $grid.Controls.Add($buttons, 1, 2)
    $grid.SetRowSpan($buttons, 3)
    $grid.Controls.Add($pc, 2, 2)
    $grid.SetRowSpan($pc, 3)
    $grid.Controls.Add(([Windows.Forms.Label]@{ Text = (Get-RdtText 'Details').ToUpperInvariant(); Dock = 'Fill'; ForeColor = $Colors.Muted; Font = (& $Font 8.5 'Bold'); Padding = '2,4,0,0' }), 0, 3)
    $grid.Controls.Add($detailsBox, 0, 4)

    $Flow.Controls.Add($grid)
    $Wide.Add($grid)
    $State.AppSummary = {
        [pscustomobject]@{ Count = $summary.Count; Seconds = $summary.Seconds; Names = @($summary.Names) }
    }.GetNewClosure()
    $State.AppById = $byId

    return [pscustomobject]@{
        Refresh = $refresh
        Read    = { @($order) + @($hidden) }.GetNewClosure()
    }
}
