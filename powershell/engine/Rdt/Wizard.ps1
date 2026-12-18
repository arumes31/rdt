# Deployment wizard. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtWizardPanes {
    <#
        .SYNOPSIS
            The deployment wizard panes to show, with the Skip* conditions.
        .DESCRIPTION
            Console version of LiteTouch's Deployment Wizard. Each pane lists
            the variables it asks for; a pane or field whose Skip* property
            is YES (or whose deployment type does not use it) is left out, so
            a fully specified CustomSettings.ini shows nothing. shortcut: pane
            conditions use variables only, not FindTaskSequenceStep lookups
            into the selected sequence; add them if a pane shows needlessly.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$TaskSequences = @(), [object[]]$Applications = @(), [object[]]$Profiles = @())

    $v = $Variables
    $type = (Get-RdtVariable $v 'DeploymentType').ToUpperInvariant()
    $server = (Get-RdtVariable $v 'IsServerOS') -ieq 'TRUE'
    $field = { param($Name, $Prompt, [switch]$Secret, $Choices, [switch]$Multi)
        [pscustomobject]@{ Name = $Name; Prompt = $Prompt; Secret = [bool]$Secret; Choices = $Choices; Multi = [bool]$Multi } }
    $panes = [System.Collections.Generic.List[object]]::new()
    $add = { param($Id, $Title, $Fields) $f = @($Fields | Where-Object { $_ }); if ($f.Count) { $panes.Add([pscustomobject]@{ Id = $Id; Title = $Title; Fields = $f }) } }

    if (-not (Test-RdtYes $v 'SkipTaskSequence')) {
        & $add 'SelectTaskSequence' 'Operating system' @(& $field 'TaskSequenceID' 'Operating system and task sequence to install' -Choices $TaskSequences)
    }
    if ($type -notin 'REPLACE', 'CUSTOM', 'STATERESTORE', 'UPGRADE') {
        $fields = @()
        if (-not (Test-RdtYes $v 'SkipComputerName')) { $fields += & $field 'OSDComputerName' 'Computer name' }
        if (-not (Test-RdtYes $v 'SkipDomainMembership')) {
            $fields += & $field 'JoinDomain' 'Domain to join (empty for a workgroup)'
            $fields += & $field 'JoinWorkgroup' 'Workgroup (when not joining a domain)'
            $fields += & $field 'MachineObjectOU' 'Organizational unit'
            $fields += & $field 'DomainAdmin' 'Account allowed to join the domain'
            $fields += & $field 'DomainAdminDomain' 'Domain of that account'
            $fields += & $field 'DomainAdminPassword' 'Password of that account' -Secret
        }
        & $add 'ComputerName' 'Computer details' $fields
    }
    if ($type -in 'REFRESH', 'REPLACE' -and -not (Test-RdtYes $v 'SkipUserData') -and -not $server) {
        & $add 'UserData' 'Move data and settings' @(& $field 'UserDataLocation' 'Where to keep user data (AUTO, NETWORK path or NONE)')
    }
    if ($type -in 'NEWCOMPUTER', 'STATERESTORE' -and -not (Test-RdtYes $v 'SkipUserData') -and -not $server -and
        (Get-RdtVariable $v 'USMTOfflineMigration') -ne 'TRUE') {
        & $add 'UserDataRestore' 'Restore user data' @(& $field 'UserDataLocation' 'User data to restore (path or NONE)')
    }
    if ($type -in 'REFRESH', 'REPLACE' -and -not (Test-RdtYes $v 'SkipComputerBackup')) {
        & $add 'ComputerBackup' 'Computer backup' @(& $field 'ComputerBackupLocation' 'Back up the computer to (AUTO, path or NONE)')
    }
    if ($type -notin 'REPLACE', 'CUSTOM', 'STATERESTORE' -and -not (Test-RdtYes $v 'SkipProductKey')) {
        & $add 'ProductKey' 'Product key' @(& $field 'ProductKey' 'Product key (empty for none)')
    }
    if ($type -notin 'REPLACE', 'CUSTOM', 'STATERESTORE', 'UPGRADE') {
        $fields = @()
        if (-not (Test-RdtYes $v 'SkipLocaleSelection')) {
            $fields += & $field 'UILanguage' 'Language to install'
            $fields += & $field 'UserLocale' 'Time and currency format'
            $fields += & $field 'KeyboardLocale' 'Keyboard layout'
        }
        if (-not (Test-RdtYes $v 'SkipTimeZone')) { $fields += & $field 'TimeZoneName' 'Time zone' }
        & $add 'SelectLanguageUI' 'Locale and time' $fields
    }
    if ($type -ne 'REPLACE' -and -not (Test-RdtYes $v 'SkipApplications') -and ($Applications.Count -or $Profiles.Count)) {
        # A customer profile is an application bundle; single applications come on top of it.
        $none = [pscustomobject]@{ Value = ''; Label = '(no profile)' }
        & $add 'ApplicationSelection' 'Applications' @(
            if ($Profiles.Count) { & $field 'ApplicationProfile' 'Customer profile' -Choices (@($none) + @($Profiles)) }
            if ($Applications.Count) { & $field 'Applications' $(if ($Profiles.Count) { 'Additional applications' } else { 'Applications to install' }) -Choices $Applications -Multi })
    }
    if ($type -notin 'REPLACE', 'CUSTOM' -and -not (Test-RdtYes $v 'SkipWindowsUpdate')) {
        # The first choice is the default: updates are on unless the rules or the technician say NO.
        & $add 'WindowsUpdate' 'Updates' @(& $field 'WindowsUpdate' 'Windows updates' -Choices @(
                [pscustomobject]@{ Value = 'YES'; Label = 'Install all Windows updates (restarts as often as needed)' }
                [pscustomobject]@{ Value = 'NO'; Label = 'Do not install updates' }))
    }
    if ($type -notin 'REPLACE', 'CUSTOM' -and -not (Test-RdtYes $v 'SkipDriverSelection')) {
        $pack = Get-RdtDriverPackKey $v
        # Without a pack only the drivers the task sequence selects are matched, which can be none.
        $found = if (-not $pack) { 'model not detected, drivers of the task sequence by device ID' }
        elseif (Test-Path -LiteralPath (Join-Path ([string](Get-RdtVariable $v 'DEPLOYROOT')) "DriverPacks\$($pack.Make)\$($pack.Key)")) { "$($pack.Make) $($pack.Key), driver pack found" }
        else { "$($pack.Make) $($pack.Key), no driver pack in the share, drivers of the task sequence by device ID" }
        & $add 'Drivers' 'Drivers' @(& $field 'InstallDrivers' 'Drivers for this PC' -Choices @(
                [pscustomobject]@{ Value = 'YES'; Label = "Automatic ($found)" }
                [pscustomobject]@{ Value = 'NO'; Label = 'Do not install drivers' }))
    }
    if ($type -ne 'REPLACE' -and -not (Test-RdtYes $v 'SkipAdminPassword')) {
        & $add 'AdministratorPassword' 'Administrator password' @(& $field 'AdminPassword' 'Local Administrator password' -Secret)
    }
    if ($type -notin 'REFRESH', 'REPLACE' -and -not (Test-RdtYes $v 'SkipCapture') -and -not (Get-RdtVariable $v 'JoinDomain')) {
        & $add 'CaptureImage' 'Capture image' @(
            & $field 'DoCapture' 'Capture an image afterwards (YES, PREPARE, SYSPREP or NO)'
            & $field 'BackupShare' 'Capture to share'
            & $field 'BackupDir' 'Folder on that share'
            & $field 'BackupFile' 'Image file name')
    }
    if ($type -notin 'REPLACE', 'CUSTOM' -and -not (Test-RdtYes $v 'SkipBitLocker') -and
        (Get-RdtVariable $v 'DoCapture') -notin 'YES', 'PREPARE' -and
        ((Get-RdtVariable $v 'IsBDE') -ine 'TRUE' -or $type -notin 'REFRESH', 'UPGRADE')) {
        & $add 'BitLocker' 'BitLocker' @(
            & $field 'BdeInstall' 'Enable BitLocker (TPM, TPMPIN, TPMKEY, KEY or empty for no)'
            & $field 'BdePin' 'BitLocker PIN (TPMPIN only)' -Secret)
    }
    # Updates and drivers work with their defaults: alone they do not stop a deployment that asks nothing else.
    if (-not ($panes | Where-Object { $_.Id -notin 'WindowsUpdate', 'Drivers' })) { return @() }
    return $panes.ToArray()
}

