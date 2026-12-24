# The window "Finish RDT deployment": which steps to repeat, or the rest of the sequence. Part of the Rdt module: dot-sourced by Rdt.psm1.

function New-RdtFinishForm {
    param([Parameter(Mandatory)][string]$Title, [int]$Width, [int]$Height)
    $form = New-RdtWipeForm -Title $Title -Height $Height
    $form.TopMost = $false; $form.ClientSize = [Drawing.Size]::new($Width, $Height)
    $form
}

function New-RdtFinishPrompt {
    <# A few fields below a text. $Fields are Name, Label and Secret. The answers are in State.Values once OK was pressed. #>
    param([Parameter(Mandatory)][string]$Title, [string]$Text, [Parameter(Mandatory)][object[]]$Fields)
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $form = New-RdtFinishForm -Title $Title -Width 620 -Height ([Math]::Min(760, 240 + 80 * $Fields.Count))
    $page = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Fill'; FlowDirection = 'TopDown'; WrapContents = $false; AutoScroll = $true; Padding = '20,4,20,4' }
    $page.Controls.Add([Windows.Forms.Label]@{ Text = $Text; AutoSize = $true; MaximumSize = [Drawing.Size]::new(560, 0); Margin = '0,0,0,12' })
    $boxes = [ordered]@{}
    foreach ($field in $Fields) {
        $page.Controls.Add([Windows.Forms.Label]@{ Text = $field.Label; AutoSize = $true; ForeColor = Get-RdtUiColor Muted })
        $boxes[$field.Name] = [Windows.Forms.TextBox]@{ Font = [Drawing.Font]::new((Get-RdtUiFontFamily), 11); UseSystemPasswordChar = [bool]$field.Secret }
        $frame = New-RdtUiFrame -Inner $boxes[$field.Name]; $frame.Width = 520; $frame.Margin = '0,4,0,12'
        $page.Controls.Add($frame)
    }
    $foot = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Bottom'; Height = 60; FlowDirection = 'RightToLeft'; Padding = '0,8,20,0' }
    $ok = [Windows.Forms.Button]@{ Text = Get-RdtText 'Continue'; Width = 150; Height = 38 }; Set-RdtUiButton -Button $ok -Kind Primary
    $cancel = [Windows.Forms.Button]@{ Text = Get-RdtText 'Cancel'; Width = 120; Height = 38; DialogResult = 'Cancel' }; Set-RdtUiButton -Button $cancel
    $state = @{ Values = $null }
    $ok.Add_Click({ $values = @{}; foreach ($name in $boxes.Keys) { $values[$name] = $boxes[$name].Text }; $state.Values = $values; $form.DialogResult = 'OK'; $form.Close() }.GetNewClosure())
    $foot.Controls.AddRange(@($ok, $cancel)); $form.AcceptButton = $ok; $form.CancelButton = $cancel
    $form.Controls.AddRange(@($page, $foot)); $page.BringToFront()
    [pscustomobject]@{ Form = $form; State = $state; Boxes = $boxes; Ok = $ok }
}

function Read-RdtFinishPrompt {
    param([Parameter(Mandatory)][string]$Title, [string]$Text, [Parameter(Mandatory)][object[]]$Fields)
    $prompt = New-RdtFinishPrompt @PSBoundParameters
    try { [void]$prompt.Form.ShowDialog(); $prompt.State.Values } finally { $prompt.Form.Dispose() }
}

function Format-RdtFinishRow {
    <# State and note of a step for the list. #>
    param([Parameter(Mandatory)]$Row)
    [pscustomobject]@{
        State = switch ($Row.State) {
            'done' { Get-RdtText 'Done' } 'failed' { if ($Row.ExitCode) { Get-RdtText 'Failed ({0})' $Row.ExitCode } else { Get-RdtText 'Failed' } }
            'skipped' { Get-RdtText 'Skipped' } default { Get-RdtText 'Not run' }
        }
        Note  = if ($Row.Block) { Get-RdtText 'Cannot run here: {0}' $Row.Block }
            elseif (-not $Row.Met) { Get-RdtText 'Its condition is not met' }
            elseif ($Row.Source -eq 'changed') { Get-RdtText 'Changed on the share: the new version runs' }
            elseif ($Row.Source -eq 'saved') { Get-RdtText 'Not found on the share: the saved version runs' } else { '' }
    }
}

