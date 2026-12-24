# Look of the graphical wizard: colors, fonts, owner-drawn lists and combo boxes, buttons, its own title bar and page notices. Part of the Rdt module.

$script:RdtUiColors = @{
    Back = '#1C1C20'; Paper = '#26272C'; Field = '#303137'; Line = '#3D3E45'; Ink = '#FFFFFF'; Muted = '#9A9CA5'
    Accent = '#4CB8FF'; AccentHover = '#6CC6FF'; AccentDown = '#3AA0E0'; FieldHover = '#3A3B42'; Selected = '#375369'
    Danger = '#E5484D'; DangerHover = '#F0646A'; Warn = '#FFB454'; Ok = '#5FC97E'
    Edge = '#474952'; Thumb = '#656772'; Soft = '#C5C7CE'; Off = '#7D7F88'
}

function Get-RdtUiColor {
    param([Parameter(Mandatory)][string]$Name)
    [Drawing.ColorTranslator]::FromHtml($script:RdtUiColors[$Name])
}

function Get-RdtUiLogo {
    <# The logo of the branding, else the one of RDT, as an image to dispose of; $null without either. #>
    $own = $script:RdtUiBrand.Logo
    if ($own) { try { return [Drawing.Image]::FromStream([IO.MemoryStream]::new([IO.File]::ReadAllBytes($own))) } catch { Write-Verbose "logo unavailable: $_" } }
    $file = Join-Path $PSScriptRoot 'logo.png'
    if (Test-Path -LiteralPath $file) { [Drawing.Image]::FromStream([IO.MemoryStream]::new([IO.File]::ReadAllBytes($file))) }
}

function Get-RdtUiFontFamily {
    <#
        WinPE carries Segoe UI without its regular face (segoeui.ttf): GDI then draws regular text with the
        italic one. Semilight, which WinPE has, stands in for it there. Bold and the other styles keep Segoe UI.
    #>
    param([string]$Style = 'Regular', [string]$FontsDir = $(if ($env:windir) { Join-Path $env:windir 'Fonts' }))
    if ($Style -ne 'Regular' -or -not $FontsDir -or (Test-Path -LiteralPath (Join-Path $FontsDir 'segoeui.ttf'))) { return 'Segoe UI' }
    if (Test-Path -LiteralPath (Join-Path $FontsDir 'segoeuisl.ttf')) { 'Segoe UI Semilight' } else { 'Segoe UI' }
}

