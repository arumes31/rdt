# Removal of the apps that come with Windows, from the applied image or the running Windows. Part of the Rdt module: dot-sourced by Rdt.psm1.

# Without these the Store, winget, Windows Security or other apps stop working. The server refuses them too (builtinapps.rs).
$script:RdtProtectedApps = 'Microsoft.WindowsStore', 'Microsoft.StorePurchaseApp', 'Microsoft.DesktopAppInstaller', 'Microsoft.Winget.*', 'Microsoft.VCLibs.*',
    'Microsoft.NET.Native.*', 'Microsoft.UI.Xaml.*', 'Microsoft.WindowsAppRuntime.*', 'Microsoft.Services.Store.Engagement', 'Microsoft.SecHealthUI', 'MicrosoftWindows.*', 'Windows.*'

function Test-RdtProtectedApp {
    param([string]$Name)
    [bool]($script:RdtProtectedApps | Where-Object { $Name -like $_ })
}

function Get-RdtBuiltInAppList {
    <# The apps to remove: the choice for the image of this deployment (Control\BuiltInApps.json) and the rule RemoveBuiltInApps. #>
    param([Parameter(Mandatory)]$Variables)
    $names = [Collections.Generic.List[string]]::new()
    $root = Get-RdtVariable $Variables 'DEPLOYROOT'
    $file = if ($root) { Join-Path $root 'Control/BuiltInApps.json' }
    if ($file -and (Test-Path -LiteralPath $file -PathType Leaf)) {
        $id = (Get-RdtVariable $Variables 'OSGUID').Trim('{', '}')
        foreach ($image in (Get-Content -LiteralPath $file -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop).images) {
            if ($id -and ([string]$image.guid).Trim('{', '}') -ieq $id) { foreach ($name in $image.remove) { $names.Add([string]$name) } }
        }
    }
    foreach ($name in @((Get-RdtVariable $Variables 'RemoveBuiltInApps') -split '[,;\s]+') + @(Get-RdtListVariable -Variables $Variables -Name 'RemoveBuiltInApps')) { if ($name) { $names.Add($name) } }
    @($names | Select-Object -Unique)
}

function ConvertFrom-RdtProvisionedApps {
    <# Name and package of each app that 'dism /Get-ProvisionedAppxPackages' lists. #>
    param([string[]]$Lines)
    $name = ''
    foreach ($line in $Lines) {
        if ($line -match '^\s*DisplayName\s*:\s*(\S+)') { $name = $Matches[1] }
        elseif ($line -match '^\s*PackageName\s*:\s*(\S+)' -and $name) { [pscustomobject]@{ Name = $name; Package = $Matches[1] }; $name = '' }
    }
}

function Get-RdtRemoveAppsPlan {
    <# What of $Wanted can go, what is protected and what the image does not have. #>
    param([string[]]$Wanted, [object[]]$Present)
    $valid = @($Wanted | Where-Object { $_ -match '\A[A-Za-z0-9][A-Za-z0-9.-]{2,127}\z' })
    $protected = @($valid | Where-Object { Test-RdtProtectedApp $_ })
    $open = @($valid | Where-Object { $_ -notin $protected })
    [pscustomobject]@{
        Remove    = @($Present | Where-Object { $_ -and $_.Name -in $open })
        Protected = $protected
        Missing   = @($open | Where-Object { $_ -notin @($Present | ForEach-Object Name) })
        Invalid   = @($Wanted | Where-Object { $_ -notin $valid })
    }
}

function Invoke-RdtRemoveApps {
    <# The step RDTRemoveApps: in WinPE from the Windows on OSDisk, in the running Windows from it and from its users. #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $v = $Context.Variables
    $wanted = @(Get-RdtBuiltInAppList -Variables $v)
    if (-not $wanted.Count) {
        Write-RdtLog -Message 'built-in apps: none chosen for this image' -Path $Context.LogPath
        $Context.StepSkipped = $true
        return 0
    }
    $offline = $Context['Phase'] -eq 'WinPE' -or (Get-RdtVariable $v 'OSVersion') -eq 'WinPE'
    $disk = Get-RdtVariable $v 'OSDisk'
    if ($Context.Simulate) { Write-RdtLog -Message "built-in apps: would remove $($wanted -join ', ')" -Path $Context.LogPath; return 0 }
    if ($offline -and ($disk -notmatch '^[A-Za-z]:' -or -not (Test-Path -LiteralPath "$($disk.Substring(0, 2))\Windows" -PathType Container))) {
        Write-RdtLog -Level ERROR -Path $Context.LogPath -Message 'built-in apps: there is no Windows on the target disk yet. Put this step behind the one that applies the image.'
        return 1
    }
    $where = if ($offline) { "/Image:$($disk.Substring(0, 2))\" } else { '/Online' }
    $listing = @(& dism.exe /English $where /Get-ProvisionedAppxPackages 2>&1 | ForEach-Object { "$_" })
    if ($LASTEXITCODE -ne 0) {
        Write-RdtLog -Level ERROR -Path $Context.LogPath -Message "built-in apps: DISM cannot list them (exit $LASTEXITCODE): $(($listing | Where-Object { $_.Trim() } | Select-Object -Last 2) -join ' ')"
        return 1
    }
    $plan = Get-RdtRemoveAppsPlan -Wanted $wanted -Present @(ConvertFrom-RdtProvisionedApps $listing)
    foreach ($name in $plan.Protected) { Write-RdtLog -Level WARN -Path $Context.LogPath -Message "built-in apps: $name stays, Windows needs it" }
    foreach ($name in $plan.Invalid) { Write-RdtLog -Level WARN -Path $Context.LogPath -Message "built-in apps: '$name' is no app name" }
    if ($plan.Missing) { Write-RdtLog -Path $Context.LogPath -Message "built-in apps: not in this Windows: $($plan.Missing -join ', ')" }
    $failed = 0
    for ($i = 0; $i -lt $plan.Remove.Count; $i++) {
        $app = $plan.Remove[$i]
        Write-RdtProgress -Context $Context -StepPercent ([int](100 * $i / $plan.Remove.Count))
        $commands = @(New-RdtCommand 'dism.exe' @('/English', $where, '/Remove-ProvisionedAppxPackage', "/PackageName:$($app.Package)") "remove $($app.Name)")
        # New users no longer get it. Who has signed in already, such as the deployment's own account, still has it.
        if (-not $offline) {
            $commands += New-RdtCommand 'powershell.exe' @('-NoProfile', '-NonInteractive', '-Command', "Get-AppxPackage -AllUsers -Name '$($app.Name)' | Remove-AppxPackage -AllUsers") "remove $($app.Name) from the users"
        }
        if ((Invoke-RdtCommandPlan -Commands $commands -Context $Context -StepName 'Built-in apps') -ne 0) { $failed++ }
    }
    Write-RdtLog -Level $(if ($failed) { 'WARN' } else { 'INFO' }) -Path $Context.LogPath -Message "built-in apps: removed $($plan.Remove.Count - $failed) of $($plan.Remove.Count)"
    if ($failed) { 1 } else { 0 }
}
