#Requires -Version 5.1
<#
    Tests of the module Rdt.Admin against a real server on this computer, with a share in a temporary folder.
    They run in Windows PowerShell 5.1 and PowerShell 7, on every system.
    Usage: pwsh -NoProfile -File powershell/module/tests/Rdt.Admin.Tests.ps1 -Rdt target/debug/rdt.exe
#>
param([Parameter(Mandatory)][string]$Rdt)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ConfirmPreference = 'None'

$script:Passed = 0
$script:Failed = 0
function Assert-True {
    param([bool]$Condition, [string]$Label)
    if ($Condition) { $script:Passed++; Write-Host "PASS  $Label" } else { $script:Failed++; Write-Host "FAIL  $Label" }
}
function Assert-Equal {
    param($Expected, $Actual, [string]$Label)
    Assert-True ($Expected -eq $Actual) "$Label [expected '$Expected', got '$Actual']"
}
function Assert-Throw {
    param([scriptblock]$Script, [string]$Pattern, [string]$Label)
    $message = 'no error'
    try { $null = & $Script } catch { $message = "$_" }
    Assert-True ($message -like $Pattern) "$Label [$message]"
}
function ConvertTo-TestSecret {
    param([string]$Text)
    $secret = [securestring]::new()
    foreach ($letter in $Text.ToCharArray()) { $secret.AppendChar($letter) }
    return $secret
}
function Get-FreePort {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { return $listener.LocalEndpoint.Port } finally { $listener.Stop() }
}

$module = Join-Path (Split-Path -Parent $PSScriptRoot) 'Rdt.Admin'
Import-Module (Join-Path $module 'Rdt.Admin.psd1') -Force
$root = Join-Path ([System.IO.Path]::GetTempPath()) ('rdt-module-' + [guid]::NewGuid().ToString('N'))
$control = Join-Path (Join-Path $root 'share') 'Control'
$null = New-Item -ItemType Directory -Force $control
$utf8 = [System.Text.UTF8Encoding]::new($false)
$rules = "[Settings]`r`nPriority=Default`r`n`r`n[Default]`r`nAdminPassword=Example-1`r`nTimeZoneName=UTC`r`n; end`r`n`r`n[PC-1]`r`nX=1`r`n[Old] ; note`r`nY=1`r`n"
[System.IO.File]::WriteAllText((Join-Path $control 'CustomSettings.ini'), $rules, $utf8)
$run = Join-Path (Join-Path (Join-Path (Join-Path $root 'share') 'Logs') 'Deployments') ('a' * 32)
$null = New-Item -ItemType Directory -Force $run
$received = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
[System.IO.File]::WriteAllText((Join-Path $run 'summary.json'), "{`"received`":$received,`"keyHash`":`"x`",`"summary`":{`"ComputerName`":`"PC-9`",`"Result`":`"Success`",`"ActiveSeconds`":90}}", $utf8)
[System.IO.File]::WriteAllText((Join-Path $run 'deployment.log'), "one`r`ntwo`r`n", $utf8)

