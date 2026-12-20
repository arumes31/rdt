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

function ConvertTo-RdtProgressView {
    <# Screen model from the progress JSON: rows, header texts, percent. #>
    param([Parameter(Mandatory)]$Data)
    # Skipped steps (other deployment types, other phases, disabled) are noise: hide them.
    $all = @($Data.Steps)
    $runningStep = if ([int]$Data.Current -ge 0 -and [int]$Data.Current -lt $all.Count) { $all[[int]$Data.Current] } else { $null }
    $steps = @($all | Where-Object { $_.Status -ne 'skipped' })
    $rows = foreach ($s in $steps) {
        $style = Get-RdtProgressStatusStyle -Status $s.Status
        [pscustomobject]@{ Name = $s.Name; Group = $s.Group; Status = $s.Status
            Glyph = $style.Glyph; Color = $style.Color; Bold = $style.Bold }
    }
    $finished = @($steps | Where-Object { $_.Status -in 'done', 'failed' }).Count
    $current = if ($runningStep) { [array]::IndexOf($steps, $runningStep) } else { -1 }
    # A successful run can end on a hidden step, leaving no selected visible row.
    $position = if ($Data.State -eq 'succeeded') { $steps.Count } else { [Math]::Max(1, $current + 1) }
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
        Percent  = if ($steps.Count) { [int](100 * $finished / $steps.Count) } else { 0 }
        Failed   = $Data.State -eq 'failed'
        Error    = if ($Data.State -eq 'failed') { "$($Data.Message)`nLog: $($Data.LogPath)" } else { '' }
        Rows     = @($rows)
    }
}

if (-not $ProgressPath) { return }

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace '' -Name RdtForeground -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
'@
[System.Windows.Forms.Application]::EnableVisualStyles()
[void][System.Windows.Forms.Application]::SetHighDpiMode('PerMonitorV2')
$c = { param($hex) [System.Drawing.ColorTranslator]::FromHtml($hex) }
$bg = & $c '#1B1B1F'; $fg = & $c '#F3F3F3'; $accent = & $c '#4CC2FF'
$font = { param($size, $style = 'Regular') [System.Drawing.Font]::new('Segoe UI', $size, [System.Drawing.FontStyle]$style) }

$form = [System.Windows.Forms.Form]@{ Text = 'RDT deployment'; BackColor = $bg; ForeColor = $fg
    FormBorderStyle = 'None'; WindowState = 'Maximized'; TopMost = $true; StartPosition = 'CenterScreen' }

$header = [System.Windows.Forms.Panel]@{ Dock = 'Top'; Height = 190; Padding = '48,28,48,12' }
$title = [System.Windows.Forms.Label]@{ Dock = 'Top'; Height = 56; Font = (& $font 26 'Bold'); Text = 'Deploying Windows' }
$sub = [System.Windows.Forms.Label]@{ Dock = 'Top'; Height = 30; Font = (& $font 11); ForeColor = (& $c '#B0B0B0') }
$currentLbl = [System.Windows.Forms.Label]@{ Dock = 'Top'; Height = 36; Font = (& $font 14 'Bold'); ForeColor = $accent; AutoEllipsis = $true }
$barRow = [System.Windows.Forms.Panel]@{ Dock = 'Top'; Height = 28 }
$counter = [System.Windows.Forms.Label]@{ Dock = 'Right'; Width = 160; Font = (& $font 10); TextAlign = 'MiddleRight' }
$bar = [System.Windows.Forms.Panel]@{ Dock = 'Fill' }
$script:percent = 0
$bar.Add_Paint({
        param($s, $e)
        $y = [int]($s.Height / 2) - 3
        $e.Graphics.FillRectangle([System.Drawing.SolidBrush]::new((& $c '#3A3A40')), 0, $y, $s.Width - 16, 6)
        $e.Graphics.FillRectangle([System.Drawing.SolidBrush]::new($script:barColor), 0, $y, [int](($s.Width - 16) * $script:percent / 100), 6)
    })
$script:barColor = $accent
$barRow.Controls.AddRange(@($bar, $counter))
# Dock order: last added docks first.
$header.Controls.AddRange(@($barRow, $currentLbl, $sub, $title))

