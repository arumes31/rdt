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
    # The wizard draws the list (Set-RdtUiList): disabled choices grey, the selection as a tinted row.
    $list = [Windows.Forms.ListBox]@{ Width = 640; Height = 160; IntegralHeight = $false; DisplayMember = 'Text' }
    $details = [Windows.Forms.Label]@{ Width = 640; AutoSize = $false; Padding = '12,8,12,8'; Margin = '3,8,3,3'; Visible = $false }
    # The details grow with their text, so nothing is cut off and no scroll bar shows.
    $fitDetails = { $details.Height = [Windows.Forms.TextRenderer]::MeasureText($details.Text, $details.Font, [Drawing.Size]::new($details.Width - 24, 0), [Windows.Forms.TextFormatFlags]::WordBreak).Height + 18 }.GetNewClosure()
    $details.Add_TextChanged($fitDetails); $details.Add_SizeChanged({ if ($details.Visible) { & $fitDetails } }.GetNewClosure())
    $selected = @{ Value = $Field.Current }
    $needsExplicitChoice = $Field.Name -eq 'OSDTargetDiskIndex' -and @($items | Where-Object { -not $_.Disabled }).Count -gt 1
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
