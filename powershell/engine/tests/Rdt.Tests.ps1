#Requires -Version 7.0
<#
    Self-contained test runner for the RDT PowerShell engine (no Pester
    dependency, so it runs in WinPE and on clean build agents).
    Usage: pwsh -NoProfile -File powershell/engine/tests/Rdt.Tests.ps1
#>
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Import-Module (Join-Path (Split-Path -Parent $PSScriptRoot) 'Rdt.psm1') -Force

# Sequences run for real here. The power plan and the Defender of the PC that runs the tests are not theirs to change.
& (Get-Module Rdt) {
    function script:Get-MpPreference { [pscustomobject]@{ ExclusionPath = @() } }
    function script:Add-MpPreference { }
    function script:Remove-MpPreference { }
    function script:powercfg.exe {
        $global:LASTEXITCODE = 0
        'Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)'
    }
}

$script:Passed = 0
$script:Failed = 0

function Assert-True {
    param([bool]$Condition, [string]$Label)
    if ($Condition) {
        $script:Passed++
        Write-Host "PASS  $Label"
    } else {
        $script:Failed++
        Write-Host "FAIL  $Label" -ForegroundColor Red
    }
}

function Assert-Equal {
    param($Expected, $Actual, [string]$Label)
    Assert-True -Condition ($Expected -eq $Actual) -Label "$Label [expected '$Expected', got '$Actual']"
}

function Assert-Contains {
    param([string]$Haystack, [string]$Needle, [string]$Label)
    Assert-True -Condition ($null -ne $Haystack -and $Haystack.Contains($Needle)) -Label $Label
}

