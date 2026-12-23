# Removal of built-in Windows apps: the list, what is protected, and the step in WinPE and in Windows.
$baModule = Get-Module Rdt
$baDir = New-TempDir
try {
    foreach ($name in 'Microsoft.WindowsStore', 'Microsoft.DesktopAppInstaller', 'Microsoft.VCLibs.140.00', 'Microsoft.UI.Xaml.2.8', 'MicrosoftWindows.Client.WebExperience', 'Microsoft.SecHealthUI') {
        Assert-True (& $baModule { param($n) Test-RdtProtectedApp $n } $name) "$name is protected"
    }
    Assert-True (-not (& $baModule { Test-RdtProtectedApp 'Microsoft.BingNews' })) 'an ordinary app can go'

    Write-TestFile (Join-Path $baDir 'Control/BuiltInApps.json') '{"images":[{"guid":"{OS}","remove":["Microsoft.BingNews","Microsoft.WindowsStore"]},{"guid":"{OTHER}","remove":["Clipchamp.Clipchamp"]}]}'
    $list = & $baModule { param($v) Get-RdtBuiltInAppList -Variables (New-RdtVariableTable -Initial $v) } @{ DEPLOYROOT = $baDir; OSGUID = '{os}'; RemoveBuiltInApps = 'Microsoft.ZuneMusic, Microsoft.BingNews' }
    Assert-Equal 'Microsoft.BingNews|Microsoft.WindowsStore|Microsoft.ZuneMusic' ($list -join '|') 'the choice for this image and the rule count together'

    $listing = 'Deployment Image Servicing and Management tool', '', 'DisplayName : Microsoft.BingNews', 'Version : 4.1.0.0', 'PackageName : Microsoft.BingNews_4.1.0.0_neutral_~_8wekyb3d8bbwe', '',
        'DisplayName : Microsoft.WindowsStore', 'PackageName : Microsoft.WindowsStore_1.0.0.0_neutral_~_8wekyb3d8bbwe'
    $present = @(& $baModule { param($l) ConvertFrom-RdtProvisionedApps $l } $listing)
    Assert-Equal 'Microsoft.BingNews_4.1.0.0_neutral_~_8wekyb3d8bbwe' $present[0].Package 'DISM''s list is read'
    $plan = & $baModule { param($w, $p) Get-RdtRemoveAppsPlan -Wanted $w -Present $p } @('microsoft.bingnews', 'Microsoft.WindowsStore', 'Not.Here', "x' ; calc") $present
    Assert-Equal 'Microsoft.BingNews|Microsoft.WindowsStore|Not.Here|1' "$($plan.Remove.Name -join ',')|$($plan.Protected -join ',')|$($plan.Missing -join ',')|$($plan.Invalid.Count)" 'protected, missing and impossible names are told apart'

    # The step, with DISM replaced inside the module.
    $realPlan = & $baModule { ${function:Invoke-RdtCommandPlan} }
    & $baModule { param($l)
        $script:baList = $l; $script:baRan = [Collections.Generic.List[string]]::new(); $script:baWhere = ''; $script:baExit = 0
        function script:dism.exe { $script:baWhere = $args[1]; $global:LASTEXITCODE = 0; $script:baList }
        function script:Invoke-RdtCommandPlan { param($Commands, $Context, $StepName, $OnOutput) $null = $Context, $StepName, $OnOutput; foreach ($c in $Commands) { $script:baRan.Add("$($c.Program) $($c.Arguments -join ' ')") }; $script:baExit }
    } $listing
    $run = { param($phase, $v, $os = '{OS}') $c = @{ Phase = $phase; Simulate = $false; LogPath = (Join-Path $baDir 'ba.log'); StepSkipped = $false; Variables = (& $baModule { param($x) New-RdtVariableTable -Initial $x } (@{ OSGUID = $os } + $v + @{ DEPLOYROOT = $baDir })) }
        & $baModule { $script:baRan.Clear() }
        "$(& $baModule { param($x) Invoke-RdtRemoveApps -Context $x } $c)|$($c.StepSkipped)" }
    Assert-Equal '0|False' (& $run 'FullOS' @{}) 'the running Windows is cleaned'
    $ran = @(& $baModule { $script:baRan })
    Assert-True ($ran.Count -eq 2 -and $ran[0] -match '/Online /Remove-ProvisionedAppxPackage /PackageName:Microsoft\.BingNews_' -and $ran[1] -match "Remove-AppxPackage -AllUsers") 'new users and present users lose the app'
    Assert-Equal '1|False' (& $run 'WinPE' @{ OSDisk = 'Q:' }) 'without an applied Windows the step fails, and never touches WinPE'
    Assert-Equal 0 (& $baModule { $script:baRan.Count }) 'a missing Windows runs nothing'
    Assert-Equal '0|False' (& $run 'WinPE' @{ OSDisk = $env:SystemDrive }) 'in WinPE the applied Windows is cleaned'
    Assert-True (@(& $baModule { $script:baRan }).Count -eq 1 -and (& $baModule { $script:baWhere }) -eq "/Image:$($env:SystemDrive)\") 'offline there are no users to clean'
    & $baModule { $script:baExit = 87 }
    Assert-Equal '1|False' (& $run 'FullOS' @{}) 'an app that stays is a failure'
    Assert-Equal '0|True' (& $run 'FullOS' @{ Other = 'x' } '{NONE}') 'without a choice the step is skipped'
} finally {
    & $baModule { param($f) Remove-Item -Path function:script:dism.exe -ErrorAction Ignore; if ($f) { Set-Item -Path function:script:Invoke-RdtCommandPlan -Value $f } } $(if (Get-Variable realPlan -ErrorAction Ignore) { $realPlan })
    Remove-Item -LiteralPath $baDir -Recurse -Force -ErrorAction SilentlyContinue
}
