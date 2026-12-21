#Requires -Version 7.0
<#
.SYNOPSIS
    Full-screen deployment progress screen for the RDT engine.

.DESCRIPTION
    Runs in its own process and only reads the engine's progress file
    (RDTProgress.json, written by Write-RdtProgress), so a UI failure never
    affects the deployment. Exits when the deployment succeeded or rebooted and
    the engine process is gone, or when the file sets Close.
    Dot-source it (no -ProgressPath) to load the display logic for tests.
#>
param(
    [string]$ProgressPath,
    [int]$EnginePid
)

function Get-RdtProgressStatusStyle {
    <# Glyph and colour for one step status. #>
    param([string]$Status)
    switch ($Status) {
        'done'    { @{ Glyph = [string][char]0x2713; Color = '#6CCB5F'; Bold = $false } }
        'running' { @{ Glyph = [string][char]0x25B6; Color = '#4CC2FF'; Bold = $true } }
        'failed'  { @{ Glyph = [string][char]0x2715; Color = '#FF6B6B'; Bold = $true } }
        'skipped' { @{ Glyph = [string][char]0x2013; Color = '#7A7A7A'; Bold = $false } }
        default   { @{ Glyph = [string][char]0x25CB; Color = '#A0A0A0'; Bold = $false } }
    }
}

function Get-RdtProgressEstimate {
    <#
        Overall share and time left of the visible steps. Steps weigh what they
        usually take: the image and Windows Update most, each application a little.
        No time is guessed before 90 active seconds and 5 percent.
        StepSeconds (time in the running step) lets a step without substeps
        count by time at the pace of the finished steps: on pace the time left
        counts down, past it the step stops at 95 percent and the time left grows.
        A step with substeps (applications) estimates its own rest at its own pace:
        one slow installer must not be spread over the fast steps before it.
    #>
    param([object[]]$Steps, [double]$ActiveSeconds, [string]$State, [double]$StepSeconds = -1)
    $weight = { param($s)
        $items = @($s.PSObject.Properties['Items']?.Value | Where-Object { $_ })
        switch ([string]$s.PSObject.Properties['Kind']?.Value) {
            'apply' { 30 } 'windowsupdate' { 20 } 'capture' { 20 } 'drivers' { 6 } 'userstate-capture' { 6 } 'userstate-restore' { 6 } 'patches' { 4 }
            'application' { [Math]::Max(4, 2 * $items.Count) } default { 1 }
        } }
    $total = 0.0; $done = 0.0; $running = $null; $seconds = $null
    foreach ($s in $Steps) {
        $w = & $weight $s
        $total += $w
        if ($s.Status -in 'done', 'failed') { $done += $w } elseif ($s.Status -eq 'running') { $running = $s; $runWeight = $w }
    }
    $finished = $done
    $stepLeft = $null
    if ($running) {
        # A running step counts its finished substeps, else its time at the pace so far, else a tenth.
        $items = @($running.PSObject.Properties['Items']?.Value | Where-Object { $_ })
        $closed = @($items | Where-Object { $_.Status -in 'done', 'failed' }).Count
        if ($closed -and $StepSeconds -gt 0) { $stepLeft = $StepSeconds * ($items.Count - $closed) / $closed }
        $part = if ($items.Count) { $closed / $items.Count }
        elseif ($StepSeconds -ge 0 -and $done -gt 0 -and $ActiveSeconds -gt $StepSeconds) {
            [Math]::Min(.95, $StepSeconds / ($runWeight * ($ActiveSeconds - $StepSeconds) / $done))
        } else { .1 }
        $finished += $runWeight * $part
    }
    $percent = if ($State -eq 'succeeded') { 100 } elseif ($total) { [Math]::Min(99, [int][Math]::Floor(100 * $finished / $total)) } else { 0 }
    $left = if ($State -eq 'succeeded') { '' }
    elseif ($State -eq 'failed') { 'Stopped' }
    elseif ($ActiveSeconds -lt 90 -or $percent -lt 5) { 'Estimating time left' }
    else {
        $seconds = if ($null -ne $stepLeft) {
            $before = $ActiveSeconds - $StepSeconds
            $stepLeft + $(if ($done -gt 0 -and $before -gt 0) { ($total - $done - $runWeight) * $before / $done } else { 0 })
        } else { $ActiveSeconds * ($total - $finished) / $finished }
        $minutes = [Math]::Ceiling($seconds / 60)
        if ($minutes -le 1) { 'About a minute left' } else { "About $minutes min left" }
    }
    [pscustomobject]@{ Percent = $percent; TimeLeft = $left; Seconds = $seconds }
}

