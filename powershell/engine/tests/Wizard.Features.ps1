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
    Write-TestFile (Join-Path $share 'Control\Applications.xml') '<applications><application guid="{a}" enable="True"><Name>Office</Name><CommandLine>a.exe</CommandLine></application><application guid="{b}" enable="True"><Name>7-Zip</Name><CommandLine>b.exe</CommandLine></application><application guid="{p}" enable="True"><Name>Default</Name><Dependency>{a}</Dependency></application><application guid="{q}" enable="True"><Name>Fabrikam</Name><Dependency>{a}</Dependency><Dependency>{b}</Dependency></application></applications>'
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
    $availability = & $wizardModule {
        param($v, $p, $share)
        $catalog = [xml](Get-Content -LiteralPath (Join-Path $share 'Control\Applications.xml') -Raw)
        $initial = (Get-RdtApplicationQueue -Variables $v -Catalog $catalog).Queue -join ','
        $problems = @(Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ ApplicationProfile = '{p},{invalid}' })
        if (!$problems.Count -or $v.ApplicationProfile -ne '{p}') { throw 'An invalid profile choice changed the selected profiles' }
        [void](Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ ApplicationProfile = '{p}, {q}; {P}' })
        $multiple = (Get-RdtApplicationQueue -Variables $v -Catalog $catalog).Queue -join ','
        [void](Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ ApplicationProfile = '' })
        $empty = (Get-RdtApplicationQueue -Variables $v -Catalog $catalog).Queue -join ','
        "$initial|$multiple|$empty"
    } $vars.Clone() $panes $share
    Assert-Equal '{a},{p}|{a},{p},{b},{q}|' $availability 'default, multiple and explicitly cleared customer profiles affect the ordered application queue'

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
    $profilePicker = & $wizardModule {
        param($v, $p)
        $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
        try {
            $list = $form.Controls.Find('select-ApplicationProfile', $true)[0]
            $search = $form.Controls.Find('search-ApplicationProfile', $true)[0]
            $press = [Windows.Forms.Control].GetMethod('OnKeyDown', [Reflection.BindingFlags]'NonPublic, Instance')
            $click = [Windows.Forms.Control].GetMethod('OnMouseDown', [Reflection.BindingFlags]'NonPublic, Instance')
            $answer = { $list.Tag.Values -join ',' }
            $first = $list.Items[0].Value
            $initial = & $answer
            $search.Text = 'Fabrikam'
            $list.SelectedIndex = 0
            [void]$press.Invoke($list, @([Windows.Forms.KeyEventArgs]::new([Windows.Forms.Keys]::Space)))
            $search.Text = ''
            $both = & $answer
            $at = $list.GetItemRectangle(0)
            [void]$click.Invoke($list, @([Windows.Forms.MouseEventArgs]::new('Left', 1, $at.X + 60, $at.Y + 10, 0)))
            "$first|$initial|$both|$(& $answer)"
        } finally { $form.Dispose() }
    } $vars $panes
    Assert-Equal '{p}|{p}|{p},{q}|{q}' $profilePicker 'the customer checkboxes preserve the default through search and let the technician clear it'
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

    # Requirements checklist (TPM, Secure Boot, RAM, Architecture) rendered as ✓/✗ lines.
    $reqTs = Join-Path $wizardTemp 'req-ts.xml'
    Write-TestFile $reqTs '<sequence minimumTpmVersion="2.0"><globalVarList><variable name="MinimumMemoryMB">8192</variable><variable name="RequireSecureBoot">YES</variable></globalVarList></sequence>'
    $reqStatus = & $wizardModule { param($ts) Get-RdtTaskSequenceTargetStatus -Variables @{ Memory = '4096' } -TaskSequencePath $ts -TpmVersion '2.0' -SecureBoot $false } $reqTs
    $reqLines = @(& $wizardModule { param($s) Format-RdtRequirementChecks -Checks $s.Checks -Reasons $s.Reasons } $reqStatus) -join "`n"
    Assert-Contains $reqLines "$([char]0x2713) TPM:" 'passing TPM renders with checkmark'
    Assert-Contains $reqLines "$([char]0x2717) Secure Boot:" 'missing required Secure Boot renders with cross'
    Assert-Contains $reqLines "$([char]0x2717) RAM:" 'insufficient RAM renders with cross'
    Assert-Contains $reqLines "$([char]0x2713) Architecture:" 'compatible architecture renders with checkmark'

    # Disabled/hidden sequences, and "Show disabled" toggle.
    $extShare = Join-Path $wizardTemp 'extshare'
    Write-TestFile (Join-Path $extShare 'Control\CAP\ts.xml') '<sequence><globalVarList><variable name="OSGUID">{os-1}</variable></globalVarList><step name="Capture" type="BDD_CaptureImage" /></sequence>'
    Write-TestFile (Join-Path $extShare 'Control\DIS\ts.xml') '<sequence><globalVarList><variable name="OSGUID">{os-1}</variable></globalVarList></sequence>'
    Write-TestFile (Join-Path $extShare 'Control\HID\ts.xml') '<sequence><globalVarList><variable name="OSGUID">{os-1}</variable></globalVarList></sequence>'
    Write-TestFile (Join-Path $extShare 'Control\TaskSequences.xml') '<tss><ts guid="{1}" enable="True"><Name>Capture OS</Name><ID>CAP</ID></ts><ts guid="{2}" enable="False"><Name>Old</Name><ID>DIS</ID></ts><ts guid="{3}" hide="True"><Name>Secret</Name><ID>HID</ID></ts></tss>'
    Write-TestFile (Join-Path $extShare 'Control\OperatingSystems.xml') '<oss><os guid="{os-1}"><Name>Windows 11</Name></os></oss>'
    Write-TestFile (Join-Path $extShare 'Control\Applications.xml') '<applications><application guid="{app1}" enable="True"><Name>ToolOne</Name><CommandLine>winget install --id Vendor.Tool</CommandLine><Source>.\Applications\ToolOne</Source><Comments>winget:Vendor.Tool</Comments><EstimatedInstallSeconds>90</EstimatedInstallSeconds></application><application guid="{app2}" enable="True"><Name>ToolTwo</Name><CommandLine>setup.exe /S</CommandLine><EstimatedInstallSeconds>150</EstimatedInstallSeconds><Dependency>{app1}</Dependency></application><application guid="{prof1}" enable="True"><Name>Bundle</Name><Dependency>{app1}</Dependency></application></applications>'
    $extChoices = & $wizardModule { param($r) Get-RdtWizardChoices -DeployRoot $r } $extShare
    Assert-Equal 'CAP' (@($extChoices.TaskSequences.Value) -join ',') 'enabled sequence stays in primary list'
    Assert-Equal 'DIS,HID' (@($extChoices.DisabledTaskSequences.Value) -join ',') 'disabled and hidden sequences are returned separately'
    Assert-True ($extChoices.TaskSequences[0].Capture -and (& $wizardModule { param($c) Get-RdtWizardChoiceText $c } $extChoices.TaskSequences[0]) -cnotmatch 'capture') 'a step that can capture does not mark the sequence: most deploy with it'
    $extPanes = @(Get-RdtWizardPanes -Variables @{ DeploymentType = 'NEWCOMPUTER'; DEPLOYROOT = $extShare } -TaskSequences $extChoices.TaskSequences -DisabledTaskSequences $extChoices.DisabledTaskSequences -Applications $extChoices.Applications -Profiles $extChoices.Profiles)
    $toggleOut = & $wizardModule { param($v, $p, $all)
        $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
        try {
            $controls = @(& $all $form)
            $cb = $controls | Where-Object { $_ -is [Windows.Forms.CheckBox] -and $_.Text -like 'Show disabled*' } | Select-Object -First 1
            $list = $controls | Where-Object { $_ -is [Windows.Forms.ListBox] -and $_.Items.Count -ge 1 -and $_.Items[0].Value -eq 'CAP' } | Select-Object -First 1
            $before = $list.Items.Count
            $cb.Checked = $true
            $after = $list.Items.Count
            "$before|$after"
        } finally { $form.Dispose() }
    } @{ DeploymentType = 'NEWCOMPUTER'; DEPLOYROOT = $extShare } $extPanes $all
    Assert-Equal '1|3' $toggleOut 'Show disabled toggle reveals disabled and hidden task sequences'

    # Multi-index WIM editions: DISM parser + synthetic WIM XML reader + cache.
    $dismOut = @(
        'Deployment Image Servicing and Management tool',
        'Index : 1',
        'Name : Windows 11 Home',
        'Description : Home edition',
        'Index : 2',
        'Name : Windows 11 Pro',
        'Description : Pro edition'
    )
    $parsedEds = @(& $wizardModule { param($l) ConvertFrom-RdtDismImageInfo -Lines $l } $dismOut)
    Assert-Equal '1:Windows 11 Home|2:Windows 11 Pro' (($parsedEds | ForEach-Object { "$($_.Index):$($_.Name)" }) -join '|') 'ConvertFrom-RdtDismImageInfo parses multiple indexes'

    $wimPath = Join-Path $wizardTemp 'multi.wim'
    $wimXml = [Text.Encoding]::Unicode.GetBytes('<WIM><IMAGE INDEX="1"><NAME>Win11 Home</NAME><DESCRIPTION>Home</DESCRIPTION></IMAGE><IMAGE INDEX="2"><NAME>Win11 Pro</NAME><DISPLAYNAME>Windows 11 Pro</DISPLAYNAME><DESCRIPTION>Pro</DESCRIPTION></IMAGE></WIM>')
    $wimBytes = [byte[]]::new(208 + $wimXml.Length)
    [Text.Encoding]::ASCII.GetBytes("MSWIM`0`0`0").CopyTo($wimBytes, 0)
    [BitConverter]::GetBytes([uint64]$wimXml.Length -bor ([uint64]2 -shl 56)).CopyTo($wimBytes, 72)
    [BitConverter]::GetBytes([uint64]208).CopyTo($wimBytes, 80)
    $wimXml.CopyTo($wimBytes, 208)
    [IO.File]::WriteAllBytes($wimPath, $wimBytes)
    $wimCache = @{}
    $wimEds = @(& $wizardModule { param($p, $c) Get-RdtWimImageEditions -Path $p -Cache $c } $wimPath $wimCache)
    Assert-Equal '1:Win11 Home|2:Windows 11 Pro' (($wimEds | ForEach-Object { "$($_.Index):$($_.Name)" }) -join '|') 'Get-RdtWimImageEditions reads multi-index WIM XML'
    Assert-True ($wimCache.ContainsKey($wimPath)) 'WIM editions are cached per path'
    $idxVars = @{}
    $idxProblems = @(& $wizardModule { param($v) Set-RdtWizardAnswers -Variables $v -Panes @() -Answers @{ ImageIndex = '2' } } $idxVars)
    Assert-True ($idxProblems.Count -eq 0 -and $idxVars['ImageIndex'] -eq '2') 'selected ImageIndex edition is persisted'

    # Apps page helpers: details pane, estimate, move order, profile duplicate hygiene.
    $appOne = $extChoices.Applications | Where-Object Value -EQ '{app1}'
    $appTwo = $extChoices.Applications | Where-Object Value -EQ '{app2}'
    $detailText = & $wizardModule { param($a) Format-RdtAppDetails $a } $appTwo
    Assert-Contains $detailText 'Command: setup.exe /S' 'app details include command line'
    Assert-Contains $detailText 'Dependencies: ToolOne' 'app details resolve dependency names'
    Assert-Contains $detailText '~3 min' 'app details include estimate'
    Assert-Equal '~4 min for 2 apps' (& $wizardModule { Format-RdtAppEstimate -Seconds 240 -Count 2 }) 'estimate formats total minutes and app count'
    Assert-Equal '< 1 min for 1 app' (& $wizardModule { Format-RdtAppEstimate -Seconds 30 -Count 1 }) 'short single app estimate uses < 1 min'
    $orderRes = & $wizardModule {
        $list = [Collections.Generic.List[string]]::new([string[]]@('{a}', '{b}', '{c}'))
        $idx = Move-RdtOrderedListItem -List $list -Index 2 -Delta -1
        $removed = @(Sync-RdtWizardAppOrder -Order $list -ProfileIds @('{b}'))
        "$idx|$($removed -join ',')|$($list -join ',')"
    }
    Assert-Equal '1|{b}|{a},{c}' $orderRes 'app order moves up cleanly and profile switch drops duplicates'
    # The row of a disk names its volumes, but not one that only has a path of 50 characters.
    $volume = { param($name) [pscustomobject]@{ Name = $name; Label = ''; Size = 100GB; Used = 40GB; Locked = $false; LockStatusKnown = $true } }
    $rowDisk = [pscustomobject]@{ Index = 0; Model = 'Demo'; Bus = 'NVMe'; Size = 512GB; Letters = @('C:'); Volumes = @((& $volume 'C:'), (& $volume '\\?\Volume{0}\')) }
    $rowNote = (& $wizardModule { param($d) Get-RdtWizardDiskTargets -Variables @{} -Disks @($d) } $rowDisk).Choices[0]
    Assert-Equal 'C:, 100 GiB total, 40 GiB used|3' "$($rowNote.Note)|$($rowNote.Details.Count)" 'the row of a disk leaves out volumes without a letter, its details do not'


    # Capture field validation (BackupShare, BackupDir, BackupFile).
    Assert-Equal '' (& $wizardModule { Test-RdtWizardValue 'BackupShare' '\\server\captures' }) 'valid UNC BackupShare accepted'
    Assert-Contains (& $wizardModule { Test-RdtWizardValue 'BackupShare' 'X:\temp' }) 'X:' 'WinPE RAM drive BackupShare rejected'
    Assert-Contains (& $wizardModule { Test-RdtWizardValue 'BackupDir' '..\escape' }) 'relative' 'traversal BackupDir rejected'
    Assert-Contains (& $wizardModule { Test-RdtWizardValue 'BackupFile' 'image.exe' }) '.wim' 'non-wim BackupFile rejected'
    Assert-Equal '' (& $wizardModule { Test-RdtWizardValue 'BackupFile' 'gold.wim' }) 'valid BackupFile accepted'

    # Review page lines mask secrets and flag disk erase.
    $reviewLines = @(& $wizardModule { param($p, $d)
        $appMap = @{ '{app1}' = [pscustomobject]@{ Label = 'ToolOne'; EstimatedSeconds = 60 } }
        Get-RdtWizardReviewLines -Pages $p -Answers @{ OSDComputerName = 'PC01'; AdminPassword = 'secret'; OSDTargetDiskIndex = '0'; Applications = @('{app1}') } -Variables @{} -AppById $appMap -DiskChoices $d
    } @(
        [pscustomobject]@{ Fields = @(
                [pscustomobject]@{ Name = 'OSDTargetDiskIndex'; Prompt = 'Disk'; Kind = 'ChoiceList'; Choices = $diskTargets.Choices }
                [pscustomobject]@{ Name = 'OSDComputerName'; Prompt = 'Computer name'; Kind = 'Text'; Choices = @() }
                [pscustomobject]@{ Name = 'AdminPassword'; Prompt = 'Admin password'; Kind = 'Password'; Choices = @() }
                [pscustomobject]@{ Name = 'Applications'; Prompt = 'Apps'; Kind = 'CheckList'; Choices = @() }) }) $diskTargets.Choices)
    Assert-Equal 'Danger' (($reviewLines | Where-Object Label -EQ 'Disk target').Kind) 'Review page highlights disk erase as Danger'
    Assert-Equal '********' (($reviewLines | Where-Object Label -EQ 'Admin password').Value) 'Review page masks secrets'
    Assert-Contains (($reviewLines | Where-Object Label -EQ 'Applications').Value) '~1 min for 1 app' 'Review page shows app estimate'
    $reviewSizes = & $wizardModule {
        $colors = @{ Paper = 'White'; Accent = 'Blue'; Danger = 'Red'; Warn = 'Orange'; Muted = 'Gray'; Ink = 'Black' }
        $page = Add-RdtWizardReviewPage -Font { param($size, $style = 'Regular') [Drawing.Font]::new('Segoe UI', $size, [Drawing.FontStyle]$style) } -Colors $colors
        $form = [Windows.Forms.Form]@{ ClientSize = '900,600' }
        try {
            # As in the wizard: filled while hidden, shown afterwards.
            & $page.Render @([pscustomobject]@{ Label = 'A'; Value = 'short'; Kind = 'Normal' }, [pscustomobject]@{ Label = 'B'; Value = 'a long value ' * 30; Kind = 'Danger' })
            $form.Controls.Add($page.Panel); $page.Panel.Visible = $true; $form.PerformLayout()
            $page.Panel.Size = '900,600'
            $page.Rows.Controls | ForEach-Object { $_.Width; $_.Height }
        } finally { $form.Dispose() }
    }
    Assert-True ($reviewSizes[0] -gt 800 -and $reviewSizes[0] -eq $reviewSizes[2]) 'Review rows are as wide as the page'
    Assert-True ($reviewSizes[1] -eq 44 -and $reviewSizes[3] -gt 60) 'a long value wraps in a higher row'

    $requiredLine = & $wizardModule {
        $app = { param($label, $required) [pscustomobject]@{ Label = $label; EstimatedSeconds = 60; Mandatory = $required } }
        $page = [pscustomobject]@{ Fields = @([pscustomobject]@{ Name = 'Applications'; Prompt = 'Apps'; Kind = 'CheckList'; Choices = @() }) }
        foreach ($chosen in @(), @('{t}', '{r}')) { (Get-RdtWizardReviewLines -Pages $page -Answers @{ Applications = $chosen } -Variables @{} -AppById @{ '{r}' = & $app 'Agent' $true; '{t}' = & $app 'Tool' $false }).Value }
    }
    Assert-Equal "~1 min for 1 app $([char]0x2014) Agent (required)|~2 min for 2 apps $([char]0x2014) Agent (required), Tool" ($requiredLine -join '|') 'Review page names the required applications, once'

    # Cancel confirmation + keyboard Esc clearing filter before cancelling.
    $cancelKb = & $wizardModule { param($v, $p, $click, $all)
        $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
        try {
            $controls = @(& $all $form)
            $cancelBtn = $controls | Where-Object { $_ -is [Windows.Forms.Button] -and $_.Text -eq 'Cancel' } | Select-Object -First 1
            $filterBox = $controls | Where-Object { $_ -is [Windows.Forms.TextBox] -and $_.Name -eq 'filter-TaskSequenceID' } | Select-Object -First 1
            $filterBox.Text = 'foo'
            $onKeyDown = [Windows.Forms.Control].GetMethod('OnKeyDown', [Reflection.BindingFlags]'NonPublic, Instance')
            [void]$onKeyDown.Invoke($form, @([Windows.Forms.KeyEventArgs]::new([Windows.Forms.Keys]::Escape)))
            $afterEsc = $filterBox.Text
            [void]$click.Invoke($cancelBtn, @([EventArgs]::Empty))
            $firstCancel = "$($cancelBtn.Text)|$($form.DialogResult)"
            [void]$click.Invoke($cancelBtn, @([EventArgs]::Empty))
            $secondCancel = "$($form.DialogResult)"
            "$afterEsc;$firstCancel;$secondCancel"
        } finally { $form.Dispose() }
    } @{ DeploymentType = 'NEWCOMPUTER'; DEPLOYROOT = $extShare } $extPanes $onClick $all
    Assert-Equal ';Yes, cancel|None;Cancel' $cancelKb 'Esc clears filter first and Cancel asks confirmation before discarding answers'

    # Required Secure Boot with unknown/unsupported status fails; optional Secure Boot with unknown status passes.
    $sbReqUnknown = & $wizardModule { param($ts) Get-RdtTaskSequenceTargetStatus -Variables @{ Memory = '16384' } -TaskSequencePath $ts -TpmVersion '2.0' -SecureBoot $null } $reqTs
    $sbReqCheck = $sbReqUnknown.Checks | Where-Object Name -EQ 'Secure Boot' | Select-Object -First 1
    Assert-True (-not $sbReqCheck.Ok) 'required Secure Boot with unavailable status fails'
    Assert-Contains ($sbReqUnknown.Reasons -join ' ') 'unavailable' 'required Secure Boot unavailable reason mentions unavailable'
    $optTs = Join-Path $wizardTemp 'opt-ts.xml'
    Write-TestFile $optTs '<sequence></sequence>'
    $sbOptUnknown = & $wizardModule { param($ts) Get-RdtTaskSequenceTargetStatus -Variables @{} -TaskSequencePath $ts -SecureBoot $null } $optTs
    $sbOptCheck = $sbOptUnknown.Checks | Where-Object Name -EQ 'Secure Boot' | Select-Object -First 1
    Assert-True $sbOptCheck.Ok 'optional Secure Boot with unavailable status passes'

    # Get-RdtWizardCatalog handles empty and 1-element HashSet[string] without pipeline unrolling.
    $catSetRes = & $wizardModule {
        $items = @(
            [pscustomobject]@{ Value = '{a}'; Text = 'App A'; Mandatory = $false; Enabled = $true }
            [pscustomobject]@{ Value = '{b}'; Text = 'App B'; Mandatory = $false; Enabled = $true }
        )
        $emptySet = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        $oneSet = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        [void]$oneSet.Add('{a}')
        $r0 = @(Get-RdtWizardCatalog -Items $items -Checked $emptySet -InProfile @() -Search '').Value -join ','
        $r1 = @(Get-RdtWizardCatalog -Items $items -Checked $oneSet -InProfile @() -Search '').Value -join ','
        "$r0|$r1"
    }
    Assert-Equal '{a},{b}|{b}' $catSetRes 'Get-RdtWizardCatalog handles empty and single-item HashSet'

    # Sync-RdtWizardAppOrder accepts an empty List[string].
    $emptyOrderRes = & $wizardModule {
        $empty = [Collections.Generic.List[string]]::new()
        @(Sync-RdtWizardAppOrder -Order $empty -ProfileIds @('{x}')).Count
    }
    Assert-Equal 0 $emptyOrderRes 'Sync-RdtWizardAppOrder accepts an empty list'

    # Capture validation retains existing BackupShare when answer is empty.
    $capVars = @{ DoCapture = 'YES'; BackupShare = '\\srv\cap'; BackupFile = 'gold.wim' }
    $capProblems = @(& $wizardModule { param($v) Set-RdtWizardAnswers -Variables $v -Panes @() -Answers @{ BackupShare = '' } } $capVars)
    Assert-True ($capProblems.Count -eq 0 -and $capVars['BackupShare'] -eq '\\srv\cap') 'empty BackupShare answer retains existing capture share'

    # Explicit ImageIndex wins over catalog default in Find-RdtOsImage and survives globalVarList/defaultVarList.
    $imgShare = Join-Path $wizardTemp 'imgshare'
    Write-TestFile (Join-Path $imgShare 'Control\OperatingSystems.xml') '<oss><os guid="{os-ed}"><ImageFile>.\OS\install.wim</ImageFile><ImageIndex>1</ImageIndex></os></oss>'
    $edVars = @{ DEPLOYROOT = $imgShare; OSGUID = '{os-ed}' }
    $edProblems = @(& $wizardModule { param($v) Set-RdtWizardAnswers -Variables $v -Panes @() -Answers @{ ImageIndex = '2' } } $edVars)
    Assert-True ($edProblems.Count -eq 0 -and $edVars['ImageIndex'] -eq '2' -and $edVars['RdtWizardImageIndex'] -eq '2') 'Set-RdtWizardAnswers records explicit ImageIndex'
    $foundEd = & $wizardModule { param($v) Find-RdtOsImage -Variables $v } $edVars
    Assert-Equal '2' $foundEd.ImageIndex 'explicit ImageIndex wins over catalog default'
    $edTs = Join-Path $wizardTemp 'ed-ts.xml'
    Write-TestFile $edTs '<sequence><globalVarList><variable name="ImageIndex">1</variable></globalVarList><step name="Noop" type="BDD_Noop" disable="true" /></sequence>'
    $edLog = Join-Path $wizardTemp 'ed.log'
    $edState = Join-Path $wizardTemp 'ed-state.json'
    [void](Invoke-RdtTaskSequence -Path $edTs -Variables $edVars -LogPath $edLog -StatePath $edState)
    Assert-Equal '2' $edVars['ImageIndex'] 'explicit ImageIndex survives sequence globalVarList'

    # WinForms edition selection survives navigating to Review (which hides Windows page) and Deploy.
    $edChoices = @([pscustomobject]@{
            Value = 'ED'; Label = 'Windows 11 Multi'; Capture = $false; DisabledReason = ''
            Languages = @(); Checks = @(); Details = @(); ImageFile = $wimPath; ImageIndex = '1'; Editions = $wimEds
        })
    $edFormVars = @{ DeploymentType = 'NEWCOMPUTER'; OSDComputerName = 'EDPC01' }
    $edPanes = @(Get-RdtWizardPanes -Variables $edFormVars -TaskSequences $edChoices)
    $edDeployRes = & $wizardModule { param($v, $p, $click, $all)
        $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
        try {
            $controls = @(& $all $form)
            $combo = $controls | Where-Object { $_ -is [Windows.Forms.ComboBox] -and $_.Items.Count -eq 2 } | Select-Object -First 1
            $combo.SelectedIndex = 1
            $nextBtn = $controls | Where-Object { $_ -is [Windows.Forms.Button] -and $_.Text -eq 'Next' } | Select-Object -First 1
            for ($i = 0; $i -lt 10 -and $nextBtn.Text -eq 'Next'; $i++) { [void]$click.Invoke($nextBtn, @([EventArgs]::Empty)) }
            [void]$click.Invoke($nextBtn, @([EventArgs]::Empty))
            "$($form.DialogResult)|$($v['ImageIndex'])|$($v['RdtWizardImageIndex'])"
        } finally { $form.Dispose() }
    } $edFormVars $edPanes $onClick $all
    Assert-Equal 'OK|2|2' $edDeployRes 'selected edition persists through Review page hiding Windows page to Deploy'
} finally {
    Remove-Item -LiteralPath $wizardTemp -Recurse -Force -ErrorAction SilentlyContinue
}
