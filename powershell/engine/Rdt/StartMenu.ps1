# The start menu of Windows PE, before the wizard: deploy, erase, look at the PC, command prompt, restart.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

function Test-RdtStartMenu {
    <# The menu comes up where somebody answers the wizard anyway. SkipStartMenu=YES leaves it out, unless there is a wipe to choose. #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Wipes, [string]$Phase)
    if ($Phase -ne 'WinPE' -or (Get-RdtCurrentPhase) -ne 'WinPE') { return $false }
    if (@($Wipes | Where-Object { $_ }).Count) { return $true }
    (Get-RdtVariable $Variables 'WizardMode') -ine 'Console' -and -not (Test-RdtYes $Variables 'SkipStartMenu')
}

function Get-RdtStartMenuEntries {
    <# Id, Title, Note, Icon (Segoe MDL2 Assets) and Key of each entry. The Id of a wipe is wipe: and its sequence. #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Wipes)
    $entry = { param($id, $title, $note, $icon, $key) [pscustomobject]@{ Id = $id; Title = $title; Note = Get-RdtText $note; Icon = [string][char]$icon; Key = $key } }
    $wipeList = @($Wipes | Where-Object { $_ })
    $number = 1
    & $entry 'deploy' (Get-RdtText 'Deploy Windows') 'Choose a task sequence and install this PC' 0xE7F4 "$number"
    foreach ($wipe in $wipeList) {
        $number++
        $title = Get-RdtText 'Erase this PC for good'
        & $entry "wipe:$($wipe.Value)" $(if ($wipeList.Count -gt 1) { "${title}: $($wipe.Value)" } else { $title }) 'Before you give it away. Asks for the serial number' 0xE74D "$number"
    }
    $number++
    & $entry 'about' (Get-RdtText 'About this PC') 'Model, serial number, firmware, network and disks' 0xE946 "$number"
    if ((Get-RdtVariable $Variables 'StartMenuCommandPrompt') -notin 'NO', 'FALSE', '0') { & $entry 'prompt' (Get-RdtText 'Command prompt') 'For troubleshooting' 0xE756 'F8' }
    & $entry 'restart' (Get-RdtText 'Restart') 'Leaves this PC as it is' 0xE7E8 'Esc'
}

function Get-RdtPcFacts {
    <# What a technician wants to know about the PC, as Label and Value. #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Disks = @(), [string[]]$Network = @())
    $of = { param($name) Get-RdtVariable $Variables $name }
    $yes = { param($value) Get-RdtText $(if ($value -ieq 'TRUE') { 'Yes' } else { 'No' }) }
    $memory = 0; [void][int]::TryParse((& $of 'Memory'), [ref]$memory)
    $rows = [ordered]@{
        'Model' = "$(& $of 'Make') $(& $of 'Model')".Trim(); 'Serial number' = & $of 'SerialNumber'; 'Asset tag' = & $of 'AssetTag'
        'Computer name' = & $of 'OSDComputerName'; 'Memory' = if ($memory) { "$([Math]::Round($memory / 1024)) GB" }
        'BIOS version' = & $of 'SMBIOSBIOSVersion'; 'UEFI' = if (& $of 'IsUEFI') { & $yes (& $of 'IsUEFI') }
        'MAC address' = & $of 'MacAddress001'; 'Network' = $Network -join "`n"
        'Disks' = @(foreach ($disk in $Disks | Where-Object { $null -ne $_.Index }) { Get-RdtDiskPreview $disk | ForEach-Object { Get-RdtText $_ } }) -join "`n" }
    foreach ($label in $rows.Keys) { if ($rows[$label]) { [pscustomobject]@{ Label = Get-RdtText $label; Value = [string]$rows[$label] } } }
}