function Invoke-RdtWizard {
    <#
        .SYNOPSIS
            Ask for the deployment choices CustomSettings.ini left open.
        .DESCRIPTION
            Shows the panes from Get-RdtWizardPanes. An empty answer keeps the
            current value; choices are picked by number. Unless SkipSummary is
            YES a summary must be confirmed, else the deployment is cancelled
            (throws). -Reader replaces the console for tests:
            { param($Prompt, $Default, [bool]$Secret) <answer> }.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [object[]]$TaskSequences = @(),
        [object[]]$Applications = @(),
        [object[]]$Profiles = @(),
        [scriptblock]$Reader,
        [scriptblock]$Writer = { param($Text) Write-Host $Text }
    )

    if (-not $Reader) {
        $Reader = { param($Prompt, $Default, [bool]$Secret)
            $shown = if ($Secret -and $Default) { '********' } else { $Default }
            $answer = if ($Secret) { Read-Host -Prompt "$Prompt [$shown]" -MaskInput } else { Read-Host -Prompt "$Prompt [$shown]" }
            $answer }
    }
    $panes = Get-RdtWizardPanes -Variables $Variables -TaskSequences $TaskSequences -Applications $Applications -Profiles $Profiles
    foreach ($pane in $panes) {
        & $Writer "`n== $($pane.Title) =="
        foreach ($f in $pane.Fields) {
            $current = Get-RdtVariable $Variables $f.Name
            if ($f.Choices) {
                $i = 0
                foreach ($c in $f.Choices) { $i++; & $Writer ("  {0,3}) {1}" -f $i, $c.Label) }
            }
            if ($f.Multi) { $current = (Get-RdtListVariable $Variables $f.Name) -join ',' }
            do {
                $answer = ([string](& $Reader $f.Prompt $current $f.Secret)).Trim()
                $problem = if ($answer -and -not $f.Choices) { Test-RdtWizardValue $f.Name $answer } else { '' }
                if ($problem) { & $Writer "  $problem" }
            } while ($problem)
            if (-not $answer) { continue }
            if ($f.Choices) {
                $picked = foreach ($token in ($answer -split '[,\s]+' | Where-Object { $_ })) {
                    $n = 0
                    if ([int]::TryParse($token, [ref]$n) -and $n -ge 1 -and $n -le @($f.Choices).Count) { @($f.Choices)[$n - 1].Value } else { $token }
                }
                if ($f.Multi) { Set-RdtListVariable -Variables $Variables -Name $f.Name -Values @($picked); continue }
                $answer = [string]@($picked)[0]
            }
            $Variables[$f.Name] = $answer
        }
    }
    if (-not (Test-RdtYes $Variables 'SkipSummary')) {
        & $Writer "`n== Ready to begin =="
        foreach ($f in @($panes | ForEach-Object Fields)) {
            $value = if ($f.Multi) { (Get-RdtListVariable $Variables $f.Name) -join ', ' } else { Get-RdtVariable $Variables $f.Name }
            if ($f.Secret -and $value) { $value = '********' }
            if ($value) { & $Writer "  $($f.Prompt): $value" }
        }
        $go = [string](& $Reader 'Begin the deployment? (Y/N)' 'Y' $false)
        if ($go.Trim() -and $go.Trim() -notmatch '^(?i)y') { throw 'deployment cancelled in the wizard' }
    }
    return $Variables
}

