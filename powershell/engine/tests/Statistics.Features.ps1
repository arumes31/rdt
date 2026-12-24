# What the engine gives to the statistics of the server, and what it takes back: install times. No network, no installs.
Write-Host "`n-- Install times and statistics --"
$statisticsModule = Get-Module Rdt
$statisticsDir = New-TempDir
try {
    $timesFile = Join-Path $statisticsDir 'Control\InstallTimes.json'
    $appsFile = Join-Path $statisticsDir 'Control\Applications.xml'
    Write-TestFile $appsFile @'
<applications>
  <application guid="{Known}"><Name>Known</Name><CommandLine>a.exe</CommandLine></application>
  <application guid="{Fixed}"><Name>Fixed</Name><CommandLine>b.exe</CommandLine><EstimatedInstallSeconds>70</EstimatedInstallSeconds></application>
  <application guid="{New}"><Name>New</Name><CommandLine>c.exe</CommandLine></application>
  <application guid="{Bundle}"><Name>Bundle</Name><Dependency>{Known}</Dependency></application>
</applications>
'@
    $estimate = { param($root)
        $variables = @{ DeployRoot = $root; Applications001 = '{KNOWN}'; Applications002 = '{Fixed}'; Applications003 = '{New}'; Applications004 = '{Bundle}' }
        $sequence = [xml]'<sequence><step type="BDD_InstallApplication" name="Apps"><action>cscript.exe ZTIApplications.wsf</action></step></sequence>'
        Get-RdtApplicationPreflight -Variables $variables -Sequence $sequence -Context @{ LogPath = '' }
        [int]$variables['RdtEstimatedApplicationSeconds'] }
    Assert-Equal 310 (& $statisticsModule $estimate $statisticsDir) 'without learned times an unknown application counts 120 seconds'
    Write-TestFile $timesFile '{ "applications": { "{known}": { "seconds": 30, "runs": 4 }, "{FIXED}": { "seconds": 500, "runs": 9 }, "{gone}": { "seconds": 5, "runs": 1 } } }'
    Assert-Equal 220 (& $statisticsModule $estimate $statisticsDir) 'a learned time replaces the default, never the value of the catalog'
    $choices = & $statisticsModule { param($r) Get-RdtWizardChoices -DeployRoot $r } $statisticsDir
    $shown = @($choices.Applications) + @($choices.Profiles) | Where-Object { $_ } | ForEach-Object { "$($_.Label)=$($_.EstimatedSeconds)" }
    Assert-True ($shown -contains 'Known=30' -and $shown -contains 'Fixed=70' -and $shown -contains 'New=120') "the wizard uses the same times ($($shown -join ' '))"
    foreach ($broken in '{ broken', '[]', '{}', '{ "applications": 5 }', '{ "applications": { "{known}": { "seconds": -4 } } }', '{ "applications": { "{known}": { "seconds": 999999 } } }', '{ "applications": { "{known}": 7 } }') {
        Write-TestFile $timesFile $broken
        Assert-Equal 310 (& $statisticsModule $estimate $statisticsDir) "a broken file changes nothing: $broken"
    }

    # Each application is timed on its own, also when one step installs them all, and keeps its time after a restart.
    $context = @{ Variables = @{ Model = 'Model A'; TaskSequenceID = 'W11'; TaskSequenceName = 'Windows 11' } }
    $record = { param($c, $first, $second)
        Update-RdtFinishRecord -Context $c -Items @([ordered]@{ Name = 'One'; Status = $first }, [ordered]@{ Name = 'Two'; Status = $second }) }
    & $statisticsModule $record $context 'running' 'pending'
    $context.ApplicationStarted['One'] -= 42000
    & $statisticsModule $record $context 'running' 'pending'
    & $statisticsModule $record $context 'done' 'running'
    $context.Remove('ApplicationStarted')
    & $statisticsModule $record $context 'done' 'pending'
    $summary = & $statisticsModule { param($v) New-RdtFinishSummary -Variables $v -Succeeded } $context.Variables
    $sent = $summary | ConvertTo-Json -Depth 6 | ConvertFrom-Json
    Assert-Equal 'One=done/42' "$($sent.Applications[0].Name)=$($sent.Applications[0].Status)/$($sent.Applications[0].Seconds)" 'an application carries its install time'
    Assert-True ($null -eq $sent.Applications[1].PSObject.Properties['Seconds']) 'one that did not finish carries none'
    Assert-Equal 'Windows 11|W11|Model A' "$($sent.TaskSequence)|$($sent.TaskSequenceId)|$($sent.Model)" 'the summary names the sequence, its ID and the model'
} finally {
    Remove-Item -LiteralPath $statisticsDir -Recurse -Force -ErrorAction SilentlyContinue
}
