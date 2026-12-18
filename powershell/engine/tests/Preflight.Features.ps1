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