function Get-RdtWizardChoices {
    <# Enabled task sequences (named after their operating system), applications and customer profiles (bundles) of a share as wizard choices. #>
    param([Parameter(Mandatory)][string]$DeployRoot)

    $read = { param($file) $p = Join-Path $DeployRoot "Control\$file"; if (Test-Path -LiteralPath $p) { [xml](Get-Content -LiteralPath $p -Raw) } }
    $ts = @(); $apps = @(); $profiles = @()
    $tsDoc = & $read 'TaskSequences.xml'
    if ($tsDoc) {
        $ts = @($tsDoc.SelectNodes('//ts') | Where-Object { $_.GetAttribute('enable') -ne 'False' -and $_.GetAttribute('hide') -ne 'True' } |
            ForEach-Object {
                $id = $_.SelectSingleNode('ID').InnerText
                $os = Get-RdtTaskSequenceOsName -DeployRoot $DeployRoot -Id $id
                [pscustomobject]@{ Value = $id; Label = if ($os) { "$os  -  $($_.SelectSingleNode('Name').InnerText) ($id)" } else { "$id  $($_.SelectSingleNode('Name').InnerText)" } } })
    }
    $appDoc = & $read 'Applications.xml'
    if ($appDoc) {
        # Hidden and disabled applications are listed too, marked, so technicians see their state.
        $all = @($appDoc.SelectNodes('//application') |
            ForEach-Object {
                $c = $_.SelectSingleNode('Comments')
                [pscustomobject]@{ Value = $_.GetAttribute('guid'); Label = $_.SelectSingleNode('Name').InnerText
                    Winget = [bool]($c -and $c.InnerText -like 'winget:*'); Hidden = $_.GetAttribute('hide') -eq 'True'; Enabled = $_.GetAttribute('enable') -ne 'False'
                    # As in the admin UI: a profile has members and nothing to run itself.
                    Bundle = $_.SelectNodes('Dependency').Count -gt 0 -and -not ([string]$_.SelectSingleNode('CommandLine')?.InnerText).Trim() } })
        $apps = @($all | Where-Object { -not $_.Bundle })
        $profiles = @($all | Where-Object { $_.Bundle -and $_.Enabled })
    }
    [pscustomobject]@{ TaskSequences = $ts; Applications = $apps; Profiles = $profiles }
}

