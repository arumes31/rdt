#Requires -Version 7.0
<#
.SYNOPSIS
    RDT target-side deployment engine (PowerShell 7 replacement for the legacy format's
    VBScript/WSH LiteTouch scripts).

.DESCRIPTION
    Implements the deployment data plane: bootstrap rules, gather, rules
    resolution, task-sequence execution and reboot/state handling. Pure
    functions (INI parsing, rules, conditions) are separated from side
    effects so they can be tested without WinPE.
#>

Set-StrictMode -Version Latest

$script:RdtEngineRoot = $PSScriptRoot
$script:RdtVersion = '0.1.0'
$script:RdtNetworkStarted = $false

# The module's functions live in Rdt\*.ps1, one file per job. They share this module's scope.
foreach ($part in Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'Rdt') -Filter '*.ps1' | Sort-Object Name) {
    . $part.FullName
}

Export-ModuleMember -Function @(
    'ConvertFrom-RdtIniText',
    'Read-RdtIni',
    'Expand-RdtVariables',
    'Resolve-RdtSettings',
    'Invoke-RdtUserExit',
    'Invoke-RdtHook',
    'Get-RdtGatherData',
    'Import-RdtTaskSequence',
    'Test-RdtExpression',
    'Test-RdtCondition',
    'ConvertTo-RdtPartitionSizeMB',
    'Get-RdtPartitionPlan',
    'Find-RdtOsImage',
    'Get-RdtApplyImagePlan',
    'Get-RdtCaptureImagePlan',
    'Get-RdtNativeHandler',
    'Invoke-RdtInstallApplication',
    'Invoke-RdtInjectDrivers',
    'Invoke-RdtInstallUpdatesOffline',
    'Invoke-RdtWindowsUpdate',
    'Get-RdtUserStatePlan',
    'Invoke-RdtUserState',
    'Get-RdtWipeDiskPlan',
    'Invoke-RdtWipeDisk',
    'Get-RdtValidatePlan',
    'Invoke-RdtValidate',
    'Get-RdtConfigurePlan',
    'Invoke-RdtConfigure',
    'Get-RdtGroupsPlan',
    'Invoke-RdtGroups',
    'Get-RdtDomainJoinPlan',
    'Invoke-RdtDomainJoin',
    'Get-RdtOSRolePlan',
    'Invoke-RdtOSRole',
    'Get-RdtLangPacksPlan',
    'Invoke-RdtLangPacks',
    'Get-RdtPowerShellStepPlan',
    'Invoke-RdtPowerShellStep',
    'Invoke-RdtTaskSequence',
    'Write-RdtLog',
    'Start-RdtDeployment',
    'Get-RdtNetUsePlan',
    'Write-RdtStatus',
    'Get-RdtCurrentPhase',
    'Get-RdtWizardPanes',
    'Invoke-RdtWizard',
    'Find-RdtHandoffState',
    'Complete-RdtPhase',
    'Test-RdtStepPhase',
    'Get-RdtHandoffPaths',
    'Save-RdtPhaseState',
    'Read-RdtPhaseState',
    'New-RdtSetupCompleteContent',
    'New-RdtResumeTaskXml',
    'Add-RdtUnattendResume',
    'Get-RdtHandoff',
    'Start-RdtPhaseHandoff',
    'Resume-RdtDeployment',
    'Complete-RdtDeployment',
    'Complete-RdtFinish'
)
