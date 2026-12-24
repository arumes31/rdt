# BitLocker recovery keys: backup to Active Directory or Entra ID, and its proof. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtRecoveryPlan {
    <#
        Where the recovery key of a drive goes. BdeRecoveryKey (or OSDBitLockerCreateRecoveryPassword) is AD, ENTRA (or AAD),
        both separated by a comma, or AUTO for what the PC has joined. BdeRecoveryKeyFile decides about the readable file on
        the drive of BdeKeyLocation: AUTO writes it only when no backup is proven, YES always, NO never.
    #>
    param([Parameter(Mandatory)]$Variables, [string]$Recovery, [string]$Drive, [string]$KeyDrive, [bool]$DomainJoined, [bool]$EntraJoined)
    $targets = [Collections.Generic.List[string]]::new()
    $unknown = @()
    foreach ($word in $Recovery.ToUpperInvariant() -split '[,;\s]+' | Where-Object { $_ }) {
        switch ($word) {
            'AD' { $targets.Add('AD') }
            { $_ -in 'ENTRA', 'AAD', 'AZUREAD' } { $targets.Add('ENTRA') }
            'AUTO' {
                if ($DomainJoined) { $targets.Add('AD') }
                if ($EntraJoined) { $targets.Add('ENTRA') }
            }
            default { $unknown += $word }
        }
    }
    $mode = (Get-RdtVariable $Variables 'BdeRecoveryKeyFile' 'AUTO').ToUpperInvariant()
    # On the encrypted drive itself the file would be locked away with everything else.
    $place = if ($KeyDrive -and $KeyDrive.TrimEnd('\') -ine $Drive.TrimEnd('\')) { $KeyDrive } else { '' }
    [pscustomobject]@{
        Wanted  = [bool]$Recovery.Trim()
        Targets = @($targets | Select-Object -Unique)
        Unknown = @($unknown)
        File    = if ($mode -in 'YES', 'NO') { $mode } else { 'AUTO' }
        Place   = $place
    }
}

function Get-RdtRecoveryOutcome {
    <# What to do once the backups were tried. $Results are Target, State (proven, unproven or failed) and Error. #>
    param([Parameter(Mandatory)]$Plan, [object[]]$Results = @())
    $proven = @($Results | Where-Object State -EQ 'proven')
    $file = $Plan.Place -and ($Plan.File -eq 'YES' -or ($Plan.File -eq 'AUTO' -and -not $proven.Count))
    $names = @{ AD = 'Active Directory'; ENTRA = 'Entra ID' }
    $lines = [Collections.Generic.List[object]]::new()
    foreach ($r in $Results) {
        switch ($r.State) {
            'proven' { $lines.Add(@('INFO', "the recovery key is in $($names[$r.Target])")) }
            'unproven' { $lines.Add(@('WARN', "$($names[$r.Target]) took the recovery key, but Windows logged no confirmation. Look it up there before you rely on it.")) }
            default { $lines.Add(@('WARN', "the recovery key is not in $($names[$r.Target]): $($r.Error)")) }
        }
    }
    foreach ($word in $Plan.Unknown) { $lines.Add(@('WARN', "BdeRecoveryKey=$word is not known. Use AD, ENTRA or AUTO.")) }
    $safe = $proven.Count -or @($Results | Where-Object State -EQ 'unproven').Count
    if (-not $safe -and $file) { $lines.Add(@('WARN', "the only copy of the recovery key is a readable file on $($Plan.Place). Store the key and delete the file.")) }
    elseif (-not $safe) { $lines.Add(@('ERROR', 'nobody has the recovery key of this drive. When its TPM or board changes, the data is lost. Back the key up now with "manage-bde -protectors -get".')) }
    [pscustomobject]@{ WriteFile = [bool]$file; Safe = [bool]($safe -or $file); Lines = $lines.ToArray() }
}

function Test-RdtRecoveryEvent {
    <# Whether Windows logged that the directory has this key: 784 and 783 (it was there already) for Active Directory, 845 for Entra ID. #>
    param([Parameter(Mandatory)][string]$Target, [Parameter(Mandatory)][string]$ProtectorId, [Parameter(Mandatory)][datetime]$Since, [int]$TimeoutSeconds = 15,
        [scriptblock]$Read = { param($Ids, $From) Get-WinEvent -FilterHashtable @{ LogName = 'Microsoft-Windows-BitLocker/BitLocker Management'; Id = $Ids; StartTime = $From } -ErrorAction Stop })
    $ids = if ($Target -eq 'AD') { 783, 784 } else { 845 }
    $id = $ProtectorId.Trim('{', '}')
    $deadline = [datetime]::UtcNow.AddSeconds($TimeoutSeconds)
    while ($true) {
        try {
            foreach ($entry in @(& $Read $ids $Since)) {
                if (@($entry.Properties | Where-Object { ([string]$_.Value).Trim('{', '}') -ieq $id }).Count) { return $true }
            }
        } catch { Write-Verbose "BitLocker events: $($_.Exception.Message)" } # No such event yet is an error too.
        if ([datetime]::UtcNow -ge $deadline) { return $false }
        Start-Sleep -Milliseconds 500
    }
}

function Test-RdtEntraJoined {
    <# Whether this Windows has joined Entra ID, alone or beside a domain. #>
    param([string[]]$Status)
    if (-not $PSBoundParameters.ContainsKey('Status')) {
        $tool = Join-Path $env:SystemRoot 'System32\dsregcmd.exe'
        $Status = if (Test-Path -LiteralPath $tool) { @(& $tool /status 2>&1 | ForEach-Object { "$_" }) } else { @() }
    }
    [bool](@($Status) -match '^\s*AzureAdJoined\s*:\s*YES\s*$')
}

function Backup-RdtRecoveryKey {
    <# Add a recovery key to the encrypted drive of $Plan, back it up and prove it. Returns whether somebody has the key. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)]$Plan)
    $vars = $Context.Variables
    if (-not ([string]$Plan.Recovery).Trim()) {
        Write-RdtLog -Level WARN -Path $Context.LogPath -Message 'bitlocker: no recovery key was created. Set BdeRecoveryKey to AD, ENTRA or AUTO to have one.'
        return $true
    }
    $domain = [bool](Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop).PartOfDomain
    $recovery = Get-RdtRecoveryPlan -Variables $vars -Recovery $Plan.Recovery -Drive $Plan.Drive -KeyDrive $Plan.KeyDrive -DomainJoined $domain -EntraJoined (Test-RdtEntraJoined)
    if ($recovery.Unknown -and -not $recovery.Targets) {
        # As before: another word never created a key.
        Write-RdtLog -Level WARN -Path $Context.LogPath -Message "bitlocker: no recovery key was created: BdeRecoveryKey=$($recovery.Unknown -join ',') is not known. Use AD, ENTRA or AUTO."
        return $true
    }
    # A repeat of the step backs up the key it made the first time.
    $keys = { param($volume) @($volume.KeyProtector | Where-Object { $_ -and "$($_.KeyProtectorType)" -eq 'RecoveryPassword' -and (-not $Plan.RecoveryPassword -or $_.RecoveryPassword -eq $Plan.RecoveryPassword) }) }
    $found = @(& $keys (Get-BitLockerVolume -MountPoint $Plan.Drive -ErrorAction Stop))
    if (-not $found.Count) {
        $new = @{ MountPoint = $Plan.Drive; RecoveryPasswordProtector = $true; ErrorAction = 'Stop'; WarningAction = 'SilentlyContinue' }
        if ($Plan.RecoveryPassword) { $new['RecoveryPassword'] = $Plan.RecoveryPassword }
        $found = @(& $keys (Add-BitLockerKeyProtector @new))
    }
    $protector = $found[-1]
    Add-RdtSecret ([string]$protector.RecoveryPassword)
    $results = @(foreach ($target in $recovery.Targets) {
            $since = (Get-Date).AddSeconds(-2)
            try {
                if ($target -eq 'AD') { Backup-BitLockerKeyProtector -MountPoint $Plan.Drive -KeyProtectorId $protector.KeyProtectorId -ErrorAction Stop | Out-Null }
                else { BackupToAAD-BitLockerKeyProtector -MountPoint $Plan.Drive -KeyProtectorId $protector.KeyProtectorId -ErrorAction Stop | Out-Null }
                $state = if (Test-RdtRecoveryEvent -Target $target -ProtectorId $protector.KeyProtectorId -Since $since) { 'proven' } else { 'unproven' }
                [pscustomobject]@{ Target = $target; State = $state; Error = '' }
            } catch { [pscustomobject]@{ Target = $target; State = 'failed'; Error = $_.Exception.Message } }
        })
    $outcome = Get-RdtRecoveryOutcome -Plan $recovery -Results $results
    if ($outcome.WriteFile) {
        $file = Join-Path $recovery.Place "$(Get-RdtVariable $vars 'OSDComputerName' $env:COMPUTERNAME)-$($protector.KeyProtectorId).txt"
        try { Set-Content -LiteralPath $file -Value $protector.RecoveryPassword -ErrorAction Stop }
        catch {
            Write-RdtLog -Level WARN -Path $Context.LogPath -Message "bitlocker: cannot write the recovery key to $($recovery.Place): $($_.Exception.Message)"
            $recovery.Place = ''
            $outcome = Get-RdtRecoveryOutcome -Plan $recovery -Results $results
        }
    }
    foreach ($line in $outcome.Lines) { Write-RdtLog -Level $line[0] -Path $Context.LogPath -Message "bitlocker: $($line[1])" }
    $outcome.Safe
}