function Get-RdtTaskSequenceOsName {
    <# Name of the operating system a task sequence installs (its OSGUID in OperatingSystems.xml), or ''. #>
    param([Parameter(Mandatory)][string]$DeployRoot, [Parameter(Mandatory)][string]$Id)
    $tsPath = Join-Path $DeployRoot "Control\$Id\ts.xml"
    $osPath = Join-Path $DeployRoot 'Control\OperatingSystems.xml'
    if (-not (Test-Path -LiteralPath $tsPath) -or -not (Test-Path -LiteralPath $osPath)) { return '' }
    try {
        $guid = ([xml](Get-Content -LiteralPath $tsPath -Raw)).SelectSingleNode("//*[@name='OSGUID']")?.InnerText
        if (-not $guid) { return '' }
        $os = ([xml](Get-Content -LiteralPath $osPath -Raw)).SelectNodes('//os') | Where-Object { $_.GetAttribute('guid') -ieq $guid.Trim() } | Select-Object -First 1
        return [string]${os}?.SelectSingleNode('Name')?.InnerText
    } catch { Write-Verbose "operating system of ${Id}: $_"; return '' }
}

function Test-RdtWizardValue {
    <# Why a wizard answer is invalid, or '' when it is fine. Shared by both wizards. #>
    param([string]$Name, [string]$Value)
    if ($Name -eq 'OSDComputerName' -and $Value -notmatch '%') {
        if ($Value.Length -gt 15) { return 'Computer name: at most 15 characters' }
        if ($Value -notmatch '^[A-Za-z0-9-]+$') { return 'Computer name: only letters, digits and hyphens' }
        if ($Value -match '^\d+$') { return 'Computer name: cannot be only digits' }
    }
    return ''
}

function Get-RdtWizardFormModel {
    <# The controls the graphical wizard draws for each pane field, with current values. #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Panes)
    foreach ($pane in $Panes) {
        [pscustomobject]@{ Id = $pane.Id; Title = $pane.Title; Fields = @(foreach ($f in $pane.Fields) {
                    $kind = if ($f.Multi) { 'CheckList' } elseif ($f.Choices) { 'Combo' } elseif ($f.Secret) { 'Password' } else { 'Text' }
                    $current = if ($f.Multi) { @(Get-RdtListVariable $Variables $f.Name) } else { [string](Get-RdtVariable $Variables $f.Name) }
                    [pscustomobject]@{ Name = $f.Name; Prompt = $f.Prompt; Kind = $kind; Choices = @($f.Choices); Current = $current }
                }) }
    }
}

function Get-RdtWizardChoiceText {
    <# Checklist text of an application: name plus winget / hidden / disabled markers. #>
    param($Choice)
    $tags = @(if ($Choice.PSObject.Properties['Winget'] -and $Choice.Winget) { 'winget' }
        if ($Choice.PSObject.Properties['Hidden'] -and $Choice.Hidden) { 'hidden' }
        if ($Choice.PSObject.Properties['Enabled'] -and -not $Choice.Enabled) { 'disabled' })
    if ($tags) { "$($Choice.Label)  [$($tags -join ', ')]" } else { [string]$Choice.Label }
}