function ConvertTo-RdtProgressView {
    <# Screen model from the progress JSON: rows, header texts, percent. #>
    param([Parameter(Mandatory)]$Data, [double]$StepSeconds = -1, [double]$SinceWrite = 0)
    # Skipped steps (other deployment types, other phases, disabled) are noise: hide them.
    $all = @($Data.Steps)
    $runningStep = if ([int]$Data.Current -ge 0 -and [int]$Data.Current -lt $all.Count) { $all[[int]$Data.Current] } else { $null }
    $steps = @($all | Where-Object { $_.Status -ne 'skipped' })
    $rows = foreach ($s in $steps) {
        $style = Get-RdtProgressStatusStyle -Status $s.Status
        [pscustomobject]@{ Name = $s.Name; Group = $s.Group; Status = $s.Status
            Glyph = $style.Glyph; Color = $style.Color; Bold = $style.Bold; Items = @($s.PSObject.Properties['Items']?.Value | Where-Object { $_ }) }
    }
    $finished = @($steps | Where-Object { $_.Status -in 'done', 'failed' }).Count
    $current = if ($runningStep) { [array]::IndexOf($steps, $runningStep) } else { -1 }
    # The engine's step is hidden (skipped, like Windows Update turned off): point at the next visible step, else the last.
    if ($runningStep -and $current -lt 0 -and $steps.Count) {
        $current = [Math]::Min($steps.Count - 1, @($all[0..[int]$Data.Current] | Where-Object { $_.Status -ne 'skipped' }).Count)
    }
    # A successful run can end on a hidden step, leaving no selected visible row.
    $position = if ($Data.State -eq 'succeeded') { $steps.Count } else { [Math]::Max(1, $current + 1) }
    # Between writes of the file the deployment keeps running: count the time since.
    $active = [double]$Data.PSObject.Properties['ActiveSeconds']?.Value + $(if ($Data.State -eq 'running') { $SinceWrite } else { 0 })
    $estimate = Get-RdtProgressEstimate -Steps $steps -ActiveSeconds $active -State $Data.State -StepSeconds $StepSeconds
    $phase = switch ($Data.Phase) { 'WinPE' { 'WinPE' } 'FullOS' { 'Windows setup / State Restore' } default { [string]$Data.Phase } }
    $title = switch ($Data.State) {
        'failed' { 'Deployment failed' } 'succeeded' { 'Deployment complete' }
        'rebooting' { 'Restarting to continue' } default { 'Deploying Windows' }
    }
    [pscustomobject]@{
        Title    = $title
        Subtitle = (@($Data.TaskSequence, $Data.ComputerName, $phase
            if ($Data.PSObject.Properties['PhaseNumber']) { "Phase $($Data.PhaseNumber)" }
            if ($Data.PSObject.Properties['ApplicationSeconds'] -and $Data.ApplicationSeconds) {
                "Apps ~ $([math]::Ceiling([double]$Data.ApplicationSeconds / 60)) min"
            }
        ) | Where-Object { $_ }) -join '   |   '
        Current  = if ($current -ge 0 -and $current -lt $steps.Count) { $steps[$current].Name } else { [string]$Data.Message }
        Index    = $current
        Counter  = if (-not $steps.Count) { '' } else { 'Step {0} of {1}' -f $position, $steps.Count }
        Percent  = $estimate.Percent
        TimeLeft = $estimate.TimeLeft
        Done     = $finished
        Total    = $steps.Count
        ComputerName = [string]$Data.ComputerName
        Failed   = $Data.State -eq 'failed'
        Error    = if ($Data.State -eq 'failed') { "$($Data.Message)`nLog: $($Data.LogPath)" } else { '' }
        Rows     = @($rows)
    }
}

