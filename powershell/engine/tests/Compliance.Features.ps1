# The check at the end of a deployment.
$coModule = Get-Module Rdt
$check = { param($v, $f) & $coModule { param($a, $b) Get-RdtComplianceResults -Variables (New-RdtVariableTable -Initial $a) -Facts $b } $v $f }
$one = { param($name, $v, $f) (& $check $v $f) | Where-Object Check -EQ $name }

$none = @(& $check @{} @{})
Assert-Equal '8|8' "$($none.Count)|$(@($none | Where-Object Result -EQ 'not applicable').Count)" 'without rules nothing is wanted, and nothing fails'
Assert-Equal 'not applicable' (& $one 'BitLocker' @{ ComplianceBitLocker = 'NO' } @{}).Result 'NO turns a check off'

$asked = & $coModule {
    Set-Item function:New-Object { throw 'asked Windows Update' }
    function Invoke-RdtWuaJob { throw 'asked Windows Update' }
    (Get-RdtComplianceFacts -Variables @{ ComplianceUpdates = 'NO'; ComplianceJoin = 'no' }).Count
    (Get-RdtComplianceFacts -Variables @{ ComplianceUpdates = 'YES' }).Updates.Problem
    Set-Item function:New-Object { [pscustomobject]@{} }
    function Invoke-RdtWuaJob { param($Start, $Finish, $Timeout, $Label) $null = $Start, $Finish; throw "$Label $($Timeout.TotalMinutes)" }
    (Get-RdtComplianceFacts -Variables @{ ComplianceUpdates = 'YES' }).Updates.Problem
}
Assert-Equal '0|asked Windows Update|search 15' ($asked -join '|') 'NO reads nothing, and the search for updates has a time limit'

$wanted = @{ ComplianceBitLocker = 'YES'; ComplianceTpm = 'YES'; ComplianceSecureBoot = 'YES'; ComplianceDefender = 'YES'; ComplianceFirewall = 'YES'; ComplianceUpdates = 'YES'; ComplianceJoin = 'example.com, ENTRA'; ComplianceApplications = 'YES' }
$good = @{ BitLocker = @{ On = $true; State = 'FullyEncrypted'; Percent = 100; Recovery = $true }; Tpm = @{ Version = '2.0' }; SecureBoot = @{ On = $true }; Defender = @{ On = $true; RealTime = $true; Age = 1 }
    Firewall = @{ Off = @() }; Updates = @{ Missing = @() }; Join = @{ Domain = 'EXAMPLE.com'; Entra = $true }
    Applications = @{ Installed = @('{K}'); UninstallKeys = @{ 'Tool' = '{K}' }; Results = @(@{ Name = 'Tool'; Status = 'done' }) } }
Assert-Equal 8 @((& $check $wanted $good) | Where-Object Result -EQ 'passed').Count 'a PC as wanted passes every check'
$bad = @{ BitLocker = @{ On = $false; State = 'EncryptionInProgress'; Percent = 40; Recovery = $true }; Tpm = @{ Version = '1.2' }; SecureBoot = @{ Problem = 'not supported on this platform' }; Defender = @{ On = $true; RealTime = $true; Age = 9 }
    Firewall = @{ Off = @('Public') }; Updates = @{ Missing = @('KB1', 'KB2', 'KB3', 'KB4') }; Join = @{ Domain = 'example.com'; Entra = $false }
    Applications = @{ Installed = @(); UninstallKeys = @{ 'Tool' = '{K}' }; Results = @(@{ Name = 'Tool'; Status = 'done' }, @{ Name = 'Other'; Status = 'failed' }) } }
