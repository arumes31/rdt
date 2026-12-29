# Read-only Review page shown before Deploy in the graphical wizard.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtWizardReviewLines {
    <#
        Build non-secret summary rows for the final Review page before Deploy.
        Secrets are masked as '********' and disk erase targets are flagged Kind = 'Danger'.
    #>
    param(
        [object[]]$Pages = @(),
        [hashtable]$Answers = @{},
        $Variables = @{},
        $AppById = @{},
        [object[]]$DiskChoices = @(),
        [object[]]$ProfileChoices = @(),
        [object[]]$TaskSequenceChoices = @()
    )
    $rows = [System.Collections.Generic.List[object]]::new()
    $add = { param([string]$label, [string]$value, [string]$kind = 'Normal')
        if ($value) { $rows.Add([pscustomobject]@{ Label = Get-RdtText $label; Value = Get-RdtText $value; Kind = $kind }) } }

    $fields = @($Pages | ForEach-Object Fields)
    foreach ($f in $fields) {
        $name = [string]$f.Name
        # Asked with the image already.
        if ($name -eq 'UILanguage' -and $Answers['WindowsLanguage']) { continue }
        if ($name -eq 'OSDTargetDiskIndex') {
            $diskId = if ($Answers.ContainsKey($name)) { [string]$Answers[$name] } else { [string](Get-RdtVariable $Variables $name) }
            if ($diskId) {
                $match = $DiskChoices | Where-Object Value -EQ $diskId | Select-Object -First 1
                $desc = if ($match) { ($match.Label -replace '\s+', ' ').Trim() } else { "Disk $diskId" }
                & $add 'Disk target' "Erase disk $diskId ($desc)" 'Danger'
            } else {
                & $add 'Disk target' 'No disk erase selected' 'Warn'
            }
            continue
        }
        if ($name -eq 'TaskSequenceID') {
            $tsId = if ($Answers.ContainsKey($name)) { [string]$Answers[$name] } else { [string](Get-RdtVariable $Variables $name) }
            $match = $TaskSequenceChoices | Where-Object Value -EQ $tsId | Select-Object -First 1
            $text = if ($match) { Get-RdtWizardChoiceText $match } else { $tsId }
            $edIdx = if ($Answers.ContainsKey('ImageIndex')) { [string]$Answers['ImageIndex'] } else { [string](Get-RdtVariable $Variables 'ImageIndex') }
            if ($match -and $edIdx -and @($match.PSObject.Properties['Editions']?.Value).Count -gt 1) {
                $ed = @($match.Editions) | Where-Object { [string]$_.Index -eq $edIdx } | Select-Object -First 1
                if ($ed) { $text += " ($(Get-RdtText 'Index {0}' $ed.Index): $($ed.Name))" }
            }
            & $add 'Task sequence' $text
            $guid = if ($Answers.ContainsKey('OSGUID')) { [string]$Answers['OSGUID'] } else { '' }
            $image = if ($match -and $guid) { @($match.PSObject.Properties['Images']?.Value) | Where-Object { $_ -and $_.Guid -eq $guid } | Select-Object -First 1 }
            if ($image) { & $add 'Windows image' $(if ($image.Edition -and $image.Language) { "$($image.EditionName), $($image.LanguageName)" } else { $image.Name }) }
            continue
        }
        if ($name -eq 'ApplicationProfile') {
            $selected = if ($Answers.ContainsKey($name)) { [string]$Answers[$name] } else { Get-RdtVariable $Variables $name }
            $profiles = @(foreach ($id in (Split-RdtApplicationProfiles $selected)) {
                $match = $ProfileChoices | Where-Object Value -EQ $id | Select-Object -First 1
                if ($match) { "$($match.Label) ($(Get-RdtText '{0} apps' @($match.PSObject.Properties['Members']?.Value).Count))" }
                else { $id }
            })
            if ($profiles.Count) {
                & $add 'Customer profiles' ($profiles -join ', ')
            } else {
                & $add 'Customer profiles' '(none)'
            }
            continue
        }
        if ($name -eq 'Applications') {
            $ids = @(@(if ($Answers.ContainsKey($name)) { $Answers[$name] } else { Get-RdtListVariable $Variables $name }) | Where-Object { $_ })
            $names = [System.Collections.Generic.List[string]]::new()
            $totalSec = 0
            # Installed whatever is chosen here, and first.
            foreach ($meta in @($AppById.Values | Where-Object { $_.PSObject.Properties['Mandatory']?.Value })) {
                $names.Add("$($meta.Label) ($(Get-RdtText 'required'))")
                $totalSec += [int]$meta.EstimatedSeconds
            }
            $ids = @($ids | Where-Object { -not ($AppById.ContainsKey([string]$_) -and $AppById[[string]$_].PSObject.Properties['Mandatory']?.Value) })
            if ($ids.Count + $names.Count) {
                foreach ($id in $ids) {
                    $meta = if ($AppById -and $AppById.ContainsKey([string]$id)) { $AppById[[string]$id] } else { $null }
                    if ($meta) {
                        $names.Add([string]$meta.Label)
                        $totalSec += [int]$meta.EstimatedSeconds
                    } else {
                        $names.Add([string]$id)
                        $totalSec += 120
                    }
                }
                $est = Format-RdtAppEstimate -Seconds $totalSec -Count $names.Count
                & $add 'Applications' ("$est — " + ($names -join ', '))
            } else {
                & $add 'Applications' '(none selected)'
            }
            continue
        }
        $val = if ($Answers.ContainsKey($name)) { [string]$Answers[$name] } else { [string](Get-RdtVariable $Variables $name) }
        if ($f.Kind -eq 'Password' -and $val) { $val = '********' }
        elseif ($val -and $f.Choices) {
            $match = @($f.Choices) | Where-Object Value -EQ $val | Select-Object -First 1
            if ($match) { $val = [string]$match.Label }
        }
        & $add ([string]$f.Prompt) $val
    }
    if (-not ($fields.Name -contains 'OSDTargetDiskIndex')) {
        $diskId = [string](Get-RdtVariable $Variables 'OSDTargetDiskIndex')
        if ($diskId) { & $add 'Disk target' "Erase disk $diskId" 'Danger' }
    }
    return @($rows)
}