function Test-RdtProgressClose {
    <# Whether the screen closes: the file says so, the deployment ended (not failed), or its cleanup removed the file. #>
    param($Data, [bool]$EngineGone, [bool]$FileGone)
    if ($FileGone) {
        # The finish page opens next: it must not open behind this topmost window.
        return $EngineGone -or ($Data -and [bool]@($Data.Steps | Where-Object { $_ -and $_.Key -eq 'cleanup' -and $_.Status -eq 'running' }).Count)
    }
    [bool]($Data -and ($Data.Close -or ($EngineGone -and $Data.State -ne 'failed')))
}

function Get-RdtProgressLogTail {
    <# The newest INFO or WARN message of the engine log for the live box, '' when there is none. Reads only the last 4 KB. #>
    param([string]$Path)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return '' }
    $stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite, Delete')
    try {
        [void]$stream.Seek([Math]::Max(0, $stream.Length - 4096), 'Begin')
        $tail = [IO.StreamReader]::new($stream).ReadToEnd()
    } finally { $stream.Dispose() }
    $line = @($tail -split '\r?\n' | Where-Object { $_ -match '^\S+ \S+ \[(INFO|WARN)\] ' }) | Select-Object -Last 1
    if ($line) { $line -replace '^\S+ \S+ \[\w+\] ', '' } else { '' }
}

function Get-RdtProgressDisplayRows {
    <# Checklist rows: every step, and below a started applications step the six applications around the running one. #>
    param([object[]]$Rows, [int]$Visible = 6)
    foreach ($r in $Rows) {
        $items = @($r.Items | Where-Object { $_ })
        $finished = @($items | Where-Object { $_.Status -in 'done', 'failed' }).Count
        $note = if ($items.Count -and $r.Status -eq 'running') { "$finished of $($items.Count) done" }
        elseif ($items.Count -and $r.Status -eq 'done') { "$($items.Count) apps" } else { [string]$r.Group }
        [pscustomobject]@{ Name = $r.Name; Status = $r.Status; Note = $note; Sub = $false }
        if (-not $items.Count -or $r.Status -notin 'running', 'done', 'failed') { continue }
        $now = $items.Count - 1
        for ($i = 0; $i -lt $items.Count; $i++) { if ($items[$i].Status -in 'running', 'pending') { $now = $i; break } }
        $first = [Math]::Max(0, [Math]::Min($now - 1, $items.Count - $Visible))
        for ($i = $first; $i -lt [Math]::Min($items.Count, $first + $Visible); $i++) {
            $status = [string]$items[$i].Status
            [pscustomobject]@{ Name = "$($i + 1). $($items[$i].Name)"; Status = $status; Sub = $true
                Note = switch ($status) { 'done' { 'Installed' } 'running' { 'Installing' } 'failed' { 'Failed' } default { 'Waiting' } } }
        }
    }
}

. (Join-Path $PSScriptRoot 'Rdt\NetworkStatus.ps1')

if (-not $ProgressPath) { return }

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace '' -Name RdtForeground -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);
'@
[System.Windows.Forms.Application]::EnableVisualStyles()
[void][System.Windows.Forms.Application]::SetHighDpiMode('PerMonitorV2')
$c = { param($hex) [System.Drawing.ColorTranslator]::FromHtml($hex) }
$bg = & $c '#1C1C20'; $paper = & $c '#26272C'; $fg = & $c '#FFFFFF'; $muted = & $c '#9A9CA5'; $accent = & $c '#4CB8FF'; $red = & $c '#FF6B6B'
# Sizes are pixels of a 1080-line screen, scaled to the window: WinPE often runs at 1024 x 768.
$script:k = 1.0
# Paint tools are made once: fonts per size and style (dropped when the scale changes), one brush and one pen recoloured per use.
$script:fonts = @{}
# WinPE lacks the regular Segoe UI face (segoeui.ttf) and draws regular text italic: Semilight stands in (Get-RdtUiFontFamily in the module).
$fontDir = Join-Path ([string]$env:windir) 'Fonts'
$script:regular = if ($env:windir -and -not (Test-Path -LiteralPath "$fontDir\segoeui.ttf") -and (Test-Path -LiteralPath "$fontDir\segoeuisl.ttf")) { 'Segoe UI Semilight' } else { 'Segoe UI' }
$font = { param($px, $style = 'Regular')
    $key = "$px|$style"
    if (-not $script:fonts.ContainsKey($key)) { $script:fonts[$key] = [System.Drawing.Font]::new($(if ($style -eq 'Regular') { $script:regular } else { 'Segoe UI' }), [float]([Math]::Max(8, $px * $script:k)), [System.Drawing.FontStyle]$style, [System.Drawing.GraphicsUnit]::Pixel) }
    $script:fonts[$key] }
