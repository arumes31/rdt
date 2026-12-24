#Requires -Version 7.0
<#
.SYNOPSIS
    Full-screen deployment progress screen for the RDT engine (Material Design 3 x Classic Dock).

.DESCRIPTION
    Runs in its own process and only reads the engine's progress file
    (RDTProgress.json, written by Write-RdtProgress), so a UI failure never
    affects the deployment. Dot-source it (no -ProgressPath) to load the
    display logic for tests.
#>
param(
    [string]$ProgressPath,
    [int]$EnginePid
)

. (Join-Path $PSScriptRoot 'Rdt\Language.ps1')
. (Join-Path $PSScriptRoot 'Rdt\Branding.ps1')
. (Join-Path $PSScriptRoot 'Rdt\NetworkStatus.ps1')
. (Join-Path $PSScriptRoot 'Rdt\SystemLoad.ps1')
. (Join-Path $PSScriptRoot 'Rdt\ProgressView.ps1')
. (Join-Path $PSScriptRoot 'Rdt\ScreenView.ps1')
. (Join-Path $PSScriptRoot 'Rdt\FailureView.ps1')
. (Join-Path $PSScriptRoot 'Rdt\QrCode.ps1')

if (-not $ProgressPath) { return }

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
if (-not ('RdtForeground' -as [type])) {
    Add-Type -Namespace '' -Name RdtForeground -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string className, string title);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int w, int h, uint flags);
[DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);
'@
}

