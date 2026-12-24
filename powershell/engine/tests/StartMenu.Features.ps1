# The start menu of Windows PE and the shared parts of its windows: rows, scrolling, facts.
$menuModule = Get-Module Rdt
$wipe = [pscustomobject]@{ Value = 'SECURE-WIPE'; Label = 'Wipe' }

# Who sees it.
$asks = { param($vars, $wipes, $phase = 'WinPE', $real = 'WinPE') & $menuModule { param($v, $w, $p, $now)
        $keep = ${function:Get-RdtCurrentPhase}
        try { Set-Item function:script:Get-RdtCurrentPhase { $now }.GetNewClosure(); Test-RdtStartMenu -Variables $v -Wipes $w -Phase $p } finally { Set-Item function:script:Get-RdtCurrentPhase $keep }
    } $vars $wipes $phase $real }
Assert-Equal 'True|False|False' "$(& $asks @{} @())|$(& $asks @{} @() 'FullOS')|$(& $asks @{} @() 'WinPE' 'FullOS')" 'the start menu belongs to Windows PE'
Assert-Equal 'False|True' "$(& $asks @{ SkipStartMenu = 'YES' } @())|$(& $asks @{ SkipStartMenu = 'YES' } @($wipe))" 'SkipStartMenu leaves the menu out, but not the choice of a wipe'
Assert-Equal 'False' "$(& $asks @{ WizardMode = 'Console' } @())" 'no menu before the console wizard'

# What it offers.
$ids = { param($vars, $wipes) (& $menuModule { param($v, $w) Get-RdtStartMenuEntries -Variables $v -Wipes $w } $vars $wipes | ForEach-Object { "$($_.Key)=$($_.Id)" }) -join ' ' }
Assert-Equal '1=deploy 2=about F8=prompt Esc=restart' (& $ids @{} @()) 'the menu without a wipe'
Assert-Equal '1=deploy 2=wipe:SECURE-WIPE 3=about Esc=restart' (& $ids @{ StartMenuCommandPrompt = 'NO' } @($wipe)) 'a wipe is offered, the command prompt can be turned off'
$titles = (& $menuModule { param($w) Get-RdtStartMenuEntries -Variables @{} -Wipes $w } @($wipe, [pscustomobject]@{ Value = 'WIPE-2' }) | Where-Object Id -Like 'wipe:*').Title -join '|'
Assert-Equal 'Erase this PC for good: SECURE-WIPE|Erase this PC for good: WIPE-2' $titles 'two wipes are told apart'

$facts = @(& $menuModule {
        $disk = [pscustomobject]@{ Index = 0; Model = 'Demo'; Bus = 'NVMe'; Size = 512GB; Volumes = @() }
        Get-RdtPcFacts -Variables @{ Make = 'Contoso'; Model = 'Book 1'; Memory = '32768'; IsUEFI = 'True' } -Disks @($disk, [pscustomobject]@{ Index = $null }) -Network @('IP 192.0.2.7', '1 Gbit/s') })
Assert-Equal 'Model=Contoso Book 1|Memory=32 GB|UEFI=Yes' ((($facts | Select-Object -First 3) | ForEach-Object { "$($_.Label)=$($_.Value)" }) -join '|') 'only what is known about the PC is shown'
Assert-Contains ($facts | Where-Object Label -EQ 'Disks').Value 'Disk 0 Demo [NVMe, 512 GiB]' 'the disks of the PC'

if ($IsWindows) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    # Keys and pages of the menu, unshown.
    $picked = & $menuModule { param($w)
        $menu = Show-RdtStartMenu -Variables @{ Model = 'Book 1' } -Wipes $w -PassThru
        $press = [Windows.Forms.Control].GetMethod('OnKeyDown', [Reflection.BindingFlags]'NonPublic, Instance')
        $key = { param($k) [void]$press.Invoke($menu.Form, @([Windows.Forms.KeyEventArgs]::new([Windows.Forms.Keys]$k))) }
        try {
            $menu.List.SelectedItem.Id
            & $key 'Escape'; "$($menu.List.SelectedItem.Id):$($menu.State.Picked)"
            & $key 'Enter'; $menu.State.Picked
            & $key 'D2'; $menu.State.Picked
            & $key 'NumPad1'; $menu.State.Picked
        } finally { $menu.Form.Dispose() }
    } @($wipe)
    Assert-Equal 'deploy restart: restart wipe:SECURE-WIPE deploy' ($picked -join ' ') 'keys of the menu: Escape only selects the restart, Enter and the numbers choose'

    # Rows of small fields.
    $layout = & $menuModule {
        $cells = @(foreach ($n in 1..3) { New-RdtUiCell -Caption "F$n" -Frame (New-RdtUiFrame -Inner ([Windows.Forms.TextBox]::new())) })
        $row = New-RdtUiRow -Cells $cells
        foreach ($width in 960, 600, 400) { $row.Width = $width; "$(@($cells | Group-Object Top)[0].Count)x$(@($cells | Group-Object Top).Count):$($cells[0].Width)" }
        $row.Dispose()
    }
    Assert-Equal '3x1:306 2x2:290 1x3:400' ($layout -join ' ') 'fields stand side by side as far as the page is wide enough'
}