$text = { param($g, $s, $f, $color, $x, $y, $flags = 'NoPadding')
    [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$s, $f, [System.Drawing.Point]::new([int]$x, [int]$y), $color, [System.Windows.Forms.TextFormatFlags]$flags) }
$script:fill = [System.Drawing.SolidBrush]::new($fg); $script:line = [System.Drawing.Pen]::new($fg, 1)
$brush = { param($color) $script:fill.Color = $color; $script:fill }
$pen = { param($color, $width) $script:line.Color = $color; $script:line.Width = $width; $script:line }

$form = [System.Windows.Forms.Form]@{ Text = 'RDT deployment'; BackColor = $bg; ForeColor = $fg
    FormBorderStyle = 'None'; WindowState = 'Maximized'; TopMost = $true; StartPosition = 'CenterScreen' }
$left = [System.Windows.Forms.PictureBox]@{ Dock = 'Left'; BackColor = $paper }
$right = [System.Windows.Forms.PictureBox]@{ Dock = 'Fill'; BackColor = $bg }
$errorBox = [System.Windows.Forms.Label]@{ Dock = 'Bottom'; Height = 110; Visible = $false; Padding = '48,16,48,16'
    BackColor = (& $c '#5A1D1D'); ForeColor = $fg; Font = [System.Drawing.Font]::new($script:regular, 12) }
$form.Controls.AddRange(@($right, $errorBox, $left))
$form.Add_Resize({
        $k = [Math]::Max(.6, [Math]::Min(1.4, $form.ClientSize.Height / 1080))
        if ($k -ne $script:k) { foreach ($f in $script:fonts.Values) { $f.Dispose() }; $script:fonts.Clear(); $script:k = $k }
        $left.Width = [int][Math]::Max(300, $form.ClientSize.Width * .27)
        $left.Invalidate(); $right.Invalidate() })
$script:view = $null
# The live box: newest log message, time in the current step; the clock drives the animation.
# Step times are deployment seconds (ActiveSeconds of the file) plus the time since the file was written.
$script:live = ''; $script:stepKey = $null; $script:stepStart = 0.0; $script:stepOffset = 0.0
$script:dataClock = [Diagnostics.Stopwatch]::StartNew(); $script:clock = [Diagnostics.Stopwatch]::StartNew()
$script:barRect = $null; $script:dotRect = $null; $script:network = @()

