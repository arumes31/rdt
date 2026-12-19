# Account fixtures only. Never invoke account management cmdlets on the test host.
$module = Get-Module Rdt
$variables = @{ DeploymentType = 'NEWCOMPUTER' }
$answer = '<unattend xmlns:wcm="urn:example"><LocalAccounts><LocalAccount wcm:action="add"><Name>TempAccount</Name></LocalAccount><LocalAccount wcm:action="add"><Name>Owner</Name></LocalAccount></LocalAccounts></unattend>'
[xml]$result = & $module { param($v,$a) Set-RdtTemporaryAccountMarker $a $v } $variables $answer
$marker = $variables.RdtAccountMarker
[xml]$again = & $module { param($v,$a) Set-RdtTemporaryAccountMarker $a $v } $variables $answer
Assert-Equal $marker $again.unattend.LocalAccounts.LocalAccount[0].Description 'repeat configure keeps the original marker'
Assert-Equal $marker $variables.RdtAccountMarker 'repeat configure does not orphan staged accounts'
Assert-Equal $marker $result.unattend.LocalAccounts.LocalAccount[0].Description 'temporary account is bound to this run'
Assert-True ($null -eq $result.SelectSingleNode("//LocalAccount[Name='Owner']/Description")) 'permanent account left intact'
$temporary = @{ SID = 'S-1-5-21-10-20-30-1001'; Name = 'TempAccount'; Enabled = $true; Description = $marker }
$admin = [pscustomobject]@{ SID = 'S-1-5-21-10-20-30-500'; Name = 'Renamed'; Enabled = $true; Description = ''; AccountExpires = $null }
$canRemove = {
    param($account, $owner, $key)
    Test-RdtTemporaryAccountRemoval $account $key @('TempAccount') @($account,$owner) @($account.SID,$owner.SID)
}
Assert-True (& $module $canRemove $temporary $admin $marker) 'another active administrator remains'
$admin.AccountExpires = [datetime]::Today.AddDays(-1)
Assert-True (!(& $module $canRemove $temporary $admin $marker)) 'an expired administrator does not count as a remaining account'
$admin.AccountExpires = $null
$admin.Enabled = $false
Assert-True (!(& $module $canRemove $temporary $admin $marker)) 'last active administrator preserved'
$admin.Enabled = $true
$temporary.Description = ''
Assert-True (!(& $module $canRemove $temporary $admin $marker)) 'a matching name alone is not proof of ownership'
$temporary.Description = $marker
$temporary.SID = 'S-1-5-21-10-20-30-500'
$admin.SID = 'S-1-5-21-10-20-30-1002'
Assert-True (!(& $module $canRemove $temporary $admin $marker)) 'renamed built-in administrator preserved'
$cleanup = & $module { Get-RdtCleanupScript 'C:' }
Assert-Contains $cleanup 'Get-ScheduledTask -ErrorAction Stop' 'cleanup verifies scheduled tasks'
Assert-Contains $cleanup 'msg.exe console' 'cleanup reports persistent failures to the console'
Assert-Contains $cleanup "Unregister-ScheduledTask -TaskName 'RDT Finish' -Confirm:" 'cleanup removes the finish page task'
Assert-Contains $cleanup "'RDT Deployment Progress', 'RDT Finish')" 'cleanup keeps retrying while the finish page task remains'
$owned = & $module { Get-RdtCleanupScript 'C:' -RemoveBootstrap -DeploymentId "{it's}" }
$ownedErrors = $null; [void][System.Management.Automation.Language.Parser]::ParseInput($owned, [ref]$null, [ref]$ownedErrors)
Assert-Equal 0 @($ownedErrors).Count 'the cleanup script with a deployment ID parses'
Assert-True ($owned -match "(?s)-ne '\{it''s\}'\) \{\s+Unregister-ScheduledTask -TaskPath '\\' -TaskName 'RDT Cleanup' -Confirm:\`$false\s+exit 0\s+\}\s+foreach \(\`$try") 'a later deployment''s handoff stops cleanup before it touches the RDT folder or tasks'
Assert-Contains $owned "{ exit 0 }`n    foreach (`$file in @('C:\Windows\Panther\Unattend.xml', 'C:\Windows\Panther\unattend\unattend.xml')) { if (Test-Path -LiteralPath `$file -ErrorAction Stop) { throw" 'a remaining answer file keeps the cleanup task registered'
Assert-True (& $module { Test-RdtSecretName 'EventToken' }) 'monitor credential encrypted in saved state'
$report = & $module {
    $v = @{ EventService = 'https://test'; EventToken = 'notsent'; LTIGUID = 'run01' }
    Get-RdtMonitorFields -Variables $v -MessageId 41016 -CurrentStep 2 -TotalSteps 3
}
Assert-Equal 'run01' $report.uniqueID 'monitoring uses stable deployment identity'
Assert-True (!$report.Contains('EventToken')) 'event payload excludes credentials'