function New-RdtRoundedPath {
    param([float]$X, [float]$Y, [float]$W, [float]$H, [float]$Radius)
    $path = [System.Drawing.Drawing2D.GraphicsPath]::new()
    $r = [Math]::Max(0.0, [Math]::Min($Radius, [Math]::Min($W, $H) / 2.0))
    if ($r -le 0.5) {
        $path.AddRectangle([System.Drawing.RectangleF]::new($X, $Y, $W, $H))
        return $path
    }
    $d = $r * 2.0
    $path.AddArc($X, $Y, $d, $d, 180, 90)
    $path.AddArc($X + $W - $d, $Y, $d, $d, 270, 90)
    $path.AddArc($X + $W - $d, $Y + $H - $d, $d, $d, 0, 90)
    $path.AddArc($X, $Y + $H - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

[System.Windows.Forms.Application]::EnableVisualStyles()
[void][System.Windows.Forms.Application]::SetHighDpiMode('PerMonitorV2')

$c = { param($hex) [System.Drawing.ColorTranslator]::FromHtml($hex) }
$bg       = & $c '#1C1C20'
$paper    = & $c '#26272C'
$well     = & $c '#303137'
$track    = & $c '#222328'
$border   = & $c '#3D3E45'
$sel      = & $c '#375369'
$fg       = & $c '#FFFFFF'
$muted    = & $c '#9A9CA5'
$accent   = & $c '#4CB8FF'
$accentLo = & $c '#3AA0E0'
$accentHi = & $c '#6CC6FF'
$green    = & $c '#6CCB5F'
$amber    = & $c '#FFB454'
$red      = & $c '#FF6B6B'

$script:k = 1.0
$script:fonts = @{}
$fontDir = Join-Path ([string]$env:windir) 'Fonts'
$script:regular = if ($env:windir -and -not (Test-Path -LiteralPath "$fontDir\segoeui.ttf") -and (Test-Path -LiteralPath "$fontDir\segoeuisl.ttf")) { 'Segoe UI Semilight' } else { 'Segoe UI' }
$font = {
    param($px, $style = 'Regular', [switch]$Mono)
    $key = "$px|$style|$Mono"
    if (-not $script:fonts.ContainsKey($key)) {
        $family = if ($Mono) { 'Consolas' } elseif ($style -eq 'Regular') { $script:regular } else { 'Segoe UI' }
        $script:fonts[$key] = [System.Drawing.Font]::new($family, [float]([Math]::Max(8, $px * $script:k)), [System.Drawing.FontStyle]$style, [System.Drawing.GraphicsUnit]::Pixel)
    }
    $script:fonts[$key]
}
$text = {
    param($g, $s, $f, $color, $x, $y, $flags = 'NoPadding')
    [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$s, $f, [System.Drawing.Point]::new([int]$x, [int]$y), $color, [System.Windows.Forms.TextFormatFlags]$flags)
}
$script:fill = [System.Drawing.SolidBrush]::new($fg)
$script:line = [System.Drawing.Pen]::new($fg, 1)
$brush = { param($color) $script:fill.Color = $color; $script:fill }
$pen = { param($color, $width) $script:line.Color = $color; $script:line.Width = $width; $script:line }

$form = [System.Windows.Forms.Form]@{
    Text = 'RDT deployment'; BackColor = $bg; ForeColor = $fg
    FormBorderStyle = 'None'; WindowState = 'Maximized'; TopMost = $true; StartPosition = 'CenterScreen'
}
$left = [System.Windows.Forms.PictureBox]@{ Dock = 'Left'; BackColor = $paper }
$right = [System.Windows.Forms.PictureBox]@{ Dock = 'Fill'; BackColor = $bg }

# Upgraded failure panel: log location, scrollable/selectable error tail, Copy log to USB button.
$failPanel = [System.Windows.Forms.Panel]@{ Dock = 'Bottom'; Height = 220; Visible = $false; BackColor = (& $c '#3B1818'); Padding = '32,12,32,12' }
$failTop = [System.Windows.Forms.Panel]@{ Dock = 'Top'; Height = 34; BackColor = (& $c '#3B1818') }
$failTitle = [System.Windows.Forms.Label]@{ Dock = 'Fill'; ForeColor = $fg; TextAlign = 'MiddleLeft'; Font = [System.Drawing.Font]::new('Segoe UI', 12, [System.Drawing.FontStyle]::Bold); Text = 'Deployment failed' }
$copyUsbBtn = [System.Windows.Forms.Button]@{ Dock = 'Right'; Width = 148; Text = 'Copy log to USB'; FlatStyle = 'Flat'; BackColor = $well; ForeColor = $fg; Cursor = 'Hand' }
$copyUsbBtn.FlatAppearance.BorderColor = $border
# The way to the desktop once the deployment has ended in the installed Windows.
$closeBtn = [System.Windows.Forms.Button]@{ Dock = 'Right'; Width = 120; Text = 'Close'; FlatStyle = 'Flat'; BackColor = $well; ForeColor = $fg; Cursor = 'Hand'; Visible = $false }
$closeBtn.FlatAppearance.BorderColor = $border
$closeBtn.Add_Click({ $form.Close() })
$copyStatus = [System.Windows.Forms.Label]@{ Dock = 'Bottom'; Height = 22; ForeColor = $muted; TextAlign = 'MiddleLeft'; Font = [System.Drawing.Font]::new($script:regular, 9) }
$errorBox = [System.Windows.Forms.TextBox]@{
    Dock = 'Fill'; Multiline = $true; ReadOnly = $true; ScrollBars = 'Vertical'; WordWrap = $true
    BorderStyle = 'FixedSingle'; BackColor = (& $c '#241212'); ForeColor = $fg
    Font = [System.Drawing.Font]::new('Consolas', 10)
}
# While the engine waits for a decision: try the step again, go on without it, or stop. It goes on by itself when nobody answers.
$choiceBar = [System.Windows.Forms.FlowLayoutPanel]@{ Dock = 'Bottom'; Height = 44; Visible = $false; Padding = '0,6,0,0'; BackColor = (& $c '#3B1818') }
$choiceHint = [System.Windows.Forms.Label]@{ AutoSize = $true; ForeColor = $fg; Margin = '12,9,0,0'; Font = [System.Drawing.Font]::new($script:regular, 10) }
$script:choiceId = ''; $script:choiceSent = ''
$choiceButtons = [ordered]@{}
foreach ($entry in @('retry', 'Retry this step'), @('skip', 'Skip this step'), @('stop', 'Stop')) {
    $button = [System.Windows.Forms.Button]@{ Text = $entry[1]; Tag = $entry[0]; Width = 148; Height = 32; Margin = '0,0,8,0'; FlatStyle = 'Flat'; BackColor = $well; ForeColor = $fg; Cursor = 'Hand' }
    $button.FlatAppearance.BorderColor = $border
    $button.Add_Click({
            $ask = $script:choiceView
            if (-not $ask -or -not $ask.Open) { return }
            $choice = [string]$this.Tag
            if ($choice -eq 'retry' -and $ask.Erases -and
                [System.Windows.Forms.MessageBox]::Show($form, (Get-RdtText $ask.Question), 'RDT deployment', 'YesNo', 'Warning', 'Button2') -ne 'Yes') { return }
            $problem = Write-RdtFailureAnswer -ProgressPath $ProgressPath -Id $ask.Id -Choice $choice -Confirmed:($choice -eq 'retry' -and $ask.Erases)
            if ($problem) { $copyStatus.Text = Get-RdtText $problem; $copyStatus.ForeColor = $amber; return }
            $script:choiceSent = $ask.Id
            foreach ($b in $choiceButtons.Values) { $b.Enabled = $false }
        })
    $choiceButtons[$entry[0]] = $button
    $choiceBar.Controls.Add($button)
}
$choiceBar.Controls.Add($choiceHint)
$script:choiceView = $null
$failTop.Controls.AddRange(@($failTitle, $copyUsbBtn, $closeBtn))
$failPanel.Controls.AddRange(@($errorBox, $copyStatus, $choiceBar, $failTop))
$recordBox = New-RdtRecordBox
$failPanel.Controls.Add($recordBox)
$copyUsbBtn.Add_Click({
        $path = if ($script:view) { $script:view.LogPath } else { '' }
        $res = Copy-RdtLogToRemovableMedia -LogPath $path
        $copyStatus.Text = $res.Message
        $copyStatus.ForeColor = if ($res.Ok) { $green } else { $amber }
    })

$form.Controls.AddRange(@($right, $failPanel, $left))
$form.Add_Resize({
        $k = [Math]::Max(0.6, [Math]::Min(1.4, $form.ClientSize.Height / 1080))
        if ($k -ne $script:k) {
            foreach ($f in $script:fonts.Values) { $f.Dispose() }
            $script:fonts.Clear()
            $script:k = $k
        }
        $left.Width = [int][Math]::Max(320, [Math]::Min(580, $form.ClientSize.Width * 0.292))
        $left.Invalidate(); $right.Invalidate()
    })

$script:view = $null
$script:data = $null
$script:live = @()
$script:stepKey = $null; $script:stepStart = 0.0; $script:stepOffset = 0.0
$script:dataClock = [Diagnostics.Stopwatch]::StartNew()
# Since the last progress or log line: a long installer writes neither, and that is normal.
$script:newsClock = [Diagnostics.Stopwatch]::StartNew()
$script:clock = [Diagnostics.Stopwatch]::StartNew()
$script:completeClock = $null
$script:rebootClock = $null
$script:rebootStateKey = $null
$script:barRect = $null; $script:dotRect = $null; $script:loadRect = $null; $script:spinRect = $null
$script:network = @(); $script:networkDegraded = $false
$script:loadSample = $null
$script:loadRows = @(Format-RdtSystemLoad -Load $null)
$script:failLogStamp = $null

$script:sweepBlend = [System.Drawing.Drawing2D.ColorBlend]::new(3)
$script:sweepBlend.Colors = @([System.Drawing.Color]::FromArgb(0, $fg), [System.Drawing.Color]::FromArgb(145, $fg), [System.Drawing.Color]::FromArgb(0, $fg))
$script:sweepBlend.Positions = @(0.0, 0.5, 1.0)

$logoPath = Join-Path $PSScriptRoot 'Rdt\logo.png'
$script:logo = if (Test-Path -LiteralPath $logoPath) { [System.Drawing.Image]::FromFile($logoPath) }
$script:look = ''; $script:brand = ''

function Set-RdtProgressLook {
    <# Language, name, accent and logo from the progress file. It repeats them: only a change does something. #>
    param($Look)
    $key = $Look | ConvertTo-Json -Compress
    if ($key -eq $script:look) { return }
    $script:look = $key
    Set-RdtLanguage $Look.Language
    $script:brand = [string]$Look.Name
    $colors = Get-RdtAccentColors ([string]$Look.Accent)
    $script:accent = & $c $colors.Accent; $script:accentHi = & $c $colors.Hover; $script:accentLo = & $c $colors.Down; $script:sel = & $c $colors.Selected
    $copyUsbBtn.Text = Get-RdtText 'Copy log to USB'
    $closeBtn.Text = Get-RdtText 'Close'
    foreach ($entry in @('retry', 'Retry this step'), @('skip', 'Skip this step'), @('stop', 'Stop')) { $choiceButtons[$entry[0]].Text = Get-RdtText $entry[1] }
    if ($Look.Logo -and (Test-Path -LiteralPath $Look.Logo -PathType Leaf)) {
        # Through memory: an open file would stay behind when the cleanup removes its folder.
        try { $image = [System.Drawing.Image]::FromStream([IO.MemoryStream]::new([IO.File]::ReadAllBytes($Look.Logo))) } catch { return }
        if ($script:logo) { $script:logo.Dispose() }
        $script:logo = $image
    }
}

$drawBar = {
    param($g, $v, $k, $x, $w)
    $y = [int](330 * $k); $h = [Math]::Max(6, [int](12 * $k)); $r = [float]($h / 2.0)
    $g.FillRectangle((& $brush $paper), $x - 2, $y - 2, $w + 4, $h + 4)
    $trackPath = New-RdtRoundedPath $x $y $w $h $r
    try {
        $g.FillPath((& $brush $well), $trackPath)
    } finally { $trackPath.Dispose() }

    $pct = [Math]::Max(0, [Math]::Min(100, [int]$v.Percent))
    if ($pct -gt 0) {
        $fw = [float][Math]::Max($h, $w * $pct / 100.0)
        $fillPath = New-RdtRoundedPath $x $y $fw $h $r
        try {
            if ($v.Failed) {
                $g.FillPath((& $brush $red), $fillPath)
            } else {
                $grad = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
                    [System.Drawing.RectangleF]::new($x, $y, [Math]::Max(1, $fw), $h),
                    $accentLo, $accentHi, 0.0)
                try { $g.FillPath($grad, $fillPath) } finally { $grad.Dispose() }
                if ($pct -lt 100) {
                    $band = [Math]::Max($fw * 0.45, 28 * $k)
                    $t = ($script:clock.ElapsedMilliseconds % 1900) / 1900.0
                    $sweep = [System.Drawing.RectangleF]::new($x - $band + ($fw + $band) * $t, $y, $band, $h)
                    $light = [System.Drawing.Drawing2D.LinearGradientBrush]::new($sweep, [System.Drawing.Color]::Transparent, [System.Drawing.Color]::Transparent, 0.0)
                    try {
                        $light.InterpolationColors = $script:sweepBlend
                        $g.SetClip($fillPath); $g.FillRectangle($light, $sweep); $g.ResetClip()
                    } finally { $light.Dispose() }
                }
            }
        } finally { $fillPath.Dispose() }
    }
    $dotR = [float][Math]::Max(2.0, 2.8 * $k)
    $dotColor = if ($v.Failed) { $red } else { $accent }
    $g.FillEllipse((& $brush $dotColor), [float]($x + $w - $h / 2.0 - $dotR), [float]($y + $h / 2.0 - $dotR), $dotR * 2.0, $dotR * 2.0)
    $script:barRect = [System.Drawing.Rectangle]::new($x - 2, $y - 2, $w + 4, $h + 4)
}

$drawLoad = {
    param($g, $k, $x, $w)
    $ly = [int](412 * $k); $lh = [int](214 * $k); $pad = [int](18 * $k)
    $g.FillRectangle((& $brush $paper), $x - 1, $ly - 1, $w + 2, $lh + 2)
    $wellPath = New-RdtRoundedPath $x $ly $w $lh ([float](22 * $k))
    try { $g.FillPath((& $brush $well), $wellPath) } finally { $wellPath.Dispose() }
    & $text $g (Get-RdtText 'SYSTEM LOAD') (& $font 13 'Bold') $muted ($x + $pad) ($ly + [int](14 * $k))
    $ry = $ly + [int](46 * $k); $pitch = [int](54 * $k)
    $bh = [Math]::Max(5, [int](10 * $k)); $br = [float]($bh / 2.0)
    $bw = $w - 2 * $pad
    foreach ($row in @($script:loadRows)) {
        $rc = & $c $row.Color
        & $text $g $row.Label (& $font 13 'Bold') $rc ($x + $pad) $ry
        $valW = [System.Windows.Forms.TextRenderer]::MeasureText($g, $row.Value, (& $font 14 'Bold' -Mono)).Width
        & $text $g $row.Value (& $font 14 'Bold' -Mono) $fg ($x + $w - $pad - $valW) ($ry - 1)
        if ($row.Detail) {
            $dx = $x + $pad + [int](54 * $k)
            $dw = [Math]::Max(10, $x + $w - $pad - $valW - $dx - [int](8 * $k))
            [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$row.Detail, (& $font 12 -Mono),
                [System.Drawing.Rectangle]::new($dx, $ry + 1, $dw, [int](20 * $k)), $muted,
                [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, SingleLine')
        }
        $by = $ry + [int](22 * $k)
        $tp = New-RdtRoundedPath ($x + $pad) $by $bw $bh $br
        try { $g.FillPath((& $brush $track), $tp) } finally { $tp.Dispose() }
        if ($row.Percent -gt 0) {
            $fw = [float][Math]::Max($bh, $bw * [Math]::Min(100, $row.Percent) / 100.0)
            $fp = New-RdtRoundedPath ($x + $pad) $by $fw $bh $br
            try { $g.FillPath((& $brush $rc), $fp) } finally { $fp.Dispose() }
        }
        $dotR = [float][Math]::Max(1.8, 2.3 * $k)
        $g.FillEllipse((& $brush $rc), [float]($x + $pad + $bw - $bh / 2.0 - $dotR), [float]($by + $bh / 2.0 - $dotR), $dotR * 2.0, $dotR * 2.0)
        $ry += $pitch
    }
    $script:loadRect = [System.Drawing.Rectangle]::new($x - 1, $ly - 1, $w + 2, $lh + 2)
}

$drawDot = {
    param($g)
    $r = $script:dotRect
    $g.FillRectangle((& $brush $well), $r)
    $pulse = [int](95 + 160 * (0.5 + 0.5 * [Math]::Sin($script:clock.ElapsedMilliseconds / 1400.0 * 2.0 * [Math]::PI)))
    $g.FillEllipse((& $brush ([System.Drawing.Color]::FromArgb($pulse, $accent))), $r.X + 1, $r.Y + 1, $r.Width - 2, $r.Height - 2)
}

$left.Add_Paint({
        param($s, $e)
        $g = $e.Graphics; $g.SmoothingMode = 'AntiAlias'; $k = $script:k; $v = $script:view
        $x = [int](44 * $k); $w = $s.Width - 2 * $x
        if ($v -and $script:barRect -and $script:barRect.Contains($e.ClipRectangle)) { & $drawBar $g $v $k $x $w; return }
        if ($script:dotRect -and $script:dotRect.Contains($e.ClipRectangle)) { & $drawDot $g; return }
        if ($script:loadRect -and $script:loadRect.Contains($e.ClipRectangle)) { & $drawLoad $g $k $x $w; return }

        $g.DrawLine((& $pen $border 1), $s.Width - 1, 0, $s.Width - 1, $s.Height)
        if ($script:logo) {
            # A wide logo keeps its shape and takes up to a third of the panel.
            $g.InterpolationMode = 'HighQualityBicubic'
            $scale = [Math]::Min(56 * $k / $script:logo.Height, [Math]::Max(56 * $k, $w * 0.36) / $script:logo.Width)
            $lw = [int]($script:logo.Width * $scale); $lh = [int]($script:logo.Height * $scale)
            $g.DrawImage($script:logo, $x, [int](40 * $k + (56 * $k - $lh) / 2), $lw, $lh)
        } else {
            $lw = [int](32 * $k)
            foreach ($i in 0..3) { $g.FillRectangle((& $brush $accent), $x + ($i % 2) * 16 * $k, 52 * $k + [Math]::Floor($i / 2) * 16 * $k, 14 * $k, 14 * $k) }
        }
        $tx = $x + $lw + [int](12 * $k)
        [System.Windows.Forms.TextRenderer]::DrawText($g, $(if ($script:brand) { $script:brand } else { 'RDT Setup' }), (& $font $(if ($script:brand.Length -gt 16) { 20 } else { 26 }) 'Bold'),
            [System.Drawing.Rectangle]::new($tx, [int](42 * $k), $x + $w - $tx, [int](34 * $k)), $fg, [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, NoPrefix, SingleLine')
        & $text $g (Get-RdtText 'Windows Deployment') (& $font 15) $muted $tx ([int](76 * $k))

        # Bottom-anchored footer: network lines highlight amber/red when DHCP or gateway is missing.
        $netColor = if ($script:networkDegraded) { $amber } else { $muted }
        $ny = $s.Height - [int](92 * $k)
        foreach ($line in @($script:network | Select-Object -First 2)) {
            [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$line, (& $font 14 -Mono),
                [System.Drawing.Rectangle]::new($x, $ny, $w, [int](24 * $k)), $netColor,
                [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, SingleLine')
            $ny += [int](24 * $k)
        }
        if ($script:screenStarted -and [RdtScreenView]::Viewed) {
            & $text $g (Get-RdtText $(if ([RdtScreenView]::Controlled) { 'An administrator controls this computer' } else { 'An administrator is viewing this screen' })) (& $font 14 'Bold') $amber $x ($s.Height - [int](122 * $k))
        }
        if (-not $v) { return }

        $color = if ($v.Failed) { $red } elseif ($v.Succeeded) { $green } else { $accent }
        & $text $g (Get-RdtText 'WINDOWS SETUP') (& $font 14 'Bold') $muted $x ([int](124 * $k))
        $big = & $font $(if ($v.Percent -ge 100) { 96 } else { 116 }) 'Bold'
        & $text $g "$($v.Percent)%" $big $color ($x - [int](4 * $k)) ([int](140 * $k))

        $current = if ($v.Failed) { $v.Title }
        elseif ($v.State -eq 'rebooting' -and $null -ne $v.RebootSeconds) {
            $leftSec = [Math]::Max(0, [int]$v.RebootSeconds - [int][Math]::Floor($(if ($script:rebootClock) { $script:rebootClock.Elapsed.TotalSeconds } else { 0 })))
            Get-RdtText "Restarting in {0}s$([char]0x2026)" $leftSec
        }
        elseif ($v.Succeeded) { $v.Title }
        elseif ($v.Percent -ge 100) { Get-RdtText 'Deployment complete' }
        else { $v.Current }
        [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$current, (& $font 24 'Bold'),
            [System.Drawing.Rectangle]::new($x, [int](266 * $k), $w, [int](58 * $k)), $fg,
            [System.Windows.Forms.TextFormatFlags]'WordBreak, EndEllipsis, NoPadding')

        & $drawBar $g $v $k $x $w

        & $text $g $v.Counter (& $font 18) $muted $x ([int](352 * $k))
        $etaText = if ($v.TimeLeftDisplay) { $v.TimeLeftDisplay } else { '' }
        if ($etaText) {
            $ew = [System.Windows.Forms.TextRenderer]::MeasureText($g, $etaText, (& $font 16 'Bold')).Width
            & $text $g $etaText (& $font 16 'Bold') $fg ($x + $w - $ew) ([int](354 * $k))
        }
        if ($v.StartedText) { & $text $g $v.StartedText (& $font 14) $muted $x ([int](380 * $k)) }
        if ($v.Warnings -gt 0 -or $v.Errors -gt 0) {
            $badgeParts = @(if ($v.Errors -gt 0) { Get-RdtText '{0} error' $v.Errors }; if ($v.Warnings -gt 0) { Get-RdtText '{0} warn' $v.Warnings })
            $badgeText = $badgeParts -join " $([char]0x00B7) "
            $badgeColor = if ($v.Errors -gt 0) { $red } else { $amber }
            $bw = [System.Windows.Forms.TextRenderer]::MeasureText($g, $badgeText, (& $font 13 'Bold')).Width
            & $text $g $badgeText (& $font 13 'Bold') $badgeColor ($x + $w - $bw) ([int](380 * $k))
        }

        if ($s.Height -ge 470) { & $drawLoad $g $k $x $w } else { $script:loadRect = $null }

        $script:dotRect = $null
        if (-not $v.Failed -and -not $v.Succeeded -and $v.Percent -lt 100 -and $s.Height -ge 650) {
            $by = [int](646 * $k); $bh = [int](114 * $k); $pad = [int](16 * $k)
            # The lines before the newest one fill the space down to the footer.
            $lineH = [int](24 * $k); $room = [int][Math]::Floor(($s.Height - [int](188 * $k) - $by - $bh) / $lineH)
            $now = $script:live | Select-Object -Last 1
            $before = @($script:live | Select-Object -SkipLast 1 | Select-Object -Last ([Math]::Max(0, $room)))
            if ($before.Count) { $bh += $before.Count * $lineH + [int](6 * $k) }
            $livePath = New-RdtRoundedPath $x $by $w $bh ([float](10 * $k))
            try { $g.FillPath((& $brush $well), $livePath) } finally { $livePath.Dispose() }
            $dot = [Math]::Max(8, [int](10 * $k))
            $script:dotRect = [System.Drawing.Rectangle]::new($x + $pad - 1, [int]($by + $pad + 2 * $k) - 1, $dot + 2, $dot + 2)
            & $drawDot $g
            & $text $g (Get-RdtText 'LIVE') (& $font 13 'Bold') $muted ($x + $pad + $dot + [int](10 * $k)) ($by + $pad - 1)
            $sec = [int]($script:stepOffset + $script:dataClock.Elapsed.TotalSeconds)
            $for = Get-RdtText 'this step {0}' (Format-RdtDuration $sec)
            $fw = [System.Windows.Forms.TextRenderer]::MeasureText($g, $for, (& $font 13 -Mono)).Width
            & $text $g $for (& $font 13 -Mono) $muted ($x + $w - $pad - $fw) ($by + $pad - 1)
            $stall = Test-RdtProgressStall -State $v.State -SinceWriteSeconds $script:newsClock.Elapsed.TotalSeconds
            $lx = $x + $pad; $lw = $w - 2 * $pad; $ly = $by + [int](42 * $k)
            $liveColor = if ($stall -or ${now}?.Warn) { $amber } else { $fg }
            if ($null -ne ${now}?.Percent) {
                $note = Format-RdtLivePercent -Percent $now.Percent -StepSeconds $sec
                $noteW = [System.Windows.Forms.TextRenderer]::MeasureText($g, $note, (& $font 15 'Bold')).Width
                & $text $g $note (& $font 15 'Bold') $fg ($lx + $lw - $noteW) $ly
                [System.Windows.Forms.TextRenderer]::DrawText($g, $(if ($stall) { $stall } else { $now.Text }), (& $font 15),
                    [System.Drawing.Rectangle]::new($lx, $ly, [Math]::Max(10, $lw - $noteW - $pad), [int](24 * $k)),
                    $liveColor, [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, NoPrefix, SingleLine')
                $barH = [Math]::Max(5, [int](10 * $k)); $barY = $ly + [int](34 * $k)
                foreach ($part in @($track, $lw), @($accent, [Math]::Max($barH, $lw * $now.Percent / 100.0))) {
                    $livePath = New-RdtRoundedPath $lx $barY $part[1] $barH ([float]($barH / 2.0))
                    try { $g.FillPath((& $brush $part[0]), $livePath) } finally { $livePath.Dispose() }
                }
            } else {
                [System.Windows.Forms.TextRenderer]::DrawText($g, (@($stall, ${now}?.Text | Where-Object { $_ }) -join "`r`n"), (& $font 15),
                    [System.Drawing.Rectangle]::new($lx, $ly, $lw, [int](64 * $k)),
                    $liveColor, [System.Windows.Forms.TextFormatFlags]'WordBreak, EndEllipsis, NoPadding, NoPrefix')
            }
            $ly = $by + [int](110 * $k)
            foreach ($line in $before) {
                [System.Windows.Forms.TextRenderer]::DrawText($g, $line.Text, (& $font 13), [System.Drawing.Rectangle]::new($lx, $ly, $lw, $lineH),
                    $(if ($line.Warn) { $amber } else { $muted }), [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, NoPrefix, SingleLine')
                $ly += $lineH
            }
        }

        $keepY = $s.Height - [int](172 * $k)
        $hostY = $s.Height - [int](130 * $k)
        if ($keepY -gt [int](640 * $k) -or ($v.Failed -and $keepY -gt [int](450 * $k))) {
            & $text $g (Get-RdtText 'Keep the PC powered on.') (& $font 16) $muted $x $keepY
            [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$v.ComputerName, (& $font 18 'Bold' -Mono),
                [System.Drawing.Rectangle]::new($x, $hostY, $w, [int](28 * $k)), $fg,
                [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, SingleLine')
        }
    })

$drawSpinner = {
    param($g, $cx, $cy, $k)
    $rOuter = [float](14 * $k); $rArc = [float](11 * $k); $rDot = [float](3.8 * $k)
    $box = [System.Drawing.Rectangle]::new([int]($cx - $rOuter - 2), [int]($cy - $rOuter - 2), [int](($rOuter + 2) * 2), [int](($rOuter + 2) * 2))
    $g.FillRectangle((& $brush $paper), $box)
    $g.FillRectangle((& $brush ([System.Drawing.Color]::FromArgb(184, $sel))), $box)
    $g.FillEllipse((& $brush ([System.Drawing.Color]::FromArgb(46, $accent))), $cx - $rOuter, $cy - $rOuter, $rOuter * 2, $rOuter * 2)
    $angle = [float](($script:clock.ElapsedMilliseconds % 2000) / 2000.0 * 360.0)
    $arcPen = [System.Drawing.Pen]::new($accent, [float][Math]::Max(1.8, 2.8 * $k))
    $arcPen.StartCap = 'Round'; $arcPen.EndCap = 'Round'
    try { $g.DrawArc($arcPen, $cx - $rArc, $cy - $rArc, $rArc * 2, $rArc * 2, $angle, 220) } finally { $arcPen.Dispose() }
    $pulse = [int](120 + 135 * (0.5 + 0.5 * [Math]::Sin($script:clock.ElapsedMilliseconds / 1500.0 * 2.0 * [Math]::PI)))
    $g.FillEllipse((& $brush ([System.Drawing.Color]::FromArgb($pulse, $accent))), $cx - $rDot, $cy - $rDot, $rDot * 2, $rDot * 2)
    $script:spinRect = $box
    $script:spinCenter = @($cx, $cy)
}

$right.Add_Paint({
        param($s, $e)
        $g = $e.Graphics; $g.SmoothingMode = 'AntiAlias'; $k = $script:k; $v = $script:view
        if ($v -and $script:spinRect -and $script:spinCenter -and $script:spinRect.Contains($e.ClipRectangle)) {
            & $drawSpinner $g $script:spinCenter[0] $script:spinCenter[1] $k
            return
        }
        $script:spinRect = $null; $script:spinCenter = $null
        if (-not $v) { return }

        $x = [int](64 * $k); $w = $s.Width - 2 * $x
        & $text $g (Get-RdtText 'Installation steps') (& $font 34 'Bold') $fg $x ([int](52 * $k))
        $dw = [System.Windows.Forms.TextRenderer]::MeasureText($g, $v.DoneText, (& $font 20)).Width
        & $text $g $v.DoneText (& $font 20) $muted ($x + $w - $dw) ([int](62 * $k))
        [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$v.Subtitle, (& $font 18),
            [System.Drawing.Rectangle]::new($x, [int](104 * $k), $w, [int](28 * $k)), $muted,
            [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, SingleLine')

        $cardY = [int](150 * $k); $cardH = [Math]::Max(120, $s.Height - $cardY - [int](42 * $k))
        $cardPath = New-RdtRoundedPath $x $cardY $w $cardH ([float](22 * $k))
        try { $g.FillPath((& $brush $paper), $cardPath) } finally { $cardPath.Dispose() }

        $rows = @(Get-RdtProgressDisplayRows -Rows $v.Rows -IncludeMore)
        $innerTop = $cardY + [int](18 * $k)
        $innerBottom = $cardY + $cardH - [int](18 * $k)
        $viewH = [Math]::Max(60, $innerBottom - $innerTop)
        $rh = [int](56 * $k); $sh = [int](36 * $k)
        $y = $innerTop - (Get-RdtProgressOffset -Rows $rows -RowHeight $rh -SubHeight $sh -ViewHeight $viewH -Failed:$v.Failed)

        foreach ($r in $rows) {
            $h = if ($r.Sub) { $sh } else { $rh }
            # Skip rows outside inner card bounds so GDI DrawText never escapes the rounded card.
            if ($y -ge $innerTop -and ($y + $h) -le $innerBottom) {
                $style = Get-RdtProgressStatusStyle -Status $r.Status
                $color = if ($r.Status -eq 'running') { $accent } else { & $c $style.Color }
                if ($r.Sub) {
                    $sx = $x + [int](84 * $k); $cy = [float]($y + $h / 2.0)
                    $g.DrawLine((& $pen ([System.Drawing.Color]::FromArgb(80, $muted)) 2), $sx - [int](26 * $k), $cy, $sx - [int](10 * $k), $cy)
                    $sr = [float](6.5 * $k)
                    if ($r.Status -eq 'done') {
                        $g.FillEllipse((& $brush $green), $sx - $sr, $cy - $sr, $sr * 2, $sr * 2)
                    } elseif ($r.Status -eq 'failed') {
                        $g.FillEllipse((& $brush $red), $sx - $sr, $cy - $sr, $sr * 2, $sr * 2)
                    } elseif ($r.Status -eq 'running') {
                        $g.FillEllipse((& $brush $accent), $sx - $sr, $cy - $sr, $sr * 2, $sr * 2)
                    } else {
                        $g.DrawEllipse((& $pen ([System.Drawing.Color]::FromArgb(140, $muted)) 1.5), $sx - $sr, $cy - $sr, $sr * 2, $sr * 2)
                    }
                    $nw = [System.Windows.Forms.TextRenderer]::MeasureText($g, [string]$r.Note, (& $font 17)).Width
                    $nameW = [Math]::Max(40, ($x + $w - [int](36 * $k) - $nw - [int](12 * $k)) - ($sx + [int](18 * $k)))
                    [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$r.Name,
                        (& $font 19 $(if ($r.Status -eq 'running') { 'Bold' } else { 'Regular' })),
                        [System.Drawing.Rectangle]::new($sx + [int](18 * $k), $y + [int](7 * $k), $nameW, $h - [int](10 * $k)),
                        $(if ($r.Status -in 'pending', 'skipped') { $muted } else { $fg }),
                        [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, SingleLine')
                    if ($r.Note) { & $text $g $r.Note (& $font 17) $color ($x + $w - $nw - [int](36 * $k)) ($y + [int](8 * $k)) }
                } else {
                    if ($r.Status -eq 'running') {
                        $pill = New-RdtRoundedPath ($x + [int](20 * $k)) ($y + [int](3 * $k)) ($w - [int](40 * $k)) ($h - [int](6 * $k)) ([float](8 * $k))
                        try { $g.FillPath((& $brush ([System.Drawing.Color]::FromArgb(184, $sel))), $pill) } finally { $pill.Dispose() }
                    }
                    $cx = [float]($x + [int](50 * $k)); $cy = [float]($y + $h / 2.0)
                    switch ($r.Status) {
                        'done' {
                            $cr = [float](12 * $k)
                            $g.FillEllipse((& $brush $green), $cx - $cr, $cy - $cr, $cr * 2, $cr * 2)
                            $cp = [System.Drawing.Pen]::new($bg, [float][Math]::Max(1.8, 2.5 * $k))
                            $cp.StartCap = 'Round'; $cp.EndCap = 'Round'; $cp.LineJoin = 'Round'
                            try {
                                $pts = [System.Drawing.PointF[]]@(
                                    [System.Drawing.PointF]::new($cx - 5 * $k, $cy + 0.5 * $k),
                                    [System.Drawing.PointF]::new($cx - 1.5 * $k, $cy + 4.2 * $k),
                                    [System.Drawing.PointF]::new($cx + 5.5 * $k, $cy - 3.8 * $k))
                                $g.DrawLines($cp, $pts)
                            } finally { $cp.Dispose() }
                        }
                        'running' { & $drawSpinner $g $cx $cy $k }
                        'failed' {
                            $cr = [float](12 * $k)
                            $g.FillEllipse((& $brush $red), $cx - $cr, $cy - $cr, $cr * 2, $cr * 2)
                            $xp = [System.Drawing.Pen]::new($bg, [float][Math]::Max(1.8, 2.5 * $k))
                            $xp.StartCap = 'Round'; $xp.EndCap = 'Round'
                            try {
                                $d = [float](4.5 * $k)
                                $g.DrawLine($xp, $cx - $d, $cy - $d, $cx + $d, $cy + $d)
                                $g.DrawLine($xp, $cx + $d, $cy - $d, $cx - $d, $cy + $d)
                            } finally { $xp.Dispose() }
                        }
                        'skipped' {
                            $g.DrawLine((& $pen $muted ([float][Math]::Max(1.5, 2 * $k))), $cx - 7 * $k, $cy, $cx + 7 * $k, $cy)
                        }
                        default {
                            $pr = [float](9 * $k)
                            $g.DrawEllipse((& $pen ([System.Drawing.Color]::FromArgb(165, $muted)) ([float][Math]::Max(1.5, 2 * $k))), $cx - $pr, $cy - $pr, $pr * 2, $pr * 2)
                        }
                    }
                    $nw = if ($r.Note) { [System.Windows.Forms.TextRenderer]::MeasureText($g, [string]$r.Note, (& $font 17)).Width } else { 0 }
                    $nameX = $x + [int](78 * $k)
                    $nameW = [Math]::Max(40, ($x + $w - [int](36 * $k) - $nw - $(if ($nw) { [int](14 * $k) } else { 0 })) - $nameX)
                    [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$r.Name,
                        (& $font 22 $(if ($r.Status -eq 'running') { 'Bold' } else { 'Regular' })),
                        [System.Drawing.Rectangle]::new($nameX, $y + [int](14 * $k), $nameW, $h - [int](18 * $k)),
                        $(if ($r.Status -in 'pending', 'skipped') { $muted } else { $fg }),
                        [System.Windows.Forms.TextFormatFlags]'EndEllipsis, NoPadding, SingleLine')
                    if ($r.Note) {
                        & $text $g $r.Note (& $font 17 $(if ($r.Status -eq 'running') { 'Bold' } else { 'Regular' })) `
                            $(if ($r.Status -eq 'running') { $accent } else { $muted }) ($x + $w - $nw - [int](36 * $k)) ($y + [int](17 * $k))
                    }
                }
            }
            $y += $h
        }
    })

foreach ($box in $left, $right) {
    $box.GetType().GetProperty('ResizeRedraw', [Reflection.BindingFlags]'NonPublic, Instance').SetValue($box, $true)
}

$script:stamp = $null; $script:screenStarted = $false; $script:screenAllowed = $null
$timer = [System.Windows.Forms.Timer]@{ Interval = 500 }
$script:ticks = 0; $script:startKills = 0
# This screen covers everything, also a dialog of the engine that opened before it and has the keyboard: whoever
# sits there sees an empty screen, and the engine waits for ever. So it goes behind the dialog.
$giveWay = {
    $dialog = [RdtForeground]::FindWindow([NullString]::Value, 'RDT Setup')
    if ($dialog -eq [IntPtr]::Zero -or -not [RdtForeground]::IsWindowVisible($dialog)) { return }
    [void][RdtForeground]::SetWindowPos($form.Handle, $dialog, 0, 0, 0, 0, 0x13)  # SWP_NOSIZE, SWP_NOMOVE, SWP_NOACTIVATE
    if ([RdtForeground]::GetForegroundWindow() -eq $form.Handle) { [void][RdtForeground]::SetForegroundWindow($dialog) }
}
$timer.Add_Tick({
        & $giveWay
        if ($script:startKills -lt 3 -and $script:ticks -lt 120 -and $script:ticks % 4 -eq 0 -and $script:data -and $script:data.Phase -eq 'FullOS' -and
            [RdtForeground]::GetForegroundWindow() -ne $form.Handle) {
            $startHost = @(Get-Process -Name StartMenuExperienceHost -ErrorAction SilentlyContinue)
            if ($startHost) { $script:startKills++; $startHost | Stop-Process -Force -ErrorAction SilentlyContinue }
        }
        if ($script:ticks++ -lt 40 -and $script:data -and $script:data.Phase -eq 'FullOS' -and -not $form.ContainsFocus) {
            [RdtForeground]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); [RdtForeground]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
            [void][RdtForeground]::SetForegroundWindow($form.Handle); $form.Activate()
        }
        # An administrator with control puts this screen aside to reach what is behind it. It returns when they leave.
        if ($script:screenStarted -and [RdtScreenView]::Aside -ne ($form.WindowState -eq 'Minimized')) {
            $form.WindowState = if ([RdtScreenView]::Aside) { 'Minimized' } else { 'Maximized' }
        }
        try {
            if ($script:ticks % 2 -eq 0) {
                $loadRes = Get-RdtSystemLoad -Previous $script:loadSample
                $script:loadSample = $loadRes.Sample
                $script:loadRows = @(Format-RdtSystemLoad -Load $loadRes)
            }
            $engineGone = $EnginePid -and -not (Get-Process -Id $EnginePid -ErrorAction SilentlyContinue)
            $holdElapsed = if ($script:completeClock) { $script:completeClock.Elapsed.TotalSeconds } else { 0 }
            if (-not (Test-Path -LiteralPath $ProgressPath)) {
                if (Test-RdtProgressClose -Data $script:data -EngineGone $engineGone -FileGone $true -HoldElapsedSeconds $holdElapsed) { $form.Close() }
                return
            }
            $stamp = (Get-Item -LiteralPath $ProgressPath).LastWriteTimeUtc
            $data = $null
            if ($stamp -ne $script:stamp) {
                $data = Get-Content -LiteralPath $ProgressPath -Raw | ConvertFrom-Json
                $script:stamp = $stamp; $script:data = $data; $script:dataClock.Restart(); $script:newsClock.Restart()
                if ($data.PSObject.Properties['Look']?.Value) { Set-RdtProgressLook $data.Look }
                # Not for a deployment that had failed before this screen opened: after a restart, the PC may be somebody's again.
                # An engine that waits for an answer is still at work.
                if (-not $script:screenAllowed) { $script:screenAllowed = $data.State -ne 'failed' -or ($data.PSObject.Properties['Choice']?.Value -and -not $engineGone) }
                if ($script:screenAllowed -and $data.PSObject.Properties['Screen']?.Value) {
                    $script:screenStarted = $true
                    Start-RdtScreenView -Access $data.Screen
                }
                $key = "$($data.Phase)|$($data.Current)"
                if ($key -ne $script:stepKey) { $script:stepKey = $key; $script:stepStart = [double]$data.PSObject.Properties['ActiveSeconds']?.Value }
                $script:stepOffset = [double]$data.PSObject.Properties['ActiveSeconds']?.Value - $script:stepStart
                if ($data.State -eq 'succeeded' -and -not $script:completeClock) { $script:completeClock = [Diagnostics.Stopwatch]::StartNew() }
                if ($data.State -eq 'rebooting') {
                    $rKey = "$($data.Phase)|$($data.Current)|$($data.PSObject.Properties['RebootSeconds']?.Value)"
                    if ($rKey -ne $script:rebootStateKey) { $script:rebootStateKey = $rKey; $script:rebootClock = [Diagnostics.Stopwatch]::StartNew() }
                } else { $script:rebootClock = $null; $script:rebootStateKey = $null }
            }
            $d = $script:data
            if ($script:ticks % 20 -eq 1) {
                $nicStatus = @(Get-RdtNetworkStatus)
                $script:network = @(Format-RdtNetworkStatus -Status $nicStatus)
                $script:networkDegraded = Test-RdtNetworkDegraded -Status $nicStatus
                $left.Invalidate()
            }
            if ($d -and $script:ticks % 2 -eq 0) {
                $tail = @(Get-RdtProgressLogTail -Path ([string]$d.PSObject.Properties['LogPath']?.Value) -Count 6)
                if (($tail | ConvertTo-Json -Compress) -ne ($script:live | ConvertTo-Json -Compress)) { $script:live = $tail; $script:newsClock.Restart() }
            }
            $holdElapsed = if ($script:completeClock) { $script:completeClock.Elapsed.TotalSeconds } else { 0 }
            if (Test-RdtProgressClose -Data $d -EngineGone $engineGone -FileGone $false -HoldElapsedSeconds $holdElapsed) { $form.Close(); return }
            if (-not $d) { return }
            $since = $script:dataClock.Elapsed.TotalSeconds
            $v = ConvertTo-RdtProgressView -Data $d -StepSeconds ($script:stepOffset + $since) -SinceWrite $since
            if ($script:view -and -not $v.Failed -and $v.Percent -lt $script:view.Percent) { $v.Percent = $script:view.Percent }
            $script:view = $v
            # A repeated step runs behind this screen again.
            if ($failPanel.Visible -and -not $v.Failed) { $form.TopMost = $true; $copyStatus.Text = ''; $script:failLogStamp = $null }
            $failPanel.Visible = $v.Failed
            if ($v.Failed) {
                $form.TopMost = $false
                $ask = $script:choiceView = Get-RdtFailureChoiceView -Data $d -EngineGone $engineGone
                if ($ask.Id -ne $script:choiceId) {
                    $script:choiceId = $ask.Id
                    foreach ($b in $choiceButtons.Values) { $b.Enabled = $true }
                }
                $choiceButtons['skip'].Visible = $ask.CanSkip
                $choiceButtons['stop'].Text = Get-RdtText $(if ($ask.Later) { 'Stop, finish later' } else { 'Stop' })
                $choiceBar.Visible = $ask.Open
                $closeBtn.Visible = $ask.CanClose
                $failPanel.Height = if ($ask.Open) { 290 } else { 220 }
                $choiceHint.Text = if ($ask.Open -and $script:choiceSent -eq $ask.Id) { Get-RdtText 'Sent. One moment.' } else { Get-RdtText $ask.Hint }
                $failTitle.Text = if ($ask.Open) { Get-RdtText $ask.Title } elseif ($v.LogPath) { Get-RdtText "Deployment failed $([char]0x2014) log is at {0}" $v.LogPath } else { Get-RdtText 'Deployment failed' }
                Show-RdtRecordBox -Box $recordBox -Data $d
                $logStamp = "$($v.LogPath)|$($script:stamp)"
                if ($logStamp -ne $script:failLogStamp) {
                    $script:failLogStamp = $logStamp
                    $lines = @(Get-RdtProgressLogErrors -Path $v.LogPath -MaxLines 25)
                    $errorBox.Text = (@($v.Error) + @(if ($ask.Why) { ''; $ask.Why }) + @('') + $lines) -join "`r`n"
                }
            }
            if ($data -or $script:ticks % 2 -eq 0) { $left.Invalidate() }
            if ($data) { $right.Invalidate() }
        } catch {
            Write-Verbose "Progress refresh failed, retrying on next tick: $($_.Exception.GetType().Name)"
        }
    })

$animation = [System.Windows.Forms.Timer]@{ Interval = 100 }
$animation.Add_Tick({
        $v = $script:view
        if (-not $v -or $v.Failed -or $v.Percent -ge 100 -or $form.WindowState -eq 'Minimized') { return }
        foreach ($r in $script:barRect, $script:dotRect) { if ($r) { $left.Invalidate($r); $left.Update() } }
        if ($script:spinRect) { $right.Invalidate($script:spinRect); $right.Update() }
    })

$form.Add_FormClosed({
        $timer.Stop(); $timer.Dispose()
        $animation.Stop(); $animation.Dispose()
        foreach ($f in $script:fonts.Values) { $f.Dispose() }
        $script:fonts.Clear()
        foreach ($obj in $script:fill, $script:line, $script:logo, $failTitle.Font, $copyStatus.Font, $errorBox.Font, $choiceHint.Font) {
            if ($obj) { $obj.Dispose() }
        }
    })

$form.Add_Shown({ $form.Activate(); & $giveWay; $timer.Start(); $animation.Start() })
[void][RdtForeground]::SetThreadExecutionState(0x80000003u)
[void]$form.ShowDialog()