# Left: the overall progress (percent, current step, segments, step counter, time left, live box, network).
# The animation repaints only the bar or the live dot: those paints draw nothing else, so a frame stays cheap.
$drawBar = { param($g, $v, $k, $x, $w)
    $color = if ($v.Failed) { $red } else { $accent }
    # One segment per visible step while they fit, otherwise one bar.
    $y = [int](560 * $k); $h = [Math]::Max(4, [int](10 * $k))
    $g.FillRectangle((& $brush $paper), $x, $y, $w + 1, $h + 1)
    $shine = $null
    if ($v.Total -gt 0 -and $v.Total -le 24) {
        $gap = 8 * $k; $seg = ($w - ($v.Total - 1) * $gap) / $v.Total
        for ($i = 0; $i -lt $v.Total; $i++) {
            $fill = if ($i -lt $v.Done) { $color } elseif ($i -eq $v.Done -and -not $v.Failed) { [System.Drawing.Color]::FromArgb(115, $color) } else { [System.Drawing.Color]::FromArgb(36, $fg) }
            $g.FillRectangle((& $brush $fill), $x + $i * ($seg + $gap), $y, $seg, $h)
        }
        if ($v.Done -lt $v.Total) { $shine = [System.Drawing.RectangleF]::new($x + $v.Done * ($seg + $gap), $y, $seg, $h) }
    } else {
        $g.FillRectangle((& $brush ([System.Drawing.Color]::FromArgb(36, $fg))), $x, $y, $w, $h)
        $g.FillRectangle((& $brush $color), $x, $y, [int]($w * $v.Percent / 100), $h)
        $shine = [System.Drawing.RectangleF]::new($x, $y, [Math]::Max(1, $w * $v.Percent / 100), $h)
    }
    # A light sweeps over the running segment, so a long step never looks stuck.
    if (-not $v.Failed -and $v.Percent -lt 100 -and $shine) {
        $band = [Math]::Max($shine.Width * .5, 24 * $k); $t = ($script:clock.ElapsedMilliseconds % 1800) / 1800
        $sweep = [System.Drawing.RectangleF]::new($shine.X - $band + ($shine.Width + $band) * $t, $y, $band, $h)
        $light = [System.Drawing.Drawing2D.LinearGradientBrush]::new($sweep, [System.Drawing.Color]::Transparent, [System.Drawing.Color]::Transparent, 0.0)
        try {
            $light.InterpolationColors = $script:sweepBlend
            $g.SetClip($shine); $g.FillRectangle($light, $sweep); $g.ResetClip()
        } finally { $light.Dispose() }
    }
    $script:barRect = [System.Drawing.Rectangle]::new($x, $y, $w + 1, $h + 1)
}
$script:sweepBlend = [System.Drawing.Drawing2D.ColorBlend]::new(3)
$script:sweepBlend.Colors = @([System.Drawing.Color]::FromArgb(0, $fg), [System.Drawing.Color]::FromArgb(150, $fg), [System.Drawing.Color]::FromArgb(0, $fg))
$script:sweepBlend.Positions = @(0.0, 0.5, 1.0)
$drawDot = { param($g)
    $r = $script:dotRect
    $g.FillRectangle((& $brush $paper), $r); $g.FillRectangle((& $brush ([System.Drawing.Color]::FromArgb(14, $fg))), $r)
    $pulse = [int](90 + 165 * (.5 + .5 * [Math]::Sin($script:clock.ElapsedMilliseconds / 1400 * 2 * [Math]::PI)))
    $g.FillEllipse((& $brush ([System.Drawing.Color]::FromArgb($pulse, $accent))), $r.X + 1, $r.Y + 1, $r.Width - 2, $r.Height - 2)
}
$logoPath = Join-Path $PSScriptRoot 'Rdt\logo.png'
$script:logo = if (Test-Path -LiteralPath $logoPath) { [System.Drawing.Image]::FromFile($logoPath) }
$left.Add_Paint({
        param($s, $e)
        $g = $e.Graphics; $g.SmoothingMode = 'AntiAlias'; $k = $script:k; $v = $script:view
        $x = [int](56 * $k); $w = $s.Width - 2 * $x
        if ($v -and $script:barRect -and $script:barRect.Contains($e.ClipRectangle)) { & $drawBar $g $v $k $x $w; return }
        if ($script:dotRect -and $script:dotRect.Contains($e.ClipRectangle)) { & $drawDot $g; return }
        if ($script:logo) {
            $g.InterpolationMode = 'HighQualityBicubic'
            $g.DrawImage($script:logo, $x - 4 * $k, 50 * $k, 64 * $k, 64 * $k)
        } else {
            foreach ($i in 0..3) { $g.FillRectangle((& $brush $accent), $x + ($i % 2) * 16 * $k, 72 * $k + [Math]::Floor($i / 2) * 16 * $k, 14 * $k, 14 * $k) }
        }
        & $text $g 'RDT Setup' (& $font 26 'Bold') $fg ($x + 70 * $k) (66 * $k)
        # The network, also before the first progress: an address without DHCP or gateway explains a stuck share or download.
        $ny = $s.Height - 82 * $k
        foreach ($line in $script:network) { & $text $g $line (& $font 17) $muted $x $ny; $ny += 28 * $k }
        if (-not $v) { return }
        $color = if ($v.Failed) { $red } else { $accent }
        & $text $g 'WINDOWS SETUP' (& $font 17 'Bold') $muted $x (230 * $k)
        $big = & $font $(if ($v.Percent -ge 100) { 124 } else { 150 }) 'Bold'
        & $text $g "$($v.Percent)%" $big $color ($x - 6 * $k) (262 * $k)
        $current = if ($v.Failed) { $v.Title } elseif ($v.Percent -ge 100) { 'All set' } else { $v.Current }
        [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$current, (& $font 32 'Bold'), [System.Drawing.Rectangle]::new($x, [int](464 * $k), $w, [int](84 * $k)), $fg, [System.Windows.Forms.TextFormatFlags]'WordBreak, EndEllipsis, NoPadding')
        & $drawBar $g $v $k $x $w
        & $text $g $v.Counter (& $font 24) $muted $x (600 * $k)
        & $text $g $v.TimeLeft (& $font 24 'Bold') $fg $x (640 * $k)
        & $text $g 'Keep the PC powered on.' (& $font 21) $muted $x (720 * $k)
        # Live box: a pulsing dot, the time in the current step and the newest log message.
        $script:dotRect = $null
        if (-not $v.Failed -and $v.Percent -lt 100) {
            $by = [int](790 * $k); $bh = [int](150 * $k); $pad = [int](16 * $k)
            $g.FillRectangle((& $brush ([System.Drawing.Color]::FromArgb(14, $fg))), $x, $by, $w, $bh)
            $dot = [int](10 * $k)
            $script:dotRect = [System.Drawing.Rectangle]::new($x + $pad - 1, [int]($by + $pad + 2 * $k) - 1, $dot + 2, $dot + 2)
            & $drawDot $g
            & $text $g 'LIVE' (& $font 15 'Bold') $muted ($x + $pad + $dot + 10 * $k) ($by + $pad - 2 * $k)
            $sec = [int]($script:stepOffset + $script:dataClock.Elapsed.TotalSeconds)
            $for = 'this step {0}:{1:00}' -f [Math]::Floor($sec / 60), ($sec % 60)
            $fw = [System.Windows.Forms.TextRenderer]::MeasureText($for, (& $font 15)).Width
            & $text $g $for (& $font 15) $muted ($x + $w - $pad - $fw) ($by + $pad - 2 * $k)
            [System.Windows.Forms.TextRenderer]::DrawText($g, [string]$script:live, (& $font 17), [System.Drawing.Rectangle]::new($x + $pad, $by + [int](46 * $k), $w - 2 * $pad, $bh - [int](56 * $k)), $fg, [System.Windows.Forms.TextFormatFlags]'WordBreak, EndEllipsis, NoPadding')
        }
        & $text $g $v.ComputerName (& $font 21) $muted $x ($s.Height - 120 * $k)
    })

