# Tests for the graphical wizard over a share: profile members, Windows language, sidebar paint. Forms are built, never shown.
Write-Host "`n-- Graphical wizard over a share --"
$wizardModule = Get-Module Rdt
$wizardTemp = New-TempDir
try {
    $share = Join-Path $wizardTemp 'share'
    foreach ($id in 'EN', 'DE', 'ANY') {
        Write-TestFile (Join-Path $share "Control\$id\ts.xml") "<sequence><globalVarList><variable name=`"OSGUID`" property=`"OSGUID`">{os-$id}</variable></globalVarList></sequence>"
    }
    Write-TestFile (Join-Path $share 'Control\TaskSequences.xml') '<tss><ts guid="{1}" enable="True"><Name>English</Name><ID>EN</ID></ts><ts guid="{2}" enable="True"><Name>Multi</Name><ID>DE</ID></ts><ts guid="{3}" enable="True"><Name>Unknown</Name><ID>ANY</ID></ts></tss>'
    Write-TestFile (Join-Path $share 'Control\OperatingSystems.xml') '<oss><os guid="{os-EN}"><Name>Windows 11 en</Name><Language>en-US</Language></os><os guid="{os-DE}"><Name>Windows 11 multi</Name><Language>en-US</Language><Language>de-DE</Language></os><os guid="{os-ANY}"><Name>Windows 11</Name></os></oss>'
    Write-TestFile (Join-Path $share 'Control\Applications.xml') '<applications><application guid="{a}" enable="True"><Name>Office</Name><CommandLine>a.exe</CommandLine></application><application guid="{b}" enable="True"><Name>7-Zip</Name><CommandLine>b.exe</CommandLine></application><application guid="{p}" enable="True"><Name>Contoso</Name><Dependency>{a}</Dependency></application></applications>'
    $choices = & $wizardModule { param($r) Get-RdtWizardChoices -DeployRoot $r } $share
    $vars = @{ DeploymentType = 'NEWCOMPUTER'; DEPLOYROOT = $share; ApplicationProfile = '{p}' }
    $panes = @(Get-RdtWizardPanes -Variables $vars -TaskSequences $choices.TaskSequences -Applications $choices.Applications -Profiles $choices.Profiles)
    $model = @(& $wizardModule { param($v, $p) Get-RdtWizardFormModel -Variables $v -Panes $p } $vars $panes)
    $fields = @($model | ForEach-Object Fields)

    # The customer list the form builds keeps the profile members, and the catalog leaves them out.
    $entries = @(& $wizardModule { param($c) ConvertTo-RdtWizardProfileChoices -Choices $c } ($fields | Where-Object Name -EQ 'ApplicationProfile').Choices)
    $members = @(($entries | Where-Object Value -EQ '{p}').Members)
    Assert-Equal '{a}' ($members -join ',') 'the customer list keeps the application IDs of the profile'
    $offered = & $wizardModule { param($apps, $inProfile)
        $items = @($apps | ForEach-Object { [pscustomobject]@{ Value = [string]$_.Value; Text = Get-RdtWizardChoiceText $_; Mandatory = $false; Enabled = $true } })
        @(Get-RdtWizardCatalog -Items $items -Checked ([Collections.Generic.HashSet[string]]::new()) -InProfile $inProfile -Search '').Value -join ','
    } ($fields | Where-Object Name -EQ 'Applications').Choices $members
    Assert-Equal '{b}' $offered 'an application of the chosen profile is not offered again in the catalog'

    # Windows language: German only when the image lists it, else the image's first language, else the image default.
    $languagesOf = @{}; foreach ($t in $choices.TaskSequences) { $languagesOf[$t.Value] = @($t.Languages) -join ',' }
    Assert-Equal 'en-US|en-US,de-DE|' ('{0}|{1}|{2}' -f $languagesOf['EN'], $languagesOf['DE'], $languagesOf['ANY']) 'task sequences carry the languages of their image'
    $default = { param($id) & $wizardModule { param($t, $i) Get-RdtWizardLanguageDefault -TaskSequences $t -Id $i } $choices.TaskSequences $id }
    Assert-Equal 'de-DE' (& $default 'DE') 'an image with German gets German'
    Assert-Equal 'en-US' (& $default 'EN') 'an English-only image gets English, not German'
    Assert-Equal '' (& $default 'ANY') 'an image without listed languages keeps its own'
    $ui = $fields | Where-Object Name -EQ 'UILanguage'
    Assert-Equal '' $ui.Choices[0].Value 'the first Windows language choice is the image default'
    Assert-Equal 'de-DE' ($fields | Where-Object Name -EQ 'UserLocale').Choices[0].Value 'formats stay German by default'
    $onClick = [Windows.Forms.Control].GetMethod('OnClick', [Reflection.BindingFlags]'NonPublic, Instance')
    $onPaint = [Windows.Forms.Control].GetMethod('OnPaint', [Reflection.BindingFlags]'NonPublic, Instance')
    $all = { param($c) foreach ($child in $c.Controls) { $child; & $all $child } }
    foreach ($case in @(@('EN', 'en-US'), @('DE', 'de-DE'), @('ANY', 'Image default'))) {
        $vars['TaskSequenceID'] = $case[0]
        $casePanes = @(Get-RdtWizardPanes -Variables $vars -TaskSequences $choices.TaskSequences -Applications $choices.Applications -Profiles $choices.Profiles)
        $picked = & $wizardModule { param($v, $p, $click, $all)
            $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
            try {
                $controls = @(& $all $form)
                $box = $controls | Where-Object { $_ -is [Windows.Forms.ComboBox] -and $_.Items.Contains('Image default') } | Select-Object -First 1
                $before = [string]$box.SelectedItem
                # Next opens the This PC page, as the technician would.
                [void]$click.Invoke(($controls | Where-Object { $_ -is [Windows.Forms.Button] -and $_.Text -eq 'Next' } | Select-Object -First 1), @([EventArgs]::Empty))
                "$before|$($box.SelectedItem)"
            } finally { $form.Dispose() }
        } $vars $casePanes $onClick $all
        $first, $after = $picked -split '\|', 2
        Assert-Equal 'Image default' $first "the Windows language waits for the image ($($case[0]))"
        Assert-Contains $after $case[1] "the This PC page preselects the Windows language of the chosen image ($($case[0]))"
    }

    # The sidebar paints with its cached tools, under strict mode, more than once.
    $painted = & $wizardModule { param($v, $p, $paint, $all)
        $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
        $bitmap = [Drawing.Bitmap]::new(250, 700); $g = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $side = @(& $all $form) | Where-Object { $_ -is [Windows.Forms.Panel] -and $_.Dock -eq 'Left' } | Select-Object -First 1
            foreach ($i in 1..2) { [void]$paint.Invoke($side, @([Windows.Forms.PaintEventArgs]::new($g, [Drawing.Rectangle]::new(0, 0, 250, 700)))) }
            'painted'
        } catch { "failed: $($_.Exception.InnerException.Message)" } finally { $g.Dispose(); $bitmap.Dispose(); $form.Dispose() }
    } $vars $panes $onPaint $all
    Assert-Equal 'painted' $painted 'the wizard sidebar paints without errors'

    # WinPE has no regular Segoe UI face: regular text takes Semilight there, not the italic face.
    $fontDir = Join-Path $wizardTemp 'fonts'; Write-TestFile (Join-Path $fontDir 'segoeuisl.ttf') 'x'
    $family = { param($d, $s) & $wizardModule { param($d, $s) Get-RdtUiFontFamily -Style $s -FontsDir $d } $d $s }
    Assert-Equal 'Segoe UI Semilight|Segoe UI' ('{0}|{1}' -f (& $family $fontDir 'Regular'), (& $family $fontDir 'Bold')) 'without segoeui.ttf regular text uses Semilight, bold keeps Segoe UI'
    Write-TestFile (Join-Path $fontDir 'segoeui.ttf') 'x'
    Assert-Equal 'Segoe UI' (& $family $fontDir 'Regular') 'with segoeui.ttf regular text keeps Segoe UI'

    # Erasing a disk asks on the page: the first Deploy shows the question, a double-click does not answer it,
    # Back takes it back, another disk asks again, and only a later second Deploy goes on.
    $diskTargets = [pscustomobject]@{ Notice = @(); Choices = @(
            [pscustomobject]@{ Value = '0'; Label = 'Disk 0'; Details = @('Disk 0', '  C: 60 GB'); DisabledReason = ''; Default = $true }
            [pscustomobject]@{ Value = '1'; Label = 'Disk 1'; Details = @('Disk 1', '  D: 20 GB'); DisabledReason = ''; Default = $false }) }
    $diskVars = @{ DeploymentType = 'NEWCOMPUTER'; OSDComputerName = 'PC01' }
    $diskPanes = @(Get-RdtWizardPanes -Variables $diskVars -DiskTargets $diskTargets)
    $flow = & $wizardModule { param($v, $p, $click, $all)
        $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
        try {
            $controls = @(& $all $form)
            $button = { param($t) $controls | Where-Object { $_ -is [Windows.Forms.Button] -and $_.Text -eq $t } | Select-Object -First 1 }
            $next = & $button 'Next'; $back = & $button 'Back'
            $disks = $controls | Where-Object { $_ -is [Windows.Forms.ListBox] -and $_.Items.Count -eq 2 } | Select-Object -First 1
            $press = { param($b) [void]$click.Invoke($b, @([EventArgs]::Empty)) }
            for ($i = 0; $i -lt 20 -and $next.Text -eq 'Next'; $i++) { & $press $next }
            $disks.SelectedIndex = 0
            & $press $next
            $body = $controls | Where-Object { $_ -is [Windows.Forms.Label] -and $_.Text -eq 'Erase this disk and all listed volumes?' } | Select-Object -First 1
            $text = { ($body.Parent.Controls | Where-Object Dock -EQ 'Fill').Text -split "`r`n" | Select-Object -First 1 }
            & $press $next  # the second click of a double-click
            $asked = "$($next.Text)|$($form.DialogResult)|$(& $text)"
            & $press $back
            $backed = $next.Text
            & $press $next; $disks.SelectedIndex = 1; Start-Sleep -Milliseconds 1100; & $press $next
            $other = "$($form.DialogResult)|$(& $text)"
            Start-Sleep -Milliseconds 1100; & $press $next
            "$asked;$backed;$other;$($form.DialogResult)"
        } finally { $form.Dispose() }
    } $diskVars $diskPanes $onClick $all
    Assert-Equal 'Erase disk and deploy|None|Disk 0;Deploy;None|Disk 1;OK' $flow 'the disk erase question is on the page, names the disk and needs a later second Deploy'
} finally {
    Remove-Item -LiteralPath $wizardTemp -Recurse -Force -ErrorAction SilentlyContinue
}