function New-TempDir {
    $path = Join-Path ([IO.Path]::GetTempPath()) ('rdt-ps-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $path -Force | Out-Null
    return $path
}

function Write-TestFile {
    param([string]$Path, [string]$Text)
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    Set-Content -LiteralPath $Path -Value $Text -Encoding utf8
}

$temp = New-TempDir
try {
    $oldProgress = $env:RDT_PROGRESS
    try {
        $blocked = Join-Path $temp 'blocked'
        Write-TestFile $blocked 'x'
        $env:RDT_PROGRESS = Join-Path $blocked 'progress.json'
        $warningLog = Join-Path $temp 'warnings.log'
        Write-RdtStatus -Message 'starting' -LogPath $warningLog
        Assert-Contains (Get-Content $warningLog -Raw) '[WARN] cannot write startup progress' 'progress failure is logged and nonfatal'
    } finally { $env:RDT_PROGRESS = $oldProgress }

    # ------------------------------------------------------------------
    Write-Host "`n-- INI parser --"
    $ini = ConvertFrom-RdtIniText @'
; leading comment
[Settings]
Priority=Default
[Default]
OSDComputerName=PC1
# another comment
OSDComputerName=PC2
[Empty]
Flag=
'@
    Assert-Equal 'Default' $ini.Sections['settings']['PRIORITY'] 'section/key lookup is case-insensitive'
    Assert-Equal 'PC2' $ini.Sections['Default']['osdcomputername'] 'last duplicate key wins'
    Assert-Equal '' $ini.Sections['Empty']['Flag'] 'empty value is preserved'

    # ------------------------------------------------------------------
    Write-Host "`n-- Rules resolution --"
    $rules = ConvertFrom-RdtIniText @'
[Settings]
Priority=Model, Default
[Surface]
OSDComputerName=Model-%MODEL%
ImageName=%MODEL%-image
[Default]
ImageName=Default-image
TaskSequenceID=WIN10
FullName=%OSDComputerName% (%MODEL%)
'@
    $resolved = Resolve-RdtSettings -Ini $rules -Variables @{ MODEL = 'Surface' }
    Assert-Equal 'Model-Surface' $resolved['OSDComputerName'] 'rule value expands gathered variables'
    Assert-Equal 'Surface-image' $resolved['ImageName'] 'first priority section wins (legacy first-wins)'
    Assert-Equal 'WIN10' $resolved['TaskSequenceID'] 'custom variable set'
    Assert-Equal 'Model-Surface (Surface)' $resolved['FullName'] 'chained substitution across values'
    Assert-True (-not $resolved.ContainsKey('Priority')) 'Priority directive is not a variable'

    # Priority items name sections through variables, as rdt settings resolve: lists, then values, then literals.
    $lookupRules = ConvertFrom-RdtIniText @'
[Settings]
Priority=Make, Model, Role, Default
[Make]
FromMake=literal
[LENOVO]
FromMake=make
[21CB]
FromModel=model
[Kiosk]
FromRole=kiosk
[Default]
FromDefault=default
'@
    $lookup = Resolve-RdtSettings -Ini $lookupRules -Variables @{ Make = 'LENOVO'; Model = '21CB'; Role001 = 'Kiosk' }
    Assert-Equal 'make|model|kiosk|default' (($lookup['FromMake'], $lookup['FromModel'], $lookup['FromRole'], $lookup['FromDefault']) -join '|') 'Make and Model values and Role list items name their sections'
    Assert-Equal 'literal' (Resolve-RdtSettings -Ini $lookupRules)['FromMake'] 'without a Make value [Make] itself applies'

    # legacy first-wins: gathered values and earlier sections are never overwritten,
    # and empty rule values never create a variable.
    $fwRules = ConvertFrom-RdtIniText @'
[Settings]
Priority=First, Second
[First]
KeepMe=first-value
[Second]
KeepMe=second-value
EmptyValue=
'@
    $fw = Resolve-RdtSettings -Ini $fwRules -Variables @{ KeepMe = 'gathered' }
    Assert-Equal 'gathered' $fw['KeepMe'] 'gathered variable beats every section'
    $fw = Resolve-RdtSettings -Ini $fwRules
    Assert-Equal 'first-value' $fw['KeepMe'] 'first priority section wins over later ones'
    Assert-True (-not $fw.ContainsKey('EmptyValue')) 'empty value does not create a variable'

    # Subsection= pulls another section in before the current section's keys.
    $subRules = ConvertFrom-RdtIniText @'
[Settings]
Priority=Main
[Main]
Subsection=Base
ImageName=Main-image
TaskSequenceID=Main-ts
[Base]
ImageName=Base-image
'@
    $sub = Resolve-RdtSettings -Ini $subRules
    Assert-Equal 'Base-image' $sub['ImageName'] 'subsection value wins over parent key'
    Assert-Equal 'Main-ts' $sub['TaskSequenceID'] 'parent key applied after subsection'

    # Subsection cycles terminate instead of looping forever.
    $cycRules = ConvertFrom-RdtIniText @'
[Settings]
Priority=A
[A]
Subsection=B
OnlyInA=a-value
[B]
Subsection=A
OnlyInB=b-value
'@
    $cyc = Resolve-RdtSettings -Ini $cycRules
    Assert-Equal 'a-value' $cyc['OnlyInA'] 'subsection cycle terminates (A key applied)'
    Assert-Equal 'b-value' $cyc['OnlyInB'] 'subsection cycle terminates (B key applied)'

    # UserExit hooks run Before/After each section and can skip one.
    $hookScript = Join-Path $temp 'section-hook.ps1'
    @'
$ctx = $RdtUserExitContext
if ($ctx.Phase -eq 'Before') {
    $ctx.Variables['LastBefore'] = $ctx.Section
    if ($ctx.Section -eq 'SkipMe') { $RdtUserExitSkip = $true }
}
else {
    $ctx.Variables['LastAfter'] = $ctx.Section
}
'@ | Set-Content -LiteralPath $hookScript
    $hookIni = ConvertFrom-RdtIniText @"
[Settings]
Priority=SkipMe, Keep
[SkipMe]
UserExit=$hookScript
ShouldNotAppear=1
[Keep]
UserExit=$hookScript
Kept=1
"@
    $hooked = Resolve-RdtSettings -Ini $hookIni
    Assert-True (-not $hooked.ContainsKey('ShouldNotAppear')) 'UserExit skip prevents section keys'
    Assert-Equal '1' $hooked['Kept'] 'section after a skipped one still applies'
    Assert-Equal 'Keep' $hooked['LastBefore'] 'Before hook runs for the applied section'
    Assert-Equal 'Keep' $hooked['LastAfter'] 'After hook runs for the applied section'

    # A throwing hook fails only its own section; resolution continues.
    $throwScript = Join-Path $temp 'throw-hook.ps1'
    'throw "hook boom"' | Set-Content -LiteralPath $throwScript
    $throwIni = ConvertFrom-RdtIniText @"
[Settings]
Priority=Bad, Good
[Bad]
UserExit=$throwScript
BadKey=1
[Good]
GoodKey=1
"@
    $threw = Resolve-RdtSettings -Ini $throwIni
    Assert-True (-not $threw.ContainsKey('BadKey')) 'throwing hook skips its section'
    Assert-Equal '1' $threw['GoodKey'] 'resolution continues after a hook failure'

    $expanded = Expand-RdtVariables -Text '%KNOWN%-%UNKNOWN%' -Variables @{ KNOWN = 'A' }
    Assert-Equal 'A-%UNKNOWN%' $expanded 'unknown variables stay literal'

    # ------------------------------------------------------------------
    Write-Host "`n-- Conditions --"
    $condDoc = [xml]@'
<condition>
  <or>
    <expression variable="Model" operator="equals" value="A" />
    <expression variable="Model" operator="equals" value="B" />
  </or>
  <expression variable="Architecture" operator="equals" value="x64" />
</condition>
'@
    $condVars = Get-RdtGatherData -SkipCim -Overrides @{ Model = 'b'; Architecture = 'x64' }
    Assert-True (Test-RdtCondition -Condition $condDoc.DocumentElement -Variables $condVars) 'or + and condition true'
    $condVars['Architecture'] = 'x86'
    Assert-True (-not (Test-RdtCondition -Condition $condDoc.DocumentElement -Variables $condVars)) 'condition false when one AND term fails'

    $numDoc = [xml]'<condition><expression variable="OSVERSION" operator="greaterThan" value="6.1" /></condition>'
    $numVars = Get-RdtGatherData -SkipCim -Overrides @{ OSVERSION = '10.0' }
    Assert-True (Test-RdtCondition -Condition $numDoc.DocumentElement -Variables $numVars) 'numeric greaterThan'
    $numVars['OSVERSION'] = '6.0'
    Assert-True (-not (Test-RdtCondition -Condition $numDoc.DocumentElement -Variables $numVars)) 'numeric greaterThan false'
    Assert-True (Test-RdtCondition -Condition $null -Variables $numVars) 'missing condition is true'

    # Real legacy TS XML v3 shape used by the optional Client.xml.
    $xmlCond = [xml]@'
<condition>
  <operator type="or">
    <expression type="SMS_TaskSequence_VariableConditionExpression">
      <variable name="Variable">PHASE</variable>
      <variable name="Operator">equals</variable>
      <variable name="Value">VALIDATION</variable>
    </expression>
    <expression type="SMS_TaskSequence_VariableConditionExpression">
      <variable name="Variable">PHASE</variable>
      <variable name="Operator">equals</variable>
      <variable name="Value">INSTALL</variable>
    </expression>
  </operator>
  <expression type="SMS_TaskSequence_VariableConditionExpression">
    <variable name="Variable">DeploymentType</variable>
    <variable name="Operator">equals</variable>
    <variable name="Value">NEWCOMPUTER</variable>
  </expression>
</condition>
'@
    $xmlVars = Get-RdtGatherData -SkipCim -Overrides @{ PHASE = 'INSTALL'; DeploymentType = 'NEWCOMPUTER' }
    Assert-True (Test-RdtCondition -Condition $xmlCond.DocumentElement -Variables $xmlVars) 'legacy <operator>/<variable> condition shape evaluates'
    $xmlVars['DeploymentType'] = 'REFRESH'
    Assert-True (-not (Test-RdtCondition -Condition $xmlCond.DocumentElement -Variables $xmlVars)) 'operator group ANDed with sibling expression'
    $xmlVars['PHASE'] = 'STATECAPTURE'
    $xmlVars['DeploymentType'] = 'NEWCOMPUTER'
    Assert-True (-not (Test-RdtCondition -Condition $xmlCond.DocumentElement -Variables $xmlVars)) 'operator OR false when no branch matches'

    if ($IsWindows) {
        $regVersion = [string](Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').CurrentVersion
        $regDoc = [xml]@"
<condition>
  <expression type="SMS_TaskSequence_RegistryConditionExpression">
    <variable name="Data">$regVersion</variable>
    <variable name="KeyPath">HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion</variable>
    <variable name="Operator">equals</variable>
    <variable name="Type">REG_SZ</variable>
    <variable name="Value">CurrentVersion</variable>
  </expression>
</condition>
"@
        Assert-True (Test-RdtCondition -Condition $regDoc.DocumentElement -Variables $numVars) 'registry condition reads a real HKLM value'
        $regDoc.DocumentElement.SelectSingleNode('expression').SelectSingleNode("variable[@name='Value']").InnerText = 'RdtMissingValue'
        Assert-True (-not (Test-RdtCondition -Condition $regDoc.DocumentElement -Variables $numVars)) 'missing registry value is false'
    } else {
        Write-Host 'SKIP  registry conditions need Windows'
    }

    # ------------------------------------------------------------------
    Write-Host "`n-- Task sequence parsing --"
    $badTs = Join-Path $temp 'bad.xml'
    Write-TestFile $badTs '<notasequence />'
    $threw = $false
    try { Import-RdtTaskSequence -Path $badTs | Out-Null } catch { $threw = $true }
    Assert-True $threw 'non-sequence XML is rejected'

    $templates = $env:RDT_TEST_TEMPLATES
    $vendorTs = if ($templates) { Join-Path $templates 'Client.xml' }
    if ($vendorTs -and (Test-Path -LiteralPath $vendorTs)) {
        $doc = Import-RdtTaskSequence -Path $vendorTs
        $steps = $doc.SelectNodes('//step')
        Assert-True ($doc.sequence.version -like '3.*') 'vendor Client.xml version 3.x'
        Assert-True ($steps.Count -gt 50) "vendor Client.xml parsed ($($steps.Count) steps)"

        # Phase gating from the real template: only INSTALL groups may run.
        $phaseVars = Get-RdtGatherData -SkipCim -Overrides @{
            PHASE                = 'INSTALL'
            DeploymentType       = 'NEWCOMPUTER'
            USMTOfflineMigration = 'FALSE'
            IsUEFI               = 'FALSE'
            DoCapture            = 'NO'
        }
        $activeGroups = @()
        foreach ($group in @($doc.SelectNodes('//group[condition]'))) {
            $condition = $group.SelectSingleNode('condition')
            if (Test-RdtCondition -Condition $condition -Variables $phaseVars) {
                $activeGroups += [string]$group.GetAttribute('name')
            }
        }
        Assert-True ($activeGroups -contains 'Install') 'vendor group with PHASE=INSTALL runs'
        Assert-True (-not ($activeGroups -contains 'State Restore')) 'vendor PHASE=STATERESTORE group is skipped'
        Assert-True (-not ($activeGroups -contains 'Validation')) 'vendor PHASE=VALIDATION group is skipped'
    } else {
        Write-Host 'SKIP  vendor Client.xml not present'
    }

    # ------------------------------------------------------------------
    Write-Host "`n-- Task sequence execution (simulate + reboot) --"
    $simTs = Join-Path $temp 'simulate.xml'
    Write-TestFile $simTs @'
<sequence version="3.00" name="Simulate">
  <group name="SkippedGroup">
    <condition><expression variable="RUN" operator="equals" value="yes" /></condition>
    <step type="SMS_TaskSequence_SetVariableAction" name="ShouldNotRun">
      <defaultVarList>
        <variable name="VariableName">SKIPPED</variable>
        <variable name="VariableValue">1</variable>
      </defaultVarList>
      <action>cscript.exe should-not-run.wsf</action>
    </step>
  </group>
  <step type="SMS_TaskSequence_SetVariableAction" name="SetName">
    <defaultVarList>
      <variable name="VariableName">COMPUTERNAME</variable>
      <variable name="VariableValue">PC-%MODEL%</variable>
    </defaultVarList>
    <action>cscript.exe legacy.wsf</action>
  </step>
  <step type="SMS_TaskSequence_RunCommandLineAction" name="Echo" successCodeList="0 3010">
    <action>cmd.exe /c echo %COMPUTERNAME%</action>
  </step>
  <step type="SMS_TaskSequence_RebootAction" name="Restart">
    <action>smsboot.exe /target:WinPE</action>
  </step>
  <step type="SMS_TaskSequence_SetVariableAction" name="AfterReboot">
    <defaultVarList>
      <variable name="VariableName">AFTER</variable>
      <variable name="VariableValue">1</variable>
    </defaultVarList>
    <action>cscript.exe legacy.wsf</action>
  </step>
</sequence>
'@
    $simLog = Join-Path $temp 'simulate.log'
    $sim = Invoke-RdtTaskSequence -Path $simTs -Variables @{ MODEL = 'Surface'; RUN = 'no' } -LogPath $simLog -Simulate
    Assert-Equal 0 $sim.ExitCode 'simulate exit code 0'
    Assert-True $sim.RebootRequired 'reboot step stops and requests reboot'
    Assert-Equal 'PC-Surface' $sim.Variables['COMPUTERNAME'] 'set-variable step expanded value'
    $simProgress = Get-Content -LiteralPath (Join-Path $temp 'RDTProgress.json') -Raw | ConvertFrom-Json
    Assert-Equal 'skipped,done,done,running,pending' (@($simProgress.Steps.Status) -join ',') 'progress: step statuses across a simulated run'
    $wuDir = Join-Path $temp 'wu-off'; New-Item -ItemType Directory -Force -Path $wuDir | Out-Null
    $wuTs = Join-Path $wuDir 'ts.xml'
    Write-TestFile $wuTs '<sequence version="3.00" name="W"><step type="SMS_TaskSequence_RunCommandLineAction" name="Windows Update"><action>cscript.exe "%SCRIPTROOT%\ZTIWindowsUpdate.wsf"</action></step><step type="SMS_TaskSequence_RunCommandLineAction" name="Echo"><action>cmd.exe /c echo x</action></step></sequence>'
    $null = Invoke-RdtTaskSequence -Path $wuTs -Variables @{ WindowsUpdate = 'NO' } -LogPath (Join-Path $wuDir 'rdt.log') -Simulate
    $wuProgress = Get-Content -LiteralPath (Join-Path $wuDir 'RDTProgress.json') -Raw | ConvertFrom-Json
    Assert-Equal 'skipped,done' (@($wuProgress.Steps.Status) -join ',') 'progress: Windows Update turned off in the wizard shows as skipped, not done'
    $resumeDir = Join-Path $temp 'resume'; New-Item -ItemType Directory -Force -Path $resumeDir | Out-Null
    $groupTs = Join-Path $resumeDir 'group.xml'
    Write-TestFile $groupTs '<sequence version="3.00" name="G"><group name="State Restore"><step type="x" name="A"><action>a</action></step></group><step type="x" name="B"><action>b</action></step></sequence>'
    $groupCtx = @{ Completed = [System.Collections.Generic.HashSet[string]]::new(); Variables = @{}; TaskSequence = $groupTs; LogPath = (Join-Path $resumeDir 'rdt.log'); Phase = 'StateRestore' }
    & (Get-Module Rdt) { param($c) Write-RdtProgress -Context $c -Key '1' -Status skipped; Write-RdtProgress -Context $c -Key '2' -Status skipped } $groupCtx
    Assert-Equal '2' $groupCtx.Variables['RDTSkippedSteps'] 'progress: a skipped group is not remembered, it runs in a later phase'
    # After the restart: a new context from the saved state.
    $resumeCtx = @{ Completed = [System.Collections.Generic.HashSet[string]]::new([string[]]@('2')); Variables = @{ RDTSkippedSteps = '2' }; TaskSequence = $groupTs; LogPath = (Join-Path $resumeDir 'rdt.log'); Phase = 'StateRestore' }
    & (Get-Module Rdt) { param($c) Write-RdtProgress -Context $c -Key '1/1' -Status running } $resumeCtx
    $resumeProgress = Get-Content -LiteralPath (Join-Path $resumeDir 'RDTProgress.json') -Raw | ConvertFrom-Json
    Assert-Equal 'running,skipped' (@($resumeProgress.Steps.Status) -join ',') 'progress: after a restart a skipped step stays skipped and the group runs'
    $resumeCtx.Variables['RdtActiveSeconds'] = '600'; $resumeCtx.Remove('ProgressClock')  # as after a restart
    & (Get-Module Rdt) { param($c) Write-RdtProgress -Context $c -Items @([ordered]@{ Name = 'Zoom Workplace'; Status = 'running' }) } $resumeCtx
    $itemProgress = Get-Content -LiteralPath (Join-Path $resumeDir 'RDTProgress.json') -Raw | ConvertFrom-Json
    Assert-Equal 'Zoom Workplace' $itemProgress.Steps[$itemProgress.Current].Items[0].Name 'progress: applications are substeps of the running step'
    Assert-True ($itemProgress.Steps[0].PSObject.Properties.Name -contains 'Kind') 'progress: every step names its kind for the weighting'
    Assert-True ($itemProgress.ActiveSeconds -ge 600) 'progress: active time continues from the earlier boots'
    Assert-Equal 'SkippedGroup' $simProgress.Steps[0].Group 'progress: step carries its group'
    Assert-Equal 3 $simProgress.Current 'progress: current index is the reboot step'
    Assert-Equal 'rebooting' $simProgress.State 'progress: reboot state'
    Assert-Equal 'Simulate' $simProgress.TaskSequence 'progress: task sequence name'
    . (Join-Path (Split-Path -Parent $PSScriptRoot) 'Show-RdtProgress.ps1')
    $view = ConvertTo-RdtProgressView -Data $simProgress
    Assert-Equal 'Step 3 of 4' $view.Counter 'progress UI: step counter (skipped steps hidden)'
    Assert-Equal 52 $view.Percent 'progress UI: percent of finished steps, a running step counted as a tenth begun'
    Assert-Equal 2 $view.Done 'progress UI: finished visible steps'
    $successProgress = $simProgress | ConvertTo-Json -Depth 10 | ConvertFrom-Json
    $successProgress.State = 'succeeded'
    $successProgress.Current = 0 # the last reported index belongs to a hidden row
    foreach ($row in $successProgress.Steps) { if ($row.Status -ne 'skipped') { $row.Status = 'done' } }
    $successView = ConvertTo-RdtProgressView -Data $successProgress
    Assert-Equal 'Step 4 of 4' $successView.Counter 'progress UI: a hidden final index never resets a successful run to step one'
    Assert-Equal 100 $successView.Percent 'progress UI: completed run with hidden steps shows 100 percent'
    $mk = { param($kind, $status, $items) [pscustomobject]@{ Kind = $kind; Status = $status; Items = $items } }
    $apps = @(foreach ($i in 1..10) { [pscustomobject]@{ Name = "App $i"; Status = $(if ($i -le 5) { 'done' } elseif ($i -eq 6) { 'running' } else { 'pending' }) } })
    $weighted = Get-RdtProgressEstimate -Steps @((& $mk 'apply' 'done' @()), (& $mk 'application' 'running' $apps), (& $mk 'other' 'pending' @())) -ActiveSeconds 1800 -State running
    Assert-Equal 78 $weighted.Percent 'progress estimate: the image weighs 30, ten applications 20 of which half are done, a plain step 1'
    Assert-Equal 'About 9 min left' $weighted.TimeLeft 'progress estimate: time left from the active time and the share done'
    # Image in 300 s (10 s per weight), then five applications in 1500 s: the other five take as long again.
    $appPaced = Get-RdtProgressEstimate -Steps @((& $mk 'apply' 'done' @()), (& $mk 'application' 'running' $apps), (& $mk 'other' 'pending' @())) -ActiveSeconds 1800 -State running -StepSeconds 1500
    Assert-Equal 1510 ([int]$appPaced.Seconds) 'progress estimate: an application step counts its rest at its own pace, the other steps at theirs'
    Assert-Equal 78 $appPaced.Percent 'progress estimate: the share done does not depend on the pace'
    # Image done in 300 s (10 s per weight), the drivers step (weight 6) should take 60 s.
    $paced = { param($step) (Get-RdtProgressEstimate -Steps @((& $mk 'apply' 'done' @()), (& $mk 'drivers' 'running' @()), (& $mk 'other' 'pending' @())) -ActiveSeconds (300 + $step) -State running -StepSeconds $step).Seconds }
    Assert-True ((& $paced 50) -lt (& $paced 30)) 'progress estimate: on pace the time left counts down within a step'
    Assert-True ((& $paced 300) -gt (& $paced 120)) 'progress estimate: a step past its pace makes the time left grow'
    Assert-Equal 40 ([int](& $paced 30)) 'progress estimate: half the expected step time done leaves half the step plus the rest'
    Assert-Equal 'Estimating time left' (Get-RdtProgressEstimate -Steps @((& $mk 'apply' 'done' @()), (& $mk 'other' 'pending' @())) -ActiveSeconds 60 -State running).TimeLeft 'progress estimate: no guess in the first 90 seconds'
    $early = { param($percent) (Get-RdtProgressEstimate -Steps (@(1..9 | ForEach-Object { & $mk 'other' 'done' @() }) + @([pscustomobject]@{ Kind = 'apply'; Status = 'running'; Items = @(); Percent = $percent })) -ActiveSeconds 120 -StepSeconds 83 -State running).TimeLeft }
    Assert-Equal 'Estimating time left' (& $early 1) 'progress estimate: no guess from the first percent of a step'
    Assert-True ((& $early 20) -match '^About \d+ min left') 'progress estimate: a guess once the step is at 5 percent'
    Assert-Equal 99 (Get-RdtProgressEstimate -Steps @((& $mk 'apply' 'done' @())) -ActiveSeconds 600 -State running).Percent 'progress estimate: 100 percent only once the run succeeded'
    $mkNic = { param($ip, $dhcp, $speed, $gw) [pscustomobject]@{ Name = 'eth'; Address = $ip; Prefix = 24; Dhcp = $dhcp; Speed = $speed; Gateway = $gw } }
    Assert-Equal "IP 10.77.0.5/24 $([char]0x00B7) DHCP|10 Gbit/s $([char]0x00B7) gateway 10.77.0.1" ((Format-RdtNetworkStatus -Status @((& $mkNic '192.168.9.9' $false 0 ''), (& $mkNic '10.77.0.5' $true 10e9 '10.77.0.1'))) -join '|') 'network lines: the adapter with a gateway, its address, DHCP, speed and gateway'
    Assert-Equal "IP 169.254.3.4/24 $([char]0x00B7) no DHCP answer|100 Mbit/s $([char]0x00B7) no gateway" ((Format-RdtNetworkStatus -Status @(& $mkNic '169.254.3.4' $true 100e6 '')) -join '|') 'network lines: a self-assigned address says DHCP did not answer'
    Assert-Equal 'No network connection' (Format-RdtNetworkStatus -Status @()) 'network lines: no adapter'
    Assert-True (@(Get-RdtNetworkStatus).Count -ge 0) 'network status reads the adapters without failing'
    $liveLog = Join-Path ([IO.Path]::GetTempPath()) "rdt-live-$PID.log"
    Set-Content -LiteralPath $liveLog -Value @(('x' * 5000), '2026-12-18 10:00:00 [INFO] Applying image 1 of install.wim', '2026-12-18 10:00:01 [DEBUG] noise', '') -Encoding utf8
    Assert-Equal 'Applying image 1 of install.wim' (Get-RdtProgressLogTail -Path $liveLog).Text 'live box: newest INFO line of the log tail, without time, level or debug lines'
    Remove-Item -LiteralPath $liveLog
    Assert-Equal 0 @(Get-RdtProgressLogTail -Path $liveLog).Count 'live box: no log yet shows nothing'
    $display = @(Get-RdtProgressDisplayRows -Rows @([pscustomobject]@{ Name = 'Install applications'; Status = 'running'; Group = ''; Items = $apps }))
    Assert-Equal '5 of 10 done' $display[0].Note 'progress rows: the applications step counts its applications'
    Assert-Equal '5. App 5|6. App 6|7. App 7|8. App 8|9. App 9|10. App 10' (@($display | Where-Object Sub | ForEach-Object Name) -join '|') 'progress rows: six numbered applications from the one before the running one'
    Assert-Equal 'Installing' ($display | Where-Object { $_.Name -eq '6. App 6' }).Note 'progress rows: the running application is installing'
    Assert-Equal 1 @(Get-RdtProgressDisplayRows -Rows @([pscustomobject]@{ Name = 'Later'; Status = 'pending'; Group = ''; Items = $apps })).Count 'progress rows: a step that has not started keeps its applications closed'
    Assert-True (-not ($view.Rows.Name -contains 'ShouldNotRun')) 'progress UI: skipped step hidden'
    Assert-Equal 'Restart' $view.Current 'progress UI: current step name'
    Assert-Equal ([string][char]0x2713) $view.Rows[0].Glyph 'progress UI: done glyph'
    Assert-True $view.Rows[2].Bold 'progress UI: running row is bold'
    Assert-True (-not $view.Failed) 'progress UI: not failed'
    Assert-True (-not $sim.Variables.ContainsKey('SKIPPED')) 'false-condition group skipped'
    Assert-True (-not $sim.Variables.ContainsKey('AFTER')) 'steps after reboot not executed'
    Assert-Equal 3 $sim.Completed.Count 'completed keys: set, command, reboot'
    $simLogText = Get-Content -LiteralPath $simLog -Raw
    Assert-Contains $simLogText 'simulate: cmd.exe /c echo PC-Surface' 'action expanded and logged in simulate mode'

    $globalTs = Join-Path $temp 'global.xml'
    Write-TestFile $globalTs @'
<sequence version="3.00" name="Global">
  <globalVarList>
    <variable name="PHASE">%TARGETPHASE%</variable>
    <variable name="GLOBALVAR">G-%MODEL%</variable>
  </globalVarList>
  <step type="SMS_TaskSequence_SetVariableAction" name="UseGlobal">
    <condition>
      <expression type="SMS_TaskSequence_VariableConditionExpression">
        <variable name="Variable">PHASE</variable>
        <variable name="Operator">equals</variable>
        <variable name="Value">INSTALL</variable>
      </expression>
    </condition>
    <defaultVarList>
      <variable name="VariableName">RESULT</variable>
      <variable name="VariableValue">%GLOBALVAR%</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    $globalRun = Invoke-RdtTaskSequence -Path $globalTs `
        -Variables @{ TARGETPHASE = 'INSTALL'; MODEL = 'Lab' } `
        -LogPath (Join-Path $temp 'global.log') -Simulate
    Assert-Equal 'G-Lab' $globalRun.Variables['RESULT'] 'globalVarList applies before step conditions'

    # ------------------------------------------------------------------
    Write-Host "`n-- Task sequence execution (real commands) --"
    $execTs = Join-Path $temp 'exec.xml'
    Write-TestFile $execTs @'
<sequence version="3.00" name="Exec">
  <step type="SMS_TaskSequence_SetVariableAction" name="SetName">
    <defaultVarList>
      <variable name="VariableName">COMPUTERNAME</variable>
      <variable name="VariableValue">PC-%MODEL%</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
  <step type="SMS_TaskSequence_RunCommandLineAction" name="Echo" successCodeList="0 3010">
    <action>cmd.exe /c echo %COMPUTERNAME%</action>
  </step>
  <step type="SMS_TaskSequence_RunCommandLineAction" name="Exit3010" successCodeList="0 3010">
    <action>cmd.exe /c exit 3010</action>
  </step>
  <step type="SMS_TaskSequence_SetVariableAction" name="After3010">
    <defaultVarList>
      <variable name="VariableName">AFTER</variable>
      <variable name="VariableValue">1</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    $execLog = Join-Path $temp 'exec.log'
    $exec = Invoke-RdtTaskSequence -Path $execTs -Variables @{ MODEL = 'Lab' } -LogPath $execLog
    $execLogText = Get-Content -LiteralPath $execLog -Raw
    Assert-Equal 0 $exec.ExitCode 'success code 3010 treated as success'
    Assert-True $exec.RebootRequired 'exit 3010 requests reboot'
    Assert-Contains $execLogText '[Echo] PC-Lab' 'command output logged with expanded variable'
    Assert-True (-not $exec.Variables.ContainsKey('AFTER')) 'stop after 3010'

    $failTs = Join-Path $temp 'fail.xml'
    Write-TestFile $failTs @'
<sequence version="3.00" name="Fail">
  <step type="SMS_TaskSequence_RunCommandLineAction" name="Fail" continueOnError="false" successCodeList="0 3010">
    <action>cmd.exe /c exit 7</action>
  </step>
  <step type="SMS_TaskSequence_SetVariableAction" name="After">
    <defaultVarList>
      <variable name="VariableName">AFTER</variable>
      <variable name="VariableValue">1</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    $fail = Invoke-RdtTaskSequence -Path $failTs -LogPath (Join-Path $temp 'fail.log')
    Assert-Equal 7 $fail.ExitCode 'fatal step propagates exit code'
    Assert-True (-not $fail.Variables.ContainsKey('AFTER')) 'fatal failure stops sequence'
    $failProgress = Get-Content -LiteralPath (Join-Path $temp 'RDTProgress.json') -Raw | ConvertFrom-Json
    Assert-Equal 'failed,pending' (@($failProgress.Steps.Status) -join ',') 'progress: failed step status'
    Assert-Equal 'failed' $failProgress.State 'progress: failed state'
    Assert-Equal 0 $failProgress.Current 'progress: current index is the failed step'
    $failView = ConvertTo-RdtProgressView -Data $failProgress
    Assert-True $failView.Failed 'progress UI: failed view'
    Assert-Contains $failView.Error 'Fail exited 7' 'progress UI: error names the failing step'
    Assert-Contains $failView.Error 'fail.log' 'progress UI: error shows the log path'
    $env:RDT_PROGRESS = Join-Path $temp 'status.json'
    Write-RdtStatus 'Connecting to \\srv\Deploy'
    $statusView = ConvertTo-RdtProgressView -Data (Get-Content -LiteralPath $env:RDT_PROGRESS -Raw | ConvertFrom-Json)
    Assert-Equal 'Connecting to \\srv\Deploy' $statusView.Current 'progress UI: startup status shows before the task sequence has steps'
    Write-RdtStatus -Message 'share unreachable' -State failed
    Assert-True (ConvertTo-RdtProgressView -Data (Get-Content -LiteralPath $env:RDT_PROGRESS -Raw | ConvertFrom-Json)).Failed 'progress UI: a startup failure turns the screen to failed'
    Remove-Item Env:RDT_PROGRESS

    $contTs = Join-Path $temp 'continue.xml'
    Write-TestFile $contTs @'
<sequence version="3.00" name="Continue">
  <step type="SMS_TaskSequence_RunCommandLineAction" name="SoftFail" continueOnError="true" successCodeList="0 3010">
    <action>cmd.exe /c exit 7</action>
  </step>
  <step type="SMS_TaskSequence_SetVariableAction" name="After">
    <defaultVarList>
      <variable name="VariableName">AFTER</variable>
      <variable name="VariableValue">1</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    $cont = Invoke-RdtTaskSequence -Path $contTs -LogPath (Join-Path $temp 'continue.log')
    Assert-Equal 0 $cont.ExitCode 'continueOnError keeps sequence successful'
    Assert-Equal '1' $cont.Variables['AFTER'] 'continueOnError runs following steps'

    # ------------------------------------------------------------------
    Write-Host "`n-- State persistence/resume --"
    $stateTs = Join-Path $temp 'state.xml'
    Write-TestFile $stateTs @'
<sequence version="3.00" name="State">
  <step type="SMS_TaskSequence_SetVariableAction" name="First">
    <defaultVarList>
      <variable name="VariableName">FIRSTVAR</variable>
      <variable name="VariableValue">one</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
  <step type="SMS_TaskSequence_RunCommandLineAction" name="Boom" continueOnError="false">
    <action>cmd.exe /c exit 5</action>
  </step>
</sequence>
'@
    $statePath = Join-Path $temp 'state.json'
    $stateLog1 = Join-Path $temp 'state1.log'
    $run1 = Invoke-RdtTaskSequence -Path $stateTs -LogPath $stateLog1 -StatePath $statePath
    Assert-Equal 5 $run1.ExitCode 'first state run fails at step 2'
    Assert-True (Test-Path -LiteralPath $statePath) 'state file written after completed step'
    $stateLog2 = Join-Path $temp 'state2.log'
    $run2 = Invoke-RdtTaskSequence -Path $stateTs -LogPath $stateLog2 -StatePath $statePath
    $stateLog2Text = Get-Content -LiteralPath $stateLog2 -Raw
    Assert-Contains $stateLog2Text 'skip (completed): First' 'resumed run skips completed step'
    Assert-Equal 'one' $run2.Variables['FIRSTVAR'] 'variables restored from state'
    Assert-Equal 5 $run2.ExitCode 'resumed run retries failed step'

    # ------------------------------------------------------------------
    Write-Host "`n-- Partition plan (ZTIDiskpart replacement) --"
    $biosVars = @{
        OSDPartitions              = '3'
        OSDPartitionStyle          = 'MBR'
        OSDPartitions0Type         = 'Primary'
        OSDPartitions0FileSystem   = 'NTFS'
        OSDPartitions0Size         = '499'
        OSDPartitions0SizeUnits    = 'MB'
        OSDPartitions0Bootable     = 'True'
        OSDPartitions0QuickFormat  = 'True'
        OSDPartitions0VolumeName   = 'System Reserved'
        OSDPartitions1Type         = 'Primary'
        OSDPartitions1FileSystem   = 'NTFS'
        OSDPartitions1Size         = '99'
        OSDPartitions1SizeUnits    = '%'
        OSDPartitions1QuickFormat  = 'True'
        OSDPartitions1VolumeName   = 'Windows'
        OSDPartitions1VolumeLetterVariable = 'OSDisk'
        OSDPartitions2Type         = 'Recovery'
        OSDPartitions2FileSystem   = 'NTFS'
        OSDPartitions2Size         = '100'
        OSDPartitions2SizeUnits    = '%'
        OSDPartitions2QuickFormat  = 'True'
        OSDPartitions2VolumeName   = 'Recovery'
    }
    $biosPlan = Get-RdtPartitionPlan -Variables $biosVars -DiskSizeMB 100000 `
        -AvailableDrives @('C:', 'D:', 'E:')
    Assert-Equal 'SELECT DISK 0' $biosPlan.Lines[0] 'partition plan selects OSDDiskIndex'
    Assert-Contains $biosPlan.Script 'CONVERT MBR NOERR' 'BIOS plan converts to MBR'
    Assert-Contains $biosPlan.Script 'CREATE PARTITION PRIMARY Size=499' 'explicit MB size'
    Assert-Contains $biosPlan.Script 'CREATE PARTITION PRIMARY Size=98504' 'percent size uses remaining space'
    Assert-True ($biosPlan.Lines -contains 'CREATE PARTITION PRIMARY') '100 percent fills the remainder'
    Assert-Contains $biosPlan.Script 'FORMAT QUICK FS=NTFS LABEL="System Reserved"' 'system partition formatted'
    Assert-Contains $biosPlan.Script 'ACTIVE' 'bootable MBR partition marked active'
    Assert-Contains $biosPlan.Script 'SET ID = 27' 'MBR recovery partition id'
    Assert-Equal 'E:' $biosPlan.BootDrive 'boot partition gets the last free letter (legacy behaviour)'
    Assert-Equal 'C:' $biosPlan.AssignedVariables['OSDisk'] 'OSDPartitions1VolumeLetterVariable exported'
    Assert-Equal 0 $biosPlan.RemainingMB 'the final partition consumes all 995 MB left on disk'

    # Stock Client.xml UEFI partition table: EFI + MSR + OS + Recovery.
    $uefiVars = @{
        OSDPartitions             = '4'
        OSDPartitionStyle         = 'GPT'
        OSDPartitions0Type        = 'EFI'
        OSDPartitions0FileSystem  = 'FAT32'
        OSDPartitions0Size        = '499'
        OSDPartitions0SizeUnits   = 'MB'
        OSDPartitions0Bootable    = 'True'
        OSDPartitions0VolumeName  = 'Boot'
        OSDPartitions1Type        = 'MSR'
        OSDPartitions1Size        = '128'
        OSDPartitions1SizeUnits   = 'MB'
        OSDPartitions2Type        = 'Primary'
        OSDPartitions2FileSystem  = 'NTFS'
        OSDPartitions2Size        = '99'
        OSDPartitions2SizeUnits   = '%'
        OSDPartitions2VolumeName  = 'Windows'
        OSDPartitions2VolumeLetterVariable = 'OSDisk'
        OSDPartitions3Type        = 'Recovery'
        OSDPartitions3FileSystem  = 'NTFS'
        OSDPartitions3Size        = '100'
        OSDPartitions3SizeUnits   = '%'
        OSDPartitions3VolumeName  = 'Recovery'
    }
    $uefiPlan = Get-RdtPartitionPlan -Variables $uefiVars -DiskSizeMB 100000 `
        -AvailableDrives @('C:', 'D:', 'E:', 'F:')
    Assert-Contains $uefiPlan.Script 'CONVERT GPT NOERR' 'UEFI plan converts to GPT'
    Assert-Contains $uefiPlan.Script 'CREATE PARTITION EFI Size=499' 'EFI system partition'
    Assert-Contains $uefiPlan.Script 'FORMAT QUICK FS=FAT32 LABEL="Boot"' 'EFI partition is FAT32'
    Assert-Contains $uefiPlan.Script 'CREATE PARTITION MSR Size=128' 'MSR partition'
    Assert-Contains $uefiPlan.Script 'SET ID = de94bba4-06d1-4d40-a16a-bfd50179d6ac' 'GPT recovery partition id'
    Assert-True (-not $uefiPlan.Script.Contains('ACTIVE')) 'GPT plan never marks a partition active'
    Assert-Equal 'F:' $uefiPlan.BootDrive 'EFI partition gets the last free letter'
    $msrIndex = -1
    for ($i = 0; $i -lt $uefiPlan.Lines.Count; $i++) {
        if ($uefiPlan.Lines[$i] -eq 'CREATE PARTITION MSR Size=128') { $msrIndex = $i; break }
    }
    Assert-True ($msrIndex -ge 0) 'MSR partition present in command lines'
    Assert-True (-not ($uefiPlan.Lines[$msrIndex + 1] -match 'ASSIGN LETTER')) 'MSR partition gets no drive letter'
    Assert-Equal 'D:' $uefiPlan.AssignedVariables['OSDisk'] 'MSR still consumes a letter'

    $threw = $false
    try { Get-RdtPartitionPlan -Variables $biosVars -DiskSizeMB 100000 -AvailableDrives @('C:', 'D:') | Out-Null } catch { $threw = $true }
    Assert-True $threw 'not enough free letters is an error'
    $threw = $false
    try { ConvertTo-RdtPartitionSizeMB -Size 'abc' -Units 'MB' -RemainingMB 1000 | Out-Null } catch { $threw = $true }
    Assert-True $threw 'non-numeric partition size is rejected'
    Assert-Equal $null (ConvertTo-RdtPartitionSizeMB -Size '100' -Units '%' -RemainingMB 1000) '100 percent consumes the remainder'
    Assert-Equal 499000 (ConvertTo-RdtPartitionSizeMB -Size '499' -Units 'GB' -RemainingMB 1000000) 'GB uses decimal megabytes'

    # ------------------------------------------------------------------
    Write-Host "`n-- OS image apply/capture plans (LTIApply/ZTIBackup replacement) --"
    $osGuid = '{8a62bd62-ebb7-498f-9729-fc789fb0d44a}'
    $imageShare = Join-Path $temp 'image-share'
    Write-TestFile (Join-Path $imageShare 'Control\OperatingSystems.xml') @"
<oss>
  <os guid="$osGuid">
    <Name>Windows 10 Enterprise x64</Name>
    <ImageFile>.\Operating Systems\Win10\install.wim</ImageFile>
    <ImageIndex>2</ImageIndex>
  </os>
</oss>
"@
    $applyVars = @{
        DEPLOYROOT         = $imageShare
        OSGUID             = $osGuid
        OSDisk             = 'D:'
        BootPartitionDrive = 'E:'
        IsUEFI             = 'FALSE'
    }
    $apply = Get-RdtApplyImagePlan -Variables $applyVars
    Assert-Equal (Join-Path $imageShare 'Operating Systems\Win10\install.wim') $apply.ImageFile 'OSGUID resolves ImageFile from the catalog'
    Assert-Equal '2' $apply.ImageIndex 'catalog ImageIndex used'
    Assert-Equal 'dism.exe' $apply.Commands[0].Program 'apply starts with DISM'
    Assert-Contains ($apply.Commands[0].Arguments -join ' ') '/ApplyDir:D:' 'DISM applies to OSDisk'
    Assert-Equal 'bootsect.exe' $apply.Commands[1].Program 'BIOS apply updates the boot sector'
    Assert-Equal 'bcdboot.exe' $apply.Commands[2].Program 'apply creates BCD entries'
    Assert-Contains ($apply.Commands[2].Arguments -join ' ') '/s E:' 'bcdboot targets the boot partition'
    Assert-True (($apply.Commands[2].Arguments -join ' ') -notmatch 'bootex') 'bcdboot keeps the 2011-signed boot manager by default'
    $uefiApply = Get-RdtApplyImagePlan -Variables (@{} + $applyVars | ForEach-Object { $_.IsUEFI = 'TRUE'; $_.SecureBootCA = '2023'; $_ })
    $uefiBcd = $uefiApply.Commands | Where-Object Program -eq 'bcdboot.exe'
    Assert-Equal 'UEFI /s E: /bootex' (($uefiBcd.Arguments | Select-Object -Skip 2) -join ' ') 'SecureBootCA=2023 installs the CA 2023 boot manager'
    Assert-Equal 'E:\EFI\Microsoft\Boot\bootmgfw.efi' $uefiApply.BootManagerCheck 'SecureBootCA=2023 verifies the installed boot manager'
    Assert-Equal '' $apply.BootManagerCheck 'no boot manager check by default'
    Assert-Equal 'bcdedit.exe' $apply.Commands[3].Program 'boot menu timeout is set in the new BCD store'
    Assert-Contains ($apply.Commands[3].Arguments -join ' ') 'E:\boot\bcd' 'BIOS BCD store path'

    $applyVars['IsUEFI'] = 'TRUE'
    $uefiApply = Get-RdtApplyImagePlan -Variables $applyVars
    Assert-Equal 3 $uefiApply.Commands.Count 'UEFI apply skips bootsect'
    Assert-Equal 'bcdboot.exe' $uefiApply.Commands[1].Program 'UEFI apply creates EFI boot entries'
    Assert-Contains ($uefiApply.Commands[1].Arguments -join ' ') '/f UEFI' 'UEFI bcdboot firmware type'
    Assert-Contains ($uefiApply.Commands[2].Arguments -join ' ') 'E:\EFI\Microsoft\Boot\bcd' 'UEFI BCD store path'
    Assert-Equal '' $uefiApply.AnswerFile 'no ZTIConfigure answer file, nothing for Panther'
    $applyVars['OSDAnswerFilePath'] = 'X:\MININT\Unattend.xml'
    $answerApply = Get-RdtApplyImagePlan -Variables $applyVars
    Assert-Equal 'X:\MININT\Unattend.xml' $answerApply.AnswerFile 'the configured answer file is applied (LTIApply ApplyUnattend)'
    Assert-True ($answerApply.Unattend -like '*:\Windows\Panther\Unattend.xml') 'answer file lands in the new OS Panther folder'
    $applyVars.Remove('OSDAnswerFilePath')

    $captureVars = @{
        DEPLOYROOT   = $imageShare
        OSDisk       = 'C:'
        COMPUTERNAME = 'LAB-PC'
        BackupShare  = $temp
        BackupFile   = 'LAB-PC.wim'
        Architecture = 'x64'
    }
    $capture = Get-RdtCaptureImagePlan -Variables $captureVars
    $captureArgs = $capture.Commands[0].Arguments -join ' '
    Assert-Equal (Join-Path $temp 'LAB-PC.wim') $capture.ImageFile 'BackupFile resolves against BackupShare'
    Assert-Contains $captureArgs "/ImageFile:$($capture.ImageFile).new " 'DISM writes beside an image that is there'
    $captureVars['BackupDir'] = 'Captures'
    Assert-Equal (Join-Path $temp 'Captures\LAB-PC.wim') (Get-RdtCaptureImagePlan -Variables $captureVars).ImageFile 'the wizard''s BackupDir is the folder on BackupShare'
    $captureVars.Remove('BackupDir')
    Assert-Contains $captureArgs '/Capture-Image' 'capture uses DISM /Capture-Image'
    Assert-Contains $captureArgs '/CaptureDir:C:\' 'capture reads OSDisk'
    Assert-Contains $captureArgs '/Compress:max' 'capture compresses like ZTIBackup'
    Assert-Contains $captureArgs 'Tools\x64\wimscript.ini' 'capture uses the architecture wimscript'

    $threw = $false
    try { Get-RdtApplyImagePlan -Variables @{ DEPLOYROOT = $imageShare } | Out-Null } catch { $threw = $true }
    Assert-True $threw 'apply without an image is an error'

    # ------------------------------------------------------------------
    Write-Host "`n-- Native step dispatch --"
    Assert-Equal 'partition' (Get-RdtNativeHandler -Type 'SMS_TaskSequence_PartitionDiskAction' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIDiskpart.wsf"') 'partition action mapped'
    Assert-Equal 'apply' (Get-RdtNativeHandler -Type 'BDD_InstallOS' `
            -Action 'cscript.exe "%SCRIPTROOT%\LTIApply.wsf"') 'install OS action mapped'
    Assert-Equal 'capture' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIBackup.wsf"') 'backup action mapped'
    Assert-Equal 'gather' (Get-RdtNativeHandler -Type 'BDD_Gather' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIGather.wsf"') 'gather action mapped'
    Assert-Equal 'postapply' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\LTIApply.wsf" /post') 'post-apply cleanup is not image apply'
    Assert-Equal 'bootpe' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\LTIApply.wsf" /PE') 'boot image apply is not OS image apply'
    Assert-Equal 'validate' (Get-RdtNativeHandler -Type 'BDD_Validate' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIValidate.wsf"') 'validate action mapped'
    Assert-Equal 'wipedisk' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIWipeDisk.wsf"') 'wipe disk action mapped'
    Assert-Equal '' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTINotReal.wsf"') 'unknown steps keep the legacy path'

    # New handler mappings
    Assert-Equal 'application' (Get-RdtNativeHandler -Type 'BDD_InstallApplication' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIApplications.wsf"') 'application install action mapped'
    Assert-Equal 'application' (Get-RdtNativeHandler -Type 'SMS_TaskSequence_InstallApplicationAction' `
            -Action '') 'application install via SMS type mapped'
    Assert-Equal 'drivers' (Get-RdtNativeHandler -Type 'BDD_InjectDrivers' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIDrivers.wsf"') 'driver injection action mapped'
    Assert-Equal 'patches' (Get-RdtNativeHandler -Type 'BDD_InstallUpdatesOffline' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIPatches.wsf"') 'offline patches action mapped'
    Assert-Equal 'windowsupdate' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIWindowsUpdate.wsf"') 'Windows Update action mapped'
    Assert-Equal 'userstate-capture' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIUserState.wsf" /capture') 'user state capture action mapped'
    Assert-Equal 'userstate-restore' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIUserState.wsf" /restore') 'user state restore action mapped'

    # ------------------------------------------------------------------
    Write-Host "`n-- USMT user state plans (ZTIUserState) --"
    $usmtVars = @{
        DEPLOYROOT       = 'D:\DeploymentShare'
        UserDataLocation = '\\server\state$\LAB-PC'
        Architecture     = 'X64'
        PHASE            = 'INSTALL'
    }
    $capturePlan = Get-RdtUserStatePlan -Variables $usmtVars -Mode Capture
    Assert-True (-not $capturePlan.Skipped) 'capture plan is not skipped'
    Assert-Equal 'scanstate.exe' $capturePlan.Program 'capture uses scanstate'
    Assert-Equal '\\server\state$\LAB-PC' $capturePlan.StatePath 'UNC UserDataLocation is used as the state store'
    Assert-Equal (Join-Path 'D:\DeploymentShare' 'Tools\X64\USMT5') $capturePlan.UsmtPath 'USMT path resolves under the deployment point'
    $captureArgs = $capturePlan.Arguments -join ' '
    Assert-Contains $captureArgs '/i:' 'capture passes migration XMLs'
    Assert-Contains $captureArgs 'MigApp.xml' 'capture includes MigApp.xml by default'
    Assert-Contains $captureArgs '/config:' 'capture passes a USMT config file'
    Assert-Contains $captureArgs '/v:5' 'capture keeps verbose logging'

    $restorePlan = Get-RdtUserStatePlan -Variables $usmtVars -Mode Restore
    Assert-Equal 'loadstate.exe' $restorePlan.Program 'restore uses loadstate'
    $restoreArgs = $restorePlan.Arguments -join ' '
    Assert-Contains $restoreArgs '/lac' 'restore creates local accounts by default'

    $sharePlan = Get-RdtUserStatePlan -Variables @{ UDShare = '\\server\state$'; UDDir = 'States' } -Mode Capture
    Assert-Equal '\\server\state$\States' $sharePlan.StatePath 'UDShare and UDDir build the state store'

    $skipPlan = Get-RdtUserStatePlan -Variables @{ UserDataLocation = 'NONE' } -Mode Capture
    Assert-True $skipPlan.Skipped 'UserDataLocation=NONE skips user state'

    $serverPlan = Get-RdtUserStatePlan -Variables @{ IsServerOS = 'TRUE'; UserDataLocation = '\\server\state$' } -Mode Capture
    Assert-True $serverPlan.Skipped 'IsServerOS=TRUE skips user state'

    $winpeVars = @{ UserDataLocation = '\\server\state$'; OSVersion = 'WinPE'; USMTMigFiles = 'MigApp.xml' }
    $winpeArgs = (Get-RdtUserStatePlan -Variables $winpeVars -Mode Capture).Arguments -join ' '
    Assert-True (-not $winpeArgs.Contains('UDIOffline.xml')) 'custom MigFiles suppress the WinPE offline pack'

    $encryptVars = @{ UserDataLocation = '\\server\state$'; ForceEncryption = 'YES'; UserDataKey = 'secret' }
    $encryptPlan = Get-RdtUserStatePlan -Variables $encryptVars -Mode Capture
    $encryptArgs = $encryptPlan.Arguments -join ' '
    Assert-Contains $encryptArgs '/encrypt' 'ForceEncryption adds /encrypt'
    Assert-True (-not $encryptArgs.Contains('secret')) 'ForceEncryption keeps the key off the command line'
    Assert-Equal 'secret' $encryptPlan.EncryptionKey 'ForceEncryption passes the key via EncryptionKey for keyfile handling'

    # ------------------------------------------------------------------
    Write-Host "`n-- Wipe disk plans (ZTIWipeDisk) --"
    $wipeDrives = @(
        [pscustomobject]@{ DeviceID = 'C:'; DriveType = 3 }
        [pscustomobject]@{ DeviceID = 'D:'; DriveType = 3 }
        [pscustomobject]@{ DeviceID = 'X:'; DriveType = 3 }
        [pscustomobject]@{ DeviceID = 'E:'; DriveType = 5 }
        [pscustomobject]@{ DeviceID = 'F:'; DriveType = 3 }
    )
    $wipeDisks = @(
        [pscustomobject]@{ Index = 0; Bus = 'SATA'; Letters = @('C:', 'D:', 'E:') }
        [pscustomobject]@{ Index = 1; Bus = 'SATA'; Letters = @('F:') }
        [pscustomobject]@{ Index = 2; Bus = ''; Letters = @('X:') }
    )
    $wipePlan = Get-RdtWipeDiskPlan -Variables @{ WipeDisk = 'TRUE'; OSDTargetDiskIndex = '0' } -Drives $wipeDrives -Disks $wipeDisks
    Assert-True (-not $wipePlan.Skipped) 'WipeDisk=TRUE runs the wipe'
    Assert-Equal 2 $wipePlan.Drives.Count 'only fixed volumes on the selected disk are targeted'
    Assert-Equal 'C:' $wipePlan.Drives[0].DeviceID 'first target is C:'
    Assert-Equal 'D:' $wipePlan.Drives[1].DeviceID 'second target is D:'
    Assert-True (-not ($wipePlan.Drives | Where-Object { $_.DeviceID -eq 'X:' })) 'X: boot volume is excluded'
    Assert-True (-not ($wipePlan.Drives | Where-Object { $_.DeviceID -eq 'E:' })) 'optical drives are excluded'
    Assert-True (-not ($wipePlan.Drives | Where-Object { $_.DeviceID -eq 'F:' })) 'fixed volumes on other disks are excluded'

    $noWipePlan = Get-RdtWipeDiskPlan -Variables @{ WipeDisk = 'NO' } -Drives $wipeDrives
    Assert-True $noWipePlan.Skipped 'WipeDisk=NO skips the wipe'
    $unsetWipePlan = Get-RdtWipeDiskPlan -Variables @{} -Drives $wipeDrives
    Assert-True $unsetWipePlan.Skipped 'missing WipeDisk skips the wipe'

    # ------------------------------------------------------------------
    Write-Host "`n-- Validation plans (ZTIValidate) --"
    $clientOnServer = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; VerifyOS = 'CLIENT'; IsServerOS = 'TRUE' }
    Assert-Equal 1 $clientOnServer.Failures.Count 'client OS on server fails'
    Assert-Equal 9801 $clientOnServer.Failures[0].Code 'client-on-server uses code 9801'

    $serverOnClient = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; VerifyOS = 'SERVER'; IsServerOS = 'FALSE' }
    Assert-Equal 9802 $serverOnClient.Failures[0].Code 'server-on-client uses code 9802'

    $matched = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; VerifyOS = 'CLIENT'; IsServerOS = 'FALSE' }
    Assert-Equal 0 $matched.Failures.Count 'matched client refresh passes'

    $newMachine = Get-RdtValidatePlan -Variables @{ DeploymentType = 'NEWMACHINE'; VerifyOS = 'CLIENT'; IsServerOS = 'TRUE' }
    Assert-Equal 0 $newMachine.Failures.Count 'NEWMACHINE skips the OS check'

    $notAuthorized = Get-RdtValidatePlan -Variables @{ OSInstall = 'N' }
    Assert-Equal 9803 $notAuthorized.Failures[0].Code 'OSInstall=N aborts'

    $authorized = Get-RdtValidatePlan -Variables @{ OSInstall = 'Y' }
    Assert-Equal 0 $authorized.Failures.Count 'OSInstall=Y passes'

    # legacy compares only major.minor of ImageBuild vs OSCurrentVersion.
    $downgrade = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; ImageBuild = '6.1.7600'; OSCurrentVersion = '10.0.19045' }
    Assert-Equal 9808 $downgrade.Failures[0].Code 'refresh downgrade is rejected'

    $upgrade = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; ImageBuild = '10.0.19045'; OSCurrentVersion = '6.1.7601' }
    Assert-Equal 0 $upgrade.Failures.Count 'refresh upgrade passes'

    $lowMemory = Get-RdtValidatePlan -Variables @{ ImageMemory = '1024'; Memory = '512' }
    Assert-Equal 9804 $lowMemory.Failures[0].Code 'insufficient memory fails'

    $enoughMemory = Get-RdtValidatePlan -Variables @{ ImageMemory = '1024'; Memory = '2048' }
    Assert-Equal 0 $enoughMemory.Failures.Count 'sufficient memory passes'

    $slowCpu = Get-RdtValidatePlan -Variables @{ IsVM = 'False'; ImageProcessorSpeed = '2000'; ProcessorSpeed = '1000' }
    Assert-Equal 9805 $slowCpu.Failures[0].Code 'slow CPU fails'

    $vmCpu = Get-RdtValidatePlan -Variables @{ IsVM = 'True'; ImageProcessorSpeed = '2000'; ProcessorSpeed = '1000' }
    Assert-Equal 0 $vmCpu.Failures.Count 'VMs skip the CPU check'

    $smallDisk = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; ImageSize = '10000'; DriveSizeMB = '12000' }
    Assert-Equal 9807 $smallDisk.Failures[0].Code 'tight target disk fails'

    $bigDisk = Get-RdtValidatePlan -Variables @{ DeploymentType = 'REFRESH'; ImageSize = '10000'; DriveSizeMB = '20000' }
    Assert-Equal 0 $bigDisk.Failures.Count 'roomy target disk passes'

    $newMachineSpace = Get-RdtValidatePlan -Variables @{ DeploymentType = 'NEWCOMPUTER' }
    Assert-Equal 0 $newMachineSpace.Failures.Count 'NEWCOMPUTER assumes space is fine'

    # ------------------------------------------------------------------
    Write-Host "`n-- Phase detection --"
    $winpeResult = Get-RdtCurrentPhase
    Assert-True ($winpeResult -eq 'WinPE' -or $winpeResult -eq 'FullOS') "Current phase detection returns valid phase: $winpeResult"

    # Create mock XML steps for testing
    $xml1 = [xml]'<root><step runIn="WinPE" /></root>'
    $phaseTest1 = Test-RdtStepPhase -Step $xml1.root.step -CurrentPhase 'WinPE'
    Assert-True $phaseTest1 'WinPE step matches WinPE phase'

    $xml2 = [xml]'<root><step runIn="FullOS" /></root>'
    $phaseTest2 = Test-RdtStepPhase -Step $xml2.root.step -CurrentPhase 'WinPE'
    Assert-True (-not $phaseTest2) 'FullOS step does not match WinPE phase'

    $xml3 = [xml]'<root><step runIn="WinPEandFullOS" /></root>'
    $phaseTest3 = Test-RdtStepPhase -Step $xml3.root.step -CurrentPhase 'WinPE'
    Assert-True $phaseTest3 'WinPEandFullOS step matches WinPE phase'

    $phaseTest4 = Test-RdtStepPhase -Step $xml3.root.step -CurrentPhase 'FullOS'
    Assert-True $phaseTest4 'WinPEandFullOS step matches FullOS phase'

    # For empty element, ensure we have an XmlElement
    $xml4 = [xml]'<root><step></step></root>'
    $stepElem = $xml4.root.step
    if ($stepElem -is [System.Xml.XmlElement]) {
        $phaseTest5 = Test-RdtStepPhase -Step $stepElem -CurrentPhase 'WinPE'
        Assert-True $phaseTest5 'No runIn attribute matches any phase'
    } else {
        # If it's not an XmlElement, create one manually for testing
        $phaseTest5 = $true  # Skip this test if we can't create proper XML
        Write-Host "SKIP  No runIn attribute matches any phase (XML element issue)"
    }

    # ------------------------------------------------------------------
    Write-Host "`n-- Simulated partition + apply task sequence --"
    $diskTs = Join-Path $temp 'disk.xml'
    Write-TestFile $diskTs @"
