# Graphical deployment wizard: sidebar steps, customer combo box, application transfer. Part of the Rdt module.

function Get-RdtWizardPageGroups {
    <#
        The sidebar pages over the wizard panes: Windows, This PC, Customer and
        Apps, then every other pane on a page of its own, so no pane is lost.
    #>
    param([object[]]$Model)
    $byPane = @{}
    foreach ($p in $Model) { $byPane[$p.Id] = $p }
    $grouped = 'SelectTaskSequence', 'ComputerName', 'DiskTarget', 'Drivers', 'SelectLanguageUI', 'ApplicationSelection'
    $of = { param([string[]]$Ids) @(foreach ($id in $Ids) { if ($byPane[$id]) { $byPane[$id].Fields } }) }
    $apps = & $of 'ApplicationSelection'
    $pages = @(
        [pscustomobject]@{ Title = 'Windows'; Subtitle = 'Pick the operating system for this PC.'; Fields = @(& $of 'SelectTaskSequence') }
        [pscustomobject]@{ Title = 'This PC'; Subtitle = 'Name it, and choose what was not detected.'; Fields = @(& $of 'ComputerName', 'Drivers', 'DiskTarget', 'SelectLanguageUI') }
        [pscustomobject]@{ Title = 'Customer'; Subtitle = 'Select the customer profiles to install.'; Fields = @($apps | Where-Object Name -EQ 'ApplicationProfile') }
        [pscustomobject]@{ Title = 'Apps'; Subtitle = 'Add single applications from the catalog.'; Fields = @($apps | Where-Object Name -NE 'ApplicationProfile') }
        foreach ($p in $Model | Where-Object { $_.Id -notin $grouped }) { [pscustomobject]@{ Title = $p.Title; Subtitle = ''; Fields = @($p.Fields) } }
    )
    @($pages | Where-Object { $_.Fields.Count })
}

function Get-RdtWizardCatalog {
    <# What the apps page offers to add: enabled, not required, not chosen yet, not already in the customer profile, matching the search. #>
    param([object[]]$Items, [object]$Checked, [string[]]$InProfile, [string]$Search)
    # InProfile holds application IDs: two applications may share a name, and the profile preview text carries markers.
    if ($Checked -is [Collections.Generic.HashSet[string]]) {
        $chosen = $Checked
    } else {
        $chosen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($id in @($Checked | Where-Object { $_ })) { [void]$chosen.Add([string]$id) }
    }
    @($Items | Where-Object {
            $_.Enabled -and -not $_.Mandatory -and -not $chosen.Contains($_.Value) -and $_.Value -notin $InProfile -and
            (-not $Search -or $_.Text.IndexOf($Search, [StringComparison]::CurrentCultureIgnoreCase) -ge 0) })
}

function ConvertTo-RdtWizardProfileChoices {
    <# The customer list entries: value, label, the preview lines and the application IDs the profile brings (kept out of the catalog). #>
    param([object[]]$Choices)
    @($Choices | ForEach-Object { [pscustomobject]@{ Value = [string]$_.Value; Label = [string]$_.Label
            Title = [string]$_.Label; Tag = Get-RdtText '{0} apps' @($_.PSObject.Properties['Members']?.Value | Where-Object { $_ }).Count
            Details = @($_.PSObject.Properties['Details']?.Value | Where-Object { $_ }); Members = @($_.PSObject.Properties['Members']?.Value | Where-Object { $_ }) } })
}

