# Several Windows images in one sequence: what is offered, who chooses, and that the choice reaches the image step.
$icDir = New-TempDir
$icModule = Get-Module Rdt
try {
    $share = Join-Path $icDir 'share'
    # Two image files: Pro and Enterprise in English in one, Pro in German in the other, as Microsoft's files describe them.
    $newWim = { param($path, [string]$xml)
        $bytes = [Text.Encoding]::Unicode.GetPreamble() + [Text.Encoding]::Unicode.GetBytes($xml); $wim = [byte[]]::new(208 + $bytes.Length)
        [Text.Encoding]::ASCII.GetBytes("MSWIM`0`0`0").CopyTo($wim, 0); [BitConverter]::GetBytes([uint64]$bytes.Length).CopyTo($wim, 72); [BitConverter]::GetBytes([uint64]208).CopyTo($wim, 80); $bytes.CopyTo($wim, 208)
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null; [IO.File]::WriteAllBytes($path, $wim) }
    $image = { param($index, $edition, $language) "<IMAGE INDEX=`"$index`"><NAME>Windows 11 $edition</NAME><WINDOWS><EDITIONID>$edition</EDITIONID><LANGUAGES><LANGUAGE>$language</LANGUAGE><DEFAULT>$language</DEFAULT></LANGUAGES></WINDOWS></IMAGE>" }
    & $newWim (Join-Path $share 'OS/EN/install.wim') "<WIM>$(& $image 1 'Professional' 'en-US')$(& $image 2 'Enterprise' 'en-US')</WIM>"
    & $newWim (Join-Path $share 'OS/DE/install.wim') "<WIM>$(& $image 1 'Professional' 'de-DE')</WIM>"
    Write-TestFile (Join-Path $share 'Control/OperatingSystems.xml') @'
<oss><os guid="{pro-de}"><Name>Pro German</Name><ImageFile>.\OS\DE\install.wim</ImageFile><ImageIndex>1</ImageIndex></os>
<os guid="{pro-en}"><Name>Pro English</Name><ImageFile>.\OS\EN\install.wim</ImageFile><ImageIndex>1</ImageIndex></os>
<os guid="{ent-en}"><Name>Enterprise English</Name><ImageFile>.\OS\EN\install.wim</ImageFile><ImageIndex>2</ImageIndex></os>
<os guid="{ent-de}"><Name>Enterprise German</Name><ImageFile>.\OS\gone.wim</ImageFile><ImageIndex>1</ImageIndex><Flags>Enterprise</Flags><Language>de-DE</Language></os>
<os guid="{plain}"><Name>Something else</Name><ImageFile>.\OS\other.wim</ImageFile></os></oss>
'@
    $body = '<sequence><globalVarList><variable name="OSGUID" property="OSGUID">{pro-de}</variable></globalVarList><step name="Install" type="BDD_InstallOS"><defaultVarList><variable name="OSGUID" property="OSGUID">{pro-de}</variable>#</defaultVarList><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action></step></sequence>'
    $sequence = { param($choices) $body.Replace('#', $(if ($choices) { '<variable name="ImageChoices" property="ImageChoices">' + $choices + '</variable>' } else { '' })) }
    $offer = { param($choices) @(& $icModule { param($r, $s) Get-RdtImageChoices -DeployRoot $r -Sequence ([xml]$s) } $share (& $sequence $choices)) }
    Assert-Equal 0 @(& $offer '').Count 'a sequence with one image asks nothing'
    Assert-Equal 0 @(& $offer '{pro-de};{gone}').Count 'its own image again, and one that is gone, are no choice'
    $images = & $offer '{pro-en}; {ent-en};{ent-de}'
    Assert-Equal 'Pro de-DE 1|Pro en-US 1|Enterprise en-US 2|Enterprise de-DE 1' (($images | ForEach-Object { "$($_.EditionName) $($_.Language) $($_.ImageIndex)" }) -join '|') 'edition and language come from the image, or from the catalog when the file is not there'
    $clear = { param($list) & $icModule { param($l) Test-RdtImageChoicesClear $l } $list }
    Assert-Equal 'True|False' "$(& $clear $images)|$(& $clear (& $offer '{plain}'))" 'an image without edition or language is listed by its name'

    # The rules.
    $pick = { param([hashtable]$rules, [switch]$Strict) & $icModule { param($i, $r, $s) try { (Select-RdtImageChoice -Images $i -Variables $r -Strict:$s).Guid } catch { $_.Exception.Message } } $images $rules $Strict }
    Assert-Equal '{pro-de}|{ent-de}|{pro-en}|{ent-en}|{ent-en}' "$(& $pick @{})|$(& $pick @{ WindowsEdition = 'Enterprise' })|$(& $pick @{ WindowsLanguage = 'en' })|$(& $pick @{ WindowsEdition = 'enterprise'; WindowsLanguage = 'en-US' })|$(& $pick @{ WindowsEdition = 'Enterprise'; WindowsLanguage = 'EN' })" 'one rule keeps what the sequence has for the other'
    Assert-Equal '{pro-de}' (& $pick @{ WindowsEdition = 'Education' }) 'the wizard starts with the own image when the rule fits nothing'
    Assert-Contains (& $pick @{ WindowsLanguage = 'fr-FR' } -Strict) 'does not offer it. It has: Pro de-DE, Pro en-US' 'without a wizard a wrong rule stops, and says what there is'

    # From the rules into the step that installs Windows, past the defaults of the sequence.
    $file = Join-Path $share 'Control/W11/TS.xml'
    Write-TestFile $file (& $sequence '{pro-en};{ent-en}')
    $run = { param([hashtable]$rules)
        $vars = & $icModule { param($r) New-RdtVariableTable -Initial $r } (@{ DEPLOYROOT = $share; UILanguage = 'de-DE' } + $rules)
        & $icModule { param($v, $r, $f) Initialize-RdtImageChoice -Variables $v -DeployRoot $r -TaskSequencePath $f } $vars $share $file
        $done = Invoke-RdtTaskSequence -Path $file -Variables $vars -LogPath (Join-Path $icDir 'run.log') -Simulate
        "$($done.Variables['OSGUID']) $($done.Variables['ImageIndex']) $($done.Variables['UILanguage'])" }
    Assert-Equal '{ent-en} 2 en-US' (& $run @{ WindowsEdition = 'Enterprise'; WindowsLanguage = 'en-US' }) 'the chosen image wins over the sequence, and Windows speaks its language'
    Assert-Equal '{pro-de}  de-DE' (& $run @{}) 'without a choice nothing changes'
    $checked = & $icModule { param($r, $f) $v = New-RdtVariableTable -Initial @{ DEPLOYROOT = $r; OSGUID = '{ent-en}'; RdtWizardOsGuid = '{ent-en}' }; (Get-RdtPreflightStepInputs $v ([xml](Get-Content -LiteralPath $f -Raw)).SelectSingleNode('//step'))['OSGUID'] } $share $file
    Assert-Equal '{ent-en}' $checked 'the checks before the disk is erased look at the chosen image'

    # The console wizard asks after the sequence.
    $asked = [Collections.Generic.List[string]]::new()
    $answers = & $icModule { param($i, $log) $v = New-RdtVariableTable; $queue = [Collections.Generic.Queue[string]]::new([string[]]('9', '3')); Read-RdtImageChoice -Images $i -Variables $v -Reader { param($p, $d) $log.Add("$p [$d]"); $queue.Dequeue() } -Writer { param($t) $log.Add($t) }; "$($v['OSGUID']) $($v['UILanguage'])" } $images $asked
    Assert-Equal '{ent-en} en-US' $answers 'a number picks the image'
    Assert-Contains ($asked -join "`n") '3) Enterprise, English' 'the list names edition and language'

    if ($IsWindows) {
        # The window: both fields, the language that an edition has, and the way to Deploy.
        $choices = & $icModule { param($r) Get-RdtWizardChoices -DeployRoot $r -Variables @{ DEPLOYROOT = $r } } (& { Write-TestFile (Join-Path $share 'Control/TaskSequences.xml') '<tss><ts enable="True" hide="False"><Name>Windows 11</Name><ID>W11</ID></ts></tss>'; $share })
        # DISM cannot read the images of this test, which would switch the sequence off.
        foreach ($entry in $choices.TaskSequences) { $entry.DisabledReason = '' }
        Assert-Equal 'Windows 11 (W11)|3 Windows images' "$($choices.TaskSequences[0].Label)|$($choices.TaskSequences[0].Note)" 'the list does not name one of the images'
        $vars = @{ DeploymentType = 'NEWCOMPUTER'; OSDComputerName = 'PC01'; SkipAdminPassword = 'YES'; UILanguage = 'de-DE' }
        $panes = @(Get-RdtWizardPanes -Variables $vars -TaskSequences $choices.TaskSequences)
        $result = & $icModule { param($v, $p)
            $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru
            try {
                $all = [Collections.Generic.List[object]]::new(); $queue = [Collections.Generic.Queue[object]]::new(); $queue.Enqueue($form)
                while ($queue.Count) { $c = $queue.Dequeue(); $all.Add($c); foreach ($child in $c.Controls) { $queue.Enqueue($child) } }
                $edition = $all | Where-Object Name -EQ 'windows-edition'; $language = $all | Where-Object Name -EQ 'windows-language'
                $first = "$($edition.Items -join ',') / $($language.Items.Count) / $($edition.SelectedItem)"
                $edition.SelectedIndex = 1
                $second = "$($edition.SelectedItem) / $($language.Items.Count) / $($language.SelectedItem)"
                $next = $all | Where-Object { $_ -is [Windows.Forms.Button] -and $_.Text -eq 'Next' } | Select-Object -First 1
                $click = [Windows.Forms.Button].GetMethod('OnClick', [Reflection.BindingFlags]'NonPublic, Instance')
                for ($i = 0; $i -lt 10 -and $next.Text -eq 'Next'; $i++) { [void]$click.Invoke($next, @([EventArgs]::Empty)) }
                $review = @($all | Where-Object { $_ -is [Windows.Forms.Label] }).Count
                [void]$click.Invoke($next, @([EventArgs]::Empty))
                "$first|$second|$($form.DialogResult) $($v['OSGUID']) $($v['ImageIndex']) $($v['UILanguage'])|$([bool]$review)"
            } finally { $form.Dispose() }
        } $vars $panes
        Assert-Contains $result 'Pro,Enterprise / 2 / Pro|Enterprise / 1 / English' 'an edition shows the languages it has'
        Assert-Contains $result '|OK {ent-en} 2 en-US|' 'the choice of the window reaches the deployment, over the language of the rules'
        $lines = & $icModule { param($c) Get-RdtWizardReviewLines -Pages @([pscustomobject]@{ Fields = @([pscustomobject]@{ Name = 'TaskSequenceID'; Prompt = 'x' }, [pscustomobject]@{ Name = 'UILanguage'; Prompt = 'Windows language' }) }) -Answers @{ TaskSequenceID = 'W11'; OSGUID = '{ent-en}'; WindowsLanguage = 'en-US'; UILanguage = 'en-US' } -TaskSequenceChoices $c } $choices.TaskSequences
        Assert-Contains (($lines | ForEach-Object { "$($_.Label)=$($_.Value)" }) -join '|') 'Windows image=Enterprise, English' 'the last page names the image'
        Assert-Equal 2 @($lines).Count 'and the language only once'
    }
} finally { Remove-Item -LiteralPath $icDir -Recurse -Force -ErrorAction SilentlyContinue }