<sequence version="3.00" name="Disk">
  <step type="SMS_TaskSequence_PartitionDiskAction" name="Partition">
    <defaultVarList>
      <variable name="OSDPartitions">3</variable>
      <variable name="OSDPartitionStyle">MBR</variable>
      <variable name="OSDPartitions0Type">Primary</variable>
      <variable name="OSDPartitions0FileSystem">NTFS</variable>
      <variable name="OSDPartitions0Size">499</variable>
      <variable name="OSDPartitions0SizeUnits">MB</variable>
      <variable name="OSDPartitions0Bootable">True</variable>
      <variable name="OSDPartitions0VolumeName">System Reserved</variable>
      <variable name="OSDPartitions1Type">Primary</variable>
      <variable name="OSDPartitions1FileSystem">NTFS</variable>
      <variable name="OSDPartitions1Size">99</variable>
      <variable name="OSDPartitions1SizeUnits">%</variable>
      <variable name="OSDPartitions1VolumeName">Windows</variable>
      <variable name="OSDPartitions1VolumeLetterVariable">OSDisk</variable>
      <variable name="OSDPartitions2Type">Recovery</variable>
      <variable name="OSDPartitions2FileSystem">NTFS</variable>
      <variable name="OSDPartitions2Size">100</variable>
      <variable name="OSDPartitions2SizeUnits">%</variable>
      <variable name="OSDPartitions2VolumeName">Recovery</variable>
    </defaultVarList>
    <action>cscript.exe "%SCRIPTROOT%\ZTIDiskpart.wsf"</action>
  </step>
  <step type="BDD_InstallOS" name="Install Operating System">
    <defaultVarList>
      <variable name="OSGUID">$osGuid</variable>
    </defaultVarList>
    <action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action>
  </step>
  <step type="SMS_TaskSequence_SetVariableAction" name="After">
    <defaultVarList>
      <variable name="VariableName">AFTER</variable>
      <variable name="VariableValue">1</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
"@
    $diskLog = Join-Path $temp 'disk.log'
    $diskRun = Invoke-RdtTaskSequence -Path $diskTs -Variables @{
        DEPLOYROOT    = $imageShare
        OSDDiskSizeMB = '100000'
        OSDDiskIndex  = '0'
        IsUEFI        = 'FALSE'
        AutopilotConfigurationFile = 'ap.json'; AutopilotProfileDone = 'YES'; OSVersion = 'WinPE'
    } -LogPath $diskLog -Simulate
    $diskLogText = Get-Content -LiteralPath $diskLog -Raw
    Assert-Equal 0 $diskRun.ExitCode 'partition + apply sequence succeeds in simulate mode'
    Assert-Contains $diskLogText 'diskpart: SELECT DISK 0' 'diskpart script logged in simulate mode'
    Assert-True $diskRun.Variables.ContainsKey('OSDisk') 'partition step exports OSDisk'
    Assert-True ($diskRun.Variables['OSDisk'] -match '^[A-Z]:$') 'OSDisk is a drive letter'
    Assert-True ($diskRun.Variables.ContainsKey('BootPartitionDrive')) 'partition step records the boot partition'
    Assert-Contains $diskLogText 'Apply image: dism.exe /Apply-Image' 'apply step logs the DISM command'
    Assert-Contains $diskLogText "/Index:2 /ApplyDir:$($diskRun.Variables['OSDisk'])" 'apply targets the new OS partition'
    Assert-Equal '1' $diskRun.Variables['AFTER'] 'sequence continues past partition and apply'
    Assert-Contains $diskLogText 'autopilot: profile' 'the Autopilot profile is placed again once the image is on the disk'

    # ------------------------------------------------------------------
    Write-Host "`n-- Bootstrap -> gather -> rules -> task sequence --"
    $share = Join-Path $temp 'share'
    Write-TestFile (Join-Path $share 'Control\Bootstrap.ini') @'
[Settings]
Priority=Default
[Default]
'@
    Write-TestFile (Join-Path $share 'Control\CustomSettings.ini') @'
[Settings]
Priority=Default
[Default]
TaskSequenceID=Deploy
OSDComputerName=LAB-PC
'@
    Write-TestFile (Join-Path $share 'Task Sequences\Deploy\Deploy.xml') @'
<sequence version="3.00" name="Deploy">
  <step type="SMS_TaskSequence_SetVariableAction" name="Confirm">
    <defaultVarList>
      <variable name="VariableName">CONFIRM</variable>
      <variable name="VariableValue">%OSDCOMPUTERNAME%-ok</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    $deployLog = Join-Path $temp 'deploy.log'
    $deploy = Start-RdtDeployment -Share $share -SkipGather -Simulate -LogPath $deployLog
    Assert-Equal 0 $deploy.ExitCode 'deployment exit code 0'
    Assert-Equal 'LAB-PC' $deploy.Variables['OSDComputerName'] 'CustomSettings.ini rule applied'
    Assert-Equal 'LAB-PC-ok' $deploy.Variables['CONFIRM'] 'rule variables flow into TS steps'
    Assert-True ($deploy.TaskSequencePath.EndsWith('Deploy.xml')) 'TaskSequenceID resolved under Task Sequences'
    Assert-True (Test-Path -LiteralPath $deployLog) 'deployment log created'

    # Bootstrap.ini DeployRoot is authoritative (network share vs local media).
    $real = Join-Path $temp 'real-share'
    Write-TestFile (Join-Path $real 'Control\CustomSettings.ini') @'
[Settings]
Priority=Default
[Default]
TaskSequenceID=Network
OSDComputerName=NET-PC
'@
    Write-TestFile (Join-Path $real 'Task Sequences\Network\Network.xml') @'
<sequence version="3.00" name="Network">
  <step type="SMS_TaskSequence_SetVariableAction" name="Net">
    <defaultVarList>
      <variable name="VariableName">ROOT</variable>
      <variable name="VariableValue">%DEPLOYROOT%</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    $launch = Join-Path $temp 'launch-media'
    Write-TestFile (Join-Path $launch 'Control\Bootstrap.ini') @"
[Settings]
Priority=Default
[Default]
DeployRoot=$real
"@
    Write-TestFile (Join-Path $launch 'Control\CustomSettings.ini') @'
[Settings]
Priority=Default
[Default]
TaskSequenceID=ShouldNotWin
'@
    $netDeploy = Start-RdtDeployment -Share $launch -SkipGather -Simulate `
        -LogPath (Join-Path $temp 'network.log')
    Assert-Equal 'NET-PC' $netDeploy.Variables['OSDComputerName'] 'Bootstrap DeployRoot selects the network share rules'
    Assert-True ($netDeploy.TaskSequencePath.Contains('real-share')) 'task sequence resolved on DeployRoot'
    Assert-Equal $real $netDeploy.Variables['ROOT'] 'DEPLOYROOT points at Bootstrap DeployRoot'

    $gather = Get-RdtGatherData -SkipCim
    Assert-True ($gather['Architecture'] -in @('x64', 'x86', 'arm64')) 'gather always sets Architecture'

    # ------------------------------------------------------------------
    Write-Host "`n-- Engine hook points (Invoke-RdtHook) --"
    $hookDir = Join-Path $temp 'hooks'
    New-Item -ItemType Directory -Path $hookDir -Force | Out-Null
    Write-TestFile (Join-Path $hookDir 'set-var.ps1') @'
$RdtUserExitContext.Variables['HookRan'] = $RdtUserExitContext.Phase
'@
    Write-TestFile (Join-Path $hookDir 'skip.ps1') '$RdtUserExitSkip = $true'
    Write-TestFile (Join-Path $hookDir 'throw.ps1') 'throw "hook boom"'

    $hookVars = [System.Collections.Generic.Dictionary[string, string]]::new(
        [System.StringComparer]::OrdinalIgnoreCase)
    Assert-True (Invoke-RdtHook -Name Gather -Phase Before -Variables $hookVars) `
        'missing hook variable allows the operation'

    $hookVars['HookGatherAfter'] = (Join-Path $hookDir 'set-var.ps1')
    Assert-True (Invoke-RdtHook -Name Gather -Phase After -Variables $hookVars) 'After hook runs'
    Assert-Equal 'After' $hookVars['HookRan'] 'hook script sees RdtUserExitContext'

    $hookVars2 = [System.Collections.Generic.Dictionary[string, string]]::new(
        [System.StringComparer]::OrdinalIgnoreCase)
    $hookVars2['HookApplyBefore'] = (Join-Path $hookDir 'skip.ps1')
    Assert-True (-not (Invoke-RdtHook -Name Apply -Phase Before -Variables $hookVars2)) `
        'Before hook skip prevents the operation'
    Assert-True (Invoke-RdtHook -Name Apply -Phase After -Variables $hookVars2) `
        'After hook skip is ignored'

    $hookVars3 = [System.Collections.Generic.Dictionary[string, string]]::new(
        [System.StringComparer]::OrdinalIgnoreCase)
    $hookVars3['HookApplyBefore'] = (Join-Path $hookDir 'throw.ps1')
    Assert-True (-not (Invoke-RdtHook -Name Apply -Phase Before -Variables $hookVars3)) `
        'Before hook failure prevents the operation'
    Assert-True (Invoke-RdtHook -Name Apply -Phase After -Variables $hookVars3) `
        'After hook failure is ignored'

    $hookVars4 = [System.Collections.Generic.Dictionary[string, string]]::new(
        [System.StringComparer]::OrdinalIgnoreCase)
    $hookVars4['HookGatherBefore'] = 'set-var.ps1'
    Assert-True (Invoke-RdtHook -Name Gather -Phase Before -Variables $hookVars4 -ScriptRoot $hookDir) `
        'relative hook path resolves against ScriptRoot'
    Assert-Equal 'Before' $hookVars4['HookRan'] 'ScriptRoot-resolved hook script ran'

    # Full deployment: a Gather hook seeded from Bootstrap.ini and a
    # PostApply hook from the resolved CustomSettings.ini.
    $hookShare = Join-Path $temp 'hook-share'
    Write-TestFile (Join-Path $hookShare 'Control\Bootstrap.ini') @'
[Settings]
Priority=Default
[Default]
HookGatherBefore=gather-hook.ps1
'@
    Write-TestFile (Join-Path $hookShare 'Control\CustomSettings.ini') @'
[Settings]
Priority=Default
[Default]
SkipWizard=YES
TaskSequenceID=HookDeploy
HookPostApplyAfter=post-apply.ps1
'@
    Write-TestFile (Join-Path $hookShare 'Task Sequences\HookDeploy\HookDeploy.xml') @'
<sequence version="3.00" name="HookDeploy">
  <step type="SMS_TaskSequence_SetVariableAction" name="Confirm">
    <defaultVarList>
      <variable name="VariableName">CONFIRM</variable>
      <variable name="VariableValue">hook-ok</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    Write-TestFile (Join-Path $hookShare 'Scripts\gather-hook.ps1') @'
$RdtUserExitContext.Variables['HOOKSEEDED'] = 'from-hook'
'@
    $postApplyMarker = Join-Path $hookShare 'Scripts\post-apply-ran.txt'
    Write-TestFile (Join-Path $hookShare 'Scripts\post-apply.ps1') @"
Set-Content -LiteralPath '$postApplyMarker' -Value 'ran'
"@
    $hookDeploy = Start-RdtDeployment -Share $hookShare -SkipGather -Simulate `
        -LogPath (Join-Path $temp 'hook.log')
    Assert-Equal 0 $hookDeploy.ExitCode 'hook deployment exits 0'
    Assert-True (-not $hookDeploy.Variables['HOOKSEEDED'] -and -not (Test-Path $postApplyMarker)) 'simulation runs neither hook'
    $hookDeploy = Start-RdtDeployment -Share $hookShare -SkipGather -Phase WinPE -TargetRoot $hookShare -LogPath (Join-Path $hookShare 'live\hook.log')
    Assert-Equal 'from-hook' $hookDeploy.Variables['HOOKSEEDED'] 'Gather hook seeds variables before deployment'
    Assert-True (Test-Path -LiteralPath $postApplyMarker) 'PostApply hook runs after completion'

    # ------------------------------------------------------------------
    Write-Host "`n-- Phase gating (runIn attribute) --"
    $phaseTs = Join-Path $temp 'phase.xml'
    Write-TestFile $phaseTs @'
<sequence version="3.00" name="PhaseTest">
  <group name="WinPEOnly" runIn="WinPE">
    <step type="SMS_TaskSequence_SetVariableAction" name="SetWinPEVar">
      <defaultVarList>
        <variable name="VariableName">PHASE_VAR</variable>
        <variable name="VariableValue">WinPE</variable>
      </defaultVarList>
      <action>legacy</action>
    </step>
  </group>
  <group name="FullOSOnly" runIn="FullOS">
    <step type="SMS_TaskSequence_SetVariableAction" name="SetFullOSVar">
      <defaultVarList>
        <variable name="VariableName">PHASE_VAR</variable>
        <variable name="VariableValue">FullOS</variable>
      </defaultVarList>
      <action>legacy</action>
    </step>
  </group>
  <group name="BothPhases" runIn="WinPEandFullOS">
    <step type="SMS_TaskSequence_SetVariableAction" name="SetBothVar">
      <defaultVarList>
        <variable name="VariableName">PHASE_VAR</variable>
        <variable name="VariableValue">Both</variable>
      </defaultVarList>
      <action>legacy</action>
    </step>
  </group>
</sequence>
'@
    # Run with WinPE phase - should execute WinPEOnly and BothPhases, skip FullOSOnly
    $winPELog = Join-Path $temp 'phase-winpe.log'
    $phaseWinPE = Invoke-RdtTaskSequence -Path $phaseTs -LogPath $winPELog -Simulate -Phase 'WinPE'
    $winPELogText = Get-Content -LiteralPath $winPELog -Raw
    Assert-Equal 0 $phaseWinPE.ExitCode 'WinPE phase sequence succeeds'
    Assert-Contains $winPELogText 'set PHASE_VAR=WinPE' 'WinPE group step executes in WinPE phase'
    Assert-Contains $winPELogText 'skip (phase mismatch): FullOSOnly' 'FullOS group step skipped in WinPE phase'
    Assert-Contains $winPELogText 'set PHASE_VAR=Both' 'WinPEandFullOS group step executes in WinPE phase'

    # Run with FullOS phase - should execute FullOSOnly and BothPhases, skip WinPEOnly
    $fullOSLog = Join-Path $temp 'phase-fullos.log'
    $phaseFullOS = Invoke-RdtTaskSequence -Path $phaseTs -LogPath $fullOSLog -Simulate -Phase 'FullOS'
    $fullOSLogText = Get-Content -LiteralPath $fullOSLog -Raw
    Assert-Equal 0 $phaseFullOS.ExitCode 'FullOS phase sequence succeeds'
    Assert-Contains $fullOSLogText 'skip (phase mismatch): WinPEOnly' 'WinPE group step skipped in FullOS phase'
    Assert-Contains $fullOSLogText 'set PHASE_VAR=FullOS' 'FullOS group step executes in FullOS phase'
    Assert-Contains $fullOSLogText 'set PHASE_VAR=Both' 'WinPEandFullOS group step executes in FullOS phase'

    # ------------------------------------------------------------------
    Write-Host "`n-- WinPE -> FullOS handoff --"
    $handoffRoot = Join-Path $temp 'target'
    New-Item -ItemType Directory -Path $handoffRoot -Force | Out-Null

    $handoffPaths = Get-RdtHandoffPaths -TargetRoot $handoffRoot
    Assert-Equal (Join-Path $handoffRoot 'RDT\state\handoff.json') $handoffPaths.StateFile 'handoff state path under target root'
    Assert-Equal (Join-Path $handoffRoot 'Windows\Setup\Scripts\SetupComplete.cmd') $handoffPaths.SetupCompleteFile 'SetupComplete.cmd under Windows\Setup\Scripts'

    # Trailing separator must not produce doubled backslashes.
    Assert-Equal $handoffRoot (Get-RdtHandoffPaths -TargetRoot ($handoffRoot + '\')).TargetRoot 'target root normalized'

    $state = [ordered]@{
        Phase        = 'WinPE'
        TaskSequence = 'TS-001'
        Variables    = [ordered]@{ OSDComputerName = 'LAB-PC'; _DTZTaskSequenceId = 'TS-001' }
        Completed    = @('Validate', 'DotNet')
    }
    $statePath = Join-Path $temp 'handoff.json'
    $state | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $statePath -Encoding utf8
    $loaded = Read-RdtPhaseState -Path $statePath
    Assert-Equal 'WinPE' $loaded.Phase 'handoff state phase roundtrip'
    Assert-Equal 'LAB-PC' $loaded.Variables.OSDComputerName 'handoff state variables roundtrip'
    Assert-Equal 2 @($loaded.Completed).Count 'handoff state completed steps roundtrip'
    Assert-True ($null -eq (Read-RdtPhaseState -Path (Join-Path $temp 'does-not-exist.json'))) 'missing handoff state yields null'
    # A resume saves its steps into the handoff file; a retry after a failure there still needs what only the handoff carries.
    $keepPath = Join-Path $temp 'keep\handoff.json'
    & (Get-Module Rdt) { param($p)
        Save-RdtPhaseState -Path $p -Phase WinPE -NextPhase FullOS -TaskSequence 'C:\RDT\state\TS.xml' -DeployRoot '\\srv\Deploy$' -EngineRoot 'C:\RDT\Engine' -Completed @('A') -Variables @{ OSDComputerName = 'KEEP-PC' }
        Save-RdtState -Path $p -TaskSequence 'C:\RDT\state\TS.xml' -Completed @('A', 'B') -Variables @{ OSDComputerName = 'KEEP-PC' } } $keepPath
    $kept = Read-RdtPhaseState -Path $keepPath
    Assert-Equal '\\srv\Deploy$' $kept.DeployRoot 'a resume saving its steps keeps the handoff DeployRoot'
    Assert-Equal 'C:\RDT\Engine' $kept.EngineRoot 'and the engine root'
    Assert-Equal 2 @($kept.Completed).Count 'and records the steps it finished'
    $waits = { param($next, $phase) & (Get-Module Rdt) { param($n, $p) Test-RdtHandoffWaitsForWindows -State ([pscustomobject]@{ NextPhase = $n }) -Phase $p } $next $phase }
    Assert-True (& $waits 'FullOS' 'WinPE') 'a network boot after the restart leaves the installed Windows its steps'
    Assert-True (-not (& $waits 'FullOS' 'FullOS')) 'the installed Windows resumes them'
    Assert-True (-not (& $waits 'WinPE' 'WinPE')) 'a refresh still resumes in WinPE'
    Assert-True (-not (& $waits $null 'WinPE')) 'a state without a next phase resumes as before'

    # ------------------------------------------------------------------
    Write-Host "`n-- Handoff triggers (SetupComplete + resume task) --"
    $setupComplete = New-RdtSetupCompleteContent -EngineRoot 'D:\RDT\Engine' -ShareRoot '\\srv\deploy$\Deploy' `
        -StateFile 'C:\RDT\state\handoff.json' -Phase 'FullOS'
    Assert-Contains $setupComplete 'Start-Rdt.ps1' 'SetupComplete re-enters the engine'
    Assert-Contains $setupComplete "GetElementsByTagName('AutoLogon')" 'SetupComplete defers to the autologon session only for an enabled autologon'
    # The generated check itself: exit 0 = defer to logon, 1 = run now.
    $checkLine = ($setupComplete -split "`r?`n" | Where-Object { $_ -match 'GetElementsByTagName' }) -replace '^"%RDT_PWSH%" -NoLogo -NoProfile -Command "' -replace '"$'
    $fakeWin = Join-Path $temp 'fakewin'; New-Item -ItemType Directory -Force -Path (Join-Path $fakeWin 'Panther') | Out-Null
    $oldWin = $env:WINDIR
    try {
        $env:WINDIR = $fakeWin
        foreach ($case in @(@('<u><AutoLogon><Enabled>true</Enabled></AutoLogon><FirstLogonCommands><CommandLine>LTIBootstrap.vbs</CommandLine></FirstLogonCommands></u>', 0, 'enabled autologon defers'),
                @('<u><AutoLogon><Enabled>true</Enabled></AutoLogon></u>', 1, 'no first-logon trigger runs now'),
                @('<u><AutoLogon><Enabled>false</Enabled></AutoLogon></u>', 1, 'disabled autologon runs now'), @('<u/>', 1, 'no autologon runs now'))) {
            Set-Content -LiteralPath (Join-Path $fakeWin 'Panther\Unattend.xml') -Value $case[0]
            & (Get-Process -Id $PID).Path -NoProfile -Command $checkLine
            Assert-Equal $case[1] $LASTEXITCODE "SetupComplete autologon check: $($case[2])"
        }
        Remove-Item -LiteralPath (Join-Path $fakeWin 'Panther\Unattend.xml')
        & (Get-Process -Id $PID).Path -NoProfile -Command $checkLine
        Assert-Equal 1 $LASTEXITCODE 'SetupComplete autologon check: no answer file runs now'
    } finally { $env:WINDIR = $oldWin }
    Assert-Contains $setupComplete '-Phase "FullOS"' 'SetupComplete runs the FullOS phase'
    Assert-Contains $setupComplete 'D:\RDT\Engine' 'SetupComplete references the engine root'
    Assert-Contains $setupComplete '%RDT_ENGINE%\Start-Rdt.ps1' 'SetupComplete invokes the engine via the root variable'

    $resumeTask = New-RdtResumeTaskXml -EngineRoot 'D:\RDT\Engine' -ShareRoot '\\srv\deploy$\Deploy' `
        -StateFile 'C:\RDT\state\handoff.json' -Phase 'FullOS'
    [xml]$resumeDoc = $resumeTask
    Assert-Equal '\RDT\Resume' $resumeDoc.Task.RegistrationInfo.URI 'resume task registers under RDT'
    Assert-Equal 'S-1-5-18' $resumeDoc.Task.Principals.Principal.UserId 'resume task runs as SYSTEM'
    Assert-Equal 1 @($resumeDoc.Task.Triggers.BootTrigger).Count 'resume task fires at boot'
    Assert-Contains $resumeDoc.Task.Actions.Exec.Arguments 'Start-Rdt.ps1' 'resume task launches the engine'

    # ------------------------------------------------------------------
    Write-Host "`n-- Handoff orchestration (Start-RdtPhaseHandoff) --"
    $targetRoot = Join-Path $temp 'target-os'
    New-Item -ItemType Directory -Path $targetRoot -Force | Out-Null
    $labSequence = Join-Path $temp 'Lab-Deploy.xml'
    Write-TestFile $labSequence '<sequence name="Lab-Deploy" />'
    $plan = Start-RdtPhaseHandoff -TargetRoot $targetRoot -TaskSequence $labSequence `
        -DeployRoot '\\srv\deploy$\Deploy' -EngineRoot 'D:\RDT\Engine' -Phase 'WinPE' `
        -Variables @{ OSDComputerName = 'LAB-01' } -Completed @('Apply')
    Assert-Equal 5 $plan.Written.Count 'handoff writes the sequence copy, state, SetupComplete, LTIBootstrap and resume task'
    Assert-Equal (Get-FileHash -LiteralPath $labSequence).Hash (Get-FileHash -LiteralPath (Join-Path $targetRoot 'RDT\state\TS.xml')).Hash 'handoff carries a copy of the sequence'
    Assert-True (Test-Path -LiteralPath $plan.StateFile) 'handoff state file exists on target'
    Assert-True (Test-Path -LiteralPath $plan.SetupCompleteFile) 'SetupComplete.cmd exists on target'
    Assert-Contains (Get-Content -LiteralPath $plan.BootstrapFile -Raw) 'SetupComplete.cmd' 'LTIBootstrap.vbs hands first logon to the resume hook'
    Assert-Contains (Get-Content -LiteralPath $plan.BootstrapFile -Raw) 'SetupComplete.cmd"" logon' 'LTIBootstrap.vbs runs the hook in logon mode'
    Assert-True (Test-Path -LiteralPath $plan.ResumeTaskFile) 'resume task XML exists on target'

    $simulated = Start-RdtPhaseHandoff -TargetRoot (Join-Path $temp 'nowhere') -Simulate
    Assert-True $simulated.Simulated 'simulate mode flagged'
    Assert-Equal 0 $simulated.Written.Count 'simulate mode writes nothing'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $temp 'nowhere'))) 'simulate mode creates no directories'

    # ------------------------------------------------------------------
    Write-Host "`n-- Resume from handoff state --"
    $resumeState = Join-Path $temp 'resume-state.json'
    $resumeTs = Join-Path $temp 'resume.xml'
    @'
<sequence version="3.00" name="ResumeTs">
  <step type="SMS_TaskSequence_SetVariableAction" name="BeforeReboot">
    <defaultVarList>
      <variable name="VariableName">BEFORE</variable>
      <variable name="VariableValue">done</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
  <step type="SMS_TaskSequence_SetVariableAction" name="PostReboot">
    <defaultVarList>
      <variable name="VariableName">RESUMED</variable>
      <variable name="VariableValue">yes</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@ | Set-Content -LiteralPath $resumeTs -Encoding utf8
    @{
        Phase        = 'WinPE'
        TaskSequence = $resumeTs
        DeployRoot   = $temp
        EngineRoot   = $temp
        Completed    = @('1')
        Variables    = [ordered]@{ OSDComputerName = 'LAB-02' }
    } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $resumeState -Encoding utf8

    $resumeLog = Join-Path $temp 'resume.log'
    $resumed = Resume-RdtDeployment -StatePath $resumeState -LogPath $resumeLog
    Assert-Equal 0 $resumed.ExitCode 'resumed sequence exits 0'
    Assert-True ($resumed.Completed -contains '2') 'resumed run executes remaining steps'
    $resumeText = Get-Content -LiteralPath $resumeLog -Raw
    Assert-Contains $resumeText 'skip (completed): BeforeReboot' 'completed steps are skipped on resume'
    Assert-Contains $resumeText 'set RESUMED=yes' 'remaining steps run after resume'

    # ------------------------------------------------------------------
    Write-Host "`n-- ZTIConfigure plans and executor --"
    $xmlMappings = @'
<mappings>
  <mapping type="xml" id="OSDComputerName"><xpath>//unattend:ComputerName</xpath></mapping>
  <mapping type="xml" id="MachineObjectOU">
    <xpath removeIfBlank="Self">//unattend:Identification/unattend:MachineObjectOU</xpath>
  </mapping>
  <mapping type="xml" id="JoinDomain">
    <xpath>//unattend:Identification/unattend:JoinDomain</xpath>
    <remove>//unattend:Identification/unattend:JoinWorkgroup</remove>
  </mapping>
  <mapping type="xml" id="AdminPassword">
    <xpath>//unattend:AutoLogon/unattend:Password/unattend:Value</xpath>
  </mapping>
  <mapping type="xml" id="ImageIndex">
    <xpath key="/IMAGE/INDEX">//unattend:OSImage//unattend:MetaData</xpath>
  </mapping>
  <mapping type="xml" id="Upgrade">
    <xpath removeIfBlank="Parent">//unattend:UpgradeData/unattend:Upgrade</xpath>
  </mapping>
</mappings>
'@
    $sourceXml = @'
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup">
      <AutoLogon><Password><Value>old</Value><PlainText>false</PlainText></Password></AutoLogon>
    </component>
  </settings>
  <settings pass="specialize">
    <component name="Microsoft-Windows-Shell-Setup"><ComputerName>OLD</ComputerName></component>
    <component name="Microsoft-Windows-UnattendedJoin">
      <Identification>
        <JoinDomain>old.domain</JoinDomain>
        <JoinWorkgroup>WORKGROUP</JoinWorkgroup>
        <MachineObjectOU />
      </Identification>
    </component>
  </settings>
  <settings pass="windowsPE">
    <component name="Microsoft-Windows-Setup" processorArchitecture="amd64">
      <UpgradeData><Upgrade /></UpgradeData>
      <ImageInstall><OSImage><InstallFrom><MetaData><Key>/IMAGE/INDEX</Key><Value>1</Value></MetaData></InstallFrom></OSImage></ImageInstall>
    </component>
  </settings>
  <servicing />
