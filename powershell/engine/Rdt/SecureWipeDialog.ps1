# The choice between a deployment and a secure wipe, and its approval at the PC. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Split-RdtWipeChoices {
    <# Take the wipe sequences out of the choices of the deployment wizard: they never show between the operating systems. Returns them. #>
    param([Parameter(Mandatory)]$Choices, [Parameter(Mandatory)][string]$DeployRoot)
    $isWipe = { param($choice)
        if (-not $choice.Value) { return $false }
        $file = Resolve-RdtSequenceFile -DeployRoot $DeployRoot -Id $choice.Value
        try { $file -and (Get-RdtSequenceWipeKind (Import-RdtTaskSequence -Path $file)) -ne 'none' } catch { $false }
    }
    $wipes = @($Choices.TaskSequences | Where-Object { & $isWipe $_ })
    $Choices.TaskSequences = @($Choices.TaskSequences | Where-Object { $_ -notin $wipes })
    $Choices.DisabledTaskSequences = @($Choices.DisabledTaskSequences | Where-Object { -not (& $isWipe $_) })
    $wipes
}

function New-RdtWipeApproval {
    <# The approval, or an error text. $Typed must be a word of Get-RdtWipeWords, whatever its case. #>
    param([string]$Typed, [string]$Technician, [string[]]$Words, [object[]]$Plan)
    if (-not $Technician.Trim()) { return 'Enter your name. It is printed on the certificate.' }
    if (-not $Typed.Trim() -or $Typed.Trim() -notin $Words) { return 'That is not the serial number or the name of this PC.' }
    @{ Id = [guid]::NewGuid().ToString('N'); Typed = $Typed.Trim(); Technician = $Technician.Trim(); Disks = @($Plan | Where-Object { -not $_.Skip } | ForEach-Object { $_.Disk.Identity }) -join "`n" }
}

function Format-RdtWipePlan {
    <# What is about to happen, one line per disk. #>
    param([object[]]$Plan)
    foreach ($entry in $Plan) {
        $about = "Disk $($entry.Disk.Index)  $($entry.Disk.Model)  $(([double]$entry.Disk.Size / 1GB).ToString('0', [cultureinfo]::InvariantCulture)) GB  serial number $(if ($entry.Disk.Serial) { $entry.Disk.Serial } else { 'unknown' })"
        if ($entry.Skip) { "$about  -  NOT ERASED: $($entry.Skip)" } else { "$about  -  $($script:RdtWipeMethods[$entry.Ways[0]].Text)" }
    }
}

function Read-RdtWipeChoice {
    <# Two buttons before the wizard: deploy, or wipe. Only a share with a wipe sequence shows them. #>
    param([Parameter(Mandatory)][object[]]$Sequences)
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $form = New-RdtWipeForm -Title 'What is this PC for?' -Height 330
    $list = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Fill'; FlowDirection = 'TopDown'; WrapContents = $false; Padding = '24,20,24,20' }
    $state = @{ Picked = '' }
    foreach ($entry in @(@{ Text = 'Install Windows'; Value = ''; Kind = 'Primary' }) + @($Sequences | ForEach-Object { @{ Text = "Erase this PC for good: $($_.Value)"; Value = $_.Value; Kind = 'Danger' } })) {
        $button = [Windows.Forms.Button]@{ Text = $entry.Text; Width = 560; Height = 48; Margin = '0,0,0,12' }
        Set-RdtUiButton -Button $button -Kind $entry.Kind
        $value = $entry.Value
        $button.Add_Click({ $state.Picked = $value; $form.DialogResult = 'OK'; $form.Close() }.GetNewClosure())
        $list.Controls.Add($button)
    }
    $form.Controls.Add($list); $list.BringToFront()
    try { if ($form.ShowDialog() -ne 'OK') { throw 'deployment cancelled in the wizard' } } finally { $form.Dispose() }
    $state.Picked
}

function New-RdtWipeForm {
    param([string]$Title, [int]$Height = 560)
    $form = [Windows.Forms.Form]@{ Text = 'RDT Setup'; BackColor = Get-RdtUiColor Back; ForeColor = Get-RdtUiColor Ink; Font = [Drawing.Font]::new((Get-RdtUiFontFamily), 10.5)
        TopMost = $true; FormBorderStyle = 'None'; StartPosition = 'CenterScreen'; ClientSize = [Drawing.Size]::new(820, $Height); KeyPreview = $true }
    $form.Controls.Add([Windows.Forms.Label]@{ Dock = 'Top'; Height = 64; Text = $Title; Font = [Drawing.Font]::new('Segoe UI', 16, [Drawing.FontStyle]::Bold); TextAlign = 'BottomLeft'; Padding = '20,0,0,0' })
    $form.Add_Shown({ $this.Activate() })
    $form
}

