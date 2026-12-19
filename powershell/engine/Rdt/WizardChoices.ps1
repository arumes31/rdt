# Disk and profile choices used by both variants of the deployment wizard.

function Get-RdtProfileApplicationNames {
    <# The applications a profile installs, in install order: their preview text, or with -Ids their application IDs. #>
    param($Bundle, [hashtable]$Catalog, [switch]$Ids)
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    [void]$seen.Add($Bundle.Value)
    $visit = { param($Bundle)
        foreach ($id in $Bundle.Dependencies) {
            if (-not $seen.Add($id)) { continue }
            $app = $Catalog[$id]
            if (-not $app) { if ($Ids) { $id } else { "$id [missing]" } }
            else {
                if ($app.Enabled -and $app.Dependencies.Count) { & $visit $app }
                if (-not $app.Bundle -or -not $app.Enabled) { if ($Ids) { $app.Value } else { Get-RdtWizardChoiceText $app } }
            }
        }
    }
    & $visit $Bundle
}

function Get-RdtWizardDiskTargets {
    param($Variables, $Disks)
    $root = Get-RdtVariable $Variables 'DeployRoot'
    $media = Get-RdtVariable $Variables 'ResourceRoot'
    $allowUsb = (Get-RdtVariable $Variables 'OSDAllowUsbDisk') -ieq 'YES'
    $requested = Get-RdtRequestedDiskIndex $Variables
    $choices = @(foreach ($disk in $Disks | Where-Object { $null -ne $_.Index }) {
            $preview = @(Get-RdtDiskPreview $disk)
            $reason = Test-RdtPartitionTarget -DiskIndex $disk.Index -Disks $Disks -DeployRoot $root -ResourceRoot $media -AllowUsb:$allowUsb
            [pscustomobject]@{ Value = [string]$disk.Index; Label = $preview[0]; Details = $preview; DisabledReason = $reason
                Default = [string]$disk.Index -eq $requested; Identity = $disk.PSObject.Properties['Identity']?.Value }
        })
    if ($requested) { $choices = @($choices | Sort-Object -Stable { $_.Value -ne $requested }) }
    if (-not $choices.Count) { $choices = @([pscustomobject]@{ Value = ''; Label = 'No target disk'; Details = @(); DisabledReason = 'No disks could be inventoried.' }) }
    $notice = @(foreach ($disk in $Disks) {
            foreach ($volume in $disk.Volumes | Where-Object Locked) {
                $location = if ($null -ne $disk.Index) { "disk $($disk.Index)" } else { 'unknown disk' }
                "BitLocker locked: $($volume.Name) ($location)"
            }
        })
    [pscustomobject]@{ Choices = $choices; Notice = $notice }
}

function Add-RdtWizardChoiceList {
    param($Flow, $Field)
    $items = @($Field.Choices | ForEach-Object {
            [pscustomobject]@{ Value = $_.Value; Name = $_.Label; Text = Get-RdtWizardChoiceText $_
                Disabled = [bool]$_.PSObject.Properties['DisabledReason']?.Value; Details = @($_.PSObject.Properties['Details']?.Value)
                Default = [bool]$_.PSObject.Properties['Default']?.Value }
        })
    $list = [Windows.Forms.ListBox]@{ Width = 640; Height = 145; HorizontalScrollbar = $true; DrawMode = 'OwnerDrawFixed'; DisplayMember = 'Text'; ItemHeight = 30 }
    $details = [Windows.Forms.TextBox]@{ Width = 640; Height = 155; Multiline = $true; ReadOnly = $true; ScrollBars = 'Vertical'; Visible = $false }
    $selected = @{ Value = $Field.Current }
    $needsExplicitChoice = $Field.Name -eq 'OSDTargetDiskIndex' -and @($items | Where-Object { -not $_.Disabled }).Count -gt 1
    $list.Add_DrawItem({ param($control, $e)
            if ($e.Index -lt 0) { return }
            $item = $control.Items[$e.Index]
            $color = if ($item.Disabled) { [Drawing.SystemColors]::GrayText } else { $e.ForeColor }
            $e.DrawBackground()
            [Windows.Forms.TextRenderer]::DrawText($e.Graphics, $item.Text, $e.Font, $e.Bounds, $color, [Windows.Forms.TextFormatFlags]'Left, VerticalCenter, EndEllipsis')
            $e.DrawFocusRectangle()
        })
    $list.Add_SelectedIndexChanged({
            $item = $list.SelectedItem
            if (-not $item) { $details.Visible = $false; return }
            if (-not $item.Disabled) { $selected.Value = $item.Value }
            $details.Text = if ($item.Disabled) { $item.Text } else { $item.Details -join "`r`n" }
            $details.Visible = [bool]$details.Text
        }.GetNewClosure())
    $fill = { param($filter)
        $list.BeginUpdate()
        $list.Items.Clear()
        foreach ($item in $items) {
            if (-not $filter -or $item.Name.IndexOf($filter, [StringComparison]::CurrentCultureIgnoreCase) -ge 0) { [void]$list.Items.Add($item) }
        }
        $selectedIndex = -1
        for ($i = 0; $i -lt $list.Items.Count; $i++) {
            if ($list.Items[$i].Disabled) { continue }
            if ($list.Items[$i].Value -eq $selected.Value) { $selectedIndex = $i; break }
            if ($selectedIndex -eq -1 -and -not $filter -and ($list.Items[$i].Default -or -not $needsExplicitChoice)) { $selectedIndex = $i }
        }
        $list.SelectedIndex = $selectedIndex
        $list.EndUpdate()
    }.GetNewClosure()
    if ($Field.Name -eq 'ApplicationProfile') {
        $filter = [Windows.Forms.TextBox]@{ Width = 640; PlaceholderText = 'Search customer profiles' }
        $filter.Add_TextChanged({ & $fill $filter.Text }.GetNewClosure())
        $Flow.Controls.Add($filter)
    }
    $Flow.Controls.Add($list)
    $Flow.Controls.Add($details)
    & $fill ''
    return { if ($list.SelectedItem -and $list.SelectedItem.Disabled) { $list.SelectedItem.Value } else { $selected.Value } }.GetNewClosure()
}