function New-RdtFinishWindow {
    <# The window over the rows of Get-RdtFinishRows. State.Answer becomes run, all or forget; Keys, Apps and Forced hold the choice. $Ask asks a question (tests answer it). #>
    param([Parameter(Mandatory)][object[]]$Rows, [string]$Subtitle, [scriptblock]$Ask)
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $form = New-RdtFinishForm -Title (Get-RdtText 'Finish RDT deployment') -Width 1080 -Height 720
    if (-not $Ask) { $Ask = { param($question) [Windows.Forms.MessageBox]::Show($form, $question, 'RDT', 'YesNo', 'Warning', 'Button2') -eq 'Yes' }.GetNewClosure() }
    $about = [Windows.Forms.Label]@{ Dock = 'Top'; Height = 58; Padding = '22,0,20,8'; ForeColor = Get-RdtUiColor Muted; Text = $Subtitle }
    $list = [Windows.Forms.ListView]@{ Dock = 'Fill'; View = 'Details'; CheckBoxes = $true; FullRowSelect = $true; MultiSelect = $false; HeaderStyle = 'None'; BorderStyle = 'None'
        BackColor = Get-RdtUiColor Paper; ForeColor = Get-RdtUiColor Ink; ShowItemToolTips = $true }
    foreach ($width in 420, 170, 460) { [void]$list.Columns.Add('', $width) }
    $ink = Get-RdtUiColor Ink; $warn = Get-RdtUiColor Warn; $muted = Get-RdtUiColor Muted
    foreach ($row in $Rows) {
        $words = Format-RdtFinishRow $row
        $item = [Windows.Forms.ListViewItem]::new([string[]]@((Get-RdtText $row.Name), $words.State, $words.Note))
        $item.Tag = @{ Row = $row; App = $null }; $item.Checked = $row.Ticked; $item.ToolTipText = $words.Note
        $item.ForeColor = if ($row.Block) { $muted } elseif ($row.State -eq 'failed') { $warn } else { $ink }
        [void]$list.Items.Add($item)
        foreach ($app in $row.Apps) {
            $sub = [Windows.Forms.ListViewItem]::new([string[]]@("        $($app.Name)", (Get-RdtText $(switch ($app.State) { 'done' { 'Installed' } 'failed' { 'Failed' } default { 'Not run' } })), ''))
            $sub.Tag = @{ Row = $row; App = $app }; $sub.Checked = $row.Ticked -and $app.State -ne 'done'; $sub.ForeColor = if ($app.State -eq 'failed') { $warn } else { $ink }
            [void]$list.Items.Add($sub)
        }
    }
    $foot = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Bottom'; Height = 66; FlowDirection = 'RightToLeft'; Padding = '0,12,20,0' }
    $button = { param($name, $label, $width, $kind) $b = [Windows.Forms.Button]@{ Name = $name; Text = Get-RdtText $label; Width = $width; Height = 40 }; Set-RdtUiButton -Button $b -Kind $kind; $foot.Controls.Add($b); $b }
    $close = & $button 'close' 'Close' 110 'Secondary'
    $runAll = & $button 'all' 'Finish the sequence' 220 'Primary'
    $runSome = & $button 'run' 'Run selected steps' 220 'Secondary'
    $forget = & $button 'forget' 'Remove from this PC' 220 'Secondary'
    $state = @{ Answer = ''; Keys = @(); Apps = @(); Forced = [Collections.Generic.List[string]]::new(); Busy = $false }
    # Closures do not see the functions of this module.
    $askForce = Get-RdtText 'The condition of this step is not met, so the sequence would not run it on this PC. Run it anyway?'
    $askForget = Get-RdtText 'Nothing can be finished here afterwards. RDT removes the list of steps, its shortcuts and the files of the deployment from this PC.'
    $tick = { param($item, $on) if ($item.Checked -ne $on) { $item.Checked = $on } }
    $list.Add_ItemCheck({
            param($s, $e)
            if ($state.Busy) { return }
            $tag = $s.Items[$e.Index].Tag; $row = $tag.Row; $on = $e.NewValue -eq 'Checked'
            if ($on -and $row.Block) { $e.NewValue = 'Unchecked'; return }
            if ($on -and -not $row.Met -and $row.Key -notin $state.Forced) {
                if (-not (& $Ask $askForce)) { $e.NewValue = 'Unchecked'; return }
                $state.Forced.Add($row.Key)
            }
            $state.Busy = $true
            try {
                $own = @($s.Items | Where-Object { $_.Tag.Row -eq $row })
                if ($tag.App) {
                    # A step runs when one of its applications does.
                    $others = @($own | Where-Object { $_.Tag.App -and $_ -ne $s.Items[$e.Index] -and $_.Checked }).Count
                    & $tick $own[0] ($on -or $others -gt 0)
                } else { foreach ($item in $own | Where-Object { $_.Tag.App }) { & $tick $item ($on -and $item.Tag.App.State -ne 'done') } }
            } finally { $state.Busy = $false }
        }.GetNewClosure())
    $end = { param($answer) $state.Answer = $answer; $form.DialogResult = 'OK'; $form.Close() }.GetNewClosure()
    $runSome.Add_Click({
            $ticked = @($list.Items | Where-Object Checked)
            $state.Keys = @($ticked | Where-Object { -not $_.Tag.App } | ForEach-Object { $_.Tag.Row.Key })
            $state.Apps = @($ticked | Where-Object { $_.Tag.App } | ForEach-Object { $_.Tag.App.Guid })
            if ($state.Keys.Count) { & $end 'run' }
        }.GetNewClosure())
    $runAll.Add_Click({ & $end 'all' }.GetNewClosure())
    $forget.Add_Click({ if (& $Ask $askForget) { & $end 'forget' } }.GetNewClosure())
    $close.Add_Click({ $form.Close() }.GetNewClosure())
    $runAll.Enabled = @($Rows | Where-Object { -not $_.Block -and $_.State -in 'failed', 'open' }).Count -gt 0
    $form.CancelButton = $close
    $form.Controls.AddRange(@($about, $list, $foot)); $about.BringToFront(); $list.BringToFront()
    [pscustomobject]@{ Form = $form; State = $state; List = $list; Run = $runSome; All = $runAll; Forget = $forget }
}