function Read-RdtWipeApproval {
    <# Show what is erased and take the approval. Throws when the technician cancels. -PassThru returns the form unshown, for tests. #>
    param([Parameter(Mandatory)][object[]]$Plan, [Parameter(Mandatory)][string[]]$Words, [switch]$PassThru)
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $approve = ${function:New-RdtWipeApproval}
    $form = New-RdtWipeForm -Title 'Erase this PC for good'
    $page = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Fill'; FlowDirection = 'TopDown'; WrapContents = $false; AutoScroll = $true; Padding = '20,12,20,12' }
    $label = { param($text, $color = 'Ink') [Windows.Forms.Label]@{ Text = $text; AutoSize = $true; MaximumSize = [Drawing.Size]::new(760, 0); ForeColor = Get-RdtUiColor $color; Margin = '0,0,0,10' } }
    $box = { param($name) [Windows.Forms.TextBox]@{ Name = $name; Width = 420; BackColor = Get-RdtUiColor Field; ForeColor = Get-RdtUiColor Ink; BorderStyle = 'FixedSingle'; Margin = '0,0,0,14' } }
    $typed = & $box 'typed'; $name = & $box 'technician'
    $problem = & $label '' 'Danger'
    $page.Controls.AddRange(@(
            (& $label 'Every byte on these disks is destroyed. Nobody can bring it back, and this PC does not start afterwards.' 'Warn')
            (& $label ((Format-RdtWipePlan $Plan) -join "`n"))
            (& $label 'Type the serial number of this PC, as on its label, or its computer name:' 'Muted'); $typed
            (& $label 'Your name, for the certificate:' 'Muted'); $name; $problem))
    $foot = [Windows.Forms.FlowLayoutPanel]@{ Dock = 'Bottom'; Height = 64; FlowDirection = 'RightToLeft'; Padding = '0,10,20,0' }
    $go = [Windows.Forms.Button]@{ Name = 'go'; Text = 'Erase for good'; Width = 170; Height = 40 }; Set-RdtUiButton -Button $go -Kind Danger
    $back = [Windows.Forms.Button]@{ Name = 'back'; Text = 'Cancel'; Width = 120; Height = 40; DialogResult = 'Cancel' }; Set-RdtUiButton -Button $back
    $state = @{ Approval = $null }
    $go.Add_Click({
            $answer = & $approve -Typed $typed.Text -Technician $name.Text -Words $Words -Plan $Plan
            if ($answer -is [string]) { $problem.Text = $answer; return }
            $state.Approval = $answer; $form.DialogResult = 'OK'; $form.Close()
        }.GetNewClosure())
    # Cancel is what Enter and Escape do: an erase takes a click.
    $form.AcceptButton = $back; $form.CancelButton = $back
    $foot.Controls.AddRange(@($go, $back))
    $form.Controls.AddRange(@($page, $foot)); $page.BringToFront()
    if ($PassThru) { return [pscustomobject]@{ Form = $form; State = $state; Typed = $typed; Technician = $name; Problem = $problem; Go = $go } }
    try { if ($form.ShowDialog() -ne 'OK' -or -not $state.Approval) { throw 'The wipe was cancelled. Nothing was erased.' } } finally { $form.Dispose() }
    $state.Approval
}

function Select-RdtSecureWipe {
    <# Before the deployment wizard, in WinPE: '' to go on with it, or the ID of the wipe sequence after somebody approved it. #>
    param([Parameter(Mandatory)]$Choices, [Parameter(Mandatory)][string]$DeployRoot, [Parameter(Mandatory)]$Variables, [string]$Phase)
    $wipes = @(Split-RdtWipeChoices -Choices $Choices -DeployRoot $DeployRoot)
    if (-not $wipes.Count -or $Phase -ne 'WinPE' -or (Get-RdtCurrentPhase) -ne 'WinPE') { return '' }
    $id = Read-RdtWipeChoice -Sequences $wipes
    if (-not $id) { return '' }
    $plan = @(Get-RdtWipePlan -Disks @(Get-RdtWipeDisks -Variables $Variables))
    if (-not @($plan | Where-Object { -not $_.Skip }).Count) { throw "This PC has no disk to erase: $((Format-RdtWipePlan $plan) -join '; ')" }
    $words = @(Get-RdtWipeWords -Variables $Variables -Disks @($plan | ForEach-Object Disk))
    if (-not $words.Count) { throw 'Neither this PC nor its disks have a serial number, so nobody can confirm which PC this is. Set OSDComputerName in a machine record first.' }
    $script:RdtWipeApproval = Read-RdtWipeApproval -Plan $plan -Words $words
    $id
}