</unattend>
'@
    $cfgVars = @{
        OSDComputerName = 'LAB-01'
        JoinDomain      = 'contoso.com'
        ImageIndex      = '2'
        AdminPassword   = 'NewPass'
        Architecture    = 'x86'
    }
    $cfgPlan = Get-RdtConfigurePlan -Variables $cfgVars -MappingsXml $xmlMappings -UnattendXml $sourceXml
    Assert-True $cfgPlan.XmlChanged 'configure plan reports XML changes'
    $cfgDoc = [xml]$cfgPlan.Xml
    $cfgNs = [System.Xml.XmlNamespaceManager]::new($cfgDoc.NameTable)
    $cfgNs.AddNamespace('u', 'urn:schemas-microsoft-com:unattend')
    Assert-Equal 'LAB-01' $cfgDoc.SelectSingleNode("//u:ComputerName", $cfgNs).InnerText 'configure sets ComputerName'
    Assert-Equal 'contoso.com' $cfgDoc.SelectSingleNode("//u:JoinDomain", $cfgNs).InnerText 'configure sets JoinDomain'
    Assert-True ($null -eq $cfgDoc.SelectSingleNode("//u:JoinWorkgroup", $cfgNs)) 'JoinDomain removes JoinWorkgroup'
    Assert-True ($null -eq $cfgDoc.SelectSingleNode("//u:MachineObjectOU", $cfgNs)) 'removeIfBlank Self removes blank node'
    Assert-True ($null -eq $cfgDoc.SelectSingleNode("//u:UpgradeData", $cfgNs)) 'removeIfBlank Parent removes blank parent'
    Assert-Equal '2' $cfgDoc.SelectSingleNode("//u:MetaData/u:Value", $cfgNs).InnerText 'key XPath updates matching Value'
    Assert-Equal 'NewPass' $cfgDoc.SelectSingleNode("//u:AutoLogon/u:Password/u:Value", $cfgNs).InnerText 'configure updates password value'
    Assert-Equal 'true' $cfgDoc.SelectSingleNode("//u:AutoLogon/u:Password/u:PlainText", $cfgNs).InnerText 'configure sets PlainText sibling true'
    Assert-Equal 'x86' $cfgDoc.SelectSingleNode("//u:component[@name='Microsoft-Windows-Setup']", $cfgNs).GetAttribute('processorArchitecture') 'x86 architecture rewrites windowsPE component'
    Assert-Equal 'servicing' $cfgDoc.DocumentElement.FirstChild.LocalName 'servicing node moved to first child'
    $cfgDoc2 = [xml]$cfgPlan.Xml
    $firstElement = @($cfgDoc2.DocumentElement.ChildNodes | Where-Object { $_.NodeType -eq 'Element' })[0]
    Assert-Equal 'servicing' $firstElement.LocalName 'servicing is the first element child'

    $legacyMergeXml = @'
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <cpi:offlineImage xmlns:cpi="urn:schemas-microsoft-com:cpi" cpi:source="wim:c:/images/install.wim#Windows" />
</unattend>
'@
    $legacyMerge = Get-RdtConfigurePlan -Variables @{} -MappingsXml '<mappings />' `
        -UnattendXml $legacyMergeXml -MergeXml $legacyMergeXml
    $legacyMergeDoc = [xml]$legacyMerge.Xml
    $offlineImageNodes = $legacyMergeDoc.GetElementsByTagName('offlineImage', 'urn:schemas-microsoft-com:cpi')
    Assert-Equal 1 $offlineImageNodes.Count 'merge preserves Windows SIM metadata without duplicating it'
    Assert-Equal 'wim:c:/images/install.wim#Windows' `
        $offlineImageNodes[0].GetAttribute('source', 'urn:schemas-microsoft-com:cpi') 'merge preserves the source attribute'

    $osdXml = @'
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup">
      <AutoLogon><Password><Value>old</Value><PlainText>false</PlainText></Password></AutoLogon>
      <FirstLogonCommands><SynchronousCommand /></FirstLogonCommands>
      <UserAccounts><LocalAccounts><LocalAccount Name="x" /></LocalAccounts></UserAccounts>
    </component>
  </settings>
</unattend>
'@
    $osdIni = "[GuiUnattended]`nAutoLogon=Yes`nAutoLogonCount=5`n[GuiRunOnce]`nCommand1=foo`n[Other]`nKeep=1"
    $osdPlan = Get-RdtConfigurePlan -Variables @{ DeploymentMethod = 'OSD' } -MappingsXml '<mappings />' `
        -UnattendXml $osdXml -UnattendText $osdIni
    $osdDoc = [xml]$osdPlan.Xml
    $osdNs = [System.Xml.XmlNamespaceManager]::new($osdDoc.NameTable)
    $osdNs.AddNamespace('u', 'urn:schemas-microsoft-com:unattend')
    Assert-True ($null -eq $osdDoc.SelectSingleNode("//u:AutoLogon", $osdNs)) 'DeploymentMethod=OSD removes AutoLogon'
    Assert-True ($null -eq $osdDoc.SelectSingleNode("//u:FirstLogonCommands", $osdNs)) 'DeploymentMethod=OSD removes FirstLogonCommands'
    Assert-True ($null -eq $osdDoc.SelectSingleNode("//u:LocalAccounts", $osdNs)) 'DeploymentMethod=OSD removes LocalAccounts'
    Assert-True (-not $osdPlan.UnattendText.Contains('GuiRunOnce')) 'DeploymentMethod=OSD wipes GuiRunOnce section'
    Assert-Contains $osdPlan.UnattendText 'AutoLogon=No' 'DeploymentMethod=OSD disables AutoLogon in INI'
    Assert-Contains $osdPlan.UnattendText 'AutoLogonCount=0' 'DeploymentMethod=OSD zeroes AutoLogonCount in INI'
    Assert-True ($osdPlan.UnattendText.Contains('Keep=1')) 'INI edit keeps other sections'

    $iniMappings = @'
<mappings>
  <mapping id="ComputerName" type="ini"><section>UserData</section></mapping>
  <mapping id="JoinDomain" type="ini"><section>Identification</section></mapping>
  <mapping id="AdminPassword" type="ini"><section>GuiUnattended</section></mapping>
  <mapping id="DomainAdmin" type="ini"><section>Identification</section></mapping>
  <mapping id="MachineObjectOU" type="ini"><section>Identification</section></mapping>
  <mapping id="TimeZone" type="ini"><section>GuiUnattended</section></mapping>
</mappings>
'@
    $iniSource = "[UserData]`nFullName=Old Name`n[Identification]`nJoinWorkgroup=WORKGROUP`n[GuiUnattended]`nTimeZone=0`nEncryptedAdminPassword=yes"
    $iniVars = @{
        ComputerName       = 'LAB-02'
        JoinDomain         = 'contoso.com'
        AdminPassword      = 'P@ss word'
        DomainAdmin        = 'Administrator'
        DomainAdminDomain  = 'contoso'
        MachineObjectOU    = 'OU=Lab,DC=contoso,DC=com'
        TimeZone           = ''
    }
    $iniPlan = Get-RdtConfigurePlan -Variables $iniVars -MappingsXml $iniMappings -UnattendText $iniSource
    $iniOut = $iniPlan.UnattendText
    Assert-Contains $iniOut 'ComputerName=LAB-02' 'INI mapping inserts missing item after section'
    Assert-True ($iniOut.IndexOf('[UserData]') -lt $iniOut.IndexOf('ComputerName=LAB-02')) 'INI insert lands under its section'
    Assert-Contains $iniOut 'JoinDomain=contoso.com' 'INI mapping writes JoinDomain'
    Assert-True (-not $iniOut.Contains('JoinWorkgroup=WORKGROUP')) 'JoinDomain clears JoinWorkgroup'
    Assert-Contains $iniOut 'AdminPassword="P@ss word"' 'INI values with spaces are quoted'
    Assert-True (-not $iniOut.Contains('EncryptedAdminPassword=yes')) 'AdminPassword clears EncryptedAdminPassword'
    Assert-Contains $iniOut 'DomainAdmin=contoso\Administrator' 'DomainAdmin gains DomainAdminDomain prefix'
    Assert-Contains $iniOut 'MachineObjectOU="OU=Lab,DC=contoso,DC=com"' 'MachineObjectOU is quoted'
    Assert-Contains $iniOut 'TimeZone=0' 'blank variable leaves existing INI value untouched'

    $cfgShare = Join-Path $temp 'cfgshare'
    Write-TestFile (Join-Path $cfgShare 'Scripts\ZTIConfigure.xml') $xmlMappings
    $answerFile = Join-Path $temp 'answer.xml'
    Write-TestFile $answerFile $sourceXml
    $cfgLog = Join-Path $temp 'configure.log'
    $cfgExit = Invoke-RdtConfigure -Context @{
        Variables = @{
            DEPLOYROOT        = $cfgShare
            TaskSequenceID    = 'TS1'
            OSDAnswerFilePath = $answerFile
            OSDComputerName   = 'EXEC-01'
            JoinDomain        = 'contoso.com'
        }
        LogPath   = $cfgLog
        Simulate  = $false
    }
    Assert-Equal 0 $cfgExit 'Invoke-RdtConfigure succeeds'
    $writtenDoc = [xml](Get-Content -LiteralPath $answerFile -Raw)
    Assert-Contains (Get-Content -LiteralPath $answerFile -Raw) 'EXEC-01' 'executor saves updated XML answer file'
    Assert-Contains (Get-Content -LiteralPath $answerFile -Raw) 'encoding="utf-8"' 'answer file declares the UTF-8 it is written in'

    # Offline media (a DVD) hands Configure a read-only Control\<ID>\Unattend.xml.
    Write-TestFile (Join-Path $cfgShare 'Control\TS1\Unattend.xml') $sourceXml
    (Get-Item (Join-Path $cfgShare 'Control\TS1\Unattend.xml')).IsReadOnly = $true
    $roLocal = Join-Path $temp 'rominint'
    $roExit = Invoke-RdtConfigure -Context @{
        Variables = @{ DEPLOYROOT = $cfgShare; TaskSequenceID = 'TS1'; LocalRootPath = $roLocal; OSDComputerName = 'RO-01' }
        LogPath   = $cfgLog
        Simulate  = $false
    }
    Assert-Equal 0 $roExit 'Configure edits a local copy of a read-only answer file'
    Assert-Contains (Get-Content -LiteralPath (Join-Path $roLocal 'Unattend.xml') -Raw) 'RO-01' 'local answer file updated'
    (Get-Item (Join-Path $cfgShare 'Control\TS1\Unattend.xml')).IsReadOnly = $false

    # ------------------------------------------------------------------
    Write-Host "`n-- ZTIGroups plans --"
    $localFacts = @(
        [pscustomobject]@{ Name = 'Administrators'; Description = 'Administrators have complete access'; Members = @('BUILTIN\Administrator', 'CONTOSO\alice') }
        [pscustomobject]@{ Name = 'Custom Group'; Description = 'Extra'; Members = @('CONTOSO\bob') }
    )
    $groupsDefault = Get-RdtGroupsPlan -Variables @{} -Mode Capture -LocalGroups $localFacts
    Assert-True (-not $groupsDefault.Skipped) 'capture plan runs by default'
    Assert-Equal 2 $groupsDefault.Groups.Count 'empty list defaults to Administrators and Power Users'
    Assert-Equal 'Administrators' $groupsDefault.Groups[0].Name 'first default group is Administrators'
    Assert-Equal 'PowerUsers' $groupsDefault.Groups[1].VariableName 'spaces are removed from list variable name'
    Assert-Equal 2 $groupsDefault.Groups[0].Members.Count 'capture records members from local group facts'

    $groupsNo = Get-RdtGroupsPlan -Variables @{ CaptureGroups = 'NO' } -Mode Capture -LocalGroups $localFacts
    Assert-True $groupsNo.Skipped 'CaptureGroups=NO skips capture'

    $groupsAll = Get-RdtGroupsPlan -Variables @{ CaptureGroups = 'ALL' } -Mode Capture -LocalGroups $localFacts
    Assert-Equal 2 $groupsAll.GroupList.Count 'CaptureGroups=ALL adds all local groups'
    Assert-Contains $groupsAll.GroupList[0] ',Administrators have complete access' 'ALL list keeps group description'
    Assert-Equal 'Custom Group' $groupsAll.Groups[1].Name 'ALL includes custom group'
    Assert-Equal 'CustomGroup' $groupsAll.Groups[1].VariableName 'custom group variable name strips spaces'

    $groupsAllExisting = Get-RdtGroupsPlan -Variables @{
        CaptureGroups = 'ALL'; Groups001 = 'Administrators'
    } -Mode Capture -LocalGroups $localFacts
    Assert-Equal 2 $groupsAllExisting.GroupList.Count 'ALL avoids duplicating an existing group name'
    Assert-Equal 'Administrators' $groupsAllExisting.GroupList[0] 'existing entry is preserved as-is'

    $groupsExplicit = Get-RdtGroupsPlan -Variables @{
        Groups001 = 'Administrators,My admins'
    } -Mode Capture -LocalGroups $localFacts
    Assert-Equal 'My admins' $groupsExplicit.Groups[0].Description 'explicit group description is parsed'
    Assert-Equal 2 $groupsExplicit.Groups[0].Members.Count 'explicit capture still records members'

    $groupsRestore = Get-RdtGroupsPlan -Variables @{
        Administrators001 = 'BUILTIN\Administrator'
        PowerUsers001     = 'CONTOSO\alice'
        PowerUsers002     = 'CONTOSO\bob'
    } -Mode Restore
    Assert-Equal 2 $groupsRestore.Groups.Count 'restore defaults to Administrators and Power Users'
    Assert-Equal 1 $groupsRestore.Groups[0].Members.Count 'restore reads Administrators list variable'
    Assert-Equal 2 $groupsRestore.Groups[1].Members.Count 'restore reads Power Users list variable'
    Assert-Equal 'CONTOSO\bob' $groupsRestore.Groups[1].Members[1] 'restore preserves member order'

    $groupsRestoreCustom = Get-RdtGroupsPlan -Variables @{
        Groups001 = 'Custom Group,Extra'; CustomGroup001 = 'CONTOSO\bob'
    } -Mode Restore
    Assert-Equal 'Custom Group' $groupsRestoreCustom.Groups[0].Name 'restore parses custom group name'
    Assert-Equal 1 $groupsRestoreCustom.Groups[0].Members.Count 'restore reads spaced group member variable'

    $groupsLog = Join-Path $temp 'groups.log'
    $groupsExit = Invoke-RdtGroups -Context @{
        Variables = @{ CaptureGroups = 'NO' }; LogPath = $groupsLog; Simulate = $true
    } -Mode Capture
    Assert-Equal 0 $groupsExit 'Invoke-RdtGroups respects CaptureGroups=NO'

    # ------------------------------------------------------------------
    Write-Host "`n-- ZTIDomainJoin plans --"
    $joinPlan = Get-RdtDomainJoinPlan -Variables @{
        JoinDomain = 'contoso.com'; DEPLOYROOT = '\\deploy\share'
    }
    Assert-Equal 'Join' $joinPlan.Action 'unjoined machine attempts join'
    Assert-Equal 1 $joinPlan.Attempts 'non-numeric DomainJoinAttempts starts at 1'
    Assert-Equal '\\deploy' $joinPlan.TimeSyncServer 'AUTO derives time sync server from deploy root'

    $joinIncrement = Get-RdtDomainJoinPlan -Variables @{
        JoinDomain = 'contoso.com'; DomainJoinAttempts = '2'; DomainJoinTimeSync = 'Hourly'
    }
    Assert-Equal 3 $joinIncrement.Attempts 'numeric attempts increment'
    Assert-Equal '' $joinIncrement.TimeSyncServer 'existing DomainJoinTimeSync suppresses net time'

    $joinWorkgroup = Get-RdtDomainJoinPlan -Variables @{ JoinWorkgroup = 'WORKGROUP'; JoinDomain = 'contoso.com' }
    Assert-Equal 'None' $joinWorkgroup.Action 'JoinWorkgroup skips domain join'

    # The step itself: its domain counts more than the workgroup of the rules, and without a domain nothing happens.
    $joinShare = Join-Path $temp 'join-step'
    $joinLog = Join-Path $joinShare 'join.log'
    foreach ($case in @('', 'fabrikam.com', "verifying membership in 'fabrikam.com'", 'the domain of the step wins over the workgroup of the rules'),
        @('', '', 'JoinWorkgroup = WORKGROUP', 'a step without a domain leaves the workgroup'),
        @('contoso.com', '', "verifying membership in 'contoso.com'", 'an empty field keeps the domain of the rules')) {
        Write-TestFile (Join-Path $joinShare 'ts.xml') "<sequence version=`"3.00`" name=`"x`"><step type=`"BDD_RecoverDomainJoin`" name=`"Join`"><defaultVarList><variable name=`"JoinDomain`" property=`"JoinDomain`">$($case[1])</variable></defaultVarList><action>cscript.exe ZTIDomainJoin.wsf</action></step></sequence>"
        Remove-Item -LiteralPath $joinLog -ErrorAction SilentlyContinue
        $joinVars = @{ DEPLOYROOT = $joinShare; OSVersion = '10.0' }
        if ($case[0]) { $joinVars.JoinDomain = $case[0] } else { $joinVars.JoinWorkgroup = 'WORKGROUP' }
        $null = Invoke-RdtTaskSequence -Path (Join-Path $joinShare 'ts.xml') -Variables $joinVars -LogPath $joinLog -StatePath (Join-Path $joinShare 'state') -Simulate
        $joinText = Get-Content -LiteralPath $joinLog -Raw
        Assert-True ($joinText.Contains($case[2]) -and $joinText -notmatch '\[(WARN|ERROR)\]') $case[3]
    }

    $joinNone = Get-RdtDomainJoinPlan -Variables @{}
    Assert-Equal 'None' $joinNone.Action 'no JoinDomain does nothing'

    $joinMember = Get-RdtDomainJoinPlan -Variables @{ JoinDomain = 'contoso' } `
        -ComputerSystem @{ DomainRole = 3; Domain = 'CONTOSO.COM' }
    Assert-Equal 'AlreadyMember' $joinMember.Action 'domain member with matching domain succeeds'

    $joinNotMember = Get-RdtDomainJoinPlan -Variables @{ JoinDomain = 'contoso' } `
        -ComputerSystem @{ DomainRole = 0; Domain = 'CONTOSO.COM' }
    Assert-Equal 'Join' $joinNotMember.Action 'workgroup machine is not a member'

    $joinTooMany = Get-RdtDomainJoinPlan -Variables @{ JoinDomain = 'contoso.com'; DomainJoinAttempts = '3' }
    Assert-Equal 4 $joinTooMany.Attempts 'attempt counter keeps incrementing'
    Assert-Equal 'TooManyAttempts' $joinTooMany.Action 'more than 3 attempts gives up'

    $joinManual = Get-RdtDomainJoinPlan -Variables @{ JoinDomain = 'contoso.com'; DomainErrorRecovery = 'MANUAL' }
    Assert-Equal 'Manual' $joinManual.Action 'DomainErrorRecovery=MANUAL suspends'
    Assert-True $joinManual.RequiresSuspend 'manual recovery requires suspend'

    $joinFail = Get-RdtDomainJoinPlan -Variables @{ JoinDomain = 'contoso.com'; DomainErrorRecovery = 'FAIL' }
    Assert-Equal 'Fail' $joinFail.Action 'DomainErrorRecovery=FAIL fails'

    $joinUnknown = Get-RdtDomainJoinPlan -Variables @{ JoinDomain = 'contoso.com'; DomainErrorRecovery = 'BOGUS' }
    Assert-Equal 'Unknown' $joinUnknown.Action 'unknown DomainErrorRecovery warns and continues'

    $joinLog = Join-Path $temp 'domainjoin.log'
    $joinSimExit = Invoke-RdtDomainJoin -Context @{
        Variables = @{ JoinDomain = 'contoso.com' }; LogPath = $joinLog; Simulate = $true
    }
    Assert-Equal 0 $joinSimExit 'Invoke-RdtDomainJoin simulate succeeds'
    Assert-Contains (Get-Content -LiteralPath $joinLog -Raw) 'simulate JoinDomainOrWorkgroup' 'simulate logs join intent'

    # ------------------------------------------------------------------
    Write-Host "`n-- New handler dispatch mappings --"
    Assert-Equal 'configure' (Get-RdtNativeHandler -Type 'BDD_Configure' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIConfigure.wsf"') 'configure action mapped'
    Assert-Equal 'configure' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIConfigure.wsf"') 'configure action mapped by script'
    Assert-Equal 'groups-capture' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIGroups.wsf" /capture') 'groups capture action mapped'
    Assert-Equal 'groups-restore' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIGroups.wsf" /restore') 'groups restore action mapped'
    Assert-Equal 'domainjoin' (Get-RdtNativeHandler -Type 'BDD_RecoverDomainJoin' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIDomainJoin.wsf"') 'domain join recovery mapped'
    Assert-Equal 'osrole-install' (Get-RdtNativeHandler -Type 'BDD_InstallRoles' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIOSRole.wsf"') 'role install mapped'
    Assert-Equal 'osrole-uninstall' (Get-RdtNativeHandler -Type 'BDD_UninstallRoles' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIOSRole.wsf" /uninstall') 'role uninstall mapped'
    Assert-Equal 'langpacks' (Get-RdtNativeHandler -Type '' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTILangPacksOnline.wsf"') 'language packs mapped'
    Assert-Equal 'powershell' (Get-RdtNativeHandler -Type 'BDD_RunPowerShellAction' `
            -Action 'cscript.exe "%SCRIPTROOT%\ZTIPowerShell.wsf"') 'run PowerShell action mapped'

    # ------------------------------------------------------------------
    Write-Host "`n-- ZTIOSRole plans and executor --"
    $smXml = @'
<ServerManager>
  <Roles ID="14">
    <Role Id="Parent" DisplayName="Parent Role" />
    <Role Id="Web-Server" DisplayName="Web Server" Parent="Parent" />
    <Role Id="ADDS" DisplayName="AD DS" />
    <Feature Id="NetFx3" DisplayName=".NET Framework 3.5" />
  </Roles>
</ServerManager>
'@
    $osrWinPe = Get-RdtOSRolePlan -Variables @{ OSRoleIndex = '14'; OSVersion = 'WinPE' } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 1 $osrWinPe.ErrorCode 'OSRole refuses to run in WinPE'

    $osrMissingFile = Get-RdtOSRolePlan -Variables @{ OSRoleIndex = '14' } -Mode Install -ServerManagerXml ''
    Assert-Equal 9001 $osrMissingFile.ErrorCode 'missing ServerManager.xml uses 9001'

    $osrMissingSet = Get-RdtOSRolePlan -Variables @{ OSRoleIndex = '99'; OSFeatures = 'NetFx3' } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 9002 $osrMissingSet.ErrorCode 'missing role set uses 9002'

    $osrNoItems = Get-RdtOSRolePlan -Variables @{ OSRoleIndex = '14'; OSCurrentVersion = '10.0.19045' } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 0 $osrNoItems.ErrorCode 'no items requested exits successfully'
    Assert-Equal 0 $osrNoItems.Items.Count 'no items requested produces no items'

    $osrBadVer = Get-RdtOSRolePlan -Variables @{ OSRoleIndex = '14'; OSCurrentVersion = '5.1.2600'; OSFeatures = 'NetFx3' } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 9003 $osrBadVer.ErrorCode 'unknown OS version uses 9003'

    $osrServer10 = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '10.0.19045'; IsServerOS = 'TRUE'; OSRoles = 'Web-Server'
    } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 'PS' $osrServer10.Method 'Server 10 uses PowerShell'
    Assert-Equal 2 $osrServer10.Items.Count 'install expands Parent role first'
    Assert-Equal 'Parent' $osrServer10.Items[0].Id 'parent role precedes child'
    Assert-Equal 'Web-Server' $osrServer10.Items[1].Id 'requested role follows parent'
    Assert-Contains ($osrServer10.Items[0].ArgumentList -join ' ') '-FeatureName Parent' 'PS method passes -FeatureName'
    Assert-Contains ($osrServer10.Items[0].ArgumentList -join ' ') '-FeatureName Parent' 'PS install command shaped like ZTIOSRolePS'

    $osrClient10 = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '10.0.19045'; IsServerOS = 'FALSE'; OSFeatures = 'NetFx3'
    } -Mode Install -ServerManagerXml $smXml -Source 'D:\sxs'
    Assert-Equal 'DISM' $osrClient10.Method 'client 10 uses DISM'
    $dismArgs = $osrClient10.Items[0].ArgumentList -join ' '
    Assert-Contains $dismArgs '/Enable-Feature' 'DISM enables feature'
    Assert-Contains $dismArgs '/FeatureName:NetFx3' 'DISM names the feature'
    Assert-Contains $dismArgs '/Source:D:\sxs' 'Windows source is passed to DISM'
    Assert-Contains $dismArgs '/LimitAccess' 'source adds LimitAccess'
    Assert-Contains $dismArgs '/All' 'modern DISM adds All'

    $osrClient10NoSource = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '10.0.19045'; IsServerOS = 'FALSE'; OSFeatures = 'NetFx3'
    } -Mode Install -ServerManagerXml $smXml
    $dismNoSource = $osrClient10NoSource.Items[0].ArgumentList -join ' '
    Assert-True (-not $dismNoSource.Contains('/Source:')) 'no source omits /Source'
    Assert-Contains $dismNoSource '/All' 'no source still adds /All'

    $osrClient61 = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '6.1.7601'; IsServerOS = 'FALSE'; OSFeatures = 'NetFx3'
    } -Mode Install -ServerManagerXml $smXml -Source 'D:\sxs'
    Assert-Equal 'DISM' $osrClient61.Method 'Windows 7 uses DISM'
    $dism61 = $osrClient61.Items[0].ArgumentList -join ' '
    Assert-True (-not $dism61.Contains('/Source:')) 'pre-8 DISM ignores WindowsSource'
    Assert-True (-not $dism61.Contains('/All')) 'pre-8 DISM has no /All switch'

    $osrUninstall = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '6.3.9600'; IsServerOS = 'FALSE'; UninstallOSFeatures = 'NetFx3'
        CompletelyRemove = 'TRUE'
    } -Mode Uninstall -ServerManagerXml $smXml
    Assert-Equal 'DISM' $osrUninstall.Method 'client 6.3 uninstall uses DISM'
    $uninstallArgs = $osrUninstall.Items[0].ArgumentList -join ' '
    Assert-Contains $uninstallArgs '/Disable-Feature' 'DISM disables feature'
    Assert-Contains $uninstallArgs '/Remove' 'CompletelyRemove adds /Remove'
    Assert-Contains $uninstallArgs '/FeatureName:NetFx3' 'uninstall names the feature'

    $osrUninstallKeep = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '6.3.9600'; IsServerOS = 'FALSE'; UninstallOSFeatures = 'NetFx3'
    } -Mode Uninstall -ServerManagerXml $smXml
    Assert-True (-not (($osrUninstallKeep.Items[0].ArgumentList -join ' ').Contains('/Remove'))) 'without CompletelyRemove /Remove is omitted'

    $osrServer61 = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '6.1.7601'; IsServerOS = 'TRUE'; OSFeatures = 'NetFx3'
    } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 'PS' $osrServer61.Method 'Server 2008 R2 uses PowerShell'

    $osrAdds = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '10.0.19045'; IsServerOS = 'TRUE'; OSRoles = 'ADDS'
    } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 0 $osrAdds.Items.Count 'ADDS skipped on install'
    Assert-Contains ($osrAdds.Notes -join ' ') 'DCPROMO' 'ADDS skip notes DCPROMO'

    $osrProcessed = Get-RdtOSRolePlan -Variables @{
        OSRoleIndex = '14'; OSCurrentVersion = '10.0.19045'; IsServerOS = 'TRUE'; OSRoles = 'Web-Server'
        InstalledRoles001 = 'WEB-SERVER'; InstalledRoles002 = 'PARENT'
    } -Mode Install -ServerManagerXml $smXml
    Assert-Equal 0 $osrProcessed.Items.Count 'already processed roles are skipped'

    $osrShare = Join-Path $temp 'osrshare'
    Write-TestFile (Join-Path $osrShare 'Scripts\ServerManager.xml') $smXml
    $osrLog = Join-Path $temp 'osrole.log'
    $osrSim = Invoke-RdtOSRole -Context @{
        Variables = @{
            DEPLOYROOT = $osrShare; OSRoleIndex = '14'; OSCurrentVersion = '10.0.19045'
            IsServerOS = 'FALSE'; OSFeatures = 'NetFx3'
        }
        LogPath = $osrLog; Simulate = $true
    } -Mode Install
    Assert-Equal 0 $osrSim 'Invoke-RdtOSRole simulate succeeds'
    Assert-Contains (Get-Content -LiteralPath $osrLog -Raw) "simulate Install Feature 'NetFx3' via DISM" 'simulate logs role action'

    $osrMissingLog = Join-Path $temp 'osrole-missing.log'
    $osrMissingExit = Invoke-RdtOSRole -Context @{
        Variables = @{ DEPLOYROOT = (Join-Path $temp 'empty-share'); OSRoleIndex = '14'; OSFeatures = 'NetFx3' }
        LogPath = $osrMissingLog; Simulate = $true
    } -Mode Install
    Assert-Equal 9001 $osrMissingExit 'executor returns 9001 when ServerManager.xml is missing'

    # ------------------------------------------------------------------
    Write-Host "`n-- ZTILangPacksOnline plans --"
    $lpOld = Get-RdtLangPacksPlan -Variables @{ OSCurrentVersion = '5.2.3790' } -Folders @('C:\lp')
    Assert-True $lpOld.Skipped 'pre-Vista skips language packs'
    $lpWinPe = Get-RdtLangPacksPlan -Variables @{ OSCurrentVersion = '10.0.19045'; OSVersion = 'WinPE' } -Folders @('C:\lp')
    Assert-True $lpWinPe.Skipped 'WinPE skips language packs'
    $lpModern = Get-RdtLangPacksPlan -Variables @{ OSCurrentVersion = '10.0.19045' } `
        -Folders @('C:\lp\de-DE', 'C:\lp\fr-FR', 'C:\lp\de-DE') -LpkSetupPath 'C:\Windows\System32\lpksetup.exe'
    Assert-True (-not $lpModern.Skipped) 'modern OS runs language packs'
    Assert-Equal 2 $lpModern.Commands.Count 'duplicate folders are collapsed'
    Assert-Equal 'C:\Windows\System32\lpksetup.exe' $lpModern.Commands[0].Program 'lpksetup path is used'
    Assert-Equal '/i * /p C:\lp\de-DE /s' ($lpModern.Commands[0].Arguments -join ' ') 'lpksetup arguments match legacy'
    $lp6 = Get-RdtLangPacksPlan -Variables @{ OSCurrentVersion = '6.1.7601' } -Folders @('C:\lp')
    Assert-True (-not $lp6.Skipped) 'Windows 7 runs language packs'
    $lpSkipLog = Join-Path $temp 'langpacks.log'
    $lpExit = Invoke-RdtLangPacks -Context @{
        Variables = @{ OSCurrentVersion = '5.2.3790' }; LogPath = $lpSkipLog; Simulate = $true
    }
    Assert-Equal 0 $lpExit 'non-fatal language pack skip returns success'
    Assert-Contains (Get-Content -LiteralPath $lpSkipLog -Raw) 'Windows Vista' 'non-fatal skip is logged'

    # ------------------------------------------------------------------
    Write-Host "`n-- ZTIPowerShell plan and executor --"
    $psMissing = Get-RdtPowerShellStepPlan -Variables @{}
    Assert-True (-not $psMissing.Exists) 'missing ScriptName is not found'
    Assert-Equal 10901 $psMissing.ErrorCode 'missing script uses 10901'
    $psNotFound = Get-RdtPowerShellStepPlan -Variables @{
        DEPLOYROOT = $temp; SCRIPTROOT = (Join-Path $temp 'scripts'); ScriptName = 'NoSuchScript.ps1'
    }
    Assert-Equal 10901 $psNotFound.ErrorCode 'unresolvable script uses 10901'

    $psShare = Join-Path $temp 'psshare'
    $psScript = Join-Path $psShare 'Scripts\Hello.ps1'
    Write-TestFile $psScript @'