# Right: the checklist; the running applications step opens into its applications.
$right.Add_Paint({
        param($s, $e)
        $g = $e.Graphics; $g.SmoothingMode = 'AntiAlias'; $k = $script:k; $v = $script:view
        if (-not $v) { return }
        $x = [int](80 * $k); $w = $s.Width - $x - [int](96 * $k)
        & $text $g 'Installation steps' (& $font 32 'Bold') $fg $x (72 * $k)
        $done = "$($v.Done) of $($v.Total) done"
        $dw = [System.Windows.Forms.TextRenderer]::MeasureText($done, (& $font 24)).Width
        & $text $g $done (& $font 24) $muted ($x + $w - $dw) (78 * $k)
        & $text $g $v.Subtitle (& $font 19) $muted $x (124 * $k)
        $rows = @(Get-RdtProgressDisplayRows -Rows $v.Rows)
        $top = [int](180 * $k); $rh = [int](56 * $k); $sh = [int](36 * $k)
        # Keep the running row in view.
        $at = 0; $y = 0; foreach ($r in $rows) { if ($r.Status -eq 'running' -and -not $r.Sub) { $at = $y }; $y += $(if ($r.Sub) { $sh } else { $rh }) }
        $y = $top - [Math]::Max(0, [Math]::Min($at - ($s.Height - $top) / 3, $y - ($s.Height - $top - $rh)))
        $g.SetClip([System.Drawing.Rectangle]::new(0, $top, $s.Width, [Math]::Max(0, $s.Height - $top)))
        try {
            foreach ($r in $rows) {
                $h = if ($r.Sub) { $sh } else { $rh }
                if ($y + $h -ge $top - $rh -and $y -lt $s.Height) {
                    $style = Get-RdtProgressStatusStyle -Status $r.Status
                    $color = & $c $style.Color
                    if ($r.Sub) {
                        $sx = $x + 64 * $k
                        $g.DrawLine((& $pen ([System.Drawing.Color]::FromArgb(80, $muted)) 2), $sx - 30 * $k, $y + $h / 2, $sx - 8 * $k, $y + $h / 2)
                        & $text $g $style.Glyph (& $font 17 'Bold') $color $sx ($y + 8 * $k)
                        & $text $g $r.Name (& $font 20 $(if ($r.Status -eq 'running') { 'Bold' } else { 'Regular' })) $(if ($r.Status -eq 'pending') { $muted } else { $fg }) ($sx + 34 * $k) ($y + 6 * $k)
                        $tw = [System.Windows.Forms.TextRenderer]::MeasureText($r.Note, (& $font 18)).Width
                        & $text $g $r.Note (& $font 18) $color ($x + $w - $tw - 24 * $k) ($y + 8 * $k)
                    } else {
                        if ($r.Status -eq 'running') {
                            $g.FillRectangle((& $brush ([System.Drawing.Color]::FromArgb(36, $accent))), $x, $y + 2, $w, $h - 4)
                            $g.DrawRectangle((& $pen $accent ([Math]::Max(1, 2 * $k))), $x, $y + 2, $w, $h - 4)
                        }
                        & $text $g $style.Glyph (& $font 24 'Bold') $color ($x + 28 * $k) ($y + 13 * $k)
                        & $text $g $r.Name (& $font 27 $(if ($r.Status -eq 'pending') { 'Regular' } else { 'Bold' })) $(if ($r.Status -in 'pending', 'skipped') { $muted } else { $fg }) ($x + 74 * $k) ($y + 11 * $k)
                        if ($r.Note) {
                            $tw = [System.Windows.Forms.TextRenderer]::MeasureText($r.Note, (& $font 21)).Width
                            & $text $g $r.Note (& $font 21) $(if ($r.Status -eq 'running') { $accent } else { $muted }) ($x + $w - $tw - 24 * $k) ($y + 17 * $k)
                        }
                    }
                }
                $y += $h
            }
        } finally {
            $g.ResetClip()
        }
    })
