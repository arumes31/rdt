# Fields, lists and scroll bars of the wizard with one look: the same height, frame and colors for all. Part of the Rdt module.
# Windows PE has no dark theme for the controls of Windows, so what they draw themselves is covered or cut off here.

function New-RdtUiFrame {
    <#
        A field with a thin frame that takes the accent color while the field has the keyboard. $Inner is a text box or a
        drop-down list; -Icon stands before the text, -Suffix (a label) behind it. Set the width of the frame, not of the field.
    #>
    param([Parameter(Mandatory)][Windows.Forms.Control]$Inner, [int]$Height = 38, [string]$Icon, [Windows.Forms.Label]$Suffix)
    $colors = @{ Field = Get-RdtUiColor Field; Line = Get-RdtUiColor Edge; Accent = Get-RdtUiColor Accent; Muted = Get-RdtUiColor Muted }
    $frame = [Windows.Forms.Panel]@{ Height = $Height; Width = 300; BackColor = $colors.Field; Margin = '0,0,0,0' }
    $Inner.Margin = '0,0,0,0'; $Inner.Dock = 'None'
    $mark = $null
    if ($Icon) {
        $mark = [Windows.Forms.Label]@{ Text = $Icon; Font = [Drawing.Font]::new('Segoe MDL2 Assets', 11); ForeColor = $colors.Muted; BackColor = $colors.Field; TextAlign = 'MiddleCenter' }
        $frame.Controls.Add($mark)
    }
    if ($Suffix) { $Suffix.BackColor = $colors.Field; $Suffix.ForeColor = $colors.Muted; $Suffix.AutoSize = $false; $Suffix.TextAlign = 'MiddleRight'; $frame.Controls.Add($Suffix) }
    if ($Inner -is [Windows.Forms.TextBox]) { $Inner.BorderStyle = 'None'; $Inner.BackColor = $colors.Field; $Inner.ForeColor = Get-RdtUiColor Ink }
    $frame.Controls.Add($Inner)
    $place = {
        $w = $frame.ClientSize.Width; $h = $frame.ClientSize.Height
        if ($Inner -is [Windows.Forms.ComboBox]) { $Inner.SetBounds(1, [int](($h - $Inner.Height) / 2), $w - 2, $Inner.Height) }
        else {
            $left = if ($mark) { $mark.SetBounds(6, 2, 28, $h - 4); 38 } else { 12 }
            $right = if ($Suffix) { $Suffix.SetBounds($w - 90, 2, 80, $h - 4); 94 } else { 12 }
            $Inner.SetBounds($left, [int](($h - $Inner.Height) / 2), [Math]::Max(20, $w - $left - $right), $Inner.Height)
        }
        $frame.Invalidate()
    }.GetNewClosure()
    $frame.Add_SizeChanged($place); $Inner.Add_FontChanged($place)
    $Inner.Add_Enter({ $frame.Invalidate() }.GetNewClosure()); $Inner.Add_Leave({ $frame.Invalidate() }.GetNewClosure())
    # A click beside the text means the field, too.
    foreach ($part in @($frame, $mark, $Suffix) | Where-Object { $_ }) { $part.Add_Click({ [void]$Inner.Focus() }.GetNewClosure()) }
    $frame.Add_Paint({
            param($s, $e)
            $pen = [Drawing.Pen]::new($(if ($Inner.ContainsFocus) { $colors.Accent } else { $colors.Line }))
            try { $e.Graphics.DrawRectangle($pen, 0, 0, $s.Width - 1, $s.Height - 1) } finally { $pen.Dispose() }
        }.GetNewClosure())
    & $place
    $frame
}