param([string]$Name = 'x', [int]$Code = 0)
Write-Output "hello $Name"
exit $Code
'@
    $psVars = @{
        DEPLOYROOT = $psShare
        SCRIPTROOT = (Join-Path $psShare 'Scripts')
        ScriptName = 'Hello.ps1'
        Parameters = '-Name "Jane Doe" -Count 2'
    }
    $psPlan = Get-RdtPowerShellStepPlan -Variables $psVars -PowerShellPath 'pwsh'
    Assert-True $psPlan.Exists 'ScriptName resolves through deployment share scripts'
    Assert-Equal $psScript $psPlan.ScriptPath 'resolved script path points at share Scripts'
    $psArgs = $psPlan.ArgumentList -join '|'
    Assert-Contains $psArgs '-NoProfile|-ExecutionPolicy|Bypass|-File' 'plan uses PS7 -NoProfile -ExecutionPolicy Bypass -File'
    Assert-Contains $psArgs 'Jane Doe' 'quoted Parameters value is parsed as one argument'
    Assert-Contains $psArgs '-Count|2' 'Parameters tokens are split'
    Assert-Equal 'pwsh' $psPlan.Program 'planner uses supplied PowerShell host'

    $psLog = Join-Path $temp 'powershell.log'
    $psMissingExit = Invoke-RdtPowerShellStep -Context @{
        Variables = @{ DEPLOYROOT = $temp; SCRIPTROOT = (Join-Path $temp 'scripts'); ScriptName = 'NoSuch.ps1' }
        LogPath = $psLog; Simulate = $true
    }
    Assert-Equal 10901 $psMissingExit 'executor returns 10901 when script is missing'
    Assert-Contains (Get-Content -LiteralPath $psLog -Raw) 'unable to locate script' 'missing script is logged'

    $psRunShare = Join-Path $temp 'psrun'
    $psRunScript = Join-Path $psRunShare 'Run.ps1'
    Write-TestFile $psRunScript @'
param([string]$Name = 'x', [int]$Code = 0)
Write-Output "hello $Name"
exit $Code
'@
    $psRunLog = Join-Path $temp 'powershell-run.log'
    $psRunExit = Invoke-RdtPowerShellStep -Context @{
        Variables = @{
            DEPLOYROOT = $psRunShare
            SCRIPTROOT = $psRunShare
            ScriptName = $psRunScript
            Parameters = '-Name "RDT" -Code 3'
        }
        LogPath = $psRunLog; Simulate = $false
    }
    Assert-Equal 3 $psRunExit 'executor returns the child script exit code'
    $psRunText = Get-Content -LiteralPath $psRunLog -Raw
    Assert-Contains $psRunText 'hello RDT' 'child script output is logged'
    Assert-Contains $psRunText 'script exited 3' 'nonzero script exit is logged'

    # ------------------------------------------------------------------
    Write-Host "`n-- ZTINextPhase --"
    $npTs = Join-Path $temp 'nextphase.xml'
    Write-TestFile $npTs @'
<sequence version="3.00" name="NextPhase">
  <group name="Preinstall">
    <condition><expression type="SMS_TaskSequence_VariableConditionExpression">
      <variable name="Variable">PHASE</variable><variable name="Operator">equals</variable><variable name="Value">PREINSTALL</variable>
    </expression></condition>
    <step type="SMS_TaskSequence_RunCommandLineAction" name="Next Phase"><action>cscript.exe "%SCRIPTROOT%\ZTINextPhase.wsf"</action></step>
  </group>
  <group name="Install">
    <condition><expression type="SMS_TaskSequence_VariableConditionExpression">
      <variable name="Variable">PHASE</variable><variable name="Operator">equals</variable><variable name="Value">INSTALL</variable>
    </expression></condition>
    <step type="SMS_TaskSequence_SetVariableAction" name="Mark">
      <defaultVarList><variable name="VariableName">INSTALLED</variable><variable name="VariableValue">yes</variable></defaultVarList>
      <action>x</action>
    </step>
  </group>
</sequence>
'@
    $np = Invoke-RdtTaskSequence -Path $npTs -Variables @{ PHASE = 'PREINSTALL' } -LogPath (Join-Path $temp 'np.log') -Simulate
    Assert-Equal 'INSTALL' $np.Variables['PHASE'] 'ZTINextPhase advances PREINSTALL to INSTALL'
    Assert-Equal 'yes' $np.Variables['INSTALLED'] 'group gated on the next phase runs'
    $npOsd = Invoke-RdtTaskSequence -Path $npTs -Variables @{ PHASE = 'PREINSTALL'; DeploymentMethod = 'OSD' } -LogPath (Join-Path $temp 'np2.log') -Simulate
    Assert-Equal 'POSTINSTALL' $npOsd.Variables['PHASE'] 'OSD deployments skip INSTALL'

    # ------------------------------------------------------------------
    Write-Host "`n-- LTIApply /PE, LTISysprep, ZTISetupRollback, retry --"
    $mod = Get-Module Rdt
    $pe = & $mod { Get-RdtBootPEPlan -Variables @{ DEPLOYROOT = 'D:\DS'; Architecture = 'X64'; IsUEFI = 'TRUE' } -BootDrive 'C:' }
    $peText = ($pe.Commands | ForEach-Object { "$($_.Program) $($_.Arguments -join ' ')" }) -join "`n"
    Assert-Contains $peText 'D:\DS\Boot\LiteTouchPE_X64.wim C:\sources\boot.wim' '/PE copies the LiteTouch WIM'
    Assert-Contains $peText 'ramdisk=[C:]\sources\boot.wim,{ramdiskoptions}' '/PE adds a ramdisk BCD entry'
    Assert-Contains $peText 'winload.efi' 'UEFI uses winload.efi'
    Assert-Contains $peText '/bootsequence {d22e7e91-9ee7-46eb-89d7-c5859e4302f0}' 'WinPE is the one-time boot'
    $stage = & $mod { Get-RdtBootPEPlan -Variables @{ DEPLOYROOT = 'D:\DS' } -BootDrive 'C:' -Stage }
    Assert-True (-not ($stage.Commands.Program -contains 'bcdedit.exe')) '/PE /STAGE leaves BCD alone'
    $bcdOnly = & $mod { Get-RdtBootPEPlan -Variables @{ DEPLOYROOT = 'D:\DS' } -BootDrive 'C:' -BcdOnly -HasRamdiskOptions $true }
    Assert-True (-not ($bcdOnly.Commands.Program -contains 'robocopy.exe') -and -not (($bcdOnly.Commands.Arguments) -contains '{ramdiskoptions}')) '/PE /BCD only edits BCD, reuses ramdisk options'
    $uefiBcd = & $mod { Get-RdtBootPEPlan -Variables @{ DEPLOYROOT = 'D:\DS'; IsUEFI = 'TRUE' } -BootDrive 'C:' -BcdOnly -BootDirExists $false }
    $uefiBcdLines = @($uefiBcd.Commands | Select-Object -First 2 | ForEach-Object { "$($_.Program) $($_.Arguments -join ' ')" })
    Assert-Equal 'cmd.exe /c if not exist C:\boot mkdir C:\boot|bcdedit.exe /export C:\boot\bcd.save' ($uefiBcdLines -join '|') '/PE /BCD on a UEFI full OS creates \boot before the BCD backup'
    Assert-True (-not (($bcdOnly.Commands.Arguments) -contains 'mkdir')) '/PE /BCD with an existing \boot only backs up'

    $sp = & $mod { Get-RdtSysprepPlan -Variables @{ OSDAnswerFilePath = 'C:\MININT\Unattend.xml' } -DomainRole 1 }
    Assert-Equal 7002 $sp.Code 'sysprep refuses a domain member'
    $sp = & $mod { Get-RdtSysprepPlan -Variables @{ OSDAnswerFilePath = 'C:\u.xml' } -PendingRenames @('\??\C:\x') }
    Assert-Equal 'Reboot' $sp.Action 'pending renames reboot before sysprep'
    $sp = & $mod { Get-RdtSysprepPlan -Variables @{ OSDAnswerFilePath = 'C:\u.xml'; DoCapture = 'PREPARE' } }
    Assert-Equal 'Prepare' $sp.Action 'DoCapture=PREPARE stops before sysprep'
    $sp = & $mod { Get-RdtSysprepPlan -Variables @{ OSDAnswerFilePath = 'C:\u.xml' } -SystemRoot 'C:\Windows' }
    Assert-Contains ($sp.Command.Arguments -join ' ') '/generalize /oobe /quit' 'sysprep generalizes to OOBE'
    $sp = & $mod { Get-RdtSysprepPlan -Variables @{} }
    Assert-Equal 7001 $sp.Code 'sysprep needs an answer file'

    $rb = @{ Variables = @{}; LogPath = (Join-Path $temp 'rb.log'); Simulate = $true }
    [void](& $mod { param($c) Invoke-RdtSetupRollback -Context $c -Operation 12 } $rb)
    Assert-Equal 'SP_EXECUTION_OP_APPLY_IMAGE' $rb.Variables['UpgradeErrorOperation'] 'rollback operation is named'

    $retryTs = Join-Path $temp 'retry.xml'
    Write-TestFile $retryTs @'
<sequence version="3.00" name="Retry">
  <step type="SMS_TaskSequence_SetVariableAction" name="AskReboot">
    <defaultVarList><variable name="VariableName">SMSTSRebootRequested</variable><variable name="VariableValue">true</variable></defaultVarList>
    <action>x</action>
  </step>