$port = Get-FreePort
$start = [System.Diagnostics.ProcessStartInfo]::new($Rdt, "serve `"$(Join-Path $root 'share')`" --bind 127.0.0.1:$port")
$start.UseShellExecute = $false
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true
$start.EnvironmentVariables['RDT_TOKEN'] = 'test-admin-token'
$start.EnvironmentVariables['RDT_TECH_TOKEN'] = 'test-tech-token'
$start.EnvironmentVariables['RDT_SITES_BIND'] = "127.0.0.1:$(Get-FreePort)"
$start.EnvironmentVariables['RDT_SITES_STATE'] = Join-Path $root 'sites'
# Without these, each run leaves files in the program data folder of the PC.
foreach ($name in 'STATE', 'VERSIONS', 'PASSWORDS') { $start.EnvironmentVariables["RDT_${name}_DIR"] = Join-Path $root "server-$name" }
foreach ($name in 'RDT_ENV_FILE', 'RDT_READ_ONLY', 'RDT_SHARES', 'RDT_WEBHOOK_URL') { $start.EnvironmentVariables.Remove($name) }
$server = [System.Diagnostics.Process]::Start($start)
# Nobody reads the pipes otherwise, and a full one would stop the server.
$output = $server.StandardOutput.ReadToEndAsync()
$errors = $server.StandardError.ReadToEndAsync()
try {
    $address = "http://127.0.0.1:$port"
    $token = ConvertTo-TestSecret 'test-admin-token'
    Assert-Throw { Get-RdtMachine } 'Not connected*' 'a command without a connection says what to do'
    for ($i = 0; $i -lt 100; $i++) {
        try { Connect-RdtServer $address -Token $token; break } catch { $last = $_; Start-Sleep -Milliseconds 200 }
    }
    if ($i -eq 100) { throw $last }

    # Connection
    Assert-Throw { Connect-RdtServer 'http://rdt.example.com:8080' -Token $token } '*not encrypted*' 'a token does not go to another computer in plain text'
    Assert-Throw { Connect-RdtServer 'ftp://rdt.example.com' } '*not the address*' 'other schemes are refused'
    Assert-Throw { Connect-RdtServer $address -Token (ConvertTo-TestSecret 'wrong') } '*refuses the token*' 'a wrong token is refused'
    $status = Get-RdtServerStatus
    Assert-Equal 'admin' $status.Role 'the connection before stays after a refused one'
    Assert-Equal 0 $status.Counts.Applications 'the counts are there'
    Assert-True (-not (Get-RdtServerSetting RDT_TOKEN).Value) 'a token is never shown'
    Assert-Throw { Set-RdtServerSetting RDT_TECH_TOKEN 'plain' } '*-SecureValue*' 'a secret is no plain argument'

    # Applications
    $name = "Z$([char]0xFC)rich Editor"
    $app = New-RdtApplication $name -CommandLine 'setup.exe /S' -Version 1 -Publisher Example -Platform x64
    Assert-Equal $name (Get-RdtApplication -Guid $app.Guid).Name 'names keep their special characters'
    $null = Get-RdtApplication '*Editor' | Set-RdtApplication -Version 2
    $app = Get-RdtApplication -Guid $app.Guid
    Assert-Equal '2 Example x64' "$($app.Version) $($app.Publisher) $($app.Platforms -join ',')" 'only the named field changes'
    $null = New-RdtApplication Second -CommandLine x -Dependency $app.Guid
    Assert-Equal $app.Guid (Get-RdtApplication Second).Dependencies[0] 'one dependency stays a list'
    Get-RdtApplication | Remove-RdtApplication -WhatIf
    Assert-Equal 2 @(Get-RdtApplication).Count '-WhatIf changes nothing'
    Assert-Throw { Get-RdtApplication -Guid '{00000000-0000-0000-0000-000000000000}' } 'There is no application*' 'an unknown application is an error'

    # Machines
    $pc = New-RdtMachine PC-1 -SerialNumber S1 -MacAddress '00:11:22:33:44:55' -Application $app.Guid -Variable @{ JoinDomain = 'example.com'; AdminPassword = 'Example-2' }
    Assert-Equal 'PC-1 S1' "$($pc.ComputerName) $($pc.SerialNumber)" 'a record is added'
    Assert-Equal '(hidden)' (Get-RdtMachine PC-1).Variable['AdminPassword'] 'a password in a record is hidden'
    Assert-Equal 'Example-2' (Get-RdtMachine PC-1 -ShowSecret).Variable['AdminPassword'] 'and shown on request'
    $null = Get-RdtMachine PC-1 | Set-RdtMachine -AssetTag A1 -Variable @{ JoinDomain = $null }
    $pc = Get-RdtMachine -Guid $pc.Guid -ShowSecret
    Assert-Equal 'A1 S1 Example-2 00:11:22:33:44:55' "$($pc.AssetTag) $($pc.SerialNumber) $($pc.Variable['AdminPassword']) $($pc.MacAddress)" 'the other fields and passwords stay'
    Assert-True (-not $pc.Variable.Contains('JoinDomain')) '$null removes a variable'
    Assert-Throw { New-RdtMachine PC-2 -SerialNumber S1 } '*already used*' 'the message of the server is shown'
    $rows = @([pscustomobject]@{ ComputerName = 'PC-2'; SerialNumber = 'S2' }, [pscustomobject]@{ ComputerName = 'PC-3'; SerialNumber = 'S3' })
    $null = $rows | New-RdtMachine -TaskSequenceId W11
    Assert-Equal 'PC-2,PC-3' ((Get-RdtMachine | Where-Object TaskSequenceId -EQ W11 | ForEach-Object ComputerName | Sort-Object) -join ',') 'records come from the pipeline'
    $csv = Join-Path $root 'pcs.csv'
    Assert-Equal $csv (Export-RdtMachine $csv).FullName 'records are exported'
    Assert-True (-not ([System.IO.File]::ReadAllText($csv).Contains('Example-2'))) 'without passwords'
    Get-RdtMachine PC-3 | Remove-RdtMachine
    Assert-Equal 1 (Import-RdtMachine $csv).Created 'and imported again'
    Remove-RdtMachine (Get-RdtMachine PC-3).Guid
    Undo-RdtChange
    Assert-Equal 1 @(Get-RdtMachine PC-3).Count 'the last change is undone'
    Assert-Throw { Undo-RdtChange } '*no change to undo*' 'only once'
    Assert-Throw { Remove-RdtApplication $app.Guid } '*' 'an application in use is refused'
    Remove-RdtApplication $app.Guid -Detach
    Assert-Equal 0 @((Get-RdtMachine PC-1).Application).Count 'unless it is detached'

    # Rules
    $path = Join-Path $control 'CustomSettings.ini'
    Assert-Equal '(hidden)' (Get-RdtRule AdminPassword).Value 'a password in the rules is hidden'
    Assert-Equal 'Example-1' (Get-RdtRule AdminPassword -ShowSecret).Value 'and shown on request'
    Assert-Equal 'PC-1' (Get-RdtRule Y).Section 'text behind the bracket makes no section, as on a PC'
    Set-RdtRule TimeZoneName 'UTC+1'
    Set-RdtRule JoinDomain example.com
    Set-RdtRule X 2 -Section PC-2
    Set-RdtRule AdminPassword -SecureValue (ConvertTo-TestSecret 'Example-3')
    $expected = $rules.Replace('=UTC', '=UTC+1').Replace('Example-1', 'Example-3').Replace("; end`r`n", "; end`r`nJoinDomain=example.com`r`n") + "`r`n[PC-2]`r`nX=2`r`n"
    Assert-Equal $expected ([System.IO.File]::ReadAllText($path)) 'one rule changes, every other line stays'
    Assert-Throw { Set-RdtRule AdminPassword 'plain' } '*-SecureValue*' 'a password is no plain argument'
    Assert-Throw { Set-RdtRule X "1`r`nAdminPassword=x" } '*one line*' 'a value brings no further rules'
    Set-RdtRule X 9 -WhatIf
    Get-RdtRule X -Section PC-2 | Remove-RdtRule
    Assert-Equal 'PC-1' ((Get-RdtRule X | ForEach-Object Section) -join ',') 'a rule is removed from its section'
    $resolved = Test-RdtRule @{ Make = 'LENOVO' }
    Assert-Equal 'UTC+1' ($resolved | Where-Object Name -EQ TimeZoneName).Value 'the rules resolve for a PC'
    Assert-True (-not ($resolved | Where-Object { "$($_.Value)" -like '*Example-3*' })) 'without the password'

    # Deployments
    $null = Invoke-RdtApi GET /api/monitoring
    $client = [System.Net.Http.HttpClient]::new()
    foreach ($query in 'uniqueID=1&computerName=PC-1&messageID=41001&stepName=Apply', 'uniqueID=2&computerName=PC-2&messageID=41014') {
        $null = $client.GetAsync("$address/MDTMonitorEvent/PostEvent?$query").GetAwaiter().GetResult()
    }
    $client.Dispose()
    Assert-Equal 'PC-2' (Get-RdtDeployment -Status Failed).ComputerName 'failed deployments are found'
    Assert-True ((Get-RdtDeployment PC-1).LastSeen -gt (Get-Date).AddMinutes(-5)) 'times are local times'
    Get-RdtDeployment PC-2 | Remove-RdtDeployment
    Assert-Equal 1 @(Get-RdtDeployment).Count 'a deployment is dismissed'
    $history = Get-RdtDeploymentHistory -Since (Get-Date).AddDays(-1)
    Assert-Equal 'PC-9 00:01:30' "$($history.ComputerName) $($history.Duration)" 'the history has finished deployments'
    Assert-Equal 'one' ($history | Get-RdtDeploymentLog | Select-Object -First 1) 'and their log'
    Assert-Equal 'Success' ($history | Get-RdtDeploymentLog -Summary).Result 'and their summary'

    # Task sequences: the server has no template here, but says so.
    Assert-Equal 0 @(Get-RdtTaskSequence).Count 'there is no sequence'
    Assert-Throw { New-RdtTaskSequence T -OperatingSystem '{x}' } '*' 'a sequence needs an operating system'
    Assert-Throw { Get-RdtTaskSequence -Id None } '*' 'an unknown sequence is an error'
    Assert-Equal 0 @(Get-RdtOperatingSystem).Count 'there is no image'

    # Sites
    $new = New-RdtSite Branch -KeepAdminPassword
    Assert-True ($new.Install -like 'curl*/install/*' -and $new.Expires -gt (Get-Date)) 'a new site gets its install command'
    if ($env:OS -eq 'Windows_NT') {
        # Joining writes to /etc on Linux.
        $words = $new.Join -split ' ' | Select-Object -Skip 2
        $null = & $Rdt @words --state (Join-Path $root 'agent')
        $site = Get-RdtSite Branch
        Assert-Equal 'WaitsForApproval True off' "$($site.State) $($site.Setting.KeepAdminPassword) $($site.Setting.Update)" 'the agent waits'
        $site | Approve-RdtSite
        $site | Set-RdtSite -LimitKbps 500 -Pin 'DriverPacks\Lenovo\21AB'
        $site = Get-RdtSite
        Assert-Equal '500 True DriverPacks/Lenovo/21AB' "$($site.Setting.LimitKbps) $($site.Setting.KeepAdminPassword) $($site.Setting.Pins)" 'only the named settings change'
        $tool = New-RdtApplication Tool -CommandLine x
        $null = New-RdtApplication Suite -CommandLine y -Dependency $tool.Guid
        $warnings = @(Get-RdtApplication Suite | Set-RdtAvailability -Site Branch 3>&1)
        Assert-True ("$warnings" -like '*Suite needs*Branch*Tool*') 'a missing application is a warning'
        $tool | Set-RdtAvailability -Site Branch -Add
        $null = Get-RdtApplication Tool | Set-RdtApplication -Version 3
        Assert-Equal $site.Id ((Get-RdtApplication Tool).Sites -join ',') 'another change keeps the sites'
        Get-RdtApplication Suite | Set-RdtAvailability -Site All
        Get-RdtApplication Tool | Set-RdtAvailability -Site Master 3>$null
        Assert-Equal 'all|' "$((Get-RdtApplication Suite).Sites)|$((Get-RdtApplication Tool).Sites)" 'all sites, and the main share only'
        Assert-Throw { $tool | Set-RdtAvailability -Site Nowhere } "There are 0 sites 'Nowhere'*" 'an unknown site is an error'
        $site | Block-RdtSite
        Assert-Equal 'Blocked' (Get-RdtSite).State 'the agent is blocked'
        $site | Unblock-RdtSite
        $site | Remove-RdtSite
        Assert-Equal 0 @(Get-RdtSite).Count 'the site is removed'
    }
    Assert-True (@(Get-RdtAuditEntry | Where-Object Path -like '*/machines*').Count -gt 3) 'the audit trail names the changes'

    # A technician
    Connect-RdtServer $address -Token (ConvertTo-TestSecret 'test-tech-token')
    Assert-Equal 'technician' (Get-RdtServerStatus).Role 'a technician connects'
    Assert-Throw { Set-RdtRule X 1 } '*your profile does not allow this*' 'and stays within the limits of that role'
    Disconnect-RdtServer
    Assert-Throw { Get-RdtSite } 'Not connected*' 'the connection ends'

    # The module itself
    $manifest = Import-PowerShellDataFile (Join-Path $module 'Rdt.Admin.psd1')
    $exported = @(Get-Command -Module Rdt.Admin | ForEach-Object Name)
    Assert-Equal @($manifest.FunctionsToExport).Count $exported.Count 'every command of the manifest exists'
    $engine = [System.IO.File]::ReadAllText((Join-Path (Split-Path -Parent (Split-Path -Parent $module)) (Join-Path 'engine' 'Rdt.psm1')))
    Assert-True (-not ($exported | Where-Object { $engine.Contains("'$_'") })) 'no command is named like one of the engine'
    $undocumented = $exported | Where-Object { $help = Get-Help $_; -not $help.Synopsis -or $help.Synopsis.Trim().StartsWith($_) }
    Assert-True (-not $undocumented) "every command has help [$($undocumented -join ', ')]"
    $changing = $exported | Where-Object { $_ -notmatch '^(Get|Test|Connect|Disconnect)-' }
    Assert-True (-not ($changing | Where-Object { -not (Get-Command $_).Parameters.ContainsKey('WhatIf') })) 'every command that changes something has -WhatIf'
    $cargo = [System.IO.File]::ReadAllText((Join-Path (Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $module))) 'Cargo.toml'))
    Assert-True ($cargo.Contains("version = `"$($manifest.ModuleVersion)`"")) 'module and program have the same version'
} finally {
    if (-not $server.HasExited) { $server.Kill() }
    $server.WaitForExit()
    if ($script:Failed) { Write-Host $output.Result; Write-Host $errors.Result }
    Remove-Item -LiteralPath $root -Recurse -Force
}
Write-Host "$($script:Passed) passed, $($script:Failed) failed (PowerShell $($PSVersionTable.PSVersion))"
if ($script:Failed) { exit 1 }
exit 0