$lines = @(& $check $wanted $bad)
Assert-Equal 8 @($lines | Where-Object Result -EQ 'failed').Count 'each difference fails its check'
$found = $lines | ForEach-Object Found | Out-String
foreach ($text in 'Still encrypting, 40%', 'TPM 1.2', 'Cannot be read: not supported', 'definitions 9 days old', 'Off for Public', '4 missing: KB1; KB2; KB3', 'Tool (no longer registered), Other (failed)') { Assert-Contains $found $text "the result says: $text" }
Assert-Equal 'passed' (& $one 'Defender' @{ ComplianceDefender = 'YES'; ComplianceDefenderDays = '10' } $bad).Result 'the age of the definitions is a rule'
Assert-Equal 'passed' (& $one 'Domain or Entra ID' @{ ComplianceJoin = 'WORKGROUP' } @{ Join = @{ Domain = ''; Entra = $false } }).Result 'a workgroup can be wanted too'
Assert-Equal 'not applicable' (& $one 'Applications' @{ ComplianceApplications = 'YES' } @{ Applications = @{ Installed = @(); UninstallKeys = @{}; Results = @() } }).Result 'without chosen applications there is nothing to check'
Assert-Equal 'failed' (& $one 'TPM' @{ ComplianceTpm = '2.0' } @{}).Result 'a fact nobody could read never passes'

# The step, with this PC replaced inside the module.
$real = & $coModule { ${function:Get-RdtComplianceFacts} }
$coDir = New-TempDir
try {
    & $coModule { function script:Get-RdtComplianceFacts { param($Variables) $null = $Variables; @{ Tpm = @{ Version = '' }; SecureBoot = @{ On = $true } } } }
    $run = { param($phase, $v) $script:coContext = @{ Phase = $phase; Simulate = $false; StepSkipped = $false; LogPath = (Join-Path $coDir 'co.log'); Variables = (& $coModule { param($x) New-RdtVariableTable -Initial $x } $v) }
        & $coModule { param($x) Invoke-RdtCompliance -Context $x } $script:coContext }
    Assert-Equal 0 (& $run 'FullOS' @{ ComplianceTpm = '2.0'; ComplianceSecureBoot = 'YES' }) 'a failed check is a warning'
    $summary = & $coModule { param($v) New-RdtFinishSummary -Variables $v -Succeeded } $script:coContext.Variables
    Assert-Equal 'failed|passed' "$(($summary.Compliance | Where-Object { $_.Check -eq 'TPM' }).Result)|$(($summary.Compliance | Where-Object { $_.Check -eq 'Secure Boot' }).Result)" 'the finish summary has the results'
    Assert-Equal 1 (& $run 'FullOS' @{ ComplianceTpm = '2.0'; ComplianceFail = 'YES' }) 'ComplianceFail=YES fails the deployment'
    Assert-Equal 0 (& $run 'FullOS' @{ ComplianceSecureBoot = 'YES'; ComplianceFail = 'YES' }) 'ComplianceFail=YES lets a good PC pass'
    Assert-Equal 0 (& $run 'WinPE' @{ ComplianceTpm = '2.0'; ComplianceFail = 'YES' }) 'WinPE is not checked'
    Assert-True $script:coContext.StepSkipped 'in WinPE the step shows as skipped'
    $keep = & $coModule { ${function:Complete-RdtOptionalApplications} }
    & $coModule { function script:Complete-RdtOptionalApplications { param($Context) $Context.Variables['RdtOptionalApplicationsOffered'] = 'YES'; $Context.Variables['RdtApplicationRebootPending'] = $script:coPending } }
    try {
        $late = @{ ComplianceSecureBoot = 'YES'; RdtOptionalApplicationFailures001 = '{a}' }
        & $coModule { $script:coPending = '' }
        Assert-Equal '0|YES|True' "$(& $run 'FullOS' $late)|$($script:coContext.Variables['RdtOptionalApplicationsOffered'])|$([bool]$script:coContext.Variables['RdtComplianceResults'])" 'failed optional applications get their retry before the check'
        & $coModule { $script:coPending = 'YES' }
        Assert-Equal '0|true|true|False' "$(& $run 'FullOS' $late)|$($script:coContext.Variables['SMSTSRebootRequested'])|$($script:coContext.Variables['SMSTSRetryRequested'])|$($script:coContext.Variables.ContainsKey('RdtComplianceResults'))" 'when they ask for a restart, the check runs after it'
    } finally { & $coModule { param($f) Set-Item -Path function:script:Complete-RdtOptionalApplications -Value $f } $keep }
} finally {
    & $coModule { param($f) Set-Item -Path function:script:Get-RdtComplianceFacts -Value $f } $real
    Remove-Item -LiteralPath $coDir -Recurse -Force -ErrorAction SilentlyContinue
}