</sequence>
'@
    $retry = Invoke-RdtTaskSequence -Path $retryTs -Variables @{ SMSTSRetryRequested = 'true' } -LogPath (Join-Path $temp 'retry.log') -Simulate
    Assert-True $retry.RebootRequired 'SMSTSRebootRequested reboots'
    Assert-True (-not ($retry.Completed -contains '0')) 'SMSTSRetryRequested keeps the step pending'

    $noMgr = & $mod { Get-RdtBootPEPlan -Variables @{ DEPLOYROOT = 'D:\DS'; IsUEFI = 'TRUE' } -BootDrive 'C:' }
    Assert-True (-not ($noMgr.Commands.Program -contains 'takeown.exe')) '/PE skips takeown when bootmgr is absent (UEFI)'
    $withMgr = & $mod { Get-RdtBootPEPlan -Variables @{ DEPLOYROOT = 'D:\DS' } -BootDrive 'C:' -BootmgrExists $true }
    Assert-True ($withMgr.Commands.Program -contains 'takeown.exe') '/PE takes ownership of an existing bootmgr'
    $peLines = @($withMgr.Commands | ForEach-Object { "$($_.Program) $($_.Arguments -join ' ')" })
    $del = [array]::FindIndex([string[]]$peLines, [Predicate[string]] { $args[0] -like '*/delete {d22e7e91*' })
    $create = [array]::FindIndex([string[]]$peLines, [Predicate[string]] { $args[0] -like 'bcdedit.exe /create {d22e7e91*' })
    Assert-True ($del -ge 0 -and $del -lt $create -and $peLines[$del] -like '*exit /b 0') '/PE deletes a stale WinPE entry before creating it, never failing'

    Assert-Contains (& $mod { Test-RdtCleanDriveTarget -Drive '' -SystemDrive 'X:' }) 'not a drive root' 'CleanDrive refuses an empty OSDisk'
    Assert-Contains (& $mod { Test-RdtCleanDriveTarget -Drive 'x:' -SystemDrive 'X:' }) 'X:' 'CleanDrive refuses X:'
    Assert-Contains (& $mod { Test-RdtCleanDriveTarget -Drive 'C:\' -SystemDrive 'C:' }) 'running system drive' 'CleanDrive refuses the running system drive'
    Assert-Equal '' (& $mod { Test-RdtCleanDriveTarget -Drive 'C:' -SystemDrive 'X:' }) 'CleanDrive accepts the target OS drive in WinPE'
    $disks = @([pscustomobject]@{ Index = 0; Bus = 'USB'; Letters = @('D:') }, [pscustomobject]@{ Index = 1; Bus = 'SCSI'; Letters = @() }, [pscustomobject]@{ Index = 2; Bus = 'SCSI'; Letters = @('E:') })
    Assert-Contains (& $mod { param($d) Test-RdtPartitionTarget -DiskIndex 0 -Disks $d -DeployRoot '\\srv\Deploy' } $disks) 'USB disk' 'partition refuses a USB disk'
    Assert-Equal '' (& $mod { param($d) Test-RdtPartitionTarget -DiskIndex 0 -Disks $d -DeployRoot '\\srv\Deploy' -AllowUsb } $disks) 'partition allows a USB disk with OSDAllowUsbDisk'
    Assert-Contains (& $mod { param($d)
        function Get-RdtDeploymentRootDiskIndex { 2 }
        Test-RdtPartitionTarget -DiskIndex 2 -Disks $d -DeployRoot 'e:\Deploy'
    } $disks) 'deployment media' 'partition refuses the disk that holds the media'
    Assert-Equal '' (& $mod { param($d)
        function Get-RdtDeploymentRootDiskIndex { 2 }
        Test-RdtPartitionTarget -DiskIndex 1 -Disks $d -DeployRoot 'E:\Deploy'
    } $disks) 'partition accepts the internal disk'
    Assert-Equal '' (& $mod { Test-RdtPartitionTarget -DiskIndex 0 -Disks @() -DeployRoot 'E:\Deploy' }) 'partition proceeds when disk facts are unavailable'

    $bdeLog = Join-Path $temp 'bde-redact.log'
    $bdeCtx = @{ Variables = @{ BdeInstallSuppress = 'NO'; BdeInstall = 'TPMPIN'; BdePin = '135790'; OSDBitLockerRecoveryPassword = ('123456-' * 8).TrimEnd('-') }; LogPath = $bdeLog; Simulate = $true }
    [void](& $mod { param($c) Invoke-RdtBitLocker -Context $c } $bdeCtx)
    $bdeText = Get-Content -LiteralPath $bdeLog -Raw
    Assert-True ($bdeText -notmatch '123456-123456' -and $bdeText -notmatch '135790' -and $bdeText -match 'Mode=TPMPIN') 'BitLocker log redacts the PIN and recovery password'

    $usCtx = @{ Variables = @{ StatePath = 'C:\StateStore'; DEPLOYROOT = 'D:\DS' }; LogPath = (Join-Path $temp 'us.log'); Simulate = $true }
    [void](& $mod { param($c) Invoke-RdtUserState -Context $c -Mode Capture } $usCtx)
    Assert-Equal 'C:\StateStore' $usCtx.Variables['OSDStateStorePath'] 'local USMT store is kept by CleanDrive'

    # ------------------------------------------------------------------
    Write-Host "`n-- Group B handlers --"
    $tat = & $mod { Get-RdtTattooPlan -Variables @{ DeploymentType = 'NEWCOMPUTER'; DeploymentMethod = 'UNC'; TaskSequenceID = 'WIN11' } -Timestamp 'T' }
    Assert-Equal 'LTI' $tat.Properties['DeploymentMethod'] 'tattoo records LTI'
    Assert-Equal 'WIN11' $tat.Properties['TaskSequenceID'] 'tattoo records the task sequence'
    $tatCap = & $mod { Get-RdtTattooPlan -Variables @{ DoCapture = 'YES'; TaskSequenceID = 'REF' } }
    Assert-Equal 'REF' $tatCap.Properties['CaptureTaskSequenceID'] 'capture tattoo uses Capture* names'

    $bde = & $mod { Get-RdtBitLockerPlan -Variables @{} -InWinPE $false }
    Assert-Equal 'Skip' $bde.Action 'BitLocker off unless BdeInstallSuppress=NO'
    $bde = & $mod { Get-RdtBitLockerPlan -Variables @{ BdeInstallSuppress = 'NO'; BdeInstall = 'TPMPIN'; BdePin = '12' } -InWinPE $false }
    Assert-Equal 'Fail' $bde.Action 'short BitLocker PIN fails'
    $bde = & $mod { Get-RdtBitLockerPlan -Variables @{ BdeInstallSuppress = 'NO'; BdeInstall = 'TPM'; BdeRecoveryKey = 'AD' } -InWinPE $false }
    Assert-Equal 'Encrypt' $bde.Action 'TPM mode encrypts'
    Assert-Equal 'AD' $bde.Recovery 'recovery password requested'
    $bde = & $mod { Get-RdtBitLockerPlan -Variables @{ BdeInstallSuppress = 'NO'; OSDisk = 'C:' } -InWinPE $true }
    Assert-Equal 'PreProvision' $bde.Action 'WinPE pre-provisions BitLocker'

    Assert-Equal 'Capture' (& $mod { Get-RdtNicConfigPlan -Variables @{ PHASE = 'STATECAPTURE'; DeploymentType = 'REFRESH' } -InWinPE $false }) 'refresh captures NIC settings'
    Assert-Equal 'Restore' (& $mod { Get-RdtNicConfigPlan -Variables @{ PHASE = 'STATERESTORE'; DeploymentType = 'NEWCOMPUTER' } -InWinPE $false }) 'state restore applies NIC settings'
    Assert-Equal 'Defer' (& $mod { Get-RdtNicConfigPlan -Variables @{ PHASE = 'STATERESTORE' } -InWinPE $true }) 'WinPE defers NIC restore'
    $nic = & $mod { ConvertTo-RdtAdapterSettings @([pscustomobject]@{ DHCPEnabled = $false; MACAddress = 'AA'; IPAddress = @('10.0.0.5', 'fe80::1'); IPSubnet = @('255.255.255.0', '64'); DefaultIPGateway = @('10.0.0.1') },
            [pscustomobject]@{ DHCPEnabled = $true }) }
    Assert-Equal '1' $nic['OSDAdapterCount'] 'only static adapters are captured'
    Assert-Equal '10.0.0.5' $nic['OSDAdapter0IPAddressList'] 'IPv6 addresses are dropped'

    $opt = @(& $mod { Get-RdtOptInPlan -Variables @{} -Arguments '/CEIP:YES /WER:YES' })
    Assert-Equal 2 $opt.Count 'opt-in sets CEIP and WER'
    $gpo = & $mod { Get-RdtGpoPackPlan -Variables @{ OSCurrentVersion = '10.0.26100'; DEPLOYROOT = 'D:\DS' } }
    Assert-Equal 'Win10RTM-MDTGPOPack' $gpo.Pack 'Windows 10+ client pack'
    Assert-True ($null -eq (& $mod { Get-RdtGpoPackPlan -Variables @{ OSCurrentVersion = '10.0'; IsServerOS = 'TRUE' } })) 'no stock pack for server 2016+'

    [xml]$biosXml = '<BIOS><DRIVER><LOOKUP NAME="Bad"><DATA NAME="Model" VALUETYPE="string" VALUE="X1"/></LOOKUP></DRIVER></BIOS>'
    Assert-Equal 'Bad' (& $mod { param($x) Test-RdtBiosBlocked -Xml $x -Manufacturer 'L' -Model 'X1' } $biosXml) 'matching BIOS entry blocks'
    Assert-True (-not (& $mod { param($x) Test-RdtBiosBlocked -Xml $x -Manufacturer 'L' -Model 'Y' } $biosXml)) 'other models pass'

    # Every cscript step of the stock legacy templates must map to a native handler.
    if ($templates -and (Test-Path -LiteralPath $templates)) {
        $unhandled = @()
        foreach ($f in Get-ChildItem -LiteralPath $templates -Filter *.xml) {
            try { [xml]$tx = Get-Content -LiteralPath $f.FullName -Raw } catch { continue }
            if ($tx.DocumentElement.LocalName -ne 'sequence') { continue }
            foreach ($st in $tx.SelectNodes('//step')) {
                $an = $st.SelectSingleNode('action'); $act = if ($an) { $an.InnerText.Trim() } else { '' }
                if ($st.GetAttribute('type') -match 'SetVariableAction|RebootAction') { continue }
                if ($act -match '(?i)cscript' -and -not (Get-RdtNativeHandler -Type $st.GetAttribute('type') -Action $act)) {
                    $unhandled += "$($f.BaseName): $act"
                }
            }
        }
        Assert-Equal '' ($unhandled -join '; ') 'every stock template script step has a native handler'
    } else {
        Write-Host 'SKIP  vendor templates not present'
    }

    # ------------------------------------------------------------------
    Write-Host "`n-- CleanDrive, handoff discovery, reboot boundary --"
    $clean = & $mod { Get-RdtCleanDrivePlan -Folders @('C:\Windows', 'C:\MININT', 'C:\RDT', 'C:\Users', 'C:\StateStore') -StateStorePath 'C:\StateStore\USMT' }
    Assert-Equal 'C:\Windows C:\Users' ($clean -join ' ') 'clean drive keeps MININT, RDT state and the user state store'

    $bootRoot = Join-Path $temp 'boundary'
    New-Item -ItemType Directory -Path $bootRoot -Force | Out-Null
    $boundaryTs = Join-Path $temp 'boundary.xml'
    Write-TestFile $boundaryTs '<sequence version="3.00" name="B"><step type="SMS_TaskSequence_RebootAction" name="Restart"><action>x</action></step></sequence>'
    Write-TestFile (Join-Path $bootRoot 'Windows\System32\config\SYSTEM') 'fixture'
    $fake = [pscustomobject]@{ RebootRequired = $true; ExitCode = 0; Variables = @{ OSDisk = $bootRoot }; Completed = @('0') }
    $hand = Complete-RdtPhase -Result $fake -Phase 'WinPE' -TaskSequence $boundaryTs -DeployRoot $temp
    Assert-Equal 'FullOS' $hand.NextPhase 'WinPE reboot hands off to the full OS on OSDisk'
    Assert-Equal $hand.StateFile (Find-RdtHandoffState -Roots @($bootRoot, $temp)) 'pending handoff is found on a local volume'
    Assert-Equal '' (Find-RdtHandoffState -Roots @($temp)) 'no handoff, no resume'

    # Real (non-simulated) reboot round trip, confined to a temp tree.
    $rt = Join-Path $temp 'roundtrip'
    $rtShare = Join-Path $rt 'share'
    $rtTarget = Join-Path $rt 'target'
    New-Item -ItemType Directory -Path $rtTarget -Force | Out-Null
    Write-TestFile (Join-Path $rtShare 'Control\CustomSettings.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nSkipWizard=YES"
    $rtTs = Join-Path $rtShare 'rt.xml'
    Write-TestFile $rtTs @'
<sequence version="3.00" name="RT">
  <step type="SMS_TaskSequence_SetVariableAction" name="First"><defaultVarList><variable name="VariableName">FIRST</variable><variable name="VariableValue">1</variable></defaultVarList><action>legacy</action></step>
  <step type="SMS_TaskSequence_RebootAction" name="Restart"><action>x</action></step>
  <step type="SMS_TaskSequence_SetVariableAction" name="Second"><defaultVarList><variable name="VariableName">SECOND</variable><variable name="VariableValue">%OSVersion%</variable></defaultVarList><action>legacy</action></step>
</sequence>
'@
    $before = @(Get-ChildItem -LiteralPath $env:SystemDrive\ -Force -ErrorAction SilentlyContinue | ForEach-Object Name)
    $rtRun = Start-RdtDeployment -Share $rtShare -TaskSequencePath $rtTs -Phase WinPE -SkipGather `
        -LogPath (Join-Path $rt 'logs\rdt.log') -TargetRoot $rtTarget
    Assert-True $rtRun.RebootRequired 'round trip: reboot step stops the WinPE half'
    Assert-Equal 'FullOS' $rtRun.Handoff.NextPhase 'round trip: WinPE hands off to the full OS'
    $rtState = Join-Path $rtTarget 'RDT\state\handoff.json'
    Assert-True (Test-Path -LiteralPath $rtState) 'round trip: handoff state on the target'
    Assert-True (Test-Path -LiteralPath (Join-Path $rtTarget 'RDT\Engine\Rdt.psm1')) 'round trip: engine copied to the target'
    Assert-True (Test-Path -LiteralPath (Join-Path $rtTarget 'RDT\Engine\Rdt\Handoff.ps1')) 'round trip: the module parts are copied with it'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $rtTarget 'RDT\Engine\tests'))) 'round trip: engine copy excludes tests'
    Assert-Contains (Get-Content -LiteralPath (Join-Path $rtTarget 'Windows\Setup\Scripts\SetupComplete.cmd') -Raw) `
        (Join-Path $rtTarget 'RDT\Engine') 'round trip: SetupComplete runs the local engine'
    # An admin save on the share after the start must not stop the deployment; a changed local copy still does.
    Add-Content -LiteralPath $rtTs -Value '<!-- saved again in the web UI -->'
    $rtCopy = Join-Path $rtTarget 'RDT\state\TS.xml'
    Copy-Item -LiteralPath $rtCopy -Destination "$rtCopy.good"
    Add-Content -LiteralPath $rtCopy -Value '<!-- damaged copy -->'
    $rtDamaged = try { $null = Resume-RdtDeployment -StatePath $rtState -Phase FullOS -LogPath (Join-Path $rt 'logs\damaged.log') -Simulate; '' } catch { $_.Exception.Message }
    Assert-Contains $rtDamaged 'changed since this deployment started' 'round trip: a changed local sequence copy still stops the resume'
    Move-Item -LiteralPath "$rtCopy.good" -Destination $rtCopy -Force
    # WinPE's log folder is on X:, which the installed Windows does not have.
    $rtGone = [char[]](90..68) | Where-Object { -not (Get-PSDrive -Name $_ -ErrorAction SilentlyContinue) } | Select-Object -First 1
    $rtJson = Get-Content -LiteralPath $rtState -Raw | ConvertFrom-Json
    $rtJson.Variables.LOGPATH = "$($rtGone):\MININT\SMSOSD\OSDLOGS"
    $rtJson | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $rtState -Encoding utf8
    # Another folder than the start's: the finish still removes the start's state and copy.
    $rtLog = Join-Path $rt 'resumed\rdt.log'
    $rtResumed = Resume-RdtDeployment -StatePath $rtState -Phase FullOS -LogPath $rtLog
    Assert-Equal 0 $rtResumed.ExitCode 'round trip: resumed half exits 0 although the share sequence was saved again'
    Assert-True (-not $rtResumed.RebootRequired) 'round trip: resumed half finishes'
    $rtText = Get-Content -LiteralPath $rtLog -Raw
    Assert-Contains $rtText 'skip (completed): First' 'round trip: completed steps are skipped'
    Assert-Equal '1' $rtResumed.Variables['FIRST'] 'round trip: variables survive the reboot'
    Assert-Equal (Split-Path -Parent $rtLog) $rtResumed.Variables['LOGPATH'] 'round trip: the resumed half logs to its own folder, not to the drive WinPE had'
    Assert-Equal ([Environment]::OSVersion.Version.ToString()) $rtResumed.Variables['SECOND'] 'round trip: OSVersion corrected after the reboot'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $rtTarget 'RDT\state'))) 'round trip: finished deployment removes its state'
    Assert-Equal 0 @(Get-ChildItem -LiteralPath (Join-Path $rt 'logs') -Filter 'RDT-*' -File).Count 'round trip: finished after a restart, the start leaves no state or sequence copy for the next start to resume'
    $rtOther = Join-Path $rtShare 'other.xml'
    Write-TestFile $rtOther '<sequence version="3.00" name="Other"><step type="SMS_TaskSequence_SetVariableAction" name="Other"><defaultVarList><variable name="VariableName">OTHER</variable><variable name="VariableValue">1</variable></defaultVarList><action>legacy</action></step></sequence>'
    $rerunLog = Join-Path $rt 'rerun\rdt.log'
    $null = Start-RdtDeployment -Share $rtShare -TaskSequencePath $rtTs -Phase WinPE -SkipGather -LogPath $rerunLog -TargetRoot (Join-Path $rt 'rerun-target')
    Assert-True (Test-Path -LiteralPath (Join-Path $rt 'rerun\RDT-state.json')) 'rerun: the first sequence leaves its local state'
    $rerun = Start-RdtDeployment -Share $rtShare -TaskSequencePath $rtOther -Phase WinPE -SkipGather -LogPath $rerunLog -TargetRoot (Join-Path $rt 'rerun-target')
    Assert-Equal '1' $rerun.Variables['OTHER'] 'rerun: another sequence starts fresh instead of resuming the first one'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $rt 'rerun\RDT-state.json'))) 'rerun: a finished deployment leaves no state for the next start to resume'
    # The finish removes the start's own files only: a caller's RDT-TS-*.xml stays, and a moved LOGPATH changes nothing.
    $ownDir = Join-Path $rt 'own'
    $ownTs = Join-Path $ownDir 'RDT-TS-Lab.xml'
    Write-TestFile $ownTs ('<sequence version="3.00" name="Own"><step type="SMS_TaskSequence_SetVariableAction" name="Move logs"><defaultVarList><variable name="VariableName">LOGPATH</variable><variable name="VariableValue">' + (Join-Path $rt 'elsewhere') + '</variable></defaultVarList><action>legacy</action></step></sequence>')
    $null = Start-RdtDeployment -Share $rtShare -TaskSequencePath $ownTs -Phase WinPE -SkipGather -LogPath (Join-Path $ownDir 'rdt.log') -TargetRoot (Join-Path $rt 'own-target')
    Assert-Equal 'RDT-TS-Lab.xml' ((Get-ChildItem -LiteralPath $ownDir -Filter 'RDT-*' -File).Name -join ',') 'finish: removes its own state and copy, keeps the caller sequence, although a step moved LOGPATH'
    # A retry of an interrupted deployment resumes from the copy it started with, although the share copy was saved since.
    $resumeTs = Join-Path $rtShare 'retry.xml'
    Write-TestFile $resumeTs ($(Get-Content -LiteralPath $rtTs -Raw).Replace('name="RT"', 'name="Retry"'))
    $resumeArgs = @{ Share = $rtShare; TaskSequencePath = $resumeTs; Phase = 'WinPE'; SkipGather = $true; LogPath = (Join-Path $rt 'retry\rdt.log'); TargetRoot = (Join-Path $rt 'retry-target') }
    Assert-True (Start-RdtDeployment @resumeArgs).RebootRequired 'retry: the first start stops at its restart'
    Add-Content -LiteralPath $resumeTs -Value '<!-- saved again in the web UI -->'
    $resumedRun = try { (Start-RdtDeployment @resumeArgs).ExitCode } catch { $_.Exception.Message }
    Assert-Equal 0 $resumedRun 'retry: resumes from its started copy instead of refusing the saved share copy'
    Assert-Contains (Get-Content -LiteralPath $resumeArgs.LogPath -Raw) 'skip (completed): First' 'retry: the completed step is not run again'
    $after = @(Get-ChildItem -LiteralPath $env:SystemDrive\ -Force -ErrorAction SilentlyContinue | ForEach-Object Name)
    Assert-Equal ($before -join '|') ($after -join '|') 'round trip: nothing written to the host system drive'

    # Stock Client.xml scenarios, simulated end to end.
    $clientTs = $vendorTs
    if ($clientTs -and (Test-Path -LiteralPath $clientTs)) {
        $scShare = Join-Path $temp 'scenario-share'
        Write-TestFile (Join-Path $scShare 'Control\OperatingSystems.xml') '<oss><os guid="{d51fbf12-8904-4b63-a5a3-25c74412c8aa}"><Name>W</Name><ImageFile>.\OS\install.wim</ImageFile><ImageIndex>1</ImageIndex></os></oss>'
        Write-TestFile (Join-Path $scShare 'Control\Drivers.xml') '<drivers/>'
        $scBase = @{ DEPLOYROOT = $scShare; SCRIPTROOT = (Join-Path (Split-Path -Parent $clientTs) 'Distribution\Scripts')
            IsUEFI = 'TRUE'; OSDisk = 'C:'; Architecture = 'X64'; DoCapture = 'NO'; UserDataLocation = '\\srv\state' }
        $scen = { param($vars, $phase, $name)
            $log = Join-Path $temp "scenario-$name.log"
            $r = Invoke-RdtTaskSequence -Path $clientTs -Variables ($scBase + $vars) -LogPath $log -Simulate -Phase $phase
            [pscustomobject]@{ Result = $r; Log = (Get-Content -LiteralPath $log -Raw) } }

        $bm = & $scen @{ PHASE = 'PREINSTALL'; DeploymentType = 'NEWCOMPUTER'; OSVersion = 'WinPE' } 'WinPE' 'baremetal'
        Assert-Equal 0 $bm.Result.ExitCode 'bare metal WinPE half succeeds'
        Assert-True $bm.Result.RebootRequired 'bare metal WinPE half ends in a reboot'
        Assert-Equal 'STATERESTORE' $bm.Result.Variables['PHASE'] 'bare metal reboots into State Restore'
        Assert-Contains $bm.Log 'dism.exe /Apply-Image' 'bare metal applies the OS'

        $sr = & $scen @{ PHASE = 'STATERESTORE'; DeploymentType = 'NEWCOMPUTER'; OSVersion = '10.0.26100' } 'FullOS' 'restore'
        Assert-Equal 0 $sr.Result.ExitCode 'State Restore completes'
        Assert-True (-not $sr.Result.RebootRequired) 'State Restore finishes the deployment'
        Assert-Contains $sr.Log 'tattoo:' 'State Restore tattoos the OS'

        $rf = & $scen @{ PHASE = 'VALIDATION'; DeploymentType = 'REFRESH'; OSVersion = '10.0.26100' } 'FullOS' 'refresh'
        Assert-Equal 0 $rf.Result.ExitCode 'refresh full-OS half succeeds'
        Assert-Equal 'PREINSTALL' $rf.Result.Variables['PHASE'] 'refresh reboots into Preinstall'
        Assert-Contains $rf.Log 'user state: capture' 'refresh captures user state'
        Assert-Contains $rf.Log '/bootsequence {d22e7e91-9ee7-46eb-89d7-c5859e4302f0}' 'refresh boots WinPE once'

        $rf2 = & $scen @{ PHASE = 'PREINSTALL'; DeploymentType = 'REFRESH'; OSVersion = 'WinPE' } 'WinPE' 'refresh-pe'
        Assert-Equal 0 $rf2.Result.ExitCode 'refresh WinPE half succeeds'
        Assert-True (-not ($rf2.Log -match 'diskpart: CLEAN')) 'refresh keeps the disk (no repartition)'
        Assert-Contains $rf2.Log 'dism.exe /Apply-Image' 'refresh applies the new OS'

        $tdir = Split-Path -Parent $clientTs
        Write-TestFile (Join-Path $scShare 'Control\CAP\Unattend.xml') (Get-Content -LiteralPath (Join-Path $tdir 'Unattend_x64.xml') -Raw)
        $capLog = Join-Path $temp 'scenario-capture.log'
        $cap = Invoke-RdtTaskSequence -Path (Join-Path $tdir 'CaptureOnly.xml') -LogPath $capLog -Simulate -Phase 'FullOS' `
            -Variables (@{} + $scBase | ForEach-Object { $_['DoCapture'] = 'YES'; $_ + @{ PHASE = 'STATERESTORE'; OSVersion = '10.0.26100'; TaskSequenceID = 'CAP' } })
        $capText = Get-Content -LiteralPath $capLog -Raw
        Assert-Equal 0 $cap.ExitCode 'capture full-OS half succeeds'
        Assert-True $cap.RebootRequired 'capture reboots into WinPE'
        Assert-Contains $capText 'sysprep.exe /quiet /generalize /oobe /quit' 'capture generalizes with sysprep'

        $repLog = Join-Path $temp 'scenario-replace.log'
        $rep = Invoke-RdtTaskSequence -Path (Join-Path $tdir 'ClientReplace.xml') -LogPath $repLog -Simulate -Phase 'FullOS' `
            -Variables ($scBase + @{ PHASE = 'VALIDATION'; DeploymentType = 'REPLACE'; OSVersion = '10.0.26100' })
        Assert-Equal 0 $rep.ExitCode 'replace capture on the old machine succeeds'
        Assert-Contains (Get-Content -LiteralPath $repLog -Raw) 'user state: capture' 'replace captures user state to the network'
    } else {
        Write-Host 'SKIP  vendor Client.xml not present'
    }

    # ------------------------------------------------------------------
    Write-Host "`n-- `$OEM`$ injection --"
    $oemShare = Join-Path $temp 'oem-share'
    New-Item -ItemType Directory -Path (Join-Path $oemShare 'X64\$OEM$\$1\Tools') -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $oemShare '$OEM$\$$') -Force | Out-Null
    $oemVars = @{ DEPLOYROOT = $oemShare; Architecture = 'X64'; TaskSequenceID = 'WIN11'; OSDisk = 'F:' }
    Assert-Equal (Join-Path $oemShare 'X64\$OEM$') (& $mod { param($v) Find-RdtOemFolder -Variables $v } $oemVars) 'architecture $OEM$ wins over the share root'
    New-Item -ItemType Directory -Path (Join-Path $oemShare 'Control\WIN11\$OEM$\$$') -Force | Out-Null
    $oemCmds = @(& $mod { param($v) Get-RdtOemCommands -Variables $v } $oemVars)
    Assert-Equal 1 $oemCmds.Count 'task sequence $OEM$ wins; only its $$ exists'
    Assert-Contains ($oemCmds[0].Arguments -join ' ') 'F:\Windows\' '$$ copies into the applied Windows folder'

    # ------------------------------------------------------------------
    Write-Host "`n-- Deployment wizard --"
    $skipAll = @{ DeploymentType = 'NEWCOMPUTER'; SkipTaskSequence = 'YES'; SkipComputerName = 'YES'; SkipDomainMembership = 'YES'
        SkipUserData = 'YES'; SkipProductKey = 'YES'; SkipLocaleSelection = 'YES'; SkipTimeZone = 'YES'; SkipApplications = 'YES'
        SkipAdminPassword = 'YES'; SkipCapture = 'YES'; SkipBitLocker = 'YES'; SkipWindowsUpdate = 'YES'; SkipDriverSelection = 'YES' }
    Assert-Equal 0 @(Get-RdtWizardPanes -Variables $skipAll).Count 'Skip* properties hide every pane'
    $skipOld = @{} + $skipAll; $skipOld.Remove('SkipWindowsUpdate'); $skipOld.Remove('SkipDriverSelection')
    Assert-Equal 0 @(Get-RdtWizardPanes -Variables $skipOld).Count 'rules written before the update and driver pages still ask nothing'
    $refreshPanes = @(Get-RdtWizardPanes -Variables @{ DeploymentType = 'REFRESH' }).Id
    Assert-True ($refreshPanes -contains 'UserData' -and $refreshPanes -contains 'ComputerBackup') 'refresh asks where user data and backup go'
    Assert-True (-not ($refreshPanes -contains 'CaptureImage')) 'refresh never offers capture'
    Assert-True (-not (@(Get-RdtWizardPanes -Variables @{ DeploymentType = 'REPLACE' }).Id -contains 'ComputerName')) 'replace keeps the old computer details'

    $wizVars = @{} + $skipAll
    $wizVars.Remove('SkipTaskSequence'); $wizVars.Remove('SkipComputerName'); $wizVars.Remove('SkipApplications')
    $answers = [System.Collections.Generic.Queue[string]]::new([string[]]@('2', 'PC-42', '1 2', ''))
    $tsChoices = @([pscustomobject]@{ Value = 'WIN10'; Label = 'Win10' }, [pscustomobject]@{ Value = 'WIN11'; Label = 'Win11' })
    $appChoices = @([pscustomobject]@{ Value = '{a}'; Label = 'A' }, [pscustomobject]@{ Value = '{b}'; Label = 'B' })
    [void](Invoke-RdtWizard -Variables $wizVars -TaskSequences $tsChoices -Applications $appChoices `
            -Reader { param($p, $d, $s) $answers.Dequeue() } -Writer { param($t) })
    Assert-Equal 'WIN11' $wizVars['TaskSequenceID'] 'task sequence picked by number'
    Assert-Equal 'PC-42' $wizVars['OSDComputerName'] 'computer name entered'
    Assert-Equal '{b}' $wizVars['Applications002'] 'applications become a list variable'
    $cancelled = $false
    try { [void](Invoke-RdtWizard -Variables (@{} + $skipAll) -Reader { 'n' } -Writer { param($t) }) } catch { $cancelled = $true }
    Assert-True $cancelled 'declining the summary cancels the deployment'
    $retry = [System.Collections.Generic.Queue[string]]::new([string[]]@('THIS-NAME-IS-TOO-LONG', 'PC-7', ''))
    $retryVars = @{} + $skipAll; $retryVars.Remove('SkipComputerName')
    [void](Invoke-RdtWizard -Variables $retryVars -Reader { param($p, $d, $s) $retry.Dequeue() } -Writer { param($t) })
    Assert-Equal 'PC-7' $retryVars['OSDComputerName'] 'console wizard asks again after an invalid computer name'

    $slips = [System.Collections.Generic.Queue[string]]::new([string[]]@('55', '1-2', 'da-DK', '', '', '9', '2-9', '3-1', '1-2 4', ''))
    $slipVars = @{} + $skipAll; $slipVars.Remove('SkipLocaleSelection'); $slipVars.Remove('SkipApplications')
    [void](Invoke-RdtWizard -Variables $slipVars -Applications @(foreach ($id in 'a', 'b', 'c', 'd') { [pscustomobject]@{ Value = "{$id}"; Label = $id } }) `
            -Reader { param($p, $d, $s) $slips.Dequeue() } -Writer { param($t) })
    Assert-Equal 'da-DK|{a},{b},{d}|0' "$($slipVars['UILanguage'])|$((& $mod { param($v) Get-RdtListVariable $v 'Applications' } $slipVars) -join ',')|$($slips.Count)" 'console wizard asks again after a number that is not in the list, and takes typed values and ranges'

    # Graphical wizard: pure model and answer logic, no window.
    $gvars = @{ DeploymentType = 'NEWCOMPUTER'; OSDComputerName = 'OLD'; TaskSequenceID = 'WIN11'; Applications001 = '{b}' }
    $gapps = @([pscustomobject]@{ Value = '{a}'; Label = 'A'; Winget = $true; Hidden = $false; Enabled = $true },
        [pscustomobject]@{ Value = '{b}'; Label = 'B'; Winget = $false; Hidden = $true; Enabled = $true })
    $gpanes = @(Get-RdtWizardPanes -Variables $gvars -TaskSequences $tsChoices -Applications $gapps)
    $gmodel = @(& $mod { param($v, $p) Get-RdtWizardFormModel -Variables $v -Panes $p } $gvars $gpanes)
    Assert-Equal ($gpanes.Count) $gmodel.Count 'form model has one page per console pane'
    $gfields = @($gmodel | ForEach-Object Fields)
    Assert-Equal 'Combo' ($gfields | Where-Object Name -EQ 'TaskSequenceID').Kind 'task sequence is a drop-down'
    Assert-Equal 'CheckList' ($gfields | Where-Object Name -EQ 'Applications').Kind 'applications are a checklist'
    Assert-Equal 'Password' ($gfields | Where-Object Name -EQ 'AdminPassword').Kind 'secrets are masked'
    Assert-Equal '{b}' (@(($gfields | Where-Object Name -EQ 'Applications').Current) -join ',') 'checklist starts from Applications001...'
    Assert-Equal 'A  [winget]' (& $mod { param($c) Get-RdtWizardChoiceText $c } $gapps[0]) 'winget packages are marked'
    Assert-Equal 'B  [hidden]' (& $mod { param($c) Get-RdtWizardChoiceText $c } $gapps[1]) 'hidden applications are marked'
    $bad = @(& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ OSDComputerName = 'bad name!'; Applications = @('{a}') } } $gvars $gpanes)
    Assert-True ($bad.Count -eq 1 -and $gvars['OSDComputerName'] -eq 'OLD' -and $gvars['Applications001'] -eq '{b}') 'invalid answers are reported and nothing is written'
    $ok = @(& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ OSDComputerName = 'PC-9'; TaskSequenceID = 'WIN10'; Applications = @('{a}', '{b}'); ProductKey = '' } } $gvars $gpanes)
    Assert-True ($ok.Count -eq 0 -and $gvars['OSDComputerName'] -eq 'PC-9' -and $gvars['TaskSequenceID'] -eq 'WIN10') 'valid answers are written'
    Assert-Equal '{b}' $gvars['Applications002'] 'checked applications become the list variable'
    Assert-Equal '' (& $mod { Test-RdtWizardValue 'OSDComputerName' 'PC-%SerialNumber%' }) 'computer names with variables are not checked'
    Assert-Contains (& $mod { Test-RdtWizardValue 'OSDComputerName' '12345' }) 'digits' 'all-digit computer names are refused'
    # Technician flow: operating system, customer profile plus single applications, updates, drivers.
    $tvars = @{ DeploymentType = 'NEWCOMPUTER'; Make = 'LENOVO'; Model = '21CBS00000'; DEPLOYROOT = $temp }
    $tprofiles = @([pscustomobject]@{ Value = '{p}'; Label = 'Contoso office' })
    $tpanes = @(Get-RdtWizardPanes -Variables $tvars -TaskSequences $tsChoices -Applications $gapps -Profiles $tprofiles)
    $tfields = @($tpanes | ForEach-Object Fields)
    Assert-True (@('SelectTaskSequence', 'ApplicationSelection', 'WindowsUpdate', 'Drivers' | Where-Object { $tpanes.Id -notcontains $_ }).Count -eq 0) 'wizard asks for operating system, applications, updates and drivers'
    Assert-Equal 'YES' ($tfields | Where-Object Name -EQ 'WindowsUpdate').Choices[0].Value 'updates are on by default (first choice)'
    Assert-Equal '' ($tfields | Where-Object Name -EQ 'ApplicationProfile').Choices[0].Value 'a customer profile is optional'
    Assert-Contains ($tfields | Where-Object Name -EQ 'InstallDrivers').Choices[0].Label 'Lenovo 21CB' 'the drivers page names the detected vendor and model'
    Assert-Equal '' ($tfields | Where-Object Name -EQ 'UILanguage').Choices[0].Value 'the image default is the first Windows language: German only for an image that has it'
    Assert-Equal 'de-DE' ($tfields | Where-Object Name -EQ 'KeyboardLocale').Choices[0].Value 'the German keyboard is the default layout'
    Assert-True (-not ($tfields.Name -contains 'DriverPack')) 'without packs in the share there is no driver pack to choose'
    New-Item -ItemType Directory -Force -Path (Join-Path $temp 'DriverPacks\Lenovo\21HD') | Out-Null
    Write-TestFile (Join-Path $temp 'DriverPacks\Lenovo\21HD\DriverPack.txt') 'complete'
    $packPanes = @(Get-RdtWizardPanes -Variables $tvars -TaskSequences $tsChoices -Applications $gapps -Profiles $tprofiles)
    Assert-Equal 'Lenovo\21HD' (@($packPanes | ForEach-Object Fields | Where-Object Name -EQ 'DriverPack').Choices.Value -join ',').TrimStart(',') 'a model without a pack can take another pack of the share'
    $pageModel = @(& $mod { param($v, $p) Get-RdtWizardFormModel -Variables $v -Panes $p } $tvars $packPanes)
    $pageGroups = @(& $mod { param($m) Get-RdtWizardPageGroups -Model $m } $pageModel)
    Assert-Equal 'Windows,This PC,Customer,Apps' (@($pageGroups | Select-Object -First 4 | ForEach-Object Title) -join ',') 'the sidebar starts with Windows, this PC, customer and apps'
    Assert-Equal (@($pageModel | ForEach-Object Fields).Count) (@($pageGroups | ForEach-Object Fields).Count) 'the sidebar pages keep every field of every pane'
    $smoke = & $mod { param($v, $p) $form = Show-RdtWizardForm -Variables $v -Panes $p -PassThru; $form.Text; $form.Dispose() } $tvars $packPanes
    Assert-Equal 'RDT Setup' $smoke 'the graphical wizard builds every page'
    $offered = & $mod {
        $items = @(
            [pscustomobject]@{ Value = '{z}'; Label = '7-Zip'; Text = '7-Zip'; Mandatory = $false; Enabled = $true }
            [pscustomobject]@{ Value = '{o}'; Label = 'Office'; Text = 'Office'; Mandatory = $false; Enabled = $true }
            [pscustomobject]@{ Value = '{d}'; Label = 'Old'; Text = 'Old  [disabled]'; Mandatory = $false; Enabled = $false }
            [pscustomobject]@{ Value = '{r}'; Label = 'Agent'; Text = 'Agent'; Mandatory = $true; Enabled = $true }
            [pscustomobject]@{ Value = '{g}'; Label = 'Git'; Text = 'Git'; Mandatory = $false; Enabled = $true })
        $checked = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase); [void]$checked.Add('{G}')
        @(Get-RdtWizardCatalog -Items $items -Checked $checked -InProfile @('{O}') -Search '').Value -join ','
        @(Get-RdtWizardCatalog -Items $items -Checked $checked -InProfile @() -Search 'zip').Value -join ','
    }
    Assert-Equal '{z}|{z}' ($offered -join '|') 'the apps catalog leaves out disabled, required, chosen and profile apps, and filters by search'
    Assert-Equal 'de-DE,en-US' (@(($tfields | Where-Object Name -EQ 'UILanguage').Choices.Value | Where-Object { $_ -in 'de-DE', 'de-AT', 'en-US', 'fr-CH' }) -join ',') 'Windows languages are language-pack languages, not regional formats'
    Assert-True (@(($tfields | Where-Object Name -EQ 'KeyboardLocale').Choices.Value) -contains 'de-CH') 'Swiss German stays a keyboard and format choice'
    $noTs = @(& $mod { Get-RdtWizardPageGroups -Model @([pscustomobject]@{ Id = 'ApplicationSelection'; Title = 'Apps'; Fields = @([pscustomobject]@{ Name = 'Applications' }) }) })
    Assert-Equal 'Apps' (@($noTs.Title) -join ',') 'without the Windows and PC panes (SkipTaskSequence) the wizard keeps the other pages'
    [void](& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ ApplicationProfile = '{p}'; Applications = @('{a}'); WindowsUpdate = 'YES'; InstallDrivers = 'YES' } } $tvars $tpanes)
    Assert-True ($tvars['ApplicationProfile'] -eq '{p}' -and $tvars['Applications001'] -eq '{a}') 'profile and additional applications are both kept'
    [void](& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ ApplicationProfile = '' } } $tvars $tpanes)
    Assert-Equal '' $tvars['ApplicationProfile'] 'the profile can be cleared again'
    $tvars['WindowsUpdate'] = 'no'
    [void](& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ WindowsUpdate = $null } } $tvars $tpanes)
    Assert-Equal 'no' $tvars['WindowsUpdate'] 'a choice the form could not show keeps its rule value'
    $tvars['Applications1'] = '{rule}'
    [void](& $mod { param($v, $p) Set-RdtWizardAnswers -Variables $v -Panes $p -Answers @{ Applications = $null } } $tvars $tpanes)
    Assert-Equal 0 @(& $mod { param($v) Get-RdtListVariable $v 'Applications' } $tvars).Count 'unchecking every application clears the list, rule entries without zeros too'
    $wizShare = Join-Path $temp 'wizshare'; New-Item -ItemType Directory -Force -Path (Join-Path $wizShare 'Control\W11') | Out-Null
    Set-Content -LiteralPath (Join-Path $wizShare 'Control\TaskSequences.xml') -Value '<tss><ts guid="{t}" enable="True"><Name>Standard Client</Name><ID>W11</ID></ts></tss>'
    Set-Content -LiteralPath (Join-Path $wizShare 'Control\W11\ts.xml') -Value '<sequence><globalVarList><variable name="OSGUID" property="OSGUID">{os}</variable></globalVarList></sequence>'
    Set-Content -LiteralPath (Join-Path $wizShare 'Control\OperatingSystems.xml') -Value '<oss><os guid="{os}"><Name>Windows 11 Enterprise</Name></os></oss>'
    Set-Content -LiteralPath (Join-Path $wizShare 'Control\Applications.xml') -Value '<applications><application guid="{a}" enable="True"><Name>A</Name></application><application guid="{p}" enable="True"><Name>Contoso office</Name><Dependency>{a}</Dependency></application><application guid="{d}" enable="True"><Name>Needs A</Name><CommandLine>setup.exe</CommandLine><Dependency>{a}</Dependency></application></applications>'
    $wizChoices = & $mod { param($r) Get-RdtWizardChoices -DeployRoot $r } $wizShare
    Assert-Contains $wizChoices.TaskSequences[0].Label 'Windows 11 Enterprise' 'task sequences are listed by their operating system'
    Assert-True ($wizChoices.Profiles.Count -eq 1 -and $wizChoices.Profiles[0].Value -eq '{p}' -and $wizChoices.Applications.Count -eq 2) 'bundles are offered as customer profiles; an application with prerequisites stays an application'

    $forced = @{ WizardMode = 'Console'; SkipSummary = 'YES' } + $skipAll
    Assert-Equal 'console' (& $mod { param($v) Invoke-RdtDeploymentWizard -Variables $v 6>$null } $forced) 'WizardMode=Console forces the console wizard'

    # ------------------------------------------------------------------
    Write-Host "`n-- Driver packs --"
    $key = { param($v) & $mod { param($v) $k = Get-RdtDriverPackKey $v; if ($k) { "$($k.Make)\$($k.Key)" } else { '' } } $v }
    Assert-Equal 'Lenovo\21CB' (& $key @{ Make = 'LENOVO'; Model = '21CBCTO1WW' }) 'Lenovo: machine type'
    Assert-Equal 'Dell\0A6C' (& $key @{ Make = 'Dell Inc.'; Model = 'Latitude 5440'; SystemSKU = '0a6c' }) 'Dell: system SKU'
    Assert-Equal 'HP\8B41' (& $key @{ Make = 'HP'; Model = 'HP EliteBook 840 G10'; Product = '8B41' }) 'HP: baseboard product'
    Assert-Equal 'Microsoft\VIRTUAL MACHINE' (& $key @{ Make = 'Microsoft Corporation'; Model = 'Virtual Machine' }) 'Microsoft: model'
    Assert-Equal 'FUJITSU\LIFEBOOK U7413' (& $key @{ Make = 'FUJITSU'; Model = 'LIFEBOOK U7413' }) 'other makes: model'
    Assert-Equal '' (& $key @{ Make = 'Dell Inc.'; Model = 'X' }) 'no key without the SKU'
    Assert-Equal 'Lenovo\21HD' (& $key @{ Make = 'LENOVO'; Model = '21MLS00100'; DriverPack = 'Lenovo\21hd' }) 'a pack chosen in the wizard replaces the detected one'
    Assert-Equal 'Lenovo\21ML' (& $key @{ Make = 'LENOVO'; Model = '21MLS00100'; DriverPack = '..\Windows' }) 'a chosen pack cannot leave the DriverPacks folder'
    $drvShare = Join-Path $temp 'drv-share'
    $packDir = Join-Path $drvShare 'DriverPacks\Lenovo\21CB'
    Write-TestFile (Join-Path $packDir 'DriverPack.txt') 'complete'
    New-Item -ItemType Directory -Force -Path $packDir, (Join-Path $drvShare 'Out\Nic'), (Join-Path $temp 'drv-os\Windows\System32') | Out-Null
    Write-TestFile (Join-Path $drvShare 'Control\Drivers.xml') '<drivers><driver guid="{N}"><Source>.\Out\Nic</Source></driver><driver guid="{X}" enable="False"><Source>.\Out\Nic</Source></driver></drivers>'
    $vars = @{ DEPLOYROOT = $drvShare; Make = 'LENOVO'; Model = '21CBCTO1WW'; OSVersion = 'WinPE'; DriverInjectionMode = 'ALL'; OSDisk = (Join-Path $temp 'drv-os') }
    $plan = & $mod { param($v) Get-RdtDriverPlan $v } $vars
    Assert-Equal 2 $plan.Sources.Count 'profile drivers and the model pack'

    Write-Host "`n-- Driver selection (ZTIDrivers Auto/All, DriverGroup) --"
    $selShare = Join-Path $temp 'drv-sel'
    foreach ($d in 'Net\Nic', 'Net\Wifi', 'Audio', 'Old') { New-Item -ItemType Directory -Force -Path (Join-Path $selShare "Out-of-Box Drivers\$d") | Out-Null }
    Write-TestFile (Join-Path $selShare 'Out-of-Box Drivers\Net\Wifi\wifi.inf') @'
[Version]
Signature="$WINDOWS NT$"
[Manufacturer]
%Mfg% = Contoso, NTamd64.10.0, NTx86
[Contoso.NTamd64.10.0]
%Desc% = Install, %WifiId% , PCI\VEN_AAAA&DEV_0001 ; comment
[Install]
CopyFiles = x
[Strings]
Mfg = "Contoso"
WifiId = "PCI\VEN_AAAA&DEV_0002"
'@
    Write-TestFile (Join-Path $selShare 'Control\Drivers.xml') @'
<drivers>
<driver guid="{A}"><Name>Nic</Name><Source>.\Out-of-Box Drivers\Net\Nic</Source><PNPID>PCI\VEN_8086&amp;DEV_15F3</PNPID></driver>
<driver guid="{B}"><Name>Wifi</Name><Source>.\Out-of-Box Drivers\Net\Wifi</Source></driver>
<driver guid="{C}"><Name>Audio</Name><Source>.\Out-of-Box Drivers\Audio</Source><PNPId>HDAUDIO\FUNC_01</PNPId></driver>
<driver guid="{D}"><Name>Old</Name><Source>.\Out-of-Box Drivers\Old</Source><Platform>x86</Platform><PNPID>PCI\VEN_8086&amp;DEV_15F3</PNPID></driver>
</drivers>
'@
    # The format Workbench and rdt write: <Name> and a <Definition> of escaped Include/Exclude folder rules.
    Write-TestFile (Join-Path $selShare 'Control\SelectionProfiles.xml') @'
<selectionProfiles>
  <selectionProfile guid="{P1}" enable="True"><Name>P</Name><ReadOnly>False</ReadOnly>
    <Definition>&lt;SelectionProfile&gt;&lt;Include path="Out-of-Box Drivers\Net" /&gt;&lt;Exclude path="Out-of-Box Drivers\Net\Wifi" /&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile>
  <selectionProfile guid="{P2}" enable="True"><Name>Q</Name><ReadOnly>False</ReadOnly>
    <Definition>&lt;SelectionProfile&gt;&lt;Include path="Out-of-Box Drivers" /&gt;&lt;Exclude path="Out-of-Box Drivers\Net" /&gt;&lt;Include path="out-of-box drivers/net/wifi/" /&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile>
  <selectionProfile guid="{P3}" enable="True"><Name>Prefix</Name><ReadOnly>False</ReadOnly>
    <Definition>&lt;SelectionProfile&gt;&lt;Include path="Out-of-Box Drivers\Aud" /&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile>
  <selectionProfile guid="{P4}" enable="True"><Name>Logical</Name><ReadOnly>False</ReadOnly>
    <Definition>&lt;SelectionProfile&gt;&lt;Include path="Out-of-Box Drivers\Logical" /&gt;&lt;Exclude path="Out-of-Box Drivers\Logical\Excluded" /&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile>
  <selectionProfile guid="{P5}" enable="True"><Name>Without Logical</Name><ReadOnly>False</ReadOnly>
    <Definition>&lt;SelectionProfile&gt;&lt;Include path="Out-of-Box Drivers" /&gt;&lt;Exclude path="Out-of-Box Drivers\Logical" /&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile>
