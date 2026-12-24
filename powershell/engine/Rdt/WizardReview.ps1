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
            continue
        }
        if ($name -eq 'ApplicationProfile') {
            $pidStr = if ($Answers.ContainsKey($name)) { [string]$Answers[$name] } else { [string](Get-RdtVariable $Variables $name) }
            if ($pidStr) {
                $match = $ProfileChoices | Where-Object Value -EQ $pidStr | Select-Object -First 1
                $pText = if ($match) { "$($match.Label) ($(Get-RdtText '{0} apps' @($match.PSObject.Properties['Members']?.Value).Count))" } else { $pidStr }
                & $add 'Customer profile' $pText
            } else {
                & $add 'Customer profile' '(none)'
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
    <# Create the scrollable read-only Review page panel and a refresh closure over the current wizard answers. #>
    param($Font, $Colors)
    $panel = [Windows.Forms.FlowLayoutPanel]@{
        Dock = 'Fill'; FlowDirection = 'TopDown'; WrapContents = $false; AutoScroll = $true
        Visible = $false; Padding = '0,4,12,8'
    }
    # Rows as wide as the page, and as high as their text needs. The page gets its size only when it is shown.
    $fit = {
        $width = [Math]::Max(360, $panel.Width - $panel.Padding.Horizontal - [Windows.Forms.SystemInformation]::VerticalScrollBarWidth)
        $panel.SuspendLayout()
        foreach ($row in @($panel.Controls)) {
            $val, $lbl = $row.Controls[0], $row.Controls[1]
            $space = $width - $row.Padding.Horizontal - $row.Controls[2].Width - $lbl.Width - $val.Padding.Horizontal
            $high = foreach ($part in @($val, $space), @($lbl, ($lbl.Width - $lbl.Padding.Horizontal))) {
                [Windows.Forms.TextRenderer]::MeasureText($part[0].Text, $part[0].Font, [Drawing.Size]::new($part[1], 0), 'WordBreak, TextBoxControl, NoPrefix').Height
            }
            $row.Size = [Drawing.Size]::new($width, [Math]::Max(44, ($high | Measure-Object -Maximum).Maximum + 20))
        }
        $panel.ResumeLayout()
    }.GetNewClosure()
    $panel.Add_SizeChanged($fit)
    $render = {
        param([object[]]$Lines)
        $panel.SuspendLayout()
        foreach ($old in @($panel.Controls)) { $panel.Controls.Remove($old); $old.Dispose() }
        foreach ($line in @($Lines)) {
            $row = [Windows.Forms.Panel]@{ Margin = '0,0,0,6'; BackColor = $Colors.Paper; Padding = '12,6,12,6' }
            $bar = [Windows.Forms.Panel]@{ Dock = 'Left'; Width = 4; BackColor = $(switch ($line.Kind) { 'Danger' { $Colors.Danger } 'Warn' { $Colors.Warn } default { $Colors.Accent } }) }
            $lbl = [Windows.Forms.Label]@{ Dock = 'Left'; Width = 210; Text = [string]$line.Label; ForeColor = $Colors.Muted; Font = (& $Font 9.5 'Bold'); TextAlign = 'MiddleLeft'; Padding = '8,0,8,0'; UseMnemonic = $false }
            $val = [Windows.Forms.Label]@{ Dock = 'Fill'; Text = [string]$line.Value; ForeColor = $(if ($line.Kind -eq 'Danger') { $Colors.Danger } else { $Colors.Ink }); Font = (& $Font 10 $(if ($line.Kind -eq 'Danger') { 'Bold' } else { 'Regular' })); TextAlign = 'MiddleLeft'; UseMnemonic = $false }
            $row.Controls.AddRange(@($val, $lbl, $bar))
            $panel.Controls.Add($row)
        }
        $panel.ResumeLayout()
        & $fit
    }.GetNewClosure()
    [pscustomobject]@{ Panel = $panel; Render = $render }
}