$errorBox = [System.Windows.Forms.Label]@{ Dock = 'Bottom'; Height = 110; Visible = $false; Padding = '48,16,48,16'
    BackColor = (& $c '#5A1D1D'); ForeColor = $fg; Font = (& $font 12) }

$list = [System.Windows.Forms.ListBox]@{ Dock = 'Fill'; DrawMode = 'OwnerDrawFixed'; ItemHeight = 34; BorderStyle = 'None'
    BackColor = (& $c '#232328'); ForeColor = $fg; IntegralHeight = $false; SelectionMode = 'None' }
$listHost = [System.Windows.Forms.Panel]@{ Dock = 'Fill'; Padding = '48,8,48,24' }
$listHost.Controls.Add($list)
$script:rows = @()
$list.Add_DrawItem({
        param($s, $e)
        if ($e.Index -lt 0 -or $e.Index -ge $script:rows.Count) { return }
        $r = $script:rows[$e.Index]
        $g = $e.Graphics
        $rowBg = if ($r.Status -eq 'running') { & $c '#2E3A46' } else { $s.BackColor }
        $g.FillRectangle([System.Drawing.SolidBrush]::new($rowBg), $e.Bounds)
        $col = & $c $r.Color
        $style = if ($r.Bold) { 'Bold' } else { 'Regular' }
        $y = $e.Bounds.Y + 6
        [System.Windows.Forms.TextRenderer]::DrawText($g, $r.Glyph, (& $font 12 'Bold'), [System.Drawing.Point]::new($e.Bounds.X + 14, $y), $col)
        $nameCol = if ($r.Status -in 'pending', 'skipped') { $col } else { $fg }
        [System.Windows.Forms.TextRenderer]::DrawText($g, $r.Name, (& $font 12 $style), [System.Drawing.Point]::new($e.Bounds.X + 52, $y), $nameCol)
        if ($r.Group) {
            $gw = [System.Windows.Forms.TextRenderer]::MeasureText($r.Group, (& $font 10)).Width
            [System.Windows.Forms.TextRenderer]::DrawText($g, $r.Group, (& $font 10), [System.Drawing.Point]::new($e.Bounds.Right - $gw - 16, $y + 3), (& $c '#808080'))
        }
    })

$form.Controls.AddRange(@($listHost, $errorBox, $header))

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
            if (-not (Test-Path -LiteralPath $ProgressPath)) { if ($engineGone) { $form.Close() }; return }
            $stamp = (Get-Item -LiteralPath $ProgressPath).LastWriteTimeUtc
            $data = $null
            if ($stamp -ne $script:stamp) {
                $data = Get-Content -LiteralPath $ProgressPath -Raw | ConvertFrom-Json
                $script:stamp = $stamp; $script:data = $data
            }
            $d = $script:data
            if ($d -and ($d.Close -or ($engineGone -and $d.State -ne 'failed'))) { $form.Close(); return }
            if (-not $data) { return }
            $v = ConvertTo-RdtProgressView -Data $data
            $title.Text = $v.Title; $sub.Text = $v.Subtitle; $currentLbl.Text = $v.Current
            $counter.Text = $v.Counter; $script:percent = $v.Percent
            $script:barColor = if ($v.Failed) { & $c '#FF6B6B' } else { $accent }
            $currentLbl.ForeColor = $script:barColor
            $errorBox.Text = $v.Error; $errorBox.Visible = $v.Failed
            # On failure the technician needs the console and the failure prompt.
            if ($v.Failed) { $form.TopMost = $false }
            $script:rows = $v.Rows
            $list.BeginUpdate()
            if ($list.Items.Count -ne $v.Rows.Count) { $list.Items.Clear(); foreach ($r in $v.Rows) { [void]$list.Items.Add($r.Name) } }
            $list.EndUpdate()
            if ($v.Index -ge 0) {
                $visible = [int]($list.ClientSize.Height / $list.ItemHeight)
                $list.TopIndex = [Math]::Max(0, $v.Index - [int]($visible / 2))
            }
            $list.Invalidate(); $bar.Invalidate()
        } catch {
            Write-Verbose "Progress refresh failed, retrying on next tick: $($_.Exception.GetType().Name)"
        }
    })
$form.Add_Shown({ $form.Activate(); $timer.Start() })
[void]$form.ShowDialog()