function New-RdtUiScroll {
    <#
        A panel whose content may be longer than the page, with a thin dark scroll bar. The panel itself does not scroll
        (no AutoScroll): it is moved, as high as its content. -Framed draws a line around it. Add the returned panel to the page.
    #>
    param([Parameter(Mandatory)][Windows.Forms.Panel]$Panel, [switch]$Framed)
    $state = @{ At = 0; Total = 0; Focus = $null }
    $measure = { param($view)
        $end = 0
        foreach ($c in $Panel.Controls) { if ($c.Visible) { $end = [Math]::Max($end, $c.Bottom + $c.Margin.Bottom) } }
        $state.Total = $end + $Panel.Padding.Bottom
        # The field that got the keyboard comes into view.
        $active = if ($Panel.ContainsFocus) { $Panel.FindForm()?.ActiveControl }
        if ($active -and $active -ne $state.Focus -and $active -ne $Panel) {
            $top = $Panel.PointToClient($active.PointToScreen([Drawing.Point]::Empty)).Y
            if ($top + $active.Height + 12 -gt $state.At + $view) { $state.At = $top + $active.Height + 12 - $view }
            if ($top - 44 -lt $state.At) { $state.At = $top - 44 }
        }
        $state.Focus = $active
        $state.At = [Math]::Max(0, [Math]::Min($state.At, $state.Total - $view))
        [pscustomobject]@{ Total = $state.Total; View = $view; At = $state.At }
    }.GetNewClosure()
    $place = { param($w, $h, $over) $Panel.SetBounds(0, - $state.At, $(if ($over) { $w - 18 } else { $w }), [Math]::Max($h, $state.Total)) }.GetNewClosure()
    $parts = New-RdtUiScrollHost -Control $Panel -Measure $measure -Place $place -Move { param([int]$to) $state.At = $to }.GetNewClosure() -Framed:$Framed
    $sync = $parts.Sync
    $Panel.Add_Layout($sync)
    $parts.Clip.Add_MouseWheel({ param($s, $e) $state.At = [Math]::Max(0, $state.At - [int]($e.Delta / 2)); & $sync }.GetNewClosure())
    $parts.Box
}