function Show-RdtStartMenu {
    <#
        Returns 'deploy', 'restart' or 'wipe:<sequence>'. Looking at the PC and the command prompt come back to the menu.
        -PassThru returns the form unshown with its parts, for tests.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Wipes, [switch]$PassThru)
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $entries = @(Get-RdtStartMenuEntries -Variables $Variables -Wipes $Wipes)
    $colors = @{}; foreach ($n in 'Back', 'Paper', 'Field', 'Ink', 'Muted', 'Soft', 'Accent', 'Selected', 'Line', 'Edge', 'Danger') { $colors[$n] = Get-RdtUiColor $n }
    $regular = Get-RdtUiFontFamily
    $fonts = @{ Title = [Drawing.Font]::new('Segoe UI', 12, [Drawing.FontStyle]::Bold); Note = [Drawing.Font]::new($regular, 9.5); Icon = [Drawing.Font]::new('Segoe MDL2 Assets', 17); Name = [Drawing.Font]::new('Segoe UI', 19, [Drawing.FontStyle]::Bold) }
    $form = [Windows.Forms.Form]@{ Text = 'RDT Setup'; BackColor = $colors.Back; ForeColor = $colors.Ink; Font = [Drawing.Font]::new($regular, 10); FormBorderStyle = 'None'; WindowState = 'Maximized'; TopMost = $true; KeyPreview = $true; StartPosition = 'CenterScreen' }
    $form.Add_Shown({ $this.Activate() })
    $logo = Get-RdtUiLogo
    $brand = $script:RdtUiBrand

    $list = [Windows.Forms.ListBox]@{ Name = 'start-menu'; DrawMode = 'OwnerDrawFixed'; ItemHeight = 62; BorderStyle = 'None'; IntegralHeight = $false; BackColor = $colors.Field; ForeColor = $colors.Ink; DisplayMember = 'Title' }
    foreach ($item in $entries) { [void]$list.Items.Add($item) }
    $list.SelectedIndex = 0
    $list.Add_DrawItem({
            param($s, $e)
            if ($e.Index -lt 0) { return }
            $g = $e.Graphics; $r = $e.Bounds; $item = $s.Items[$e.Index]
            $on = ($e.State -band [Windows.Forms.DrawItemState]::Selected) -ne 0
            $brush = [Drawing.SolidBrush]::new($(if ($on) { $colors.Selected } else { $colors.Field })); $pen = [Drawing.Pen]::new($colors.Line)
            $key = [Drawing.Rectangle]::new($r.Right - 56, $r.Y + 18, 38, 25)
            try {
                $g.FillRectangle($brush, $r)
                if ($on) { $brush.Color = $colors.Accent; $g.FillRectangle($brush, $r.X, $r.Y + 7, 3, $r.Height - 14) }
                $g.DrawLine($pen, $r.X, $r.Bottom - 1, $r.Right, $r.Bottom - 1)
                $pen.Color = $colors.Edge; $g.DrawRectangle($pen, $key)
            } finally { $brush.Dispose(); $pen.Dispose() }
            $middle = [Windows.Forms.TextFormatFlags]'HorizontalCenter, VerticalCenter, NoPrefix'; $left = [Windows.Forms.TextFormatFlags]'Left, VerticalCenter, EndEllipsis, NoPrefix, SingleLine'
            [Windows.Forms.TextRenderer]::DrawText($g, $item.Key, $fonts.Note, $key, $colors.Muted, $middle)
            [Windows.Forms.TextRenderer]::DrawText($g, $item.Icon, $fonts.Icon, [Drawing.Rectangle]::new($r.X + 12, $r.Y, 44, $r.Height), $(if ($item.Id -like 'wipe:*') { $colors.Danger } else { $colors.Accent }), $middle)
            [Windows.Forms.TextRenderer]::DrawText($g, $item.Title, $fonts.Title, [Drawing.Rectangle]::new($r.X + 64, $r.Y + 8, $r.Width - 132, 24), $colors.Ink, $left)
            [Windows.Forms.TextRenderer]::DrawText($g, $item.Note, $fonts.Note, [Drawing.Rectangle]::new($r.X + 64, $r.Y + 32, $r.Width - 132, 20), $(if ($on) { $colors.Soft } else { $colors.Muted }), $left)
        }.GetNewClosure())

    $head = [Windows.Forms.Panel]@{ Height = 84; BackColor = $colors.Back }
    $nameText = if ($brand.Name) { $brand.Name } else { 'RDT Setup' }
    $head.Add_Paint({
            param($s, $e)
            $wide = [Windows.Forms.TextRenderer]::MeasureText($nameText, $fonts.Name).Width
            $scale = if ($logo) { [Math]::Min(60 / $logo.Height, 180 / $logo.Width) } else { 0 }
            $w = if ($logo) { [int]($logo.Width * $scale) } else { 0 }
            $x = [Math]::Max(0, [int](($s.Width - $wide - $w - 14) / 2))
            if ($logo) { $h = [int]($logo.Height * $scale); $e.Graphics.InterpolationMode = 'HighQualityBicubic'; $e.Graphics.DrawImage($logo, $x, [int](($s.Height - $h) / 2), $w, $h) }
            [Windows.Forms.TextRenderer]::DrawText($e.Graphics, $nameText, $fonts.Name, [Drawing.Rectangle]::new($x + $w + 14, 0, $s.Width - $x - $w - 14, $s.Height), $colors.Ink, [Windows.Forms.TextFormatFlags]'Left, VerticalCenter, EndEllipsis, NoPrefix')
        }.GetNewClosure())
    $frame = New-RdtUiListScroll -List $list
    $about = [Windows.Forms.FlowLayoutPanel]@{ FlowDirection = 'TopDown'; WrapContents = $false; BackColor = $colors.Paper; Padding = '18,12,18,12' }
    $aboutFrame = New-RdtUiScroll -Panel $about -Framed; $aboutFrame.Visible = $false
    $back = [Windows.Forms.Button]@{ Name = 'back'; Text = Get-RdtText 'Back'; Width = 120; Height = 40; Visible = $false }; Set-RdtUiButton -Button $back
    $foot = [Windows.Forms.Label]@{ AutoSize = $false; Height = 44; ForeColor = $colors.Muted; Font = $fonts.Note; TextAlign = 'TopCenter'; UseMnemonic = $false }
    $netRead = ${function:Get-RdtNetworkStatus}; $netFormat = ${function:Format-RdtNetworkStatus}
    $network = { @(& $netFormat -Status @(& $netRead)) }.GetNewClosure()
    $device = @("$(Get-RdtVariable $Variables 'Make') $(Get-RdtVariable $Variables 'Model')".Trim(), (Get-RdtVariable $Variables 'SerialNumber') | Where-Object { $_ }) -join "  $([char]0x00B7)  "
    $tell = { $foot.Text = (@($device) + @((& $network) -join "  $([char]0x00B7)  ") | Where-Object { $_ }) -join "`r`n" }.GetNewClosure()
    $form.Controls.AddRange(@($head, $frame, $aboutFrame, $back, $foot))
    $state = @{ Picked = ''; Prompt = $null; About = $false }
    $place = {
        $w = [Math]::Min(660, $form.ClientSize.Width - 40); $x = [int](($form.ClientSize.Width - $w) / 2)
        # The page about the PC needs more room than the menu.
        $h = [Math]::Min($(if ($state.About) { 452 } else { $entries.Count * 62 + 2 }), $form.ClientSize.Height - 190)
        $y = [Math]::Max(10, [int](($form.ClientSize.Height - $h - 160) / 2))
        $head.SetBounds($x, $y, $w, 84); $frame.SetBounds($x, $y + 98, $w, $h); $aboutFrame.SetBounds($x, $y + 98, $w, [Math]::Max(120, $h - 52))
        $back.SetBounds($x + $w - 120, $y + 98 + $h - 40, 120, 40); $foot.SetBounds($x, $y + 98 + $h + 14, $w, 44) }.GetNewClosure()
    $form.Add_SizeChanged($place)

    $factsOf = ${function:Get-RdtPcFacts}; $disksOf = ${function:Get-RdtDiskFacts}; $say = ${function:Get-RdtText}
    $page = { param([bool]$on) $state.About = $on; & $place; $frame.Visible = -not $on; $aboutFrame.Visible = $on; $back.Visible = $on; if ($on) { [void]$back.Focus() } else { [void]$list.Focus() } }.GetNewClosure()
    $line = { param($label, $value)
        $row = [Windows.Forms.TableLayoutPanel]@{ ColumnCount = 2; RowCount = 1; AutoSize = $true; Margin = '0,3,0,3' }
        [void]$row.ColumnStyles.Add([Windows.Forms.ColumnStyle]::new('Absolute', 150)); [void]$row.ColumnStyles.Add([Windows.Forms.ColumnStyle]::new('AutoSize'))
        $row.Controls.Add([Windows.Forms.Label]@{ Text = $label; AutoSize = $true; ForeColor = $colors.Muted; Margin = '0,0,0,0'; UseMnemonic = $false }, 0, 0)
        $row.Controls.Add([Windows.Forms.Label]@{ Text = $value; AutoSize = $true; MaximumSize = [Drawing.Size]::new([Math]::Max(200, $about.Width - 230), 0); Margin = '0,0,0,0'; UseMnemonic = $false }, 1, 0)
        $about.Controls.Add($row) }.GetNewClosure()
    $showPc = {
        foreach ($old in @($about.Controls)) { $about.Controls.Remove($old); $old.Dispose() }
        & $page $true
        & $line (& $say 'One moment.') ''; $form.Refresh()
        # The disks can take a while on a PC whose storage service does not answer.
        $disks = try { @(& $disksOf) } catch { @() }
        foreach ($old in @($about.Controls)) { $about.Controls.Remove($old); $old.Dispose() }
        foreach ($fact in & $factsOf -Variables $Variables -Disks $disks -Network (& $network)) { & $line $fact.Label $fact.Value }
    }.GetNewClosure()
    # The menu stays behind the prompt, or the progress screen would cover it, and comes back when it ends.
    $watch = [Windows.Forms.Timer]@{ Interval = 300 }
    $watch.Add_Tick({ if (-not $state.Prompt -or $state.Prompt.HasExited) { $watch.Stop(); $state.Prompt = $null; $form.TopMost = $true; $form.Enabled = $true; $form.Activate() } }.GetNewClosure())
    $prompt = { $form.TopMost = $false; $form.Enabled = $false
        try { $state.Prompt = Start-Process -FilePath $env:ComSpec -ArgumentList '/k', 'title', (& $say 'Command prompt') -WorkingDirectory "$env:SystemRoot\System32" -PassThru } catch { $foot.Text = $_.Exception.Message }
        $watch.Start() }.GetNewClosure()
    $choose = { param($item)
        if (-not $item) { return }
        $list.SelectedItem = $item
        switch -Wildcard ($item.Id) {
            'about' { & $showPc }
            'prompt' { & $prompt }
            default { $state.Picked = $item.Id; $form.DialogResult = 'OK' }
        } }.GetNewClosure()
    $list.Add_MouseClick({ param($s, $e) $i = $list.IndexFromPoint($e.Location); if ($e.Button -eq 'Left' -and $i -ge 0) { & $choose $list.Items[$i] } }.GetNewClosure())
    $back.Add_Click({ & $page $false }.GetNewClosure())
    $form.Add_KeyDown({
            param($s, $e)
            $hit = if ($e.KeyCode -eq 'Enter' -and -not $aboutFrame.Visible) { $list.SelectedItem }
            elseif ($e.KeyCode -eq 'F8') { $entries | Where-Object Key -EQ 'F8' }
            elseif ($e.KeyCode -eq 'Escape') {
                # Escape is pressed easily: it goes back or to the restart, and Enter then restarts.
                if ($aboutFrame.Visible) { & $page $false } else { $list.SelectedIndex = $list.Items.Count - 1 }
                $e.Handled = $true; $e.SuppressKeyPress = $true; return
            }
            elseif (-not $aboutFrame.Visible) { $digit = "$($e.KeyCode)" -replace '^(D|NumPad)(\d)$', '$2'; $entries | Where-Object Key -EQ $digit }
            if ($hit) { $e.Handled = $true; $e.SuppressKeyPress = $true; & $choose $hit }
        }.GetNewClosure())
    $clock = [Windows.Forms.Timer]@{ Interval = 5000 }; $clock.Add_Tick($tell)
    $form.Add_Shown({ & $place; $clock.Start(); [void]$list.Focus() }.GetNewClosure())
    $form.Add_FormClosed({ foreach ($t in @($clock, $watch, $logo) + @($fonts.Values)) { if ($t) { $t.Dispose() } } }.GetNewClosure())
    & $tell; & $place
    if ($PassThru) { return [pscustomobject]@{ Form = $form; List = $list; About = $about; AboutFrame = $aboutFrame; Back = $back; State = $state; Place = $place } }
    try { if ($form.ShowDialog() -ne 'OK') { throw 'deployment cancelled in the wizard' } } finally { $form.Dispose() }
    $state.Picked
}

function Restart-RdtFromMenu {
    <# Nothing was changed on this PC. The error ends the engine while Windows PE goes down. #>
    & wpeutil.exe reboot *> $null
    Start-Sleep -Seconds 30
    throw 'This PC restarts. Nothing was changed.'
}