function Connect-RdtFinishShare {
    <# Reach the share with the rights of this administrator, or with an account they enter. Returns that account, or $null; throws when they give up. #>
    param([Parameter(Mandatory)][string]$DeployRoot)
    $file = "$($DeployRoot.TrimEnd('\'))\Control\CustomSettings.ini"
    if (Test-RdtDeployControlRead -Path $file) { return $null }
    if (-not $DeployRoot.StartsWith('\\')) { throw (Get-RdtText '{0} cannot be read. Connect the deployment media.' $DeployRoot) }
    $text = Get-RdtText 'Enter an account that may read {0}.' $DeployRoot
    while ($true) {
        $answer = Read-RdtFinishPrompt -Title (Get-RdtText 'Finish RDT deployment') -Text $text -Fields @(
            @{ Name = 'UserID'; Label = Get-RdtText 'User name (DOMAIN\name)'; Secret = $false }, @{ Name = 'UserPassword'; Label = Get-RdtText 'Password'; Secret = $true })
        if (-not $answer) { throw (Get-RdtText 'Cancelled. Nothing was changed.') }
        Add-RdtSecret $answer.UserPassword
        $plan = Get-RdtNetUsePlan -Root $DeployRoot -Settings $answer
        $code = Invoke-RdtSmbConnection -Share $plan.Share -User $plan.User -Settings $answer
        if (Test-RdtDeployControlRead -Path $file) { return $answer }
        $why = Resolve-RdtErrorCode -Source smb -Code $code
        $text = "$(Get-RdtText '{0} cannot be read (error {1}).' $DeployRoot, $code) $(if ($why) { "$($why.Cause) $($why.Action)" })"
    }
}