foreach ($box in $left, $right) {
    # PictureBox paints double-buffered; a resize must repaint the whole surface.
    $box.GetType().GetProperty('ResizeRedraw', [Reflection.BindingFlags]'NonPublic, Instance').SetValue($box, $true)
}

$script:stamp = $null
$timer = [System.Windows.Forms.Timer]@{ Interval = 500 }
$script:ticks = 0; $script:startKills = 0
$timer.Add_Tick({
        # Windows opens the Start menu at first logon, above topmost windows: take the foreground back.
        # Full OS only: in WinPE the deployment wizard must keep the foreground.
        if ($script:startKills -lt 3 -and $script:ticks -lt 120 -and $script:ticks % 4 -eq 0 -and $script:data.Phase -eq 'FullOS' -and
            [RdtForeground]::GetForegroundWindow() -ne $form.Handle) {
            # Windows 11 opens the Start menu at first logon and draws it above topmost windows.
            # Restarting its host closes it; Windows starts the host again by itself. At most
            # three times: an installer window in front is no reason to keep killing it.
            $startHost = @(Get-Process -Name StartMenuExperienceHost -ErrorAction SilentlyContinue)
            if ($startHost) { $script:startKills++; $startHost | Stop-Process -Force -ErrorAction SilentlyContinue }
        }
        if ($script:ticks++ -lt 40 -and $script:data.Phase -eq 'FullOS' -and -not $form.ContainsFocus) {
            # Windows refuses a background process the foreground (the taskbar just flashes);
            # a synthetic Alt press lifts that lock, and the Start menu closes once it loses focus.
            [RdtForeground]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); [RdtForeground]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
            [void][RdtForeground]::SetForegroundWindow($form.Handle); $form.Activate()
        }
        try {
            $engineGone = $EnginePid -and -not (Get-Process -Id $EnginePid -ErrorAction SilentlyContinue)
            if (-not (Test-Path -LiteralPath $ProgressPath)) { if (Test-RdtProgressClose -Data $script:data -EngineGone $engineGone -FileGone $true) { $form.Close() }; return }
            $stamp = (Get-Item -LiteralPath $ProgressPath).LastWriteTimeUtc
            $data = $null
            if ($stamp -ne $script:stamp) {
                $data = Get-Content -LiteralPath $ProgressPath -Raw | ConvertFrom-Json
                $script:stamp = $stamp; $script:data = $data; $script:dataClock.Restart()
                # A step starts at the deployment time of the first write that shows it running.
                $key = "$($data.Phase)|$($data.Current)"
                if ($key -ne $script:stepKey) { $script:stepKey = $key; $script:stepStart = [double]$data.PSObject.Properties['ActiveSeconds']?.Value }
                $script:stepOffset = [double]$data.PSObject.Properties['ActiveSeconds']?.Value - $script:stepStart
            }
            $d = $script:data
            if ($script:ticks % 20 -eq 1) { $script:network = @(Format-RdtNetworkStatus -Status @(Get-RdtNetworkStatus)); $left.Invalidate() }
            if ($d -and $script:ticks % 2 -eq 0) { $script:live = Get-RdtProgressLogTail -Path ([string]$d.PSObject.Properties['LogPath']?.Value) }
            if (Test-RdtProgressClose -Data $d -EngineGone $engineGone -FileGone $false) { $form.Close(); return }
            if (-not $d) { return }
            # Every tick, not only on a new write: the time left counts down, or grows when a step runs long.
            $since = $script:dataClock.Elapsed.TotalSeconds
            $v = ConvertTo-RdtProgressView -Data $d -StepSeconds ($script:stepOffset + $since) -SinceWrite $since
            # The share never shrinks on screen when a later phase counts its steps anew.
            if ($script:view -and -not $v.Failed -and $v.Percent -lt $script:view.Percent) { $v.Percent = $script:view.Percent }
            $script:view = $v
            $errorBox.Text = $v.Error; $errorBox.Visible = $v.Failed
            # On failure the technician needs the console and the failure prompt.
            if ($v.Failed) { $form.TopMost = $false }
            # Text changes at most once a second (time left, step time): no full repaint on the other ticks.
            if ($data -or $script:ticks % 2 -eq 0) { $left.Invalidate() }
            if ($data) { $right.Invalidate() }
        } catch {
            Write-Verbose "Progress refresh failed, retrying on next tick: $($_.Exception.GetType().Name)"
        }
    })
# The animation repaints only the bar and the live dot, 10 times a second.
# Each rect is painted on its own: Windows would merge two pending rects into one clip, and that clip takes the full repaint.
$animation = [System.Windows.Forms.Timer]@{ Interval = 100 }
$animation.Add_Tick({
        $v = $script:view
        if (-not $v -or $v.Failed -or $v.Percent -ge 100 -or $form.WindowState -eq 'Minimized') { return }
        foreach ($r in $script:barRect, $script:dotRect) { if ($r) { $left.Invalidate($r); $left.Update() } } })
$form.Add_Shown({ $form.Activate(); $timer.Start(); $animation.Start() })
# ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED: the screen stays on while this window is open.
[void][RdtForeground]::SetThreadExecutionState(0x80000003u)
[void]$form.ShowDialog()