function New-RdtUiListScroll {
    <# The same for a list box, which scrolls by rows. Its light system scroll bar lies beside the visible part. #>
    param([Parameter(Mandatory)][Windows.Forms.ListBox]$List)
    $List.BorderStyle = 'None'; $List.IntegralHeight = $false
    $spare = [Windows.Forms.SystemInformation]::VerticalScrollBarWidth
    $parts = New-RdtUiScrollHost -Control $List -Framed `
        -Measure { param($view) [pscustomobject]@{ Total = $List.Items.Count; View = [Math]::Max(1, [Math]::Floor($view / $List.ItemHeight)); At = $List.TopIndex } }.GetNewClosure() `
        -Place { param($w, $h, $over) $List.SetBounds(0, 0, $(if ($over) { $w + $spare } else { $w }), $h) }.GetNewClosure() `
        -Move { param([int]$to) $List.TopIndex = $to }.GetNewClosure()
    $parts.Box
}

function New-RdtUiScrollHost {
    <# The scroll bar and the visible part shared by both: Box for the page, Clip around the content, Sync to look again. #>
    param([Windows.Forms.Control]$Control, [scriptblock]$Measure, [scriptblock]$Place, [scriptblock]$Move, [switch]$Framed)
    $edge = [int][bool]$Framed
    $line = Get-RdtUiColor Edge; $thumb = Get-RdtUiColor Thumb
    $box = [Windows.Forms.Panel]@{ Margin = '0,0,0,0'; BackColor = $Control.BackColor }
    $clip = [Windows.Forms.Panel]@{ BackColor = $Control.BackColor }
    $bar = [Windows.Forms.Panel]@{ Width = 10; Visible = $false; BackColor = $Control.BackColor }
    $Control.Dock = 'None'; $Control.Margin = '0,0,0,0'
    $clip.Controls.AddRange(@($bar, $Control)); $box.Controls.Add($clip)
    $state = @{ Seen = ''; From = $null; Busy = $false }
    $sync = {
        if ($state.Busy -or $box.IsDisposed -or $box.ClientSize.Width -lt 20) { return }
        $state.Busy = $true
        try {
            $w = $box.ClientSize.Width - 2 * $edge; $h = $box.ClientSize.Height - 2 * $edge
            $clip.SetBounds($edge, $edge, $w, $h)
            # A new width can change the height of the content once more.
            foreach ($try in 1..3) {
                $m = & $Measure $h
                $over = $m.Total -gt $m.View
                $now = "$w|$h|$($m.Total)|$($m.View)|$($m.At)"
                if ($now -eq $state.Seen) { return }
                $state.Seen = $now
                & $Place $w $h $over
                $bar.SetBounds($w - 10, 0, 10, $h)
                $bar.Visible = $over
                $bar.Invalidate()
            }
        } finally { $state.Busy = $false }
    }.GetNewClosure()
    $size = {
        $m = & $Measure $clip.Height
        $high = [Math]::Max(28, [int]($bar.Height * $m.View / [Math]::Max(1, $m.Total)))
        $rest = [Math]::Max(1, $m.Total - $m.View)
        [pscustomobject]@{ High = $high; Top = [int](($bar.Height - $high) * [Math]::Min(1, $m.At / $rest)); Rest = $rest; Way = [Math]::Max(1, $bar.Height - $high) }
    }.GetNewClosure()
    $bar.Add_Paint({
            param($s, $e)
            $t = & $size
            $brush = [Drawing.SolidBrush]::new($thumb); try { $e.Graphics.FillRectangle($brush, 3, $t.Top + 2, 5, [Math]::Max(8, $t.High - 4)) } finally { $brush.Dispose() }
        }.GetNewClosure())
    $go = { param($y) $t = & $size; & $Move ([int]([Math]::Max(0, [Math]::Min(1, ($y - $state.From) / $t.Way)) * $t.Rest)); & $sync }.GetNewClosure()
    $bar.Add_MouseDown({ param($s, $e) $t = & $size; $state.From = if ($e.Y -ge $t.Top -and $e.Y -lt $t.Top + $t.High) { $e.Y - $t.Top } else { $t.High / 2 }; & $go $e.Y }.GetNewClosure())
    $bar.Add_MouseMove({ param($s, $e) if ($null -ne $state.From -and $e.Button -eq 'Left') { & $go $e.Y } }.GetNewClosure())
    $bar.Add_MouseUp({ $state.From = $null }.GetNewClosure())
    if ($Framed) {
        $box.Add_Paint({ param($s, $e) $pen = [Drawing.Pen]::new($line); try { $e.Graphics.DrawRectangle($pen, 0, 0, $s.Width - 1, $s.Height - 1) } finally { $pen.Dispose() } }.GetNewClosure())
        $box.Add_SizeChanged({ $box.Invalidate() }.GetNewClosure())
    }
    $box.Add_SizeChanged($sync); $box.Add_VisibleChanged($sync)
    # A list box does not tell when its rows or its position changed: a glance now and then is enough.
    $timer = [Windows.Forms.Timer]@{ Interval = 120 }
    $timer.Add_Tick({ if ($box.Visible) { & $sync } }.GetNewClosure())
    $box.Add_HandleCreated({ $timer.Start() }.GetNewClosure()); $box.Add_Disposed({ $timer.Dispose() }.GetNewClosure())
    [pscustomobject]@{ Box = $box; Clip = $clip; Sync = $sync }
}
function Set-RdtUiChoiceList {
    <#
        A list box with one choice per row: a dot for the choice, its Title, a muted Note, and a Tag on the right. Disabled rows are grey.
        With -Checked (gets an item, tells whether it is on) every row has a check box instead, and several can be on.
    #>
    param([Parameter(Mandatory)][Windows.Forms.ListBox]$List, [int]$RowHeight = 44, [scriptblock]$Checked)
    $colors = @{}; foreach ($n in 'Field', 'Ink', 'Muted', 'Accent', 'Selected', 'Back', 'Line', 'Off') { $colors[$n] = Get-RdtUiColor $n }
    $bold = [Drawing.Font]::new('Segoe UI', 11, [Drawing.FontStyle]::Bold)
    $List.DrawMode = 'OwnerDrawFixed'; $List.ItemHeight = $RowHeight; $List.BorderStyle = 'None'; $List.IntegralHeight = $false
    $List.BackColor = $colors.Field; $List.ForeColor = $colors.Ink
    $List.Add_Disposed({ $bold.Dispose() }.GetNewClosure())
    $List.Add_DrawItem({
            param($s, $e)
            $g = $e.Graphics; $r = $e.Bounds
            $on = ($e.State -band [Windows.Forms.DrawItemState]::Selected) -ne 0
            if ($e.Index -lt 0 -or $e.Index -ge $s.Items.Count) { return }
            $item = $s.Items[$e.Index]
            $of = { param($name) [string]$item.PSObject.Properties[$name]?.Value }
            $disabled = [bool]$item.PSObject.Properties['Disabled']?.Value
            $brush = [Drawing.SolidBrush]::new($(if ($on) { $colors.Selected } else { $colors.Field })); $pen = [Drawing.Pen]::new($colors.Line)
            try {
                $g.FillRectangle($brush, $r)
                if ($on) { $brush.Color = $colors.Accent; $g.FillRectangle($brush, $r.X, $r.Y + 6, 3, [Math]::Max(1, $r.Height - 12)) }
                $g.DrawLine($pen, $r.X, $r.Bottom - 1, $r.Right, $r.Bottom - 1)
                $g.SmoothingMode = 'AntiAlias'
                $y = $r.Y + [int](($r.Height - 16) / 2)
                if ($Checked) {
                    if (& $Checked $item) {
                        $brush.Color = $colors.Accent; $g.FillRectangle($brush, $r.X + 14, $y, 16, 16)
                        $pen.Color = $colors.Back; $pen.Width = 2
                        $g.DrawLines($pen, [Drawing.Point[]]@([Drawing.Point]::new($r.X + 17, $y + 8), [Drawing.Point]::new($r.X + 21, $y + 12), [Drawing.Point]::new($r.X + 27, $y + 4)))
                    } else { $pen.Color = $colors.Muted; $pen.Width = 1.6; $g.DrawRectangle($pen, $r.X + 14, $y, 16, 16) }
                } elseif ($on -and -not $disabled) {
                    $brush.Color = $colors.Accent; $g.FillEllipse($brush, $r.X + 14, $y, 16, 16)
                    $brush.Color = $colors.Back; $g.FillEllipse($brush, $r.X + 19, $y + 5, 6, 6)
                } else { $pen.Color = $(if ($disabled) { $colors.Line } else { $colors.Muted }); $pen.Width = 1.6; $g.DrawEllipse($pen, $r.X + 14, $y, 16, 16) }
                $g.SmoothingMode = 'Default'
            } finally { $brush.Dispose(); $pen.Dispose() }
            $flags = [Windows.Forms.TextFormatFlags]'Left, VerticalCenter, EndEllipsis, NoPrefix, SingleLine'
            $write = { param($text, $font, $color, $x, $width) if ($text -and $width -gt 8) { [Windows.Forms.TextRenderer]::DrawText($g, $text, $font, [Drawing.Rectangle]::new($x, $r.Y, $width, $r.Height), $color, $flags) } }
            $right = $r.Right - 18
            $tag = & $of 'Tag'
            if ($tag) { $wide = [Windows.Forms.TextRenderer]::MeasureText($g, $tag, $s.Font).Width; & $write $tag $s.Font $(if ($disabled) { $colors.Off } else { $colors.Muted }) ($right - $wide) $wide; $right -= $wide + 16 }
            $left = $r.X + 42
            $title = & $of 'Title'
            $wide = [Math]::Min([Windows.Forms.TextRenderer]::MeasureText($g, $title, $bold).Width, $right - $left)
            & $write $title $bold $(if ($disabled) { $colors.Off } else { $colors.Ink }) $left $wide
            & $write (& $of 'Note') $s.Font $(if ($disabled) { $colors.Off } else { $colors.Muted }) ($left + $wide + 8) ($right - $left - $wide - 8)
        }.GetNewClosure())
}

function New-RdtUiFacts {
    <#
        The lines about the selected choice. Lines with a check mark or a cross stand side by side behind -Good or -Bad;
        others stand below each other. Set Text to fill it; the height follows, so nothing is cut off.
    #>
    param([string]$Good, [string]$Bad)
    $colors = @{}; foreach ($n in 'Paper', 'Ink', 'Muted', 'Edge', 'Ok', 'Danger') { $colors[$n] = Get-RdtUiColor $n }
    $font = [Drawing.Font]::new((Get-RdtUiFontFamily), 10); $bold = [Drawing.Font]::new('Segoe UI', 10, [Drawing.FontStyle]::Bold)
    $panel = [Windows.Forms.Panel]@{ BackColor = $colors.Paper; Height = 40; Margin = '0,12,0,0'; Visible = $false }
    $ok = [string][char]0x2713; $no = [string][char]0x2717
    # Where each piece of the text stands, for the height as well as for drawing.
    $lay = {
        $flags = [Windows.Forms.TextFormatFlags]'NoPrefix, NoPadding'
        $lines = @($panel.Text -split "`r?`n" | Where-Object { $_.Trim() })
        $marks = @($lines | Where-Object { $_ -match "^[$ok$no]" })
        $x = 14; $y = 10; $room = [Math]::Max(120, $panel.Width - 28)
        $side = $marks.Count -gt 0
        if ($side) {
            $head = if ($marks | Where-Object { $_.StartsWith($no) }) { $Bad } else { $Good }
            if ($head) { [pscustomobject]@{ Text = $head; X = $x; Y = $y; W = $room; H = 20; Color = 'Ink'; Bold = $true }; $x += [Windows.Forms.TextRenderer]::MeasureText($head, $bold, [Drawing.Size]::Empty, $flags).Width + 24 }
        }
        foreach ($lineText in $lines) {
            $mark = if ($lineText -match "^([$ok$no])\s*(.*)$") { $Matches[1] } else { '' }
            $text = if ($mark) { $Matches[2] } else { $lineText.TrimEnd() }
            $lead = if ($mark) { 20 } else { 0 }
            $size = [Windows.Forms.TextRenderer]::MeasureText($text, $font, [Drawing.Size]::new([Math]::Max(60, $room - $lead), 0), $flags -bor [Windows.Forms.TextFormatFlags]::WordBreak)
            if ($side -and $x -gt 14 -and $x + $lead + $size.Width -gt $room + 14) { $x = 14; $y += 22 }
            if ($mark) { [pscustomobject]@{ Text = $mark; X = $x; Y = $y; W = 18; H = 20; Color = $(if ($mark -eq $ok) { 'Ok' } else { 'Danger' }); Bold = $true } }
            [pscustomobject]@{ Text = $text; X = $x + $lead; Y = $y; W = $size.Width + 4; H = $size.Height; Color = 'Ink'; Bold = $false }
            if ($side -and $size.Height -lt 30) { $x += $lead + $size.Width + 24 } else { $x = 14; $y += $size.Height + 4 }
        }
    }.GetNewClosure()
    $fit = { $end = @(& $lay | ForEach-Object { $_.Y + $_.H }) | Measure-Object -Maximum; $panel.Height = [int]($end.Maximum ?? 30) + 11; $panel.Invalidate() }.GetNewClosure()
    $panel.Add_TextChanged($fit); $panel.Add_SizeChanged({ if ($panel.Text) { & $fit } }.GetNewClosure())
    $panel.Add_Paint({
            param($s, $e)
            $pen = [Drawing.Pen]::new($colors.Edge); try { $e.Graphics.DrawRectangle($pen, 0, 0, $s.Width - 1, $s.Height - 1) } finally { $pen.Dispose() }
            foreach ($piece in & $lay) {
                [Windows.Forms.TextRenderer]::DrawText($e.Graphics, $piece.Text, $(if ($piece.Bold) { $bold } else { $font }), [Drawing.Rectangle]::new($piece.X, $piece.Y, $piece.W, $piece.H + 2), $colors[$piece.Color], [Windows.Forms.TextFormatFlags]'NoPrefix, NoPadding, WordBreak')
            }
        }.GetNewClosure())
    $panel.Add_Disposed({ $font.Dispose(); $bold.Dispose() }.GetNewClosure())
    $panel
}

function New-RdtUiCaption {
    <# The name above a field. A label writes a few pixels in from its edge, so it stands in a panel, moved back in line with the field. #>
    param([string]$Text, [string]$Color = 'Soft')
    $box = [Windows.Forms.Panel]@{ Height = 24; Margin = '0,0,0,2' }
    $label = [Windows.Forms.Label]@{ Text = $Text; AutoSize = $false; AutoEllipsis = $true; UseMnemonic = $false; ForeColor = Get-RdtUiColor $Color; Font = [Drawing.Font]::new('Segoe UI', 10, [Drawing.FontStyle]::Bold) }
    $box.Controls.Add($label)
    $box.Add_SizeChanged({ $label.SetBounds(-2, 0, $box.Width + 2, 24) }.GetNewClosure())
    $box.Width = 300
    $box
}

function New-RdtUiCell {
    <# A small field with its name above it, for a row of such fields. -Below: a label under the field. #>
    param([string]$Caption, [Parameter(Mandatory)][Windows.Forms.Control]$Frame, [Windows.Forms.Label]$Below, [string[]]$Notice)
    $cell = [Windows.Forms.Panel]@{ Margin = '0,0,20,16'; Width = 300 }
    $name = New-RdtUiCaption -Text $Caption
    $about = if ($Notice) { [Windows.Forms.Label]@{ Text = $Notice -join "`r`n"; AutoSize = $false; Height = 20 * $Notice.Count; ForeColor = Get-RdtUiColor Warn } }
    $cell.Controls.AddRange(@($name, $Frame) + @($about, $Below | Where-Object { $_ }))
    $place = {
        $w = $cell.Width; $y = 0
        $name.SetBounds(0, 0, $w, 24); $y = 26
        if ($about) { $about.SetBounds(0, $y, $w, $about.Height); $y += $about.Height + 2 }
        $Frame.SetBounds(0, $y, $w, $Frame.Height); $y += $Frame.Height
        if ($Below -and $Below.Text) { $Below.SetBounds(-2, $y + 4, $w + 2, 20); $y += 24 }
        if ($cell.Height -ne $y) { $cell.Height = $y }
    }.GetNewClosure()
    $cell.Add_SizeChanged($place)
    if ($Below) { $Below.AutoSize = $false; $Below.Add_TextChanged($place) }
    & $place
    $cell
}

function New-RdtUiRow {
    <# Small fields (New-RdtUiCell) side by side: up to three, fewer on a narrow page; four stand two by two. Set the width of the row. #>
    param([Parameter(Mandatory)][Windows.Forms.Panel[]]$Cells)
    $row = [Windows.Forms.Panel]@{ Margin = '0,0,0,0'; Width = 600; BackColor = Get-RdtUiColor Back }
    $row.Controls.AddRange($Cells)
    $state = @{ Busy = $false }
    $place = {
        if ($state.Busy) { return }
        $state.Busy = $true
        try {
            $columns = if ($row.Width -lt 460) { 1 } elseif ($row.Width -lt 640 -or $Cells.Count -in 1, 2, 4) { 2 } else { 3 }
            $w = [int][Math]::Floor(($row.Width - 20 * ($columns - 1)) / $columns)
            $y = 0
            for ($i = 0; $i -lt $Cells.Count; $i += $columns) {
                $high = 0
                for ($k = $i; $k -lt [Math]::Min($Cells.Count, $i + $columns); $k++) {
                    $Cells[$k].Location = [Drawing.Point]::new(($k - $i) * ($w + 20), $y); $Cells[$k].Width = $w
                    $high = [Math]::Max($high, $Cells[$k].Height)
                }
                $y += $high + 18
            }
            if ($row.Height -ne $y) { $row.Height = $y }
        } finally { $state.Busy = $false }
    }.GetNewClosure()
    $row.Add_SizeChanged($place)
    foreach ($cell in $Cells) { $cell.Add_SizeChanged($place) }
    & $place
    $row
}

function New-RdtUiText {
    <# A framed text that wraps and scrolls when it is long. Returns its Panel for the page and the Label that holds the text. #>
    param([float]$Size = 10)
    $flow = [Windows.Forms.FlowLayoutPanel]@{ FlowDirection = 'TopDown'; WrapContents = $false; BackColor = Get-RdtUiColor Paper; Padding = '14,10,14,10' }
    $label = [Windows.Forms.Label]@{ AutoSize = $true; Margin = '0,0,0,0'; ForeColor = Get-RdtUiColor Ink; UseMnemonic = $false; Font = [Drawing.Font]::new((Get-RdtUiFontFamily), $Size) }
    $flow.Controls.Add($label)
    $box = New-RdtUiScroll -Panel $flow -Framed
    $box.Add_SizeChanged({ $label.MaximumSize = [Drawing.Size]::new([Math]::Max(80, $box.ClientSize.Width - 34), 0) }.GetNewClosure())
    [pscustomobject]@{ Panel = $box; Label = $label }
}