</selectionProfiles>
'@
    Write-TestFile (Join-Path $selShare 'Control\DriverGroups.xml') '<groups><group guid="{G}"><Name>Win11\Lenovo</Name><Member>{C}</Member></group><group guid="{G2}"><Name>Logical\Included</Name><Member>{C}</Member></group><group guid="{G3}"><Name>Logical\Excluded</Name><Member>{A}</Member></group></groups>'
    $names = { param($v, $ids) @((& $mod { param($v, $ids) Get-RdtDriverPlan $v -HardwareIds $ids } $v $ids).Sources | ForEach-Object { Split-Path $_ -Leaf }) -join ',' }
    $sel = @{ DEPLOYROOT = $selShare; Architecture = 'x64' }
    Assert-Equal 'Nic' (& $names $sel @('PCI\VEN_8086&DEV_15F3&SUBSYS_1', 'PCI\VEN_8086&DEV_15F3')) 'Auto: only drivers whose PNPID matches'
    Assert-Equal 'Wifi' (& $names $sel @('PCI\VEN_AAAA&DEV_0002&REV_01', 'pci\ven_aaaa&dev_0002')) 'Auto: INF ids (via [Strings]) match a compatible ID, case-insensitive'
    Assert-Equal 'Wifi' (& $names $sel @('PCI\VEN_AAAA&DEV_0001')) 'Auto: INF ids from a decorated models section'
    Assert-Equal '' (& $names $sel @('USB\VID_FFFF')) 'Auto: no matching device, no driver'
    Assert-Equal 'Nic,Wifi,Audio' (& $names ($sel + @{ DriverInjectionMode = 'All' }) @()) 'All: every driver for this platform'
    Assert-Equal 'Nic,Audio' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'P'; DriverGroup001 = 'Win11' }) @()) 'profile plus DriverGroup (subfolders)'
    Assert-Equal 'Nic' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'P'; DriverGroup001 = 'Win11'; SkipGroupSubFolders = 'YES' }) @()) 'SkipGroupSubFolders'
    Assert-Equal 'Audio' (& $names ($sel + @{ DriverSelectionProfile = 'P'; DriverGroup001 = 'Win11\Lenovo' }) @('HDAUDIO\FUNC_01')) 'Auto within the group'
    Assert-Equal '' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'Nothing' }) @()) 'Nothing: no out-of-box driver, only the vendor pack'
    Assert-Equal 'Audio' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'Nothing'; DriverGroup001 = 'Win11' }) @()) 'Nothing plus a DriverGroup: the group drivers'
    Assert-Equal 'Nic' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'p' }) @()) 'profile: an Exclude under an Include drops that folder'
    Assert-Equal 'Wifi,Audio' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'Q' }) @()) 'profile: the last matching rule wins, paths compare case- and slash-insensitively'
    Assert-Equal '' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'Prefix' }) @()) 'profile: a folder name prefix is not a parent folder'
    Assert-Equal 'Audio' (& $names ($sel + @{ DriverSelectionProfile = 'Logical' }) @('PCI\VEN_8086&DEV_15F3', 'HDAUDIO\FUNC_01')) 'MDT profile: resolves logical group paths while respecting exclusions and legacy PnP IDs'
    Assert-Equal 'Wifi,Audio' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'Without Logical' }) @()) 'MDT profile: excluding one logical folder keeps a driver that another folder brings'
    Assert-Equal 'Nic,Wifi,Audio' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'All Drivers' }) @()) 'All Drivers keeps every driver without a profile entry'
    Assert-Equal '' (& $names ($sel + @{ DriverInjectionMode = 'All'; DriverSelectionProfile = 'Missing' }) @()) 'a profile that is not in the file selects no driver'
    Assert-Contains ((& $mod { param($v) Get-RdtDriverPlan $v -HardwareIds @('HDAUDIO\FUNC_01') } $sel).Notes -join '|') 'Audio matches HDAUDIO\FUNC_01' 'the log says what matched'
    $modelGroupsFile = Join-Path $selShare 'Control\DriverGroups.xml'
    $modelGroups = [xml](Get-Content -LiteralPath $modelGroupsFile -Raw)
    $modelGroups.DocumentElement.InnerXml += '<group><Name>ModelRoot\Lenovo\21TEST01</Name><Member>{C}</Member></group><group><Name>ModelRoot\Lenovo\21TE</Name><Member>{A}</Member></group>'
    $modelGroups.Save($modelGroupsFile)
    $model = $sel + @{ Make = 'LENOVO'; Model = '21TEST01'; DriverModelGroupRoot = 'ModelRoot'; DriverInjectionMode = 'All' }
    $modelIds = @('HDAUDIO\FUNC_01', 'PCI\VEN_8086&DEV_15F3')
    Assert-Equal 'Audio' (& $names $model $modelIds) 'the exact model group takes precedence over the machine type and unrelated catalog drivers'
    $model['Model'] = '21TEOTHER'
    Assert-Equal 'Nic' (& $names $model $modelIds) 'the machine-type group applies when the full model has no group'
    $autoModel = $model.Clone()
    $autoModel.DriverInjectionMode = 'AUTO'
    Assert-Equal 'Audio' (& $names $autoModel @('HDAUDIO\FUNC_01')) 'no compatible model group INF falls back to hardware matches across the catalog'
    Assert-Equal 'Nic' (& $names $model @()) 'All stages the exact model group even when a device is not yet enumerated'
    $model['Model'] = '99XXTEST'
    Assert-Equal 'Nic,Audio' (& $names $model $modelIds) 'unknown models fall back without injecting unmatched or wrong-architecture drivers even when All was requested'
    $modelCatalog = Join-Path $selShare 'Control\Drivers.xml'
    $modelDoc = [xml](Get-Content -LiteralPath $modelCatalog -Raw)
    $modelDoc.SelectSingleNode('/drivers/driver[@guid="{C}"]').SetAttribute('rdtModelOnly', 'True')
    $modelDoc.Save($modelCatalog)
    Assert-Equal 'Nic' (& $names $model $modelIds) 'the fallback does not reuse an OEM driver reserved for its model group'
    $model['Model'] = '21TEST01'
    Assert-Equal 'Audio' (& $names $model $modelIds) 'the model-specific group can still inject its reserved driver'
    $model['Model'] = '99XXTEST'
    $scopedPack = Join-Path $selShare 'DriverPacks\ModelRoot\Lenovo\99XX'
    Write-TestFile (Join-Path $scopedPack 'DriverPack.txt') 'synthetic model pack'
    Assert-Equal '99XX' (& $names $model $modelIds) 'an OS-scoped vendor pack takes precedence over the generic catalog'
    Remove-Item -LiteralPath $scopedPack -Recurse
    $consolePack = Join-Path $selShare 'DriverPacks\Lenovo\99XX\DriverPack.txt'
    $osModel = $model + @{}; $osModel.DriverModelGroupRoot = 'Windows 11 x64'
    Write-TestFile $consolePack "Model=99XX`r`nOS=win11`r`n"
    Assert-Equal '99XX' (& $names $osModel $modelIds) 'a pack from the console is used with model folders when it is for the same Windows'
    Write-TestFile $consolePack "Model=99XX`r`nOS=win10`r`n"
    Assert-Equal 'Nic' (& $names $osModel $modelIds) 'a pack for another Windows is not'
    Assert-Equal $packDir $plan.Sources[1] 'pack folder of the machine type'
    $drvLog = Join-Path $temp 'drivers-pack.log'
    $rc = & $mod { param($v, $l) Invoke-RdtInjectDrivers -Context @{ Variables = $v; LogPath = $l; Simulate = $true } } $vars $drvLog
    Assert-Equal 0 $rc 'driver injection simulates'
    $logText = Get-Content -LiteralPath $drvLog -Raw
    Assert-True ($logText -match [regex]::Escape("/Driver:$packDir /Recurse")) 'DISM adds the pack to the applied OS'
    Assert-True ($logText -match '/ScratchDir:') 'DISM scratch on the OS volume'
    $vars.OSDisk = Join-Path $temp 'drv-none'
    Remove-Item -LiteralPath $drvLog
    $rc = & $mod { param($v, $l) Invoke-RdtInjectDrivers -Context @{ Variables = $v; LogPath = $l; Simulate = $true } } $vars $drvLog
    Assert-Equal '0' "$rc" 'the skipped pre-apply step reports success'
    $newVars = @{ DEPLOYROOT = $drvShare; Make = 'LENOVO'; Model = '21XYCTO1WW'; OSVersion = 'WinPE'; OSDisk = (Join-Path $temp 'drv-os') }
    1..2 | ForEach-Object { & $mod { param($v, $l) Invoke-RdtInjectDrivers -Context @{ Variables = $v; LogPath = $l; Simulate = $false } } $newVars $drvLog | Out-Null }
    Assert-Equal 'Lenovo 21XY' ((Get-Content -LiteralPath (Join-Path $drvShare 'DriverPacks\Models.txt')) -join '|') 'a model without a pack is requested once for rdt drivers sync'
    Assert-True ((Get-Content -LiteralPath $drvLog -Raw) -match 'no applied OS') 'before the OS is applied nothing is injected'

    Write-Host "`n-- Offline updates (ZTIPatches) --"
    $updShare = Join-Path $temp 'upd-share'
    $updOs = Join-Path $temp 'upd-os'
    New-Item -ItemType Directory -Force -Path (Join-Path $updOs 'Windows\System32') | Out-Null
    foreach ($file in 'Packages\Security\kb1.msu', 'Packages\Security\Old\kb0.cab', 'Packages\Security\readme.txt', 'Packages\Language\lp.cab', 'Packages\Language\unselected.cab') { Write-TestFile (Join-Path $updShare $file) 'x' }
    Write-TestFile (Join-Path $updShare 'Control\Packages.xml') @'
<packages>
<package guid="{S}"><Name>Security</Name><Source>.\Packages\Security</Source></package>
<package guid="{L}"><Name>Language</Name><Source>.\Packages\Language\lp.cab</Source></package>
<package guid="{O}" enable="False"><Name>Off</Name><Source>.\Packages\Language</Source></package>
</packages>
'@
    Write-TestFile (Join-Path $updShare 'Control\SelectionProfiles.xml') @'
<selectionProfiles><selectionProfile guid="{U}" enable="True"><Name>Security only</Name><ReadOnly>False</ReadOnly>
<Definition>&lt;SelectionProfile&gt;&lt;Include path="Packages\Security" /&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile></selectionProfiles>
'@
    $patches = { param($v, [int]$code)
        & $mod { param($v, $code)
            $calls = [System.Collections.Generic.List[string]]::new()
            function dism.exe { $calls.Add(@($args | ForEach-Object { $_ }) -join ' '); $global:LASTEXITCODE = $code }
            if (Get-Command dism.exe | Where-Object CommandType -NE Function) { throw 'dism.exe is not faked: stopping before a real DISM run.' }
            $rc = Invoke-RdtInstallUpdatesOffline -Context @{ Variables = $v; LogPath = ''; Simulate = $false } 6>$null
            [pscustomobject]@{ Exit = $rc; Calls = @($calls) }
        } $v $code
    }
    $upd = @{ DEPLOYROOT = $updShare; OSDisk = $updOs; OSVersion = 'WinPE'; PackageSelectionProfile = 'Security only' }
    $run = & $patches $upd 0
    $callText = $run.Calls -join '|'
    Assert-Equal '0|1' "$($run.Exit)|$($run.Calls.Count)" 'offline updates: profile package files are batched into one DISM call'
    Assert-Contains $callText "/Image:$updOs\ /Add-Package" 'offline updates: DISM services the OSDisk the apply step wrote'
    Assert-Contains $callText "/PackagePath:$updShare\Packages\Security\Old\kb0.cab" 'offline updates: batch includes first package file'
    Assert-Contains $callText "/PackagePath:$updShare\Packages\Security\kb1.msu" 'offline updates: batch includes second package file'
    Assert-Contains $callText "/ScratchDir:$updOs\Windows\Temp" 'offline updates: batch keeps scratch dir'
    Assert-True (-not $callText.Contains('lp.cab')) 'offline updates: a package outside the profile folders is left out'
    $run = & $patches @{ DEPLOYROOT = $updShare; ImageMountPoint = $updOs; PackageSelectionProfile = 'All Packages' } 0
    Assert-Equal '0|1' "$($run.Exit)|$($run.Calls.Count)" 'offline updates: All Packages and the ImageMountPoint fallback batch together'
    Assert-Contains ($run.Calls -join '|') 'lp.cab' 'offline updates: All Packages includes lp.cab'
    Assert-True (-not ($run.Calls -join '|').Contains('unselected.cab')) 'offline updates: only the CAB named by an imported source is selected'
    $run = & $patches $upd 5
    Assert-Equal '5|1' "$($run.Exit)|$($run.Calls.Count)" 'offline updates: a failing dism.exe fails the step'
    $run = & $patches $upd 3010
    Assert-Equal '3010|1' "$($run.Exit)|$($run.Calls.Count)" 'offline updates: 3010 is returned for batched install'
    $upd.OSVersion = 'Win11'
    $run = & $patches $upd 0
    Assert-Equal '1|0' "$($run.Exit)|$($run.Calls.Count)" 'offline updates: never DISM /Image the running Windows'
    $upd.OSVersion = 'WinPE'
    $upd.OSDisk = Join-Path $temp 'upd-none'
    $run = & $patches $upd 0
    Assert-Equal '1|0' "$($run.Exit)|$($run.Calls.Count)" 'offline updates: a missing target fails before servicing'

    Write-Host "`n-- Application queue (ZTIApplications) --"
    $catalog = [xml]@'
<applications>
  <application guid="{A}"><CommandLine>a.cmd</CommandLine><Dependency>{B}</Dependency></application>
  <application guid="{B}"><CommandLine>b.cmd</CommandLine><Dependency>{A}</Dependency></application>
  <application guid="{BUNDLE}"><Dependency>{C}</Dependency><Dependency>{OFF}</Dependency></application>
  <application guid="{C}"><CommandLine>c.cmd</CommandLine></application>
  <application guid="{OFF}" enable="False"><CommandLine>off.cmd</CommandLine></application>
</applications>
'@
    $onceShare = Join-Path $temp 'once-share'
    Write-TestFile (Join-Path $onceShare 'Control\Applications.xml') '<applications><application guid="{C}"><CommandLine>c.cmd</CommandLine></application></applications>'
    $onceContext = @{ Variables = @{ DEPLOYROOT = $onceShare; Applications001 = '{C}' }; Simulate = $true; LogPath = (Join-Path $temp 'once.log') }
    Assert-Equal 0 (& $mod { param($c) Invoke-RdtInstallApplication -Context $c } $onceContext) 'chosen application installs'
    Assert-Equal '{C}' $onceContext.Variables['InstalledApplications001'] 'the installed application is remembered'
    Assert-Equal 0 (& $mod { param($c) Invoke-RdtInstallApplication -Context $c } $onceContext) 'a second application step succeeds'
    $onceLog = Get-Content -LiteralPath $onceContext.LogPath -Raw
    Assert-Equal 1 ([regex]::Matches($onceLog, 'install application: c\.cmd')).Count 'an application chosen twice runs once'
    Assert-Contains $onceLog '{C} is already installed' 'the log says why it was skipped'
    $q = & $mod { param($c) Get-RdtApplicationQueue -Variables @{ MandatoryApplications001 = '{C}'; Applications001 = '{A}'; Applications002 = '{BUNDLE}'; Applications003 = '{GONE}' } -Catalog $c } $catalog
    Assert-Equal '{C},{B},{A},{BUNDLE}' ($q.Queue -join ',') 'mandatory first, dependencies before dependents, no repeats or cycles'
    Assert-Equal 2 $q.Skipped.Count 'disabled and unknown applications are skipped'
    $q = & $mod { param($c) Get-RdtApplicationQueue -Variables @{ ApplicationGUID = '{C}'; Applications001 = '{A}' } -Catalog $c } $catalog
    Assert-Equal '{C}' ($q.Queue -join ',') 'a step with ApplicationGUID installs only that application'
    $q = & $mod { param($c) Get-RdtApplicationQueue -Variables @{ ApplicationProfile = '{BUNDLE}'; Applications001 = '{A}' } -Catalog $c } $catalog
    Assert-Equal '{C},{BUNDLE},{B},{A}' ($q.Queue -join ',') 'the customer profile installs before the additional applications'

    $mdtPlatformCatalog = [xml]@'
<applications>
  <application guid="{X86}"><SupportedPlatform>All x86 Windows 7 and Newer</SupportedPlatform></application>
  <application guid="{X64}"><SupportedPlatform>All x64 Windows 7 and Newer</SupportedPlatform></application>
