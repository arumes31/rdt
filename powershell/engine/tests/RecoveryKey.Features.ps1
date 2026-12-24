# BitLocker recovery keys: where they go, the proof of the backup, and when the readable file is written.
$rkModule = Get-Module Rdt
$plan = { param($v, $recovery, $drive, $domain, $entra) & $rkModule { param($a, $b, $c, $d, $e) Get-RdtRecoveryPlan -Variables $a -Recovery $b -Drive 'C:' -KeyDrive $c -DomainJoined $d -EntraJoined $e } $v $recovery $drive $domain $entra }
$outcome = { param($p, $r) & $rkModule { param($a, $b) Get-RdtRecoveryOutcome -Plan $a -Results $b } $p $r }
$result = { param($target, $state) [pscustomobject]@{ Target = $target; State = $state; Error = 'no line' } }

Assert-Equal 'AD' ((& $plan @{} 'AD' 'D:' $true $false).Targets -join ',') 'BdeRecoveryKey=AD still means Active Directory'
Assert-Equal 'AD,ENTRA' ((& $plan @{} 'ad, AAD' '' $true $true).Targets -join ',') 'both directories can be named'
Assert-Equal 'ENTRA' ((& $plan @{} 'AUTO' '' $false $true).Targets -join ',') 'AUTO takes what the PC has joined'
Assert-Equal '' (& $plan @{} 'AD' 'C:\' $true $false).Place 'the encrypted drive is no place for its own key'

$ad = & $plan @{} 'AD' 'D:' $true $false
$good = & $outcome $ad @(& $result 'AD' 'proven')
Assert-True (-not $good.WriteFile -and $good.Safe) 'a proven backup writes no readable file'
$bad = & $outcome $ad @(& $result 'AD' 'failed')
Assert-True ($bad.WriteFile -and $bad.Safe) 'a failed backup falls back to the file'
Assert-Contains (($bad.Lines | ForEach-Object { $_[1] }) -join ' ') 'readable file on D:' 'the fallback is said clearly'
Assert-True (& $outcome $ad @(& $result 'AD' 'unproven')).WriteFile 'a backup without proof keeps the file'
Assert-True (& $outcome (& $plan @{ BdeRecoveryKeyFile = 'YES' } 'AD' 'D:' $true $false) @(& $result 'AD' 'proven')).WriteFile 'BdeRecoveryKeyFile=YES always writes it'
$lost = & $outcome (& $plan @{ BdeRecoveryKeyFile = 'NO' } 'AD' 'D:' $true $false) @(& $result 'AD' 'failed')
Assert-True (-not $lost.WriteFile -and -not $lost.Safe -and $lost.Lines[-1][0] -eq 'ERROR') 'without backup and file the step fails with a clear error'

$protector = '{0A1B2C3D-0000-0000-0000-000000000001}'
$entry = { param($id) [pscustomobject]@{ Properties = @([pscustomobject]@{ Value = 'C:' }, [pscustomobject]@{ Value = [guid]$id }) } }
$proof = { param($target, $id, $wanted) & $rkModule { param($t, $p, $e, $w) Test-RdtRecoveryEvent -Target $t -ProtectorId $p -Since (Get-Date) -TimeoutSeconds 0 -Read { param($Ids, $From) $null = $From; if (($Ids -join ',') -eq $w) { $e } else { throw 'none' } }.GetNewClosure() } $target $protector (& $entry $id) $wanted }
Assert-True (& $proof 'AD' $protector '783,784') 'the event of this key proves the backup to Active Directory'
Assert-True (& $proof 'ENTRA' $protector '845') 'the event of this key proves the backup to Entra ID'
Assert-True (-not (& $proof 'AD' ([guid]::NewGuid()) '783,784')) 'the event of another key proves nothing'
Assert-True (& $rkModule { Test-RdtEntraJoined -Status '  AzureAdJoined : YES', '  DomainJoined : NO' }) 'dsregcmd tells the Entra join'
Assert-True (-not (& $rkModule { Test-RdtEntraJoined -Status '  AzureAdJoined : NO', '  WorkplaceJoined : YES' })) 'a registered device is not joined'

# The whole step, with Windows replaced inside the module.
$rkDir = New-TempDir
try {
    & $rkModule {
        $script:rkCalls = [Collections.Generic.List[string]]::new()
        Set-Item -Path function:script:Get-CimInstance -Value { [pscustomobject]@{ PartOfDomain = $true } }
        Set-Item -Path function:script:Add-BitLockerKeyProtector -Value { param($MountPoint, [switch]$RecoveryPasswordProtector, [Alias('RecoveryPassword')]$Key, $ErrorAction, $WarningAction) $null = $RecoveryPasswordProtector, $Key, $ErrorAction, $WarningAction; $script:rkCalls.Add("add $MountPoint"); [pscustomobject]@{ KeyProtector = @([pscustomobject]@{ KeyProtectorType = 'RecoveryPassword'; KeyProtectorId = '{1}'; RecoveryPassword = '111111-222222' }) } }
        # The drive has no protector yet; $script:rkVolume is what later tries find.
        $script:rkVolume = [pscustomobject]@{ KeyProtector = @(); VolumeStatus = 'FullyDecrypted'; ProtectionStatus = 'Off' }
        Set-Item -Path function:script:Get-BitLockerVolume -Value { $script:rkVolume }
        foreach ($name in 'Enable-BitLocker', 'Resume-BitLocker', 'Remove-BitLockerKeyProtector') { Set-Item -Path "function:script:$name" -Value ([scriptblock]::Create("`$script:rkCalls.Add('$name')")) }
        Set-Item -Path function:script:Get-Tpm -Value { [pscustomobject]@{ TpmPresent = $true; TpmReady = $true } }
        Set-Item -Path function:script:Backup-BitLockerKeyProtector -Value { param($MountPoint, $KeyProtectorId, $ErrorAction) $null = $ErrorAction; $script:rkCalls.Add("ad $MountPoint $KeyProtectorId"); throw 'no domain controller' }
    }
    $log = Join-Path $rkDir 'rk.log'
    $step = @{ Variables = @{ OSDComputerName = 'PC-1' }; LogPath = $log }
    $bde = [pscustomobject]@{ Drive = 'C:'; KeyDrive = $rkDir; Recovery = 'AD'; RecoveryPassword = '' }
    Assert-True (& $rkModule { param($c, $p) Backup-RdtRecoveryKey -Context $c -Plan $p } $step $bde) 'the step goes on with the key in the file'
    Assert-Equal '111111-222222' ((Get-Content -LiteralPath (Join-Path $rkDir 'PC-1-{1}.txt') -Raw).Trim()) 'the file holds the key'
    $bde.Recovery = 'SOMETHING'
    & $rkModule { $script:rkCalls.Clear() }
    Assert-True (& $rkModule { param($c, $p) Backup-RdtRecoveryKey -Context $c -Plan $p } $step $bde) 'an unknown word fails no deployment that worked before'
    Assert-Equal 0 (& $rkModule { $script:rkCalls.Count }) 'an unknown word creates no key'
    Assert-True (-not (Get-Content -LiteralPath $log -Raw).Contains('111111-222222')) 'the recovery key is not in the log'

    # The step again after the backup failed: Windows takes no protector twice.
    $tryStep = { param($protectors, $status)
        & $rkModule { param($p, $s, $dir)
            $script:rkCalls.Clear()
            $script:rkVolume = [pscustomobject]@{ KeyProtector = @($p | ForEach-Object { [pscustomobject]@{ KeyProtectorType = $_; KeyProtectorId = "{$_}"; RecoveryPassword = '333333-444444' } }); VolumeStatus = $s; ProtectionStatus = 'On' }
            if (Get-Command Enable-BitLocker, Get-BitLockerVolume, Resume-BitLocker, Remove-BitLockerKeyProtector, Add-BitLockerKeyProtector | Where-Object CommandType -NE Function) { throw 'BitLocker is not faked' }
            $code = Invoke-RdtBitLocker -Context @{ Simulate = $false; LogPath = "$dir\bde.log"; Variables = New-RdtVariableTable @{ OSVersion = '10.0'; BdeInstallSuppress = 'NO'; BdeInstall = 'TPM'; BdeRecoveryKey = 'AD'; BdeKeyLocation = $dir; BdeWaitForEncryption = 'FALSE' } }
            "$code $($script:rkCalls -join ',')"
        } $protectors $status $rkDir }
    $drive = $env:SystemDrive
    Assert-Equal "0 Enable-BitLocker,add $drive,ad $drive {1}" (& $tryStep @() 'FullyDecrypted') 'the first try protects the drive and makes a key'
    Assert-Equal "0 ad $drive {RecoveryPassword}" (& $tryStep @('Tpm', 'RecoveryPassword') 'EncryptionInProgress') 'a second try adds nothing and backs up the key of the first'
    Assert-Equal "0 Remove-BitLockerKeyProtector,Enable-BitLocker,add $drive,ad $drive {1}" (& $tryStep @('Tpm') 'FullyDecrypted') 'a protector on a drive that was never encrypted is made again'
} finally {
    & $rkModule { Remove-Item -Path @('Get-CimInstance', 'Add-BitLockerKeyProtector', 'Backup-BitLockerKeyProtector', 'Get-BitLockerVolume', 'Enable-BitLocker', 'Resume-BitLocker', 'Remove-BitLockerKeyProtector', 'Get-Tpm' | ForEach-Object { "function:script:$_" }) }
    Remove-Item -LiteralPath $rkDir -Recurse -Force -ErrorAction SilentlyContinue
}