function Add-RdtWizardReviewPage {
    <# The read-only Review page: one framed table, and what will be erased in a red box below it. Rows is the panel with the rows, Panel the page. #>
    param($Font, $Colors)
    $rows = [Windows.Forms.FlowLayoutPanel]@{ FlowDirection = 'TopDown'; WrapContents = $false; BackColor = Get-RdtUiColor Back }
    $page = New-RdtUiScroll -Panel $rows
    $page.Dock = 'Fill'; $page.Visible = $false
    # Rows as wide as the page, and as high as their text needs. The page gets its size only when it is shown.
    $fit = {
        $width = [Math]::Max(360, $rows.Width)
        $rows.SuspendLayout()
        foreach ($row in @($rows.Controls)) {
            $val, $lbl = $row.Controls[0], $row.Controls[1]
            $space = $width - $row.Padding.Horizontal - $lbl.Width - $val.Padding.Horizontal
            $high = foreach ($part in @($val, $space), @($lbl, ($lbl.Width - $lbl.Padding.Horizontal))) {
                [Windows.Forms.TextRenderer]::MeasureText($part[0].Text, $part[0].Font, [Drawing.Size]::new($part[1], 0), 'WordBreak, TextBoxControl, NoPrefix').Height
            }
            $row.Size = [Drawing.Size]::new($width, [Math]::Max(44, ($high | Measure-Object -Maximum).Maximum + 20))
        }
        $rows.ResumeLayout()
    }.GetNewClosure()
    $rows.Add_SizeChanged($fit)
    $edge = Get-RdtUiColor Edge; $soft = Get-RdtUiColor Soft
    $render = {
        param([object[]]$Lines)
        $rows.SuspendLayout()
        foreach ($old in @($rows.Controls)) { $rows.Controls.Remove($old); $old.Dispose() }
        # What is lost stands last, right above the button that does it.
        $first = $true
        foreach ($line in @($Lines | Where-Object Kind -NE 'Danger') + @($Lines | Where-Object Kind -EQ 'Danger')) {
            $red = $line.Kind -eq 'Danger'
            $color = if ($red) { $Colors.Danger } else { $edge }
            $top = $first -or $red
            $row = [Windows.Forms.Panel]@{ Margin = $(if ($red) { '0,16,0,0' } else { '0,0,0,0' }); BackColor = $Colors.Paper; Padding = '2,4,14,4' }
            $lbl = [Windows.Forms.Label]@{ Dock = 'Left'; Width = 214; Text = [string]$line.Label; ForeColor = $soft; Font = (& $Font 10 'Bold'); TextAlign = 'MiddleLeft'; Padding = '14,0,8,0'; UseMnemonic = $false }
            $val = [Windows.Forms.Label]@{ Dock = 'Fill'; Text = [string]$line.Value; ForeColor = $(if ($line.Kind -eq 'Warn') { $Colors.Warn } else { $Colors.Ink }); Font = (& $Font 10.5 $(if ($red) { 'Bold' } else { 'Regular' })); TextAlign = 'MiddleLeft'; UseMnemonic = $false }
            $row.Controls.AddRange(@($val, $lbl))
            $row.Add_SizeChanged({ $this.Invalidate() })
            $row.Add_Paint({
                    param($s, $e)
                    $pen = [Drawing.Pen]::new($color); $w = $s.Width - 1; $h = $s.Height - 1
                    try {
                        if ($top) { $e.Graphics.DrawLine($pen, 0, 0, $w, 0) }
                        foreach ($x in 0, $w) { $e.Graphics.DrawLine($pen, $x, 0, $x, $h) }
                        $e.Graphics.DrawLine($pen, 0, $h, $w, $h)
                    } finally { $pen.Dispose() }
                }.GetNewClosure())
            $rows.Controls.Add($row)
            $first = $false
        }
        $rows.ResumeLayout()
        & $fit
    }.GetNewClosure()
    [pscustomobject]@{ Panel = $page; Rows = $rows; Render = $render }
}