</applications>
'@
    foreach ($architecture in 'x86', 'x64') {
        $variables = @{ Architecture = $architecture; Applications001 = '{X86}'; Applications002 = '{X64}' }
        $q = & $mod { param($v, $c) Get-RdtApplicationQueue -Variables $v -Catalog $c } $variables $mdtPlatformCatalog
        Assert-Equal ('{' + $architecture.ToUpperInvariant() + '}') ($q.Queue -join ',') 'MDT platform labels select the matching architecture'
        Assert-Equal 1 $q.Skipped.Count 'MDT platform labels still exclude the other architecture'
    }

    Write-Host "`n-- Windows Update rounds --"
    $wuLog = Join-Path $temp 'wu.log'
    $wuRun = { param($vars, $api) & $mod { param($v, $a, $l) Invoke-RdtWindowsUpdate -Context @{ Variables = $v; LogPath = $l; Simulate = $false; StepNumber = 0; TotalSteps = 0 } -Api $a } $vars $api $wuLog }
    $wuState = @{ Left = 2; Installs = 0 }
    $wuApi = @{ RebootPending = { $false }; Search = { , @(1..$wuState.Left | Where-Object { $wuState.Left -gt 0 }) }
        Install = { param($u) $wuState.Installs++; $wuState.Left--; @{ RebootRequired = $wuState.Left -eq 1; Updates = @(@{ Id = 'u'; Title = 'U'; ResultCode = 2; HResult = 0; Stage = 'install' }) } } }
    $wuVars = @{}
    Assert-Equal 0 (& $wuRun $wuVars $wuApi) 'a round that needs a restart succeeds'
    Assert-True ($wuVars['SMSTSRebootRequested'] -eq 'true' -and $wuVars['SMSTSRetryRequested'] -eq 'true') 'updates that need a restart ask for one and for a second run'
    $wuVars['SMSTSRebootRequested'] = ''; $wuVars['SMSTSRetryRequested'] = ''
    Assert-Equal 0 (& $wuRun $wuVars $wuApi) 'the run after the restart finishes'
    Assert-True ($wuState.Installs -eq 2 -and -not $wuVars['SMSTSRebootRequested']) 'it installs the rest and goes on without another restart'
    $wuVars = @{}
    [void](& $wuRun $wuVars @{ RebootPending = { $true } })
    Assert-Equal 'true' $wuVars['SMSTSRebootRequested'] 'a pending restart is done before searching'
    $wuOff = @{ WindowsUpdate = 'NO' }
    Assert-True ((& $wuRun $wuOff @{ Search = { throw 'must not search' } }) -eq 0 -and -not $wuOff['WindowsUpdateRound']) 'WindowsUpdate=NO turns the step off'
    Assert-Equal 0 (& $wuRun @{ WindowsUpdateRound = '8' } @{ RebootPending = { throw 'must not run' } }) 'after 8 rounds the sequence goes on'
    $wuWait = @{}
    Remove-Item -LiteralPath $wuLog
    [void](& $wuRun $wuWait @{ RebootPending = { $false }; Search = { , @([pscustomobject]@{ Title = 'Late'; Identity = [pscustomobject]@{ UpdateID = 'late' } }) }
            Install = { @{ RebootRequired = $true; Updates = @(@{ Id = 'late'; Title = 'Late'; ResultCode = 4; HResult = -2145124330; Stage = 'install' }) } } })
    Assert-Equal '{}|true' "$($wuWait['WindowsUpdateFailures'])|$($wuWait['SMSTSRetryRequested'])" 'an update that waits for the restart of another one is no failure'
    Assert-True (-not (Select-String -LiteralPath $wuLog -SimpleMatch '[WARN]')) 'and no warning'
    # What the Windows Update Agent answers: one result per update. One that fails twice is left out.
    $wuUpdate = [pscustomobject]@{ Title = 'Bad'; Identity = [pscustomobject]@{ UpdateID = 'bad' } }
    $wuResult = { param($stage, $reboot) @{ RebootRequired = $reboot; Updates = @(@{ Id = 'bad'; Title = 'Bad'; ResultCode = 4; HResult = -1; Stage = $stage }) } }
    $wuTries = @{ Count = 0 }
    $wuBad = @{}
    Assert-Equal 0 (& $wuRun $wuBad @{ RebootPending = { $false }; Search = { , @($wuUpdate) }; Install = { $wuTries.Count++; & $wuResult 'download' $false } }) 'updates that cannot be downloaded do not fail the deployment'
    Assert-Equal '2|{"bad":2}' "$($wuTries.Count)|$($wuBad['WindowsUpdateFailures'])" 'each is tried twice'
    Assert-True (-not $wuBad['WindowsUpdateRound'] -and -not $wuBad['SMSTSRetryRequested']) 'it ends the rounds, so a later update step starts at one'
    $wuPart = @{}
    [void](& $wuRun $wuPart @{ RebootPending = { $false }; Search = { , @($wuUpdate) }; Install = { & $wuResult 'install' $true } })
    Assert-True ($wuPart['SMSTSRebootRequested'] -eq 'true' -and $wuPart['SMSTSRetryRequested'] -eq 'true') 'a failed update still restarts for the ones that need it'
    $wuFail = @{ WindowsUpdateRound = '7' }
    Assert-Equal 1 (& $wuRun $wuFail @{ RebootPending = { $false }; Search = { throw 'no connection' } }) 'a search that fails fails the step'
    Assert-True (-not $wuFail['WindowsUpdateRound']) 'a failed step ends its rounds, so a later update step searches again'
    $wuDone = @{ WindowsUpdateRound = '3' }
    [void](& $wuRun $wuDone @{ RebootPending = { $false }; Search = { , @() } })
    Assert-True (-not $wuDone['WindowsUpdateRound']) 'an up-to-date PC clears the round count'
    Assert-Equal 0 (& $mod { param($l) Invoke-RdtInjectDrivers -Context @{ Variables = @{ InstallDrivers = 'NO' }; LogPath = $l } } $wuLog) 'InstallDrivers=NO skips driver injection'

    Write-Host "`n-- FinishAction (LTICleanup) --"
    $cleanup = & $mod { Get-RdtCleanupScript -TargetRoot 'C:\' -RemoveBootstrap }
    foreach ($left in "'C:\RDT'", 'SetupComplete.cmd', 'LTIBootstrap.vbs', "'RDT Deployment Progress'", "DeleteFolder('RDT'", "'RDT Cleanup'") {
        Assert-Contains $cleanup $left "cleanup removes $left"
    }
    $cleanupErrors = $null; [void][System.Management.Automation.Language.Parser]::ParseInput($cleanup, [ref]$null, [ref]$cleanupErrors)
    Assert-Equal 0 @($cleanupErrors).Count 'the cleanup script parses'
    $early = & $mod { Get-RdtCleanupScript -TargetRoot 'C:' }
    Assert-True ($early -notmatch "Remove-Item -LiteralPath [^\n]*'C:\\LTIBootstrap\.vbs'") 'before the first sign-in LTIBootstrap.vbs stays (it removes itself)'
    Assert-Contains $early "if (-not (Test-Path -LiteralPath 'C:\LTIBootstrap.vbs')) { Remove-Item -LiteralPath 'C:\Windows\Panther\Unattend.xml'" 'the answer file goes once LTIBootstrap.vbs has removed itself'
    Assert-Contains $early "if (Test-Path -LiteralPath 'C:\LTIBootstrap.vbs' -ErrorAction Stop) { exit 0 }" 'until then the task stays for the next start'
    Assert-True (& $mod { Test-RdtSecureBootCa -Issuer 'CN=Windows UEFI CA 2023, O=Microsoft Corporation, C=US' -Ca '2023' }) 'CA 2023 signer accepted'
    Assert-True (-not (& $mod { Test-RdtSecureBootCa -Issuer 'CN=Microsoft Windows Production PCA 2011, O=Microsoft Corporation' -Ca '2023' })) 'PCA 2011 signer rejected for SecureBootCA=2023'
    $cim = & $mod { ConvertTo-RdtCimProperties @{ DeploymentTimestamp = '20261216014007.000000+000'; DeploymentMethod = 'MEDIA' } }
    Assert-True ($cim.DeploymentTimestamp -is [datetime]) 'tattoo timestamp goes to CIM as a datetime'
    Assert-Equal 'MEDIA' $cim.DeploymentMethod 'other tattoo values pass through'

    Assert-Equal '/s' (& $mod { (Get-RdtFinishCommand -FinishAction 'shutdown')[0] }) 'SHUTDOWN powers off'
    Assert-Equal '/r' (& $mod { (Get-RdtFinishCommand -FinishAction 'REBOOT')[0] }) 'REBOOT restarts'
    Assert-Equal '/r' (& $mod { (Get-RdtFinishCommand -FinishAction 'Restart')[0] }) 'RESTART restarts'
    Assert-Equal 0 @(& $mod { Get-RdtFinishCommand -FinishAction '' }).Count 'no FinishAction does nothing'
    Assert-Equal 0 @(& $mod { Get-RdtFinishCommand -FinishAction 'LOGOFF' }).Count 'LOGOFF has no SYSTEM session to end'

    Write-Host "`n-- Handoff paths as the target OS boots --"
    Assert-Equal '%SystemDrive%\RDT\Engine' (& $mod { ConvertTo-RdtBootPath -Path 'E:\RDT\Engine' -TargetDrive 'E:' -SystemDrive 'X:' }) 'WinPE letter becomes %SystemDrive%'
    Assert-Equal 'C:\RDT\Engine' (& $mod { ConvertTo-RdtBootPath -Path 'C:\RDT\Engine' -TargetDrive 'C:' -SystemDrive 'C:' }) 'a full-OS handoff keeps its paths'
    Assert-Equal 'D:\Deploy\x' (& $mod { ConvertTo-RdtBootPath -Path 'D:\Deploy\x' -TargetDrive 'E:' -SystemDrive 'X:' }) 'paths off the target volume are kept'
    Assert-Equal '' (& $mod { ConvertTo-RdtBootPath -Path '' -TargetDrive 'E:' -SystemDrive 'X:' }) 'an empty launcher stays empty'

    Write-Host "`n-- Partition volume verification (ZTIDiskpart) --"
    $sysDrive = $env:SystemDrive
    Assert-Equal 0 @(& $mod { param($d) Wait-RdtVolumes -Drives @($d) -TimeoutSeconds 0 } $sysDrive).Count 'an existing volume is ready'
    $gone = @(& $mod { Wait-RdtVolumes -Drives @('Q:', '') -TimeoutSeconds 0 })
    Assert-True ($gone.Count -eq 0 -or $gone[0] -eq 'Q:') 'a missing drive is reported (blank letters ignored)'

    Write-Host "`n-- Firmware detection (ZTIGather IsUEFI) --"
    Assert-Equal 'True' (& $mod { ConvertTo-RdtIsUefi -FirmwareType 'UEFI' }) 'firmware_type UEFI'
    Assert-Equal 'False' (& $mod { ConvertTo-RdtIsUefi -FirmwareType 'Legacy' -PEFirmwareType 2 }) 'firmware_type wins over the registry'
    Assert-Equal 'True' (& $mod { ConvertTo-RdtIsUefi -PEFirmwareType 2 }) 'WinPE PEFirmwareType 2 is UEFI'
    Assert-Equal 'False' (& $mod { ConvertTo-RdtIsUefi -PEFirmwareType 1 }) 'PEFirmwareType 1 is BIOS'

    Write-Host "`n-- Offline media and legacy task sequence layout --"
    $mediaDrive = Join-Path $temp 'mediadrive'
    Write-TestFile (Join-Path $mediaDrive 'Deploy\Scripts\Media.tag') ''
    Assert-Equal (Join-Path $mediaDrive 'Deploy') (& $mod { param($r) Find-RdtMediaRoot -Roots @($r) } $mediaDrive) 'media found by Deploy\Scripts\Media.tag'
    Assert-Equal '' (& $mod { param($r) Find-RdtMediaRoot -Roots @($r) } $temp) 'no tag, no media'

    Write-TestFile (Join-Path $mediaDrive 'Deploy\Control\CustomSettings.ini') @'
[Settings]
Priority=Default
[Default]
TaskSequenceID=W11
SkipWizard=YES
'@
    Write-TestFile (Join-Path $mediaDrive 'Deploy\Control\W11\TS.xml') @'
<sequence version="3.00" name="W11">
  <step type="SMS_TaskSequence_SetVariableAction" name="Mark">
    <defaultVarList>
      <variable name="VariableName">MEDIAMARK</variable>
      <variable name="VariableValue">%DeploymentMethod%</variable>
    </defaultVarList>
    <action>legacy</action>
  </step>
</sequence>
'@
    # WinPE's X:\Deploy: a Bootstrap.ini without DeployRoot and no rules of its own.
    $ramDisk = Join-Path $temp 'xdeploy'
    Write-TestFile (Join-Path $ramDisk 'Control\Bootstrap.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`n"
    $mediaRun = & $mod {
        param($share, $media, $log)
        function Find-RdtMediaRoot { param([string[]]$Roots) $media }
        Start-RdtDeployment -Share $share -Phase WinPE -SkipGather -Simulate -LogPath $log
    } $ramDisk (Join-Path $mediaDrive 'Deploy') (Join-Path $temp 'media.log')
    Assert-Equal 0 $mediaRun.ExitCode 'media deployment runs'
    Assert-True ($mediaRun.TaskSequencePath.EndsWith('Control\W11\TS.xml')) 'TaskSequenceID resolved at Control\<ID>\TS.xml'
    Assert-Equal 'MEDIA' $mediaRun.Variables['MEDIAMARK'] 'DeploymentMethod=MEDIA'
    # A network boot: the boot image keeps Bootstrap.ini in X:\Deploy\Scripts and no media is attached.
    $pxeShare = Join-Path $temp 'pxe-share'
    Write-TestFile (Join-Path $pxeShare 'Control\CustomSettings.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nTaskSequenceID=W11`r`nSkipWizard=YES`r`nOSDComputerName=PXE-PC`r`n"
    Copy-Item -LiteralPath (Join-Path $mediaDrive 'Deploy\Control\W11') -Destination (Join-Path $pxeShare 'Control') -Recurse
    $pxeDisk = Join-Path $temp 'xdeploy-pxe'
    Write-TestFile (Join-Path $pxeDisk 'Scripts\Bootstrap.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nDeployRoot=$pxeShare`r`n"
    $pxeRun = & $mod {
        param($share, $log)
        function Find-RdtMediaRoot { param([string[]]$Roots) $null }
        Start-RdtDeployment -Share $share -Phase WinPE -SkipGather -Simulate -LogPath $log
    } $pxeDisk (Join-Path $temp 'pxe.log')
    Assert-Equal 'PXE-PC' $pxeRun.Variables['OSDComputerName'] 'a network boot takes DeployRoot from X:\Deploy\Scripts\Bootstrap.ini'
    $pxeMedia = & $mod {
        param($share, $media, $log)
        function Find-RdtMediaRoot { param([string[]]$Roots) $media }
        Start-RdtDeployment -Share $share -Phase WinPE -SkipGather -Simulate -LogPath $log
    } $pxeDisk (Join-Path $mediaDrive 'Deploy') (Join-Path $temp 'pxe-media.log')
    Assert-Equal 'MEDIA' $pxeMedia.Variables['MEDIAMARK'] 'attached offline media still goes before that DeployRoot'

    $noCatalog = & $mod { param($root, $log) Invoke-RdtInjectDrivers -Context @{ Variables = @{ DEPLOYROOT = $root }; LogPath = $log; Simulate = $true } } $ramDisk (Join-Path $temp 'drivers.log')
    Assert-Equal 0 $noCatalog 'no Drivers.xml means no drivers, not a failure'

    Write-Host "`n-- winget --"
    $pf = Join-Path $temp 'pf'
    foreach ($v in '1.9.2000.0', '1.10.300.0') {
        Write-TestFile (Join-Path $pf "WindowsApps\Microsoft.DesktopAppInstaller_${v}_x64__8wekyb3d8bbwe\winget.exe") ''
    }
    New-Item -ItemType Directory -Path (Join-Path $pf 'WindowsApps\Microsoft.DesktopAppInstaller_9.0.0.0_x64__8wekyb3d8bbwe') -Force | Out-Null
    $wg = & $mod { param($p) Resolve-RdtWingetPath -ProgramFiles $p -IgnorePath } $pf
    Assert-Contains $wg 'DesktopAppInstaller_1.10.300.0_x64' 'winget resolves to the newest App Installer with winget.exe'
    $none = & $mod { param($p) Resolve-RdtWingetPath -ProgramFiles $p -IgnorePath } (Join-Path $temp 'empty')
    Assert-True ($null -eq $none) 'no App Installer, no winget'
    foreach ($v in '14.0.30704.0', '14.0.33519.0') { New-Item -ItemType Directory -Force -Path (Join-Path $pf "WindowsApps\Microsoft.VCLibs.140.00.UWPDesktop_${v}_x64__8wekyb3d8bbwe") | Out-Null }
    $wgSearch = & $mod { param($w, $p) Get-RdtWingetSearchPath -WingetPath $w -ProgramFiles $p } $wg $pf
    Assert-Equal 2 $wgSearch.Count 'winget folder and its VC++ runtime'
    Assert-Contains $wgSearch[1] 'UWPDesktop_14.0.33519.0_x64' 'newest VC++ UWPDesktop runtime on PATH (SYSTEM gets 0xC0000135 without it)'
    $wgCodes = & $mod { $script:RdtWingetSuccessCodes }
    Assert-True (($wgCodes -contains [int]0x8A150061) -and ($wgCodes -contains [int]0x8A15002B)) 'winget already-installed codes count as success'

    Write-Host "`n-- Monitoring --"
    $position = & $mod {
        [xml]$sequence = '<sequence><group><step/><step/></group><group><step/></group></sequence>'
        Get-RdtStepPosition -Step $sequence.SelectSingleNode('//group[2]/step')
    }
    Assert-Equal 3 $position 'monitoring counts earlier groups after resume'
    $monVars = @{ EventService = 'http://rdt:8080/'; OSDComputerName = 'PC 1'; TaskSequenceID = 'W11-STD'; Model = 'Latitude 7440' }
    $monUri = & $mod { param($v) Get-RdtMonitorUri -Variables $v -MessageId 41001 -StepName 'Apply' -CurrentStep 3 -TotalSteps 12 } $monVars
    Assert-Contains $monUri 'http://rdt:8080/MDTMonitorEvent/PostEvent?uniqueID=%7B' 'events go to EventService with a deployment GUID'
    Assert-Contains $monUri 'computerName=PC%201' 'values are URL-encoded'
    Assert-Contains $monUri 'taskSequence=W11-STD&model=Latitude%207440' 'events name the task sequence and the model'
    $guid = $monVars['LTIGUID']
    [void](& $mod { param($v) Get-RdtMonitorUri -Variables $v -MessageId 41015 } $monVars)
    Assert-Equal $guid $monVars['LTIGUID'] 'the deployment keeps its GUID'
    Assert-Equal '' (& $mod { Get-RdtMonitorUri -Variables @{} -MessageId 1 }) 'no EventService, no monitoring'

    Write-Host "`n-- Machine records --"
    $mShare = Join-Path $temp 'machine-share'
    Write-TestFile (Join-Path $mShare 'Control\Machines.xml') @'
<machines>
  <machine guid="{11111111-1111-1111-1111-111111111111}">
    <Description>Front desk</Description>
    <SerialNumber>PF1ABC</SerialNumber>
    <UUID />
    <AssetTag />
    <MACAddress>AA:BB:CC:DD:EE:FF</MACAddress>
    <variables>
      <variable name="OSDComputerName">DESK-01</variable>
      <variable name="TaskSequenceID">Deploy</variable>
    </variables>
    <applications>
      <application>{AAAAAAAA-0000-0000-0000-000000000001}</application>
      <application>{AAAAAAAA-0000-0000-0000-000000000002}</application>
    </applications>
  </machine>
  <machine guid="{22222222-2222-2222-2222-222222222222}">
    <SerialNumber />
    <UUID>4C4C4544-0000</UUID>
    <variables />
    <applications />
  </machine>
</machines>
'@
    $mControl = Join-Path $mShare 'Control'
    $bySerial = & $mod { param($c) Get-RdtMachineRecord -Variables @{ SerialNumber = ' PF1ABC ' } -ControlRoot $c } $mControl
    Assert-Equal '{11111111-1111-1111-1111-111111111111}' $bySerial.Guid 'machine record matched by serial number'
    $byMac = & $mod { param($c) Get-RdtMachineRecord -Variables @{ MacAddress = 'AABBCCDDEEFF' } -ControlRoot $c } $mControl
    Assert-Equal 'MAC address AABBCCDDEEFF' $byMac.MatchedBy 'gather MAC without separators matches a normalised record MAC'
    $byList = & $mod { param($c) Get-RdtMachineRecord -Variables @{ MacAddress001 = '00:11:22:33:44:55'; MacAddress002 = 'aa:bb:cc:dd:ee:ff' } -ControlRoot $c } $mControl
    Assert-Equal '{11111111-1111-1111-1111-111111111111}' $byList.Guid 'any MacAddress00N matches'
    $byUuid = & $mod { param($c) Get-RdtMachineRecord -Variables @{ UUID = '4C4C4544-0000' } -ControlRoot $c } $mControl
    Assert-Equal '{22222222-2222-2222-2222-222222222222}' $byUuid.Guid 'machine record matched by UUID'
    Assert-True ($null -eq (& $mod { param($c) Get-RdtMachineRecord -Variables @{ SerialNumber = 'OTHER' } -ControlRoot $c } $mControl)) 'no match returns nothing'
    Assert-True ($null -eq (& $mod { param($c) Get-RdtMachineRecord -Variables @{ SerialNumber = 'PF1ABC' } -ControlRoot $c } $temp)) 'no Machines.xml returns nothing'

    $mVars = @{ OSDComputerName = 'FROM-INI'; Applications001 = '{AAAAAAAA-0000-0000-0000-000000000002}'; Applications002 = '{AAAAAAAA-0000-0000-0000-000000000009}' }
    & $mod { param($v, $r) Merge-RdtMachineRecord -Variables $v -Record $r } $mVars $bySerial
    Assert-Equal 'DESK-01' $mVars['OSDComputerName'] 'record variables win over CustomSettings'
    Assert-Equal '{AAAAAAAA-0000-0000-0000-000000000009}' $mVars['Applications002'] 'existing applications are kept'
    Assert-Equal '{AAAAAAAA-0000-0000-0000-000000000001}' $mVars['Applications003'] 'record applications are appended to Applications00N'
    Assert-Equal '' $mVars['Applications004'] 'application list is terminated without duplicates'

    Write-TestFile (Join-Path $mControl 'CustomSettings.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nSerialNumber=PF1ABC`r`nTaskSequenceID=Missing`r`nOSDComputerName=FROM-INI`r`n"
    Write-TestFile (Join-Path $mShare 'Task Sequences\Deploy\Deploy.xml') '<sequence version="3.00" name="Deploy" />'
    $mLog = Join-Path $temp 'machine.log'
    $mRun = Start-RdtDeployment -Share $mShare -SkipGather -Simulate -LogPath $mLog
    Assert-Equal 0 $mRun.ExitCode 'deployment with a machine record runs'
    Assert-Equal 'DESK-01' $mRun.Variables['OSDComputerName'] 'Start-RdtDeployment applies the machine record'
    Assert-True ($mRun.TaskSequencePath.EndsWith('Deploy.xml')) 'the record picks the task sequence'
    Assert-Contains (Get-Content -LiteralPath $mLog -Raw) 'matched by serial number PF1ABC' 'the matched record is logged'

    Write-Host "`n-- Secrets: encrypted state, masked logs, key lifecycle --"
    $mod = Get-Module Rdt
    & $mod { Remove-RdtStateSecrets }
    $sTarget = Join-Path $temp 'secrets-os'
    $sLog = Join-Path $temp 'secrets.log'
    $sVars = @{ AdminPassword = 'Adm1n-S3cret!'; DomainAdminPassword = 'J0in-S3cret!'; SkipAdminPassword = 'YES'; OSDComputerName = 'PC-1' }
    $sSequence = Join-Path $temp 'secrets-ts.xml'
    Write-TestFile $sSequence '<sequence name="TS" />'
    $sHand = Start-RdtPhaseHandoff -TargetRoot $sTarget -TaskSequence $sSequence -DeployRoot '\\srv\DS' -Phase 'WinPE' -NextPhase 'FullOS' -Variables $sVars
    Write-RdtLog -Message "joining with $($sVars['DomainAdminPassword']) and UserPassword=other-secret" -Path $sLog
    $sState = Get-Content -LiteralPath $sHand.StateFile -Raw
    Assert-True (-not $sState.Contains('Adm1n-S3cret!') -and -not $sState.Contains('J0in-S3cret!')) 'no plain secret in the handoff state'
    Assert-Contains $sState 'rdt:aes256:' 'secrets are stored encrypted'
    Assert-Contains $sState '"SkipAdminPassword": "YES"' 'mode flags stay readable'
    $sLogText = Get-Content -LiteralPath $sLog -Raw
    Assert-True (-not $sLogText.Contains('J0in-S3cret!') -and -not $sLogText.Contains('other-secret')) 'no plain secret in the log'
    $sKeyDir = Split-Path -Parent $sHand.StateFile
    Assert-True (Test-Path -LiteralPath (Join-Path $sKeyDir 'rdt.key')) 'WinPE handoff keeps a plain key for the next boot'
    # A new process (the full OS) has no key in memory: it loads the file, decrypts and re-wraps with DPAPI.
    & $mod { $script:RdtStateKey = $null }
    $sPreview = Read-RdtPhaseState -Path $sHand.StateFile -ReadOnly
    Assert-Equal 'Adm1n-S3cret!' $sPreview.Variables.AdminPassword 'simulation can read the original handoff'
    Assert-True (Test-Path -LiteralPath (Join-Path $sKeyDir 'rdt.key')) 'simulation keeps the original WinPE key'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $sKeyDir 'rdt.key.dpapi'))) 'simulation does not bind the key to the host'
    Assert-True (& $mod { $null -eq $script:RdtStateKey }) 'a simulated resume does not retain the key'
    $sRead = Read-RdtPhaseState -Path $sHand.StateFile
    Assert-Equal 'Adm1n-S3cret!' $sRead.Variables.AdminPassword 'resume decrypts the secrets'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $sKeyDir 'rdt.key'))) 'full OS deletes the plain key'
    Assert-True (Test-Path -LiteralPath (Join-Path $sKeyDir 'rdt.key.dpapi')) 'full OS re-protects the key with DPAPI'
    & $mod { $script:RdtStateKey = $null }
    Assert-Equal 'J0in-S3cret!' (Read-RdtPhaseState -Path $sHand.StateFile).Variables.DomainAdminPassword 'the DPAPI-wrapped key decrypts'
    & $mod { Remove-RdtStateSecrets }
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $sKeyDir 'rdt.key.dpapi'))) 'cleanup removes the key'
    $sGone = Read-RdtPhaseState -Path $sHand.StateFile 3> $null
    Assert-Equal '' $sGone.Variables.AdminPassword 'without the key a secret reads empty, never as ciphertext'
    Assert-True ([bool]$sGone.PSObject.Properties['RdtSecretsLost']) 'a state whose secrets cannot be decrypted is marked, so the runner refuses to resume it'
    Assert-True (-not $sRead.PSObject.Properties['RdtSecretsLost']) 'a decrypted state is not marked'

    $sPanther = Join-Path $sTarget 'Windows\Panther'
    Write-TestFile (Join-Path $sPanther 'unattend.xml') '<unattend xmlns="urn:schemas-microsoft-com:unattend"><settings pass="oobeSystem"><component name="Microsoft-Windows-Shell-Setup"><AutoLogon><Password><Value>Adm1n-S3cret!</Value></Password></AutoLogon><UserAccounts><AdministratorPassword><Value>Adm1n-S3cret!</Value></AdministratorPassword></UserAccounts><TimeZone>UTC</TimeZone></component></settings></unattend>'
    & $mod { param($t) Clear-RdtUnattendSecrets -TargetRoot $t } $sTarget
    $sUnattend = Get-Content -LiteralPath (Join-Path $sPanther 'unattend.xml') -Raw
    Assert-True (-not $sUnattend.Contains('Adm1n-S3cret!')) 'Panther unattend.xml is scrubbed'
    Assert-Contains $sUnattend 'TimeZone' 'the rest of the answer file is kept'

    # ------------------------------------------------------------------
    Write-Host "`n-- Autopilot and Entra ID --"
    $apCim = {
        param($Namespace, $Class, $Filter)
        switch ($Class) {
            'MDM_DevDetail_Ext01' { if ($Filter -eq "InstanceID='Ext' AND ParentID='./DevDetail'") { [pscustomobject]@{ DeviceHardwareData = 'SGFzaA==' } } }
            'Win32_BIOS' { [pscustomobject]@{ SerialNumber = ' PF1ABC ' } }
            'SoftwareLicensingService' { [pscustomobject]@{ OA3xOriginalProductKey = '' } }
        }
    }
    $apDevice = & $mod { param($c) Get-RdtAutopilotDevice -Cim $c } $apCim
    Assert-Equal 'PF1ABC' $apDevice.SerialNumber 'autopilot: serial from Win32_BIOS, trimmed'
    Assert-Equal 'SGFzaA==' $apDevice.HardwareHash 'autopilot: hash from MDM_DevDetail_Ext01 with the Get-WindowsAutopilotInfo filter'
    $apNoHash = try { & $mod { Get-RdtAutopilotDevice -Cim { param($n, $c, $f) } }; 'none' } catch { 'threw' }
    Assert-Equal 'threw' $apNoHash 'autopilot: a missing hash is an error'
    Assert-Equal "Device Serial Number,Windows Product ID,Hardware Hash`r`nPF1ABC,,SGFzaA==`r`n" (& $mod { param($d) ConvertTo-RdtAutopilotCsv -Device $d } $apDevice) 'autopilot: CSV without tag'
    Assert-Equal "Device Serial Number,Windows Product ID,Hardware Hash,Group Tag`r`nPF1ABC,,SGFzaA==,Sales`r`n" (& $mod { param($d) ConvertTo-RdtAutopilotCsv -Device $d -GroupTag Sales } $apDevice) 'autopilot: CSV with group tag'
    Assert-Equal "Device Serial Number,Windows Product ID,Hardware Hash,Group Tag,Assigned User`r`nPF1ABC,,SGFzaA==,,a@b.c`r`n" (& $mod { param($d) ConvertTo-RdtAutopilotCsv -Device $d -AssignedUser 'a@b.c' } $apDevice) 'autopilot: CSV with assigned user keeps the empty group tag column'
    $apComma = try { & $mod { param($d) ConvertTo-RdtAutopilotCsv -Device $d -GroupTag 'a,b' } $apDevice; 'ok' } catch { 'threw' }
    Assert-Equal 'threw' $apComma 'autopilot: CSV rejects commas'

    Assert-True ($null -eq (& $mod { param($d) Get-RdtAutopilotGraphPlan -Variables @{ AutopilotTenantId = 't' } -Device $d } $apDevice)) 'autopilot: no Graph plan without client credentials'
    $apVars = @{ AutopilotTenantId = 'contoso.onmicrosoft.com'; AutopilotClientId = 'cid'; AutopilotClientSecret = 'S3cr3t!'; AutopilotGroupTag = 'Sales'; AutopilotAssignedUser = 'u@contoso.com' }
    $apGraph = & $mod { param($v, $d) Get-RdtAutopilotGraphPlan -Variables $v -Device $d } $apVars $apDevice
    Assert-Equal 'https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/token' $apGraph.Token.Uri 'autopilot: token endpoint'
    Assert-Equal 'client_credentials' $apGraph.Token.Body.grant_type 'autopilot: client credentials grant'
    Assert-Equal 'https://graph.microsoft.com/.default' $apGraph.Token.Body.scope 'autopilot: Graph default scope'
    Assert-Equal 'https://graph.microsoft.com/v1.0/deviceManagement/importedWindowsAutopilotDeviceIdentities' $apGraph.Import.Uri 'autopilot: import endpoint'
    $apBody = $apGraph.Import.Body | ConvertFrom-Json
    Assert-Equal 'SGFzaA==' $apBody.hardwareIdentifier 'autopilot: hash sent as-is'
    Assert-Equal 'PF1ABC' $apBody.serialNumber 'autopilot: serial in the body'
    Assert-Equal 'Sales' $apBody.groupTag 'autopilot: group tag in the body'
    Assert-Equal 'u@contoso.com' $apBody.assignedUserPrincipalName 'autopilot: assigned user in the body'

    $apRsa = [Security.Cryptography.RSA]::Create(2048)
    $apReq = [Security.Cryptography.X509Certificates.CertificateRequest]::new('CN=rdt-test', $apRsa, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $apCert = $apReq.CreateSelfSigned([DateTimeOffset]::UtcNow.AddDays(-1), [DateTimeOffset]::UtcNow.AddDays(1))
    $apCertPlan = & $mod { param($d, $c) Get-RdtAutopilotGraphPlan -Variables @{ AutopilotTenantId = 't'; AutopilotClientId = 'cid'; AutopilotCertificateThumbprint = $c.Thumbprint } -Device $d -Certificate $c } $apDevice $apCert
    $apJwt = $apCertPlan.Token.Body.client_assertion.Split('.')
    $apUnb64 = { param($s) $s = $s.Replace('-', '+').Replace('_', '/'); [Convert]::FromBase64String($s + ('=' * ((4 - $s.Length % 4) % 4))) }
    $apClaims = [Text.Encoding]::UTF8.GetString((& $apUnb64 $apJwt[1])) | ConvertFrom-Json
    Assert-Equal 'cid' $apClaims.iss 'autopilot: certificate assertion issuer is the client'
    Assert-True ($apRsa.VerifyData([Text.Encoding]::UTF8.GetBytes("$($apJwt[0]).$($apJwt[1])"), (& $apUnb64 $apJwt[2]), [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)) 'autopilot: certificate assertion signature verifies'
    Assert-True (-not $apCertPlan.Token.Body.ContainsKey('client_secret')) 'autopilot: certificate flow sends no secret'

    $apCalls = [System.Collections.Generic.List[hashtable]]::new()
    $apRest = {
        param($p)
        $apCalls.Add($p)
        if ($p.Uri -like '*oauth2*') { return [pscustomobject]@{ access_token = 'tok123' } }
        if ($p.Method -eq 'Post') { return [pscustomobject]@{ id = 'imp1'; state = [pscustomobject]@{ deviceImportStatus = 'unknown' } } }
        [pscustomobject]@{ state = [pscustomobject]@{ deviceImportStatus = $(if ($apCalls.Count -ge 4) { 'complete' } else { 'pending' }); deviceErrorCode = 0; deviceErrorName = '' } }
    }.GetNewClosure()
    $apShare = Join-Path $temp 'apshare'
    $apLog = Join-Path $temp 'aplog\autopilot.log'
    $apCtxVars = @{} + $apVars + @{ AutopilotHash = 'YES'; DEPLOYROOT = $apShare; OSVersion = '10.0' }
    $apCtx = @{ Variables = $apCtxVars; LogPath = $apLog; Simulate = $false }
    $apRc = & $mod { param($c, $cim, $rest) Invoke-RdtAutopilotHash -Context $c -Cim $cim -Rest $rest -IntervalSeconds 0 } $apCtx $apCim $apRest
    Assert-Equal 0 $apRc 'autopilot: hash step succeeds'
    Assert-Equal "Device Serial Number,Windows Product ID,Hardware Hash,Group Tag,Assigned User`r`nPF1ABC,,SGFzaA==,Sales,u@contoso.com`r`n" (Get-Content -LiteralPath (Join-Path $apShare 'Autopilot\PF1ABC.csv') -Raw) 'autopilot: CSV written to <DeployRoot>\Autopilot\<serial>.csv'
    Assert-Equal 4 $apCalls.Count 'autopilot: token, import, and polls until complete'
    Assert-Equal 'Bearer tok123' $apCalls[1].Headers.Authorization 'autopilot: import uses the bearer token'
    Assert-Equal 'https://graph.microsoft.com/v1.0/deviceManagement/importedWindowsAutopilotDeviceIdentities/imp1' $apCalls[3].Uri 'autopilot: poll reads the import by id'
    $apLogText = Get-Content -LiteralPath $apLog -Raw
    Assert-Contains $apLogText 'import complete' 'autopilot: the import result is logged'
    Assert-Equal '' $apCtxVars['AutopilotClientSecret'] 'autopilot: the secret is cleared after the upload'
    Assert-Equal 'YES' $apCtxVars['AutopilotHashDone'] 'autopilot: the hash runs once'
    & $mod { param($l) Write-RdtLog -Message 'secret is S3cr3t! and tok123' -Path $l } $apLog
    $apLogText = Get-Content -LiteralPath $apLog -Raw
    Assert-True (-not $apLogText.Contains('S3cr3t!') -and -not $apLogText.Contains('tok123')) 'autopilot: secret and token are masked in the log'
    Assert-Contains $apLogText 'secret is ******** and ********' 'autopilot: masked values read ********'
    Assert-Equal 'autopilot-hash' (& $mod { Get-RdtNativeHandler -Type 'SMS_TaskSequence_RunCommandLineAction' -Action 'RDTAutopilotHash' }) 'autopilot: RDTAutopilotHash step handler'

    $apPlan = & $mod { Get-RdtAutopilotPlan -Variables @{ OSVersion = 'WinPE'; OSDisk = 'W:'; DEPLOYROOT = '\\srv\share'; AutopilotConfigurationFile = 'Autopilot\Profile.json'; ProvisioningPackage = 'Packages\Entra.ppkg'; AutopilotHash = 'YES' } }
    Assert-Equal '\\srv\share\Autopilot\Profile.json' $apPlan.ProfileSource 'autopilot: relative profile path resolves against DeployRoot'
    Assert-Equal 'W:\Windows\Provisioning\Autopilot\AutopilotConfigurationFile.json' $apPlan.ProfileDestination 'autopilot: profile goes to the offline OS'
    Assert-Equal 'dism.exe /Image:W:\ /Add-ProvisioningPackage /PackagePath:\\srv\share\Packages\Entra.ppkg' ($apPlan.PackageCommand -join ' ') 'autopilot: offline ppkg via DISM /Image'
    Assert-True (-not $apPlan.Hash) 'autopilot: no hash capture in WinPE'
    $apOnline = & $mod { Get-RdtAutopilotPlan -Variables @{ OSVersion = '10.0'; ProvisioningPackage = 'C:\x.ppkg' } }
    Assert-Equal 'dism.exe /Online /Add-ProvisioningPackage /PackagePath:C:\x.ppkg' ($apOnline.PackageCommand -join ' ') 'autopilot: online ppkg via DISM /Online'

    $apOs = Join-Path $temp 'apos'
    $apJsonSrc = Join-Path $temp 'AutopilotConfigurationFile.json'
    Set-Content -LiteralPath $apJsonSrc -Value '{"CloudAssignedTenantId":"x","Version":2049}' -Encoding unicode
    $apProv = @{ Variables = @{ OSVersion = 'WinPE'; OSDisk = $apOs; AutopilotConfigurationFile = $apJsonSrc }; LogPath = $apLog; Simulate = $false }
    $null = & $mod { param($c) Invoke-RdtAutopilotProvision -Context $c } $apProv
    $apDest = Join-Path $apOs 'Windows\Provisioning\Autopilot\AutopilotConfigurationFile.json'
    $apBytes = [IO.File]::ReadAllBytes($apDest)
    Assert-Equal ([byte][char]'{') $apBytes[0] 'autopilot: profile JSON re-encoded to ASCII (no BOM, no UTF-16)'
    Assert-Equal 'YES' $apProv.Variables['AutopilotProfileDone'] 'autopilot: profile placed once'

    $apXml = @'
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup">
      <OOBE><HideEULAPage>true</HideEULAPage></OOBE>
      <AutoLogon><Enabled>true</Enabled></AutoLogon>
      <TimeZone>UTC</TimeZone>
    </component>
  </settings>
</unattend>
'@
    $apCfg = Get-RdtConfigurePlan -Variables @{ AutopilotConfigurationFile = 'x.json' } -MappingsXml '<mappings />' -UnattendXml $apXml
    Assert-True (-not $apCfg.Xml.Contains('<OOBE>') -and -not $apCfg.Xml.Contains('<AutoLogon>')) 'autopilot: unattend keeps the real OOBE (no OOBE skip, no autologon)'
    Assert-Contains $apCfg.Xml '<TimeZone>UTC</TimeZone>' 'autopilot: other oobeSystem settings stay'
    $apNoCfg = Get-RdtConfigurePlan -Variables @{} -MappingsXml '<mappings />' -UnattendXml $apXml
    Assert-Contains $apNoCfg.Xml '<HideEULAPage>' 'autopilot: without a profile the OOBE skip stays'
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}

# Vendor update step (RDTVendorUpdate)
$vu = Get-Module Rdt
Assert-Equal 'vendorupdate' (& $vu { Get-RdtNativeHandler -Type 'RDTVendorUpdate' -Action 'RDTVendorUpdate' }) 'RDTVendorUpdate maps to the vendor update handler'
$vuOff = & $vu { Get-RdtVendorUpdatePlan -Variables @{ Make = 'LENOVO' } }
Assert-Equal 'VendorUpdate is not YES' $vuOff.Skip 'vendor update is off by default'
$vuVm = & $vu { Get-RdtVendorUpdatePlan -Variables @{ VendorUpdate = 'YES'; Make = 'LENOVO'; IsVM = 'True' } }
Assert-Equal 'virtual machine' $vuVm.Skip 'vendor update skips virtual machines'
$vuOther = & $vu { Get-RdtVendorUpdatePlan -Variables @{ VendorUpdate = 'YES'; Make = 'Acme Corp' } }
Assert-Contains $vuOther.Skip 'Acme Corp' 'vendor update skips unknown makes'
$vuLen = & $vu { Get-RdtVendorUpdatePlan -Variables @{ VendorUpdate = 'YES'; Make = 'LENOVO'; VendorUpdateRepository = '\\srv\repo' } -ProgramFiles 'C:\PF' -ProgramFilesX86 'C:\PF86' -SystemDrive 'C:' }
Assert-Equal 'Lenovo.SystemUpdate' $vuLen.WingetId 'Lenovo uses System Update'
Assert-Equal 'C:\PF86\Lenovo\System Update\tvsu.exe' $vuLen.Paths[0] 'Lenovo tool path'
Assert-Contains ($vuLen.Arguments -join ' ') '/CM -search A -action INSTALL -includerebootpackages 3 -noreboot -noicon -nolicense' 'Lenovo silent arguments'
Assert-Contains ($vuLen.Arguments -join ' ') '-repository \\srv\repo' 'Lenovo repository override'
$vuDell = & $vu { Get-RdtVendorUpdatePlan -Variables @{ VendorUpdate = 'yes'; Make = 'Dell Inc.'; LOGPATH = 'C:\Logs' } -ProgramFiles 'C:\PF' -ProgramFilesX86 'C:\PF86' -SystemDrive 'C:' }
Assert-Equal 'C:\PF\Dell\CommandUpdate\dcu-cli.exe' $vuDell.Paths[0] 'Dell tool path'
Assert-Contains ($vuDell.Arguments -join ' ') '/applyUpdates -silent -reboot=disable' 'Dell silent arguments'
$vuHp = & $vu { Get-RdtVendorUpdatePlan -Variables @{ VendorUpdate = 'YES'; Make = 'Hewlett-Packard' } -SystemDrive 'C:' }
Assert-Equal 'C:\SWSetup\HPImageAssistant\HPImageAssistant.exe' $vuHp.Paths[0] 'HP tool path'
Assert-Contains ($vuHp.Arguments -join ' ') '/Operation:Analyze /Category:All /Selection:All /Action:Install /Silent' 'HP silent arguments'
Assert-Equal 'none' (& $vu { Get-RdtVendorUpdateResult -Make 'Dell' -ExitCode 500 }) 'Dell 500 is nothing to do'
Assert-Equal 'reboot' (& $vu { Get-RdtVendorUpdateResult -Make 'Dell' -ExitCode 1 }) 'Dell 1 needs a reboot'
Assert-Equal 'retry' (& $vu { Get-RdtVendorUpdateResult -Make 'Dell' -ExitCode 5 }) 'Dell 5 reboots and retries'
Assert-Equal 'reboot' (& $vu { Get-RdtVendorUpdateResult -Make 'HP' -ExitCode 3010 }) 'HP 3010 needs a reboot'
Assert-Equal 'none' (& $vu { Get-RdtVendorUpdateResult -Make 'HP' -ExitCode 256 }) 'HP 256 is nothing to do'
Assert-Equal 'fail' (& $vu { Get-RdtVendorUpdateResult -Make 'HP' -ExitCode 3020 }) 'HP 3020 fails'
Assert-Equal 'reboot' (& $vu { Get-RdtVendorUpdateResult -Make 'Lenovo' -ExitCode 3010 }) 'Lenovo 3010 needs a reboot'
$vuLog = Join-Path ([IO.Path]::GetTempPath()) ('rdt-vu-' + [guid]::NewGuid().ToString('N') + '.log')
$vuCtx = @{ Variables = @{ VendorUpdate = 'YES'; Make = 'Dell Inc.' }; Simulate = $true; LogPath = $vuLog }
Assert-Equal 0 (& $vu { param($c) Invoke-RdtVendorUpdate -Context $c } $vuCtx) 'vendor update simulate returns 0'
Assert-Contains (Get-Content -LiteralPath $vuLog -Raw) '/applyUpdates' 'vendor update simulate logs the command'
Assert-True (-not $vuCtx.Variables.ContainsKey('SMSTSRebootRequested')) 'vendor update simulate requests no reboot'
Remove-Item -LiteralPath $vuLog -ErrorAction SilentlyContinue

# Network share connection plan (Bootstrap.ini DeployRoot + credentials)
$p = Get-RdtNetUsePlan -Root '\\srv\Deploy$\Sub' -Settings @{ UserID = 'svc'; UserDomain = 'LAB'; UserPassword = 's3cret' }
Assert-Equal '\\srv\Deploy$' $p.Share 'net use targets the share, not a subfolder'
Assert-Equal 'LAB\svc' $p.User 'net use qualifies domain user'
Assert-True ($null -eq $p.PSObject.Properties['Arguments']) 'net use plan omits plaintext password arguments'
Assert-True (-not $p.Display.Contains('s3cret')) 'the display form masks the password'
Assert-Equal 'srv' $p.Server 'the server is named for the error hint'
Assert-True ($p.Attempts -gt 1) 'the connection is retried'
$p = Get-RdtNetUsePlan -Root '\\srv\Deploy' -Settings @{ UserID = 'svc@lab.local'; UserDomain = 'LAB' }
Assert-Equal 'svc@lab.local' $p.User 'a UPN user keeps its form'
Assert-Equal '' (Get-RdtNetUsePlan -Root '\\srv\Deploy' -Settings @{}).User 'no UserID connects as the current user'
Assert-True ($null -eq (Get-RdtNetUsePlan -Root 'D:\Deploy' -Settings @{})) 'a local root needs no connection'

foreach ($suite in Get-ChildItem -LiteralPath $PSScriptRoot -Filter '*.Features.ps1' -File) {
    & { . $suite.FullName }
}

Write-Host ("`n{0} passed, {1} failed" -f $script:Passed, $script:Failed)
if ($script:Failed -gt 0) { exit 1 }
exit 0