function Set-RdtWizardAnswers {
    <#
        Validate and apply graphical wizard answers (field name -> string, or
        string[] for checklists). Returns the problems; nothing is written
        unless there are none. Empty text keeps the current value, as in the
        console wizard.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Panes, [Parameter(Mandatory)][hashtable]$Answers)
    $fields = @($Panes | ForEach-Object Fields)
    $problems = @(foreach ($f in $fields) {
            if (-not $f.Multi -and $Answers.ContainsKey($f.Name)) { $p = Test-RdtWizardValue $f.Name ([string]$Answers[$f.Name]).Trim(); if ($p) { $p } }
        })
    if ($problems) { return $problems }
    foreach ($f in $fields) {
        if (-not $Answers.ContainsKey($f.Name)) { continue }
        # A checklist with nothing checked reads as $null: that clears the list.
        if ($f.Multi) { Set-RdtListVariable -Variables $Variables -Name $f.Name -Values @($Answers[$f.Name] | Where-Object { $_ }); continue }
        if ($null -eq $Answers[$f.Name]) { continue }
        $a = ([string]$Answers[$f.Name]).Trim()
        # A choice can be cleared (no profile); free text left empty keeps the current value.
        if ($a -or $f.Choices) { $Variables[$f.Name] = $a }
    }
    return @()
}