function Show-RdtWizardForm {
    <#
        .SYNOPSIS
            Windows Forms version of Invoke-RdtWizard over the same panes.
        .DESCRIPTION
            Full screen in Windows PE, a window with its own title bar elsewhere.
            A sidebar lists the pages; Back/Next move through them, an optional
            read-only Review page precedes Deploy, and Cancel asks before
            discarding answers. -PassThru returns the built form unshown.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Panes, [switch]$PassThru)

    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $model = @(Get-RdtWizardFormModel -Variables $Variables -Panes $Panes)
    $pages = [System.Collections.Generic.List[object]]::new()
    foreach ($pg in @(Get-RdtWizardPageGroups -Model $model)) { $pages.Add($pg) }
    $includeReview = -not (Test-RdtYes $Variables 'SkipSummary')
    if ($includeReview) {
        $pages.Add([pscustomobject]@{ Title = 'Review'; Subtitle = 'Check your answers before deployment begins.'; Fields = @(); IsReview = $true })
    }
    # Closures lose module scope: take the module functions they need along.
    $say = ${function:Get-RdtText}
    foreach ($pg in $pages) { $pg.Title = Get-RdtText $pg.Title; $pg.Subtitle = Get-RdtText $pg.Subtitle }
    $apply = ${function:Set-RdtWizardAnswers}
    $validate = ${function:Test-RdtWizardValue}
    $catalogOf = ${function:Get-RdtWizardCatalog}
    $reviewLinesOf = ${function:Get-RdtWizardReviewLines}
    $netRead = ${function:Get-RdtNetworkStatus}; $netFormat = ${function:Format-RdtNetworkStatus}
    $networkOf = { & $netFormat -Status @(& $netRead) }.GetNewClosure()
    $brand = $script:RdtUiBrand
    $logo = Get-RdtUiLogo
    $colors = @{}; foreach ($n in 'Ink', 'Muted', 'Soft', 'Accent', 'Paper', 'Line', 'Warn', 'Danger') { $colors[$n] = Get-RdtUiColor $n }
    $ink = $colors.Ink; $muted = $colors.Muted; $accent = $colors.Accent; $paper = $colors.Paper; $danger = $colors.Danger
    $regular = Get-RdtUiFontFamily
    $font = { param($size, $style = 'Regular') [Drawing.Font]::new($(if ($style -eq 'Regular') { $regular } else { 'Segoe UI' }), [float]$size, [Drawing.FontStyle]$style) }.GetNewClosure()
    $area = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    # Its own title bar replaces the system frame, which WinPE draws in the basic Windows 7 look.
    $form = [Windows.Forms.Form]@{ Text = 'RDT Setup'; BackColor = Get-RdtUiColor Back; ForeColor = $ink; Font = (& $font 10); TopMost = $true; FormBorderStyle = 'None'; KeyPreview = $true
        StartPosition = 'CenterScreen'; Size = [Drawing.Size]::new([Math]::Min(1280, $area.Width), [Math]::Min(860, $area.Height)) }
    # Windows PE has nothing beside the wizard, and a small screen no room: there it takes the whole screen. A window gets a thin frame.
    $full = (Get-RdtCurrentPhase) -eq 'WinPE' -or $area.Width -le 1280 -or $area.Height -le 860
    if ($full) { $form.WindowState = 'Maximized' }
    else {
        $form.Padding = '1,1,1,1'; $frame = Get-RdtUiColor Line
        $form.Add_Paint({ param($s, $e) $p = [Drawing.Pen]::new($frame); try { $e.Graphics.DrawRectangle($p, 0, 0, $s.Width - 1, $s.Height - 1) } finally { $p.Dispose() } }.GetNewClosure())
    }
    # The progress screen is TopMost too; the wizard must still come out above it.
    $form.Add_Shown({ $this.Activate() })
    # Small fields wait here for their neighbours, to stand side by side.
    $cells = [Collections.Generic.List[Windows.Forms.Panel]]::new()
    $endRow = { if ($cells.Count) { $row = New-RdtUiRow -Cells $cells.ToArray(); $flow.Controls.Add($row); $wide.Add($row); $cells.Clear() } }
    $read = @{}  # field name -> scriptblock returning the answer
    $shown = @{}  # page index -> scriptblock run when the page opens
    $state = @{ Page = 0; Visited = 0; Profile = { '' }; ProfileIds = { @() }; Network = @(& $networkOf); Armed = $null; CancelArmed = $false; ArmedAt = [datetime]::MinValue; AppById = @{} }
    $allFields = @($model | ForEach-Object Fields)
    $tsChoicesAll = @($allFields | Where-Object Name -EQ 'TaskSequenceID' | ForEach-Object Choices)
    $diskChoicesAll = @($allFields | Where-Object Name -EQ 'OSDTargetDiskIndex' | ForEach-Object Choices)
    $profileChoicesAll = @()

    $contents = [System.Collections.Generic.List[object]]::new()
    for ($pageIdx = 0; $pageIdx -lt $pages.Count; $pageIdx++) {
        $page = $pages[$pageIdx]
        if ($page.PSObject.Properties['IsReview']?.Value) {
            $rev = Add-RdtWizardReviewPage -Font $font -Colors $colors
            $shown[$pageIdx] = {
                $ans = @{}; foreach ($k in $read.Keys) { $ans[$k] = & $read[$k] }
                $lines = @(& $reviewLinesOf -Pages $pages -Answers $ans -Variables $Variables -AppById $state.AppById -DiskChoices $diskChoicesAll -ProfileChoices $profileChoicesAll -TaskSequenceChoices $tsChoicesAll)
                & $rev.Render $lines
            }.GetNewClosure()
            $contents.Add($rev.Panel)
            continue
        }
        $flow = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Fill'; FlowDirection = 'TopDown'; WrapContents = $false; BackColor = $form.BackColor }
        $wide = [Collections.Generic.List[object]]::new()  # controls that follow the page width
        foreach ($f in $page.Fields) {
            if ($f.Name -eq 'ApplicationProfile') {
                $choices = @(ConvertTo-RdtWizardProfileChoices -Choices $f.Choices | Where-Object Value)
                # What the rules preselect comes first.
                $before = Split-RdtApplicationProfiles ([string]$f.Current)
                $choices = @($choices | Where-Object Value -In $before) + @($choices | Where-Object Value -NotIn $before)
                $profileChoicesAll = $choices
                $search = [Windows.Forms.TextBox]@{ PlaceholderText = Get-RdtText 'Search {0} customers' $choices.Count; Name = 'search-ApplicationProfile'; Font = (& $font 11) }
                $list = [Windows.Forms.ListBox]@{ Name = 'select-ApplicationProfile'; DisplayMember = 'Label'; Font = (& $font 10.5) }
                $about = New-RdtUiText -Size 10.5
                $preview = $about.Label
                $picked = @{ Values = @(Split-RdtApplicationProfiles ([string]$f.Current) | Where-Object { $_ -in $choices.Value }) }
                $list.Tag = $picked
                Set-RdtUiChoiceList -List $list -RowHeight 40 -Checked { param($item) $item.Value -in $picked.Values }.GetNewClosure()
                $selected = {
                    foreach ($id in $picked.Values) { $choices | Where-Object Value -EQ $id | Select-Object -First 1 }
                }.GetNewClosure()
                $show = {
                    $profiles = @(& $selected)
                    if ($profiles.Count) {
                        $details = @($profiles | ForEach-Object Details | Select-Object -Unique)
                        $labels = $profiles.Label -join ', '
                        $preview.Text = "$labels`r`n$(& $say 'Selected profiles include {0} applications:' $details.Count)`r`n`r`n  " + ($details -join "`r`n  ")
                    } else { $preview.Text = & $say 'No customer profile: only the applications chosen next are installed.' }
                }.GetNewClosure()
                $fill = { param($text)
                    $list.BeginUpdate()
                    try {
                        $list.Items.Clear()
                        foreach ($choice in $choices) {
                            if (!$text -or $choice.Label.IndexOf($text, [StringComparison]::CurrentCultureIgnoreCase) -ge 0) { [void]$list.Items.Add($choice) }
                        }
                    } finally { $list.EndUpdate() }
                }.GetNewClosure()
                $toggle = { param([int]$index)
                    if ($index -lt 0 -or $index -ge $list.Items.Count) { return }
                    $id = $list.Items[$index].Value
                    $picked.Values = @(if ($id -in $picked.Values) { $picked.Values | Where-Object { $_ -ne $id } } else { $picked.Values; $id })
                    $list.Invalidate(); & $show
                }.GetNewClosure()
                $search.Add_TextChanged({ & $fill $search.Text }.GetNewClosure())
                # A second click soon after the first one comes as a double click, but still is one: MouseDown gets both.
                $list.Add_MouseDown({ param($s, $e)
                        $index = $s.IndexFromPoint($e.Location)
                        if ($e.Button -eq 'Left' -and $index -ge 0 -and $s.GetItemRectangle($index).Contains($e.Location)) { & $toggle $index } }.GetNewClosure())
                $list.Add_KeyDown({ param($s, $e) if ($e.KeyCode -eq 'Space') { & $toggle $s.SelectedIndex; $e.Handled = $true; $e.SuppressKeyPress = $true } }.GetNewClosure())
                & $fill ''; & $show
                $grid = [Windows.Forms.TableLayoutPanel]@{ ColumnCount = 2; RowCount = 3; Height = 470; Margin = '0,0,0,0' }
                foreach ($w in 55, 45) { [void]$grid.ColumnStyles.Add([Windows.Forms.ColumnStyle]::new('Percent', $w)) }
                foreach ($h in 28, 48) { [void]$grid.RowStyles.Add([Windows.Forms.RowStyle]::new('Absolute', $h)) }
                [void]$grid.RowStyles.Add([Windows.Forms.RowStyle]::new('Percent', 100))
                $searchFrame = New-RdtUiFrame -Inner $search -Icon ([string][char]0xE721); $searchFrame.Dock = 'Fill'; $searchFrame.Margin = '0,0,0,10'
                $listFrame = New-RdtUiListScroll -List $list; $listFrame.Dock = 'Fill'
                $about.Panel.Dock = 'Fill'; $about.Panel.Margin = '20,0,0,0'
                $heads = (New-RdtUiCaption -Text (Get-RdtText 'Customer profiles')), (New-RdtUiCaption -Text (Get-RdtText 'Applications'))
                foreach ($h in $heads) { $h.Dock = 'Fill' }; $heads[1].Margin = '20,0,0,0'
                $grid.Controls.Add($heads[0], 0, 0); $grid.Controls.Add($heads[1], 1, 0)
                $grid.Controls.Add($searchFrame, 0, 1); $grid.Controls.Add($listFrame, 0, 2); $grid.Controls.Add($about.Panel, 1, 1); $grid.SetRowSpan($about.Panel, 2)
                $flow.Controls.Add($grid); $wide.Add($grid)
                $read[$f.Name] = { $picked.Values -join ',' }.GetNewClosure()
                $state.Profile = { & $selected | ForEach-Object Details | Select-Object -Unique }.GetNewClosure()
                $state.ProfileIds = { & $selected | ForEach-Object Members | Select-Object -Unique }.GetNewClosure()
                continue
            }
            if ($f.Kind -eq 'CheckList') {
                $appsPage = Add-RdtWizardAppsPage -Flow $flow -Wide $wide -Field $f -State $state -Font $font -CatalogOf $catalogOf -Colors $colors
                $shown[$pageIdx] = $appsPage.Refresh
                $read[$f.Name] = $appsPage.Read
                continue
            }
            switch ($f.Kind) {
                'ChoiceList' {
                    & $endRow
                    # The page about Windows says what its list is for.
                    if ($f.Name -ne 'TaskSequenceID') { $name = New-RdtUiCaption -Text $f.Prompt; $flow.Controls.Add($name); $wide.Add($name) }
                    if ($f.Notice) { $flow.Controls.Add([Windows.Forms.Label]@{ Text = $f.Notice -join "`r`n"; AutoSize = $true; ForeColor = $colors.Warn; Margin = '0,0,0,6' }) }
                    $before = $flow.Controls.Count
                    $read[$f.Name] = Add-RdtWizardChoiceList -Flow $flow -Field $f -Read $read -Variables $Variables
                    for ($i = $before; $i -lt $flow.Controls.Count; $i++) { if ($flow.Controls[$i] -isnot [Windows.Forms.CheckBox]) { $wide.Add($flow.Controls[$i]) } }
                    # Room before the fields that follow.
                    $flow.Controls.Add([Windows.Forms.Panel]@{ Height = 18; Width = 10; Margin = '0,0,0,0' })
                }
                'Combo' {
                    $box = [Windows.Forms.ComboBox]@{ DropDownStyle = 'DropDownList'; Font = (& $font 11) }
                    $values = @($f.Choices.Value)
                    foreach ($choice in $f.Choices) { [void]$box.Items.Add([string]$choice.Label) }
                    $index = -1
                    for ($i = 0; $i -lt $values.Count; $i++) { if ([string]$values[$i] -ieq [string]$f.Current) { $index = $i; break } }
                    # Nothing chosen yet: the first choice is the default. A rule value the list does not offer stays as it is.
                    $box.SelectedIndex = if ($index -lt 0 -and -not $f.Current) { 0 } else { $index }
                    Set-RdtUiCombo -Box $box
                    $cells.Add((New-RdtUiCell -Caption $f.Prompt -Notice $f.Notice -Frame (New-RdtUiFrame -Inner $box)))
                    $read[$f.Name] = { if ($box.SelectedIndex -ge 0) { $values[$box.SelectedIndex] } else { $null } }.GetNewClosure()
                    if ($f.Name -eq 'UILanguage') {
                        # The Windows language follows the image chosen on the first page until the technician picks one. A sequence with
                        # images in several languages has asked already: this field then only shows the answer.
                        $languageOf = ${function:Get-RdtWizardLanguageDefault}
                        $touched = @{ On = [bool]$f.Current }
                        $box.Add_SelectionChangeCommitted({ $touched.On = $true }.GetNewClosure())
                        $shown[$pageIdx] = {
                            $chosen = if ($read['WindowsLanguage']) { [string](& $read['WindowsLanguage']) } else { '' }
                            $box.Enabled = -not $chosen
                            if ($chosen -or (-not $touched.On -and $read['TaskSequenceID'])) {
                                $want = if ($chosen) { $chosen } else { & $languageOf -TaskSequences $tsChoicesAll -Id (& $read['TaskSequenceID']) }
                                $hit = -1
                                for ($li = 0; $li -lt $values.Count; $li++) { if ([string]$values[$li] -ieq [string]$want) { $hit = $li; break } }
                                $box.SelectedIndex = [Math]::Max(0, $hit)
                            }
                        }.GetNewClosure()
                    }
                }
                default {
                    $box = [Windows.Forms.TextBox]@{ Text = $f.Current; UseSystemPasswordChar = $f.Kind -eq 'Password'; Font = (& $font 11) }
                    $hint = $null; $count = $null
                    if ($f.Name -eq 'OSDComputerName') {
                        # The name is checked while it is typed.
                        $hint = [Windows.Forms.Label]@{ ForeColor = $muted; UseMnemonic = $false; AutoEllipsis = $true }; $count = [Windows.Forms.Label]@{ UseMnemonic = $false }
                        $check = { $problem = & $validate 'OSDComputerName' $box.Text
                            $count.Text = & $say '{0} of 15' $box.Text.Length
                            $hint.Text = if ($problem) { $problem } else { & $say 'Letters, digits and hyphens, 15 at most' }
                            $hint.ForeColor = if ($problem) { $danger } else { $muted } }.GetNewClosure()
                        $box.Add_TextChanged($check); & $check
                    }
                    $cells.Add((New-RdtUiCell -Caption $f.Prompt -Notice $f.Notice -Frame (New-RdtUiFrame -Inner $box -Suffix $count) -Below $hint))
                    $read[$f.Name] = { $box.Text }.GetNewClosure()
                }
            }
        }
        & $endRow
        $scroll = New-RdtUiScroll -Panel $flow; $scroll.Dock = 'Fill'; $scroll.Visible = $false
        # The fields take the full width, the lists of a page all of its height.
        $fit = { $w = [Math]::Max(300, $flow.Width)
            foreach ($control in $wide) { $control.Width = $w; if ($control -is [Windows.Forms.TableLayoutPanel]) { $control.Height = [Math]::Max(320, $scroll.Height) } } }.GetNewClosure()
        $flow.Add_SizeChanged($fit); $scroll.Add_SizeChanged($fit); $scroll.Add_VisibleChanged($fit)
        $contents.Add($scroll)
    }

    $main = [Windows.Forms.Panel]@{ Dock = 'Fill'; Padding = '44,30,44,22' }
    # On a wide screen the page keeps a width that is easy to read.
    $main.Add_SizeChanged({ $right = [Math]::Max(44, $main.Width - 44 - 1080); if ($main.Padding.Right -ne $right) { $main.Padding = [Windows.Forms.Padding]::new(44, 30, $right, 22) } }.GetNewClosure())
    # A label writes a few pixels in from its edge: moved back, the heading stands in line with the fields.
    $head = [Windows.Forms.Panel]@{ Dock = 'Top'; Height = 88; Width = 800 }
    $title = [Windows.Forms.Label]@{ Location = '-5,0'; Width = 805; Height = 44; Anchor = 'Top, Left, Right'; Font = (& $font 20 'Bold'); UseMnemonic = $false }
    $sub = [Windows.Forms.Label]@{ Location = '-2,44'; Width = 802; Height = 36; Anchor = 'Top, Left, Right'; ForeColor = $muted; Font = (& $font 11); UseMnemonic = $false }
    $head.Controls.AddRange(@($title, $sub))
    $bar = [Windows.Forms.Panel]@{ Dock = 'Bottom'; Height = 56; Padding = '0,16,0,0' }
    $next = [Windows.Forms.Button]@{ Text = Get-RdtText 'Next'; Dock = 'Right'; Width = 130; Font = (& $font 11 'Bold') }
    $back = [Windows.Forms.Button]@{ Text = Get-RdtText 'Back'; Dock = 'Right'; Width = 110 }
    $cancel = [Windows.Forms.Button]@{ Text = Get-RdtText 'Cancel'; Dock = 'Left'; Width = 110 }
    Set-RdtUiButton -Button $next -Kind Primary; Set-RdtUiButton -Button $back; Set-RdtUiButton -Button $cancel
    # Problems, disk erase, and cancel confirmation show inline above the buttons.
    $notice = New-RdtUiNotice
    $bar.Controls.AddRange(@($back, [Windows.Forms.Panel]@{ Dock = 'Right'; Width = 8 }, $next, $cancel))
    # The keyboard goes back, next, cancel.
    $back.TabIndex = 0; $next.TabIndex = 1; $cancel.TabIndex = 2
    $body = [Windows.Forms.Panel]@{ Dock = 'Fill' }
    $body.Controls.AddRange(@($contents.ToArray()))
    # Dock order: last added docks first.
    $main.Controls.AddRange(@($body, $notice.Panel, $bar, $head))

    $device = "$(Get-RdtVariable $Variables 'Make') $(Get-RdtVariable $Variables 'Model')".Trim()
    $side = [Windows.Forms.Panel]@{ Dock = 'Left'; Width = 250; BackColor = $paper }
    # Paint tools of the sidebar, made once and disposed with the form.
    $fonts = @{}
    $sideFont = { param($size, $style = 'Regular') $key = "$size|$style"; if (-not $fonts.ContainsKey($key)) { $fonts[$key] = & $font $size $style }; $fonts[$key] }.GetNewClosure()
    $fill = [Drawing.SolidBrush]::new($accent); $stroke = [Drawing.Pen]::new($accent, 2)
    $pen = { param($color) $stroke.Color = $color; $stroke }.GetNewClosure()
    $side.Add_Paint({
            param($s, $e)
            $g = $e.Graphics; $g.SmoothingMode = 'AntiAlias'
            $logoWidth = 32
            if ($logo) {
                # A wide logo keeps its shape and takes up to a third of the sidebar.
                $scale = [Math]::Min(44 / $logo.Height, 84 / $logo.Width)
                $logoWidth = [int]($logo.Width * $scale); $logoHeight = [int]($logo.Height * $scale)
                $g.InterpolationMode = 'HighQualityBicubic'; $g.DrawImage($logo, 22, 18 + [int]((44 - $logoHeight) / 2), $logoWidth, $logoHeight)
            } else { foreach ($i in 0..3) { $g.FillRectangle($fill, 28 + ($i % 2) * 11, 30 + [Math]::Floor($i / 2) * 11, 9, 9) } }
            $nameLeft = 30 + $logoWidth
            [Windows.Forms.TextRenderer]::DrawText($g, $(if ($brand.Name) { $brand.Name } else { 'RDT Setup' }), (& $sideFont $(if ($brand.Name.Length -gt 14) { 11 } else { 13 }) 'Bold'),
                [Drawing.Rectangle]::new($nameLeft, 18, $s.Width - $nameLeft - 6, 44), $ink, [Windows.Forms.TextFormatFlags]'VerticalCenter, WordBreak, EndEllipsis, NoPrefix')
            for ($i = 0; $i -lt $pages.Count; $i++) {
                $y = 126 + $i * 48
                $color = if ($i -eq $state.Page) { $accent } elseif ($i -lt $state.Page) { $ink } else { $muted }
                if ($i -lt $pages.Count - 1) { $g.DrawLine((& $pen $(if ($i -lt $state.Page) { $accent } else { [Drawing.Color]::FromArgb(70, $muted) })), 38, $y + 12, 38, $y + 46) }
                if ($i -lt $state.Page) {
                    $g.FillEllipse($fill, 28, $y - 2, 20, 20)
                    [Windows.Forms.TextRenderer]::DrawText($g, [string][char]0x2713, (& $sideFont 9 'Bold'), [Drawing.Point]::new(31, $y), $paper)
                } else {
                    $g.DrawEllipse((& $pen $color), 29, $y - 1, 18, 18)
                    if ($i -eq $state.Page) { $g.FillEllipse($fill, 34, $y + 4, 8, 8) }
                }
                [Windows.Forms.TextRenderer]::DrawText($g, $pages[$i].Title, (& $sideFont 11.5 $(if ($i -eq $state.Page) { 'Bold' } else { 'Regular' })), [Drawing.Point]::new(62, $y - 3), $color)
            }
            if ($device) { [Windows.Forms.TextRenderer]::DrawText($g, $device, (& $sideFont 9.5), [Drawing.Rectangle]::new(28, $s.Height - 60, $s.Width - 40, 40), $muted, [Windows.Forms.TextFormatFlags]'WordBreak') }
            # The network, so a technician sees at once an address without DHCP or gateway.
            $ny = $s.Height - 110
            foreach ($line in $state.Network) { [Windows.Forms.TextRenderer]::DrawText($g, $line, (& $sideFont 9), [Drawing.Point]::new(28, $ny), $muted); $ny += 20 }
        }.GetNewClosure())
    $netTimer = [Windows.Forms.Timer]@{ Interval = 5000 }
    $netTimer.Add_Tick({ $state.Network = @(& $networkOf); $side.Invalidate() }.GetNewClosure())
    $form.Add_Shown({ $netTimer.Start() }.GetNewClosure())
    $form.Add_FormClosed({ $netTimer.Dispose(); if ($logo) { $logo.Dispose() }; foreach ($t in @($fonts.Values) + $fill + $stroke) { $t.Dispose() } }.GetNewClosure())

    $setButton = ${function:Set-RdtUiButton}
    # Disarm clears both disk-erase and cancel confirmations.
    $disarm = {
        $notice.Hide(); $state.Armed = $null; $state.CancelArmed = $false
        $next.Width = 130; & $setButton -Button $next -Kind Primary
        $next.Text = & $say $(if ($state.Page -eq $pages.Count - 1) { 'Deploy' } else { 'Next' })
        $cancel.Width = 110; $cancel.Text = & $say 'Cancel'; & $setButton -Button $cancel -Kind Secondary
    }.GetNewClosure()
    $captureIds = @($tsChoicesAll | Where-Object { $_.PSObject.Properties['Capture']?.Value } | ForEach-Object Value)
    $go = { param([int]$to)
        if ('DoCapture' -in $pages[$to].Fields.Name -and $read['TaskSequenceID']) {
            $contents[$to].Enabled = (& $read['TaskSequenceID']) -in $captureIds
        }
        $contents[$state.Page].Visible = $false
        $state.Page = $to; $state.Visited = [Math]::Max($state.Visited, $to)
        if ($shown[$to]) { & $shown[$to] }
        $contents[$to].Visible = $true
        $title.Text = $pages[$to].Title; $sub.Text = $pages[$to].Subtitle
        $back.Enabled = $to -gt 0
        & $disarm
        $side.Invalidate() }.GetNewClosure()
    $side.Add_MouseClick({ param($s, $e) $i = [int][Math]::Floor(($e.Y - 114) / 48); if ($i -ge 0 -and $i -lt $pages.Count -and $i -le $state.Visited) { & $go $i } }.GetNewClosure())
    $back.Add_Click({ if ($state.Armed -or $state.CancelArmed) { & $disarm } elseif ($state.Page -gt 0) { & $go ($state.Page - 1) } }.GetNewClosure())
    $cancel.Add_Click({
            if (-not $state.CancelArmed) {
                & $disarm
                $state.CancelArmed = $true
                $cancel.Text = & $say 'Yes, cancel'; $cancel.Width = 128; & $setButton -Button $cancel -Kind Danger
                $notice.Show((& $say 'Cancel this deployment?'), (& $say 'Click Yes, cancel to discard your answers and exit, or Back to continue.'), 'Warn')
                return
            }
            $form.DialogResult = 'Cancel'
        }.GetNewClosure())
    $deploy = {
        $answers = @{}; foreach ($k in $read.Keys) { $answers[$k] = & $read[$k] }
        if ($answers['TaskSequenceID'] -and $answers['TaskSequenceID'] -notin $captureIds) {
            foreach ($key in 'DoCapture','BackupShare','BackupDir','BackupFile') { $answers.Remove($key) }
        }
        if ($answers['OSDTargetDiskIndex']) {
            $disk = $diskChoicesAll | Where-Object Value -EQ $answers['OSDTargetDiskIndex'] | Select-Object -First 1
            if ($disk -and -not $disk.DisabledReason) {
                # The question names one disk: another disk picked since then asks again.
                if ($state.Armed -ne [string]$disk.Value) {
                    & $disarm
                    $notice.Show((& $say 'Erase this disk and all listed volumes?'), (@($disk.Details) + '', (& $say 'Click Erase disk and deploy to go on, or Back to keep the disk.')) -join "`r`n", 'Danger')
                    $state.Armed = [string]$disk.Value; $state.ArmedAt = [datetime]::UtcNow
                    $next.Text = & $say 'Erase disk and deploy'
                    $next.Width = [Math]::Max(210, [Windows.Forms.TextRenderer]::MeasureText($next.Text, $next.Font).Width + 36); & $setButton -Button $next -Kind Danger
                    # Enter then keeps the disk, and a double-click on Deploy is not taken as the answer.
                    [void]$back.Focus()
                    return
                }
                if (([datetime]::UtcNow - $state.ArmedAt).TotalMilliseconds -lt [Math]::Max(1000, [Windows.Forms.SystemInformation]::DoubleClickTime)) { return }
            }
        }
        $problems = @(& $apply -Variables $Variables -Panes $Panes -Answers $answers)
        if ($problems) { & $disarm; $notice.Show((& $say 'Check your answers'), ($problems -join "`r`n"), 'Warn') }
        else { $form.DialogResult = 'OK' } }.GetNewClosure()
    $next.Add_Click({
            # A page is checked before the next one opens; the whole set again on Deploy.
            $problems = @(foreach ($f in $pages[$state.Page].Fields) {
                    if ($read[$f.Name] -and $f.Kind -eq 'Text') { & $validate $f.Name ([string](& $read[$f.Name])) }
                }) | Where-Object { $_ }
            if ($problems) { $notice.Show((& $say 'Check this page'), ($problems -join "`r`n"), 'Warn'); return }
            if ($state.Page -lt $pages.Count - 1) { & $go ($state.Page + 1) } else { & $deploy } }.GetNewClosure())

    # The search field of a page that has a text in it.
    $findFilter = {
        param($root)
        $queue = [Collections.Generic.Queue[object]]::new(); $queue.Enqueue($root)
        while ($queue.Count) {
            foreach ($child in $queue.Dequeue().Controls) {
                if ($child -is [Windows.Forms.TextBox] -and ($child.Name -like 'filter-*' -or $child.Name -like 'search-*') -and $child.Text) { return $child }
                $queue.Enqueue($child)
            }
        }
    }
    $form.Add_KeyDown({
            param($s, $e)
            if ($e.KeyCode -eq 'Escape') {
                $e.SuppressKeyPress = $true
                $e.Handled = $true
                $activeFilter = & $findFilter $contents[$state.Page]
                if ($activeFilter) { $activeFilter.Text = ''; return }
                if ($state.Armed -or $state.CancelArmed) { & $disarm; return }
                $cancel.PerformClick()
            } elseif ($e.KeyCode -eq 'Enter') {
                $ac = $form.ActiveControl
                if ($ac -is [Windows.Forms.Button] -or ($ac -is [Windows.Forms.TextBox] -and $ac.Multiline) -or
                    ($ac -is [Windows.Forms.ComboBox] -and $ac.DroppedDown) -or $state.Armed) {
                    return
                }
                $e.SuppressKeyPress = $true
                $e.Handled = $true
                $next.PerformClick()
            }
        }.GetNewClosure())

    $form.Controls.AddRange(@($main, $side))
    if (-not $full) { $form.Controls.Add((New-RdtUiTitleBar -Form $form -Title (Get-RdtText 'Windows deployment') -CancelButton $cancel)) }
    if ($pages.Count) { & $go 0 }
    if ($PassThru) { return $form }
    $result = $form.ShowDialog(); $form.Dispose()
    if ($result -ne 'OK') { throw 'deployment cancelled in the wizard' }
    return $Variables
}