function Set-RdtUiList {
    <#
        A list box or combo box in the wizard's look: taller rows, the selection as a tinted row with an
        accent bar, a muted tag on the right (an item's Tag) and grey rows for items marked Disabled.
    #>
    param([Parameter(Mandatory)][Windows.Forms.ListControl]$Control, [int]$RowHeight = 32)
    $colors = @{}; foreach ($n in 'Field', 'Ink', 'Muted', 'Accent', 'Selected') { $colors[$n] = Get-RdtUiColor $n }
    $Control.DrawMode = 'OwnerDrawFixed'; $Control.ItemHeight = $RowHeight
    $Control.BackColor = $colors.Field; $Control.ForeColor = $colors.Ink
    $Control.Add_DrawItem({
            param($s, $e)
            $g = $e.Graphics; $r = $e.Bounds
            # The closed combo box shows its choice like a field, not as a highlighted row.
            $edit = ($e.State -band [Windows.Forms.DrawItemState]::ComboBoxEdit) -ne 0
            $on = -not $edit -and ($e.State -band [Windows.Forms.DrawItemState]::Selected) -ne 0
            $brush = [Drawing.SolidBrush]::new($(if ($on) { $colors.Selected } else { $colors.Field }))
            try {
                $g.FillRectangle($brush, $r)
                if ($e.Index -lt 0 -or $e.Index -ge $s.Items.Count) { return }
                if ($on) { $brush.Color = $colors.Accent; $g.FillRectangle($brush, $r.X, $r.Y + 5, 3, [Math]::Max(1, $r.Height - 10)) }
            } finally { $brush.Dispose() }
            $item = $s.Items[$e.Index]
            $tag = [string]$item.PSObject.Properties['Tag']?.Value
            $disabled = [bool]$item.PSObject.Properties['Disabled']?.Value
            $flags = [Windows.Forms.TextFormatFlags]'Left, VerticalCenter, EndEllipsis, NoPrefix, SingleLine'
            $tagWidth = 0
            if ($tag) {
                $tagWidth = [Windows.Forms.TextRenderer]::MeasureText($g, $tag, $s.Font).Width + 18
                [Windows.Forms.TextRenderer]::DrawText($g, $tag, $s.Font, [Drawing.Rectangle]::new($r.Right - $tagWidth, $r.Y, $tagWidth - 10, $r.Height), $colors.Muted, $flags)
            }
            $left = if ($edit) { 6 } else { 14 }
            [Windows.Forms.TextRenderer]::DrawText($g, $s.GetItemText($item), $s.Font, [Drawing.Rectangle]::new($r.X + $left, $r.Y, [Math]::Max(1, $r.Width - $left - 8 - $tagWidth), $r.Height),
                $(if ($disabled) { $colors.Muted } else { $colors.Ink }), $flags)
        }.GetNewClosure())
}

function Set-RdtUiCombo {
    <# A drop-down list in the wizard's look. The flat combo box still draws a light system arrow button: a dark chevron covers it. #>
    param([Parameter(Mandatory)][Windows.Forms.ComboBox]$Box)
    Set-RdtUiList -Control $Box -RowHeight 30
    $Box.FlatStyle = 'Flat'; $Box.IntegralHeight = $false; $Box.MaxDropDownItems = 12
    $arrow = [Windows.Forms.Label]@{ Dock = 'Right'; Width = 36; Text = [string][char]0xE70D; Font = [Drawing.Font]::new('Segoe MDL2 Assets', 9)
        TextAlign = 'MiddleCenter'; BackColor = Get-RdtUiColor Field; ForeColor = Get-RdtUiColor Muted; Cursor = 'Hand' }
    $arrow.Add_Click({ [void]$Box.Focus(); $Box.DroppedDown = -not $Box.DroppedDown }.GetNewClosure())
    $Box.Controls.Add($arrow)
    # The flat style still draws a light system frame: a region one pixel in from each edge clips it off. New-RdtUiFrame draws one that fits.
    $clip = { if ($Box.Width -gt 2 -and $Box.Height -gt 2) { $old = $Box.Region; $Box.Region = [Drawing.Region]::new([Drawing.Rectangle]::new(1, 1, $Box.Width - 2, $Box.Height - 2)); if ($old) { $old.Dispose() } } }.GetNewClosure()
    $Box.Add_SizeChanged($clip); & $clip
}

function Set-RdtUiButton {
    <# A flat wizard button: Primary (accent), Secondary (field) or Danger, each with hover and pressed colors. Off, it is an outline with grey text. #>
    param([Parameter(Mandatory)][Windows.Forms.Button]$Button, [ValidateSet('Primary', 'Secondary', 'Danger')][string]$Kind = 'Secondary')
    $look = switch ($Kind) {
        'Primary' { 'Accent', 'AccentHover', 'AccentDown', 'Back' }
        'Danger' { 'Danger', 'DangerHover', 'Danger', 'Ink' }
        default { 'Field', 'FieldHover', 'Line', 'Ink' }
    }
    $Button.FlatStyle = 'Flat'; $Button.FlatAppearance.BorderSize = 0; $Button.Cursor = 'Hand'
    $Button.BackColor = Get-RdtUiColor $look[0]; $Button.ForeColor = Get-RdtUiColor $look[3]
    $Button.FlatAppearance.MouseOverBackColor = Get-RdtUiColor $look[1]; $Button.FlatAppearance.MouseDownBackColor = Get-RdtUiColor $look[2]
    if ($Button.PSObject.Properties['RdtUi']) { return }
    $Button | Add-Member -NotePropertyName RdtUi -NotePropertyValue $true
    # Windows writes the text of a disabled button almost black, which nobody can read on a dark page.
    $back = Get-RdtUiColor Back; $line = Get-RdtUiColor Line; $off = Get-RdtUiColor Off
    $Button.Add_Paint({
            param($s, $e)
            if ($s.Enabled) { return }
            $e.Graphics.Clear($back)
            $pen = [Drawing.Pen]::new($line); try { $e.Graphics.DrawRectangle($pen, 0, 0, $s.Width - 1, $s.Height - 1) } finally { $pen.Dispose() }
            [Windows.Forms.TextRenderer]::DrawText($e.Graphics, $s.Text, $s.Font, $s.ClientRectangle, $off, [Windows.Forms.TextFormatFlags]'HorizontalCenter, VerticalCenter, NoPrefix')
        }.GetNewClosure())
}

function New-RdtUiTitleBar {
    <#
        The wizard's own title bar in place of the system one (a basic Windows 7 frame in WinPE):
        the title and a close button that cancels. Dragging the bar moves the window when it is not full screen.
    #>
    param([Parameter(Mandatory)][Windows.Forms.Form]$Form, [string]$Title = 'RDT Setup', [Windows.Forms.Button]$CancelButton)
    $bar = [Windows.Forms.Panel]@{ Dock = 'Top'; Height = 40; BackColor = Get-RdtUiColor Back }
    $close = [Windows.Forms.Button]@{ Dock = 'Right'; Width = 46; Text = [string][char]0xE711; Font = [Drawing.Font]::new('Segoe MDL2 Assets', 10); TabStop = $false }
    Set-RdtUiButton -Button $close; $close.BackColor = $bar.BackColor; $close.FlatAppearance.MouseOverBackColor = Get-RdtUiColor Danger
    $tip = [Windows.Forms.ToolTip]::new()
    $tip.SetToolTip($close, (Get-RdtText 'Cancel the deployment'))
    $close.Add_Click({ if ($CancelButton) { $CancelButton.PerformClick() } else { $Form.Close() } }.GetNewClosure())
    $ink = Get-RdtUiColor Ink; $line = Get-RdtUiColor Line
    $titleFont = [Drawing.Font]::new((Get-RdtUiFontFamily), 10)
    $bar.Add_Paint({
            param($s, $e)
            $g = $e.Graphics
            [Windows.Forms.TextRenderer]::DrawText($g, $Title, $titleFont, [Drawing.Rectangle]::new(14, 0, 400, $s.Height), $ink, [Windows.Forms.TextFormatFlags]'Left, VerticalCenter')
            $pen = [Drawing.Pen]::new($line); try { $g.DrawLine($pen, 0, $s.Height - 1, $s.Width, $s.Height - 1) } finally { $pen.Dispose() }
        }.GetNewClosure())
    $drag = @{ From = $null }
    $bar.Add_MouseDown({ param($s, $e) if ($e.Button -eq 'Left' -and $Form.WindowState -eq 'Normal') { $drag.From = $e.Location } }.GetNewClosure())
    $bar.Add_MouseMove({ param($s, $e) if ($drag.From) { $Form.Location = [Drawing.Point]::new($Form.Left + $e.X - $drag.From.X, $Form.Top + $e.Y - $drag.From.Y) } }.GetNewClosure())
    $bar.Add_MouseUp({ $drag.From = $null }.GetNewClosure())
    $Form.Add_FormClosed({ $titleFont.Dispose(); $tip.Dispose() }.GetNewClosure())
    $bar.Controls.Add($close)
    $bar
}

function New-RdtUiNotice {
    <#
        A notice on the wizard page, above its buttons, in place of a pop-up: a colored edge, an icon, a title
        and the text. Show(title, text, kind) with kind Warn or Danger shows it, Hide() takes it away.
    #>
    $panel = [Windows.Forms.Panel]@{ Dock = 'Bottom'; Visible = $false; BackColor = Get-RdtUiColor Paper; Padding = '0,0,16,0' }
    $edge = [Windows.Forms.Panel]@{ Dock = 'Left'; Width = 4 }
    $icon = [Windows.Forms.Label]@{ Dock = 'Left'; Width = 52; Font = [Drawing.Font]::new('Segoe MDL2 Assets', 18); TextAlign = 'TopCenter'; Padding = '0,14,0,0'; Text = [string][char]0xE7BA }
    $head = [Windows.Forms.Label]@{ Dock = 'Top'; Height = 34; Font = [Drawing.Font]::new('Segoe UI', 12, [Drawing.FontStyle]::Bold); TextAlign = 'BottomLeft'; ForeColor = Get-RdtUiColor Ink }
    $text = [Windows.Forms.Label]@{ Dock = 'Fill'; Font = [Drawing.Font]::new((Get-RdtUiFontFamily), 10.5); ForeColor = Get-RdtUiColor Ink; Padding = '0,4,0,12' }
    $panel.Controls.AddRange(@($text, $head, $icon, $edge))
    $notice = [pscustomobject]@{ Panel = $panel; Edge = $edge; Icon = $icon; Head = $head; Text = $text
        Colors = @{ Warn = Get-RdtUiColor Warn; Danger = Get-RdtUiColor Danger } }
    $notice | Add-Member -MemberType ScriptMethod -Name Show -Value {
        param([string]$Title, [string]$Body, [string]$Kind = 'Warn')
        $color = $this.Colors[$Kind]
        $this.Edge.BackColor = $color; $this.Icon.ForeColor = $color; $this.Head.Text = $Title; $this.Text.Text = $Body
        # Tall enough for the text at the panel's width; the page keeps the rest.
        $width = [Math]::Max(200, $this.Panel.Parent.ClientSize.Width - $this.Panel.Parent.Padding.Horizontal - 88)
        $lines = [Windows.Forms.TextRenderer]::MeasureText($Body, $this.Text.Font, [Drawing.Size]::new($width, 0), [Windows.Forms.TextFormatFlags]::WordBreak).Height
        $this.Panel.Height = [Math]::Min(260, 34 + 16 + $lines)
        $this.Panel.Visible = $true
    }
    $notice | Add-Member -MemberType ScriptMethod -Name Hide -Value { $this.Panel.Visible = $false }
    $notice
}