function Show-RdtWizardForm {
    <#
        .SYNOPSIS
            Windows Forms version of Invoke-RdtWizard over the same panes.
        .DESCRIPTION
            One page per pane with Back/Next/Deploy; Cancel throws like a
            declined console summary. -PassThru returns the built form
            unshown (smoke tests). Returns the variables.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Panes, [switch]$PassThru)

    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $model = @(Get-RdtWizardFormModel -Variables $Variables -Panes $Panes)
    $form = [Windows.Forms.Form]@{ Text = 'RDT Deployment Wizard'; Size = [Drawing.Size]::new(720, 560); StartPosition = 'CenterScreen'; MinimumSize = [Drawing.Size]::new(560, 420); TopMost = $true }
    # The progress screen is TopMost too; the wizard must still come out above it.
    $form.Add_Shown({ $this.Activate() })
    $tabs = [Windows.Forms.TabControl]@{ Dock = 'Fill' }
    $apply = ${function:Set-RdtWizardAnswers}  # closures lose module scope
    $read = @{}  # field name -> scriptblock returning the answer
    foreach ($pane in $model) {
        $page = [Windows.Forms.TabPage]@{ Text = $pane.Title; Padding = [Windows.Forms.Padding]::new(10) }
        $flow = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Fill'; FlowDirection = 'TopDown'; WrapContents = $false; AutoScroll = $true }
        foreach ($f in $pane.Fields) {
            $flow.Controls.Add([Windows.Forms.Label]@{ Text = $f.Prompt; AutoSize = $true; Margin = [Windows.Forms.Padding]::new(0, 8, 0, 2) })
            switch ($f.Kind) {
                'CheckList' {
                    $filter = [Windows.Forms.TextBox]@{ Width = 640; PlaceholderText = 'Filter applications' }
                    $list = [Windows.Forms.CheckedListBox]@{ Width = 640; Height = 330; CheckOnClick = $true; IntegralHeight = $false }
                    # Checked state lives in a set so it survives filtering.
                    $checked = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
                    foreach ($v in $f.Current) { [void]$checked.Add($v) }
                    $items = @($f.Choices | ForEach-Object { [pscustomobject]@{ Value = $_.Value; Text = Get-RdtWizardChoiceText $_ } })
                    $fill = { param($text)
                        $list.BeginUpdate(); $list.Items.Clear()
                        foreach ($i in $items) { if (-not $text -or $i.Text -like "*$text*") { [void]$list.Items.Add($i.Text, $checked.Contains($i.Value)) } }
                        $list.EndUpdate() }.GetNewClosure()
                    $list.add_ItemCheck({ param($s, $e)
                            $v = ($items | Where-Object Text -EQ $s.Items[$e.Index] | Select-Object -First 1).Value
                            if ($e.NewValue -eq 'Checked') { [void]$checked.Add($v) } else { [void]$checked.Remove($v) } }.GetNewClosure())
                    $filter.add_TextChanged({ & $fill $filter.Text }.GetNewClosure())
                    & $fill ''
                    $flow.Controls.Add($filter); $flow.Controls.Add($list)
                    # A rule may select something the list does not show (a profile in Applications001): it stays selected.
                    $read[$f.Name] = { @($items | Where-Object { $checked.Contains($_.Value) } | ForEach-Object Value) + @($checked | Where-Object { $_ -notin $items.Value }) }.GetNewClosure()
                }
                'Combo' {
                    $box = [Windows.Forms.ComboBox]@{ Width = 640; DropDownStyle = 'DropDownList' }
                    $values = @($f.Choices.Value)
                    foreach ($c in $f.Choices) { [void]$box.Items.Add([string]$c.Label) }
                    $index = -1
                    for ($i = 0; $i -lt $values.Count; $i++) { if ([string]$values[$i] -ieq [string]$f.Current) { $index = $i; break } }
                    # Nothing chosen yet: the first choice is the default. A rule value the list does not offer stays as it is.
                    $box.SelectedIndex = if ($index -lt 0 -and -not $f.Current) { 0 } else { $index }
                    $read[$f.Name] = { if ($box.SelectedIndex -ge 0) { $values[$box.SelectedIndex] } else { $null } }.GetNewClosure()
                    $flow.Controls.Add($box)
                }
                default {
                    $box = [Windows.Forms.TextBox]@{ Width = 640; Text = $f.Current; UseSystemPasswordChar = $f.Kind -eq 'Password' }
                    $read[$f.Name] = { $box.Text }.GetNewClosure()
                    $flow.Controls.Add($box)
                }
            }
        }
        $page.Controls.Add($flow); $tabs.TabPages.Add($page)
    }
    $bar = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Bottom'; Height = 44; FlowDirection = 'RightToLeft'; Padding = [Windows.Forms.Padding]::new(6) }
    $deploy = [Windows.Forms.Button]@{ Text = 'Deploy'; Width = 90 }
    $cancel = [Windows.Forms.Button]@{ Text = 'Cancel'; Width = 90; DialogResult = 'Cancel' }
    $next = [Windows.Forms.Button]@{ Text = 'Next'; Width = 90 }
    $back = [Windows.Forms.Button]@{ Text = 'Back'; Width = 90 }
    $next.add_Click({ if ($tabs.SelectedIndex -lt $tabs.TabCount - 1) { $tabs.SelectedIndex++ } }.GetNewClosure())
    $back.add_Click({ if ($tabs.SelectedIndex -gt 0) { $tabs.SelectedIndex-- } }.GetNewClosure())
    $deploy.add_Click({
            $answers = @{}; foreach ($k in $read.Keys) { $answers[$k] = & $read[$k] }
            $problems = @(& $apply -Variables $Variables -Panes $Panes -Answers $answers)
            if ($problems) { [void][Windows.Forms.MessageBox]::Show(($problems -join "`n"), 'RDT Deployment Wizard') }
            else { $form.DialogResult = 'OK' } }.GetNewClosure())
    $bar.Controls.AddRange(@($deploy, $cancel, $next, $back))
    $form.Controls.Add($tabs); $form.Controls.Add($bar)
    $form.AcceptButton = $deploy; $form.CancelButton = $cancel
    if ($PassThru) { return $form }
    $result = $form.ShowDialog(); $form.Dispose()
    if ($result -ne 'OK') { throw 'deployment cancelled in the wizard' }
    return $Variables
}

function Invoke-RdtDeploymentWizard {
    <#
        Graphical wizard when Windows Forms loads and WizardMode is not
        Console, else the console wizard. Returns which one ran.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$TaskSequences = @(), [object[]]$Applications = @(), [object[]]$Profiles = @())
    if ((Get-RdtVariable $Variables 'WizardMode') -ine 'Console') {
        $gui = $false
        try { Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop; $gui = [Windows.Forms.SystemInformation]::UserInteractive } catch { Write-Verbose "Windows Forms unavailable: $_" }
        if ($gui) {
            $panes = Get-RdtWizardPanes -Variables $Variables -TaskSequences $TaskSequences -Applications $Applications -Profiles $Profiles
            if ($panes) { [void](Show-RdtWizardForm -Variables $Variables -Panes $panes) }
            return 'graphical'
        }
    }
    [void](Invoke-RdtWizard -Variables $Variables -TaskSequences $TaskSequences -Applications $Applications -Profiles $Profiles)
    return 'console'
}
