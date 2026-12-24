Write-Host "`n-- Conditional deployment preflight --"
$preflightModule = Get-Module Rdt
$preflightTemp = New-TempDir
try {
    $preflightLog = Join-Path $preflightTemp 'preflight.log'
    $preflightTs = Join-Path $preflightTemp 'TS.xml'
    Write-TestFile $preflightTs @'
<sequence name="Conditional requirements">
  <group name="Refresh only">
    <condition><expression variable="DeploymentType" operator="equals" value="REFRESH"/></condition>
    <step name="Refresh apps" type="BDD_InstallApplication">
      <defaultVarList><variable property="MandatoryApplications001">{refresh-only}</variable></defaultVarList>
      <action>cscript.exe ZTIApplications.wsf</action>
    </step>
  </group>
  <group name="ARM64 only">
    <condition><expression variable="Architecture" operator="equals" value="ARM64"/></condition>
    <step name="Apply ARM image" type="BDD_InstallOS">
      <defaultVarList><variable name="ImageFile">arm64.wim</variable></defaultVarList>
      <action>cscript.exe LTIApply.wsf</action>
    </step>
  </group>
  <step name="Apply image chosen at runtime" type="BDD_InstallOS">
    <condition><expression variable="ChosenImage" operator="notequals" value="none"/></condition>
    <defaultVarList><variable name="ImageFile">%ChosenImage%</variable></defaultVarList>
    <action>cscript.exe LTIApply.wsf</action>
  </step>
  <step name="Apply index chosen at runtime" type="BDD_InstallOS">
    <defaultVarList>
      <variable property="ImageFile">selected.wim</variable>
      <variable property="ImageIndex">%ChosenIndex%</variable>
    </defaultVarList>
    <action>cscript.exe LTIApply.wsf</action>
  </step>
</sequence>
'@
    $outcome = & $preflightModule {
        param($ts, $root, $log)
        $sequence = Import-RdtTaskSequence $ts
        $variables = @{ DeployRoot = $root; DeploymentType = 'NEWCOMPUTER'; Architecture = 'X64' }
        $null = Get-RdtApplicationPreflight -Variables $variables -Sequence $sequence -Context @{ LogPath = $log }
        $x64 = Get-RdtTaskSequenceTargetStatus -Variables $variables -TaskSequencePath $ts -Wizard
        $variables['Architecture'] = 'ARM64'
        $arm64 = Get-RdtTaskSequenceTargetStatus -Variables $variables -TaskSequencePath $ts -Wizard
        $variables['DeploymentType'] = 'REFRESH'
        $missingMandatory = try {
            Get-RdtApplicationPreflight -Variables $variables -Sequence $sequence -Context @{ LogPath = $log }
        } catch { $_.Exception.Message }
        $explicitCode = Invoke-RdtInstallApplication -Context @{
            Variables = @{ DeployRoot = $root; ApplicationGUID = '{explicit}' }
            LogPath = $log
        }
        @{ X64 = $x64; Arm64 = $arm64; MandatoryFailure = $missingMandatory; ExplicitCode = $explicitCode }
    } $preflightTs $preflightTemp $preflightLog
    Assert-Equal 0 $outcome.X64.Reasons.Count 'preflight skips an unreachable image and defers unresolved conditions and image indexes'
    Assert-Contains ($outcome.Arm64.Reasons -join ' ') 'arm64.wim' 'preflight checks the image when its ancestor condition matches'
    Assert-Contains $outcome.MandatoryFailure '{refresh-only}' 'preflight checks the mandatory app when its ancestor condition matches'
    Assert-Equal 1 $outcome.ExplicitCode 'an explicit install fails when Applications.xml is missing'

    $mutableTs = Join-Path $preflightTemp 'Mutable.xml'
    Write-TestFile $mutableTs @'
<sequence name="Mutable branch">
  <step name="Switch mode" type="SMS_TaskSequence_SetVariableAction">
    <defaultVarList><variable name="VariableName">Mode</variable><variable name="VariableValue">NO</variable></defaultVarList>
  </step>
  <group name="Mode YES only">
    <condition><expression variable="Mode" operator="equals" value="YES"/></condition>
    <step name="Apply missing image" type="BDD_InstallOS">
      <defaultVarList><variable name="ImageFile">missing.wim</variable></defaultVarList>
      <action>cscript.exe LTIApply.wsf</action>
    </step>
    <step name="Mode apps" type="BDD_InstallApplication">
      <defaultVarList><variable property="MandatoryApplications001">{mode-only}</variable></defaultVarList>
      <action>cscript.exe ZTIApplications.wsf</action>
    </step>
  </group>
  <step name="Disabled switch" disable="true" type="SMS_TaskSequence_SetVariableAction">
    <defaultVarList><variable name="VariableName">Other</variable><variable name="VariableValue">NO</variable></defaultVarList>
  </step>
  <group name="Off" disable="true">
    <step name="Switch in a disabled group" type="SMS_TaskSequence_SetVariableAction">
      <defaultVarList><variable name="VariableName">Other</variable><variable name="VariableValue">NO</variable></defaultVarList>
    </step>
  </group>
  <group name="Other YES only">
    <condition><expression variable="Other" operator="equals" value="YES"/></condition>
    <step name="Apply fixed branch image" type="BDD_InstallOS">
      <defaultVarList><variable name="ImageFile">fixed-branch.wim</variable></defaultVarList>
      <action>cscript.exe LTIApply.wsf</action>
    </step>
  </group>
</sequence>
'@
    $mutable =& $preflightModule {
        param($ts, $root, $log)
        $variables = @{ DeployRoot = $root; Mode = 'YES'; Other = 'YES' }
        $appFailure = try { $null = Get-RdtApplicationPreflight -Variables $variables -Sequence (Import-RdtTaskSequence $ts) -Context @{ LogPath = $log }; '' } catch { $_.Exception.Message }
        @{ Image = Get-RdtTaskSequenceTargetStatus -Variables $variables -TaskSequencePath $ts -Wizard; AppFailure = $appFailure }
    } $mutableTs $preflightTemp $preflightLog
    Assert-True (-not ($mutable.Image.Reasons -match 'missing.wim')) 'preflight defers an image whose condition an earlier step can change'
    Assert-Contains ($mutable.Image.Reasons -join ' ') 'fixed-branch.wim' 'preflight still checks a branch whose condition only disabled steps change'
    Assert-Equal '' $mutable.AppFailure 'preflight defers a mandatory app whose condition an earlier step can change'

    $replacedTs = Join-Path $preflightTemp 'Replaced.xml'
    Write-TestFile $replacedTs @'
<sequence name="Replaced inputs">
  <step name="Pick image" type="SMS_TaskSequence_SetVariableAction">
    <defaultVarList><variable name="VariableName">ImageFile</variable><variable name="VariableValue">later.wim</variable></defaultVarList>
  </step>
  <step name="Pick apps" type="SMS_TaskSequence_SetVariableAction">
    <defaultVarList><variable name="VariableName">MandatoryApplications001</variable><variable name="VariableValue">{later}</variable></defaultVarList>
  </step>
  <step name="Apply" type="BDD_InstallOS"><action>cscript.exe LTIApply.wsf</action></step>
  <step name="Apps" type="BDD_InstallApplication"><action>cscript.exe ZTIApplications.wsf</action></step>
</sequence>
'@
    $replaced = & $preflightModule {
        param($ts, $root, $log)
        $variables = @{ DeployRoot = $root; ImageFile = 'startup-missing.wim'; MandatoryApplications001 = '{startup-missing}' }
        $appFailure = try { $null = Get-RdtApplicationPreflight -Variables $variables -Sequence (Import-RdtTaskSequence $ts) -Context @{ LogPath = $log }; '' } catch { $_.Exception.Message }
        @{ Image = Get-RdtTaskSequenceTargetStatus -Variables $variables -TaskSequencePath $ts -Wizard; AppFailure = $appFailure }
    } $replacedTs $preflightTemp $preflightLog
    Assert-True (-not ($replaced.Image.Reasons -match 'startup-missing')) 'preflight defers an image an earlier step replaces'
    Assert-Equal '' $replaced.AppFailure 'preflight defers mandatory applications an earlier step replaces'

    $aliasTs = Join-Path $preflightTemp 'Alias.xml'
    Write-TestFile $aliasTs @'
<sequence name="Aliased inputs">
  <step name="Pick image" type="SMS_TaskSequence_SetVariableAction">
    <defaultVarList><variable name="VariableName">Picked</variable><variable name="VariableValue">later.wim</variable></defaultVarList>
  </step>
  <step name="Apply" type="BDD_InstallOS"><action>cscript.exe LTIApply.wsf</action>
    <defaultVarList><variable name="ImageFile">%ChosenImage%</variable></defaultVarList></step>
</sequence>
'@
    $aliased = & $preflightModule {
        param($ts, $root)
        # ChosenImage names Picked through a chain; the setter replaces Picked, so the startup value never reaches the step.
        # Mandatory applications with a reference are already left to installation by Get-RdtApplicationPreflight.
        $variables = @{ DeployRoot = $root; ChosenImage = '%Picked%'; Picked = 'startup-missing.wim' }
        Get-RdtTaskSequenceTargetStatus -Variables $variables -TaskSequencePath $ts -Wizard
    } $aliasTs $preflightTemp
    Assert-True (-not ($aliased.Reasons -match 'startup-missing')) 'preflight defers an image whose referenced variable an earlier step replaces'

    $aliasAppTs = Join-Path $preflightTemp 'AliasApps.xml'
    Write-TestFile $aliasAppTs @'
<sequence name="Aliased apps">
  <step name="Pick app" type="SMS_TaskSequence_SetVariableAction">
    <defaultVarList><variable name="VariableName">PickedApp</variable><variable name="VariableValue">{later}</variable></defaultVarList>
  </step>
  <step name="Apply" type="BDD_InstallOS"><action>cscript.exe LTIApply.wsf</action>
    <defaultVarList><variable name="ImageFile">fixed-missing.wim</variable></defaultVarList></step>
  <step name="Apps" type="BDD_InstallApplication"><action>cscript.exe ZTIApplications.wsf</action>
    <defaultVarList><variable name="MandatoryApplications001">%PickedApp%</variable></defaultVarList></step>
</sequence>
'@
    $aliasApps = & $preflightModule {
        param($ts, $root, $log)
        # The step default expands to a concrete ID before the reference filter, so the write analysis must defer it.
        # ImageFile at startup names PickedApp too, but the apply step's literal default replaces it.
        $variables = @{ DeployRoot = $root; PickedApp = '{startup-missing}'; ImageFile = '%PickedApp%' }
        $appFailure = try { $null = Get-RdtApplicationPreflight -Variables $variables -Sequence (Import-RdtTaskSequence $ts) -Context @{ LogPath = $log }; '' } catch { $_.Exception.Message }
        @{ Image = Get-RdtTaskSequenceTargetStatus -Variables $variables -TaskSequencePath $ts -Wizard; AppFailure = $appFailure }
    } $aliasAppTs $preflightTemp $preflightLog
    Assert-Equal '' $aliasApps.AppFailure 'preflight defers a mandatory app whose step default names a variable an earlier step replaces'
    Assert-Contains ($aliasApps.Image.Reasons -join ' ') 'fixed-missing.wim' 'a literal step default is still checked when the startup value it replaces names a changing variable'

    # Step defaults expand in order: an alias they introduce follows an earlier write, a literal before the read replaces it.
    $orderTs = Join-Path $preflightTemp 'Order.xml'
    $ordered = foreach ($defaults in '<variable name="Selected">%Picked%</variable><variable name="ImageFile">%Selected%</variable>',
        '<variable name="Picked">chosen-missing.wim</variable><variable name="ImageFile">%Picked%</variable>',
        '<variable name="Selected">Picked</variable><variable name="ImageFile">%%Selected%%</variable>') {
        Write-TestFile $orderTs @"
<sequence name="Ordered defaults">
  <step name="Pick image" type="SMS_TaskSequence_SetVariableAction">
    <defaultVarList><variable name="VariableName">Picked</variable><variable name="VariableValue">later.wim</variable></defaultVarList>
  </step>
  <step name="Apply" type="BDD_InstallOS"><action>cscript.exe LTIApply.wsf</action><defaultVarList>$defaults</defaultVarList></step>
</sequence>
"@
        & $preflightModule {
            param($ts, $root)
            $variables = @{ DeployRoot = $root; Selected = 'stale-missing.wim'; Picked = 'startup-missing.wim' }
            (Get-RdtTaskSequenceTargetStatus -Variables $variables -TaskSequencePath $ts -Wizard).Reasons -join ' '
        } $orderTs $preflightTemp
    }
    Assert-True (-not ($ordered[0] -match 'missing\.wim')) 'preflight defers an image a step default aliases to a variable an earlier step replaces'
    Assert-Contains $ordered[1] 'chosen-missing.wim' 'preflight checks an image whose variable a step default fixes before the image reads it'
    Assert-True (-not ($ordered[2] -match 'missing\.wim')) 'preflight defers an image whose reference is built by expansion from a variable an earlier step replaces'

    $tpmTs = Join-Path $preflightTemp 'Tpm.xml'
    Write-TestFile $tpmTs '<sequence minimumTpmVersion="1.2"><globalVarList><variable name="MinimumTpmVersion">2.0</variable></globalVarList></sequence>'
    $tpmConflict = & $preflightModule { param($ts) Get-RdtTaskSequenceTargetStatus -Variables @{} -TaskSequencePath $ts -TpmVersion '2.0' } $tpmTs
    Assert-Contains ($tpmConflict.Reasons -join ' ') 'MinimumTpmVersion is 2.0' 'conflicting TPM requirements are rejected, so the published minimum is the checked one'
    Write-TestFile $tpmTs '<sequence><globalVarList><variable name="MinimumTpmVersion">1.2</variable></globalVarList></sequence>'
    $tpmOlder = & $preflightModule { param($ts) Get-RdtTaskSequenceTargetStatus -Variables @{} -TaskSequencePath $ts -TpmVersion '2.0' } $tpmTs
    Assert-Equal 0 $tpmOlder.Reasons.Count 'a TPM 1.2 requirement passes on TPM 2.0'

    $retry = & $preflightModule {
        param($root, $log)
        function Install-RdtApplication { param($Guid, $Context) if ($Guid -eq '{reboot}') { 3010 } else { 0 } }
        $vars = @{
            DeployRoot = $root; RetryOptionalApplications = 'YES'
            RdtOptionalApplicationFailures001 = '{ok}'; RdtOptionalApplicationFailures002 = '{reboot}'
        }
        Complete-RdtOptionalApplications -Context @{ Variables = $vars; LogPath = $log; Simulate = $false; StepNumber = 1; TotalSteps = 1 }
        $vars
    } $preflightTemp $preflightLog
    Assert-Equal '{ok}' $retry.InstalledApplications001 'a successful retry records the installed app'
    Assert-Equal '{reboot}' $retry.InstalledApplications002 'a successful retry requesting a restart records the installed app'
    Assert-Equal 'YES' $retry.RdtApplicationRebootPending 'an application retry preserves its restart request'

    Write-TestFile (Join-Path $preflightTemp 'Control\Applications.xml') '<applications><application guid="{a}"><Name>Tool</Name></application><application guid="{b}"><Name>Other</Name></application></applications>'
    $begun = & $preflightModule {
        param($root, $log)
        function Install-RdtApplication { param($Guid, $Context) if ($Guid -eq '{a}') { 1641 } else { 0 } }
        $vars = @{ DeployRoot = $root; RetryOptionalApplications = 'YES'; RdtOptionalApplicationFailures001 = '{a}'; RdtOptionalApplicationFailures002 = '{b}'
            RdtApplicationResults = '[{"Name":"Tool","Status":"failed"},{"Name":"Other","Status":"failed"}]' }
        $context = @{ Variables = $vars; LogPath = $log; Simulate = $false; StepNumber = 1; TotalSteps = 1 }
        $state = { "$($vars.InstalledApplications001)|$($vars.RdtOptionalApplicationFailures001)|$($vars.RdtApplicationRebootPending)|$($vars.RdtOptionalApplicationsOffered)|$(@(ConvertFrom-RdtApplicationResults $vars.RdtApplicationResults | ForEach-Object { "$($_.Name)=$($_.Status)" }) -join ',')" }
        Complete-RdtOptionalApplications -Context $context; & $state
        $vars.RdtApplicationRebootPending = ''
        Complete-RdtOptionalApplications -Context $context; & $state
    } $preflightTemp $preflightLog
    Assert-Equal '{a}|{b}|YES||Tool=done,Other=failed' $begun[0] 'an installer that restarts the PC in the retry worked, and the next one waits for the restart'
    Assert-Equal '{a}|||YES|Tool=done,Other=done' $begun[1] 'after the restart the rest is retried, and the summary has the last result'

    $plan = Get-RdtValidatePlan -Variables @{
        DeploymentType = 'REFRESH'; DriveSizeMB = '6,000'; ImageSize = 'invalid'; ImageSizeMultiplier = 'NaN'
        Memory = '1,000'; ProcessorSpeed = '1,000'; ImageMemory = 'unknown'; ImageProcessorSpeed = 'unknown'
    } -Facts @{ MemoryMB = 128; ProcessorSpeedMHz = 100; DriveSizeMB = 6000 }
    foreach ($setting in 'DriveSizeMB', 'ImageSize', 'ImageSizeMultiplier', 'Memory', 'ProcessorSpeed', 'ImageMemory', 'ImageProcessorSpeed') {
        Assert-True ([bool]($plan.Failures | Where-Object { $_.Message -like "Invalid $setting setting*" })) "invalid $setting is reported as a validation failure"
    }
    Assert-Contains ($plan.Failures.Message -join ' ') '128MB of memory is not sufficient' 'validation uses detected memory when its override is invalid'
    Assert-Contains ($plan.Failures.Message -join ' ') 'Processor speed of 100MHz is insufficient' 'validation uses detected processor speed when its override is invalid'
} finally {
    Remove-Item -LiteralPath $preflightTemp -Recurse -Force
}