function Show-RdtFinishWindow {
    <# Start-Rdt.ps1 -Finish. Returns the exit code. #>
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $tell = { param($text) [void][Windows.Forms.MessageBox]::Show($text, 'RDT', 'OK', 'Information') }
    $log = "$env:SystemDrive\MININT\SMSOSD\OSDLOGS\RDT.log"
    try {
        if ((Get-RdtCurrentPhase) -ne 'FullOS') { throw 'A deployment can only be finished in the installed Windows.' }
        if (-not [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This needs administrator rights.' }
        $record = Read-RdtFinishRecord
        if (-not $record) { Remove-RdtFinishRecord; & $tell (Get-RdtText 'There is nothing to finish on this PC.'); return 0 }
        Set-RdtLook -Variables $record.Variables
        $root = [string]$record.DeployRoot
        if (-not $root.StartsWith('\\') -and -not (Test-Path -LiteralPath $root)) { $media = Find-RdtMediaRoot; if ($media) { $root = $media } }
        $account = Connect-RdtFinishShare -DeployRoot $root
        Set-RdtLook -Variables $record.Variables -DeployRoot $root
        $vars = Get-RdtFinishVariables -Record $record -DeployRoot $root
        # After a restart nobody is there to sign in to the share.
        if ($account -and -not (Get-RdtVariable $vars 'UserPassword')) { $vars['UserID'] = $account.UserID; $vars['UserDomain'] = ''; $vars['UserPassword'] = $account.UserPassword }
        $file = if ($record.SequenceId) { Resolve-RdtSequenceFile -DeployRoot $root -Id $record.SequenceId }
        $current = if ($file) { try { Import-RdtTaskSequence -Path $file } catch { $null } }
        $apps = Join-Path $root 'Control\Applications.xml'
        $catalog = if (Test-Path -LiteralPath $apps -PathType Leaf) { [xml](Get-Content -LiteralPath $apps -Raw) }
        $rows = @(Get-RdtFinishRows -Record $record -Variables $vars -Current $current -Catalog $catalog)
        $about = Get-RdtText '{0} on {1}: {2} step(s) failed, {3} did not run. Steps you repeat use their current version on the share.' @((Get-RdtVariable $vars 'TaskSequenceName' $record.SequenceId),
            (Get-RdtVariable $vars 'OSDComputerName' $env:COMPUTERNAME), @($rows | Where-Object State -EQ 'failed').Count, @($rows | Where-Object { $_.State -eq 'open' -and $_.Met -and -not $_.Block }).Count)
        $window = New-RdtFinishWindow -Rows $rows -Subtitle $about
        try { [void]$window.Form.ShowDialog() } finally { $window.Form.Dispose() }
        $choice = $window.State
        if (-not $choice.Answer) { return 0 }
        if ($choice.Answer -eq 'forget') {
            $vars['FinishAction'] = ''
            Close-RdtEndedScreen
            Remove-RdtFinishRecord -LogPath $log
            [void](Complete-RdtDeployment -LogPath $log -Variables $vars)
            return 0
        }
        $wanted = if ($choice.Answer -eq 'all') { @{} } else { @{ Keys = $choice.Keys; Apps = $choice.Apps; Forced = $choice.Forced.ToArray() } }
        $run = New-RdtFinishRun -Record $record -Variables $vars -Rows $rows -Current $current @wanted
        # Typed at the first start and in no rule: nobody knows them any more.
        $missing = @($record.Secrets | Where-Object { (Test-RdtSecretName $_) -and $_ -notin 'UserPassword', 'AdminPassword', 'EventToken', 'RdtOfflineJoinSecret' -and $_ -notlike 'Rdt*Token' -and -not (Get-RdtVariable $run.Variables $_) })
        if ($missing.Count) {
            $typed = Read-RdtFinishPrompt -Title (Get-RdtText 'Passwords') -Text (Get-RdtText 'These were entered at the start of the deployment and are not kept. Leave empty what the steps do not need.') `
                -Fields @($missing | ForEach-Object { @{ Name = $_; Label = $_; Secret = $true } })
            if (-not $typed) { return 0 }
            foreach ($name in $typed.Keys) { if ($typed[$name]) { $run.Variables[$name] = $typed[$name] } }
        }
        Start-RdtFinishRun -Run $run -DeployRoot $root
        0
    } catch {
        & $tell (Get-RdtText $_.Exception.Message)
        1
    }
}
