# USMT user state and local groups. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtUserStatePlan {
    <#
        .SYNOPSIS
            Pure planner for the ZTIUserState step (USMT capture/restore).
        .DESCRIPTION
            Resolves the skip rules, the USMT tool location under the
            deployment point, the state-store path and the scanstate/
            loadstate arguments from task-sequence variables. Mirrors the
            logic of ZTIUserState.wsf without any side effects, so it can
            be unit-tested outside WinPE.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [Parameter(Mandatory)][ValidateSet('Capture', 'Restore')][string]$Mode
    )

    # legacy bypasses user state entirely when it is disabled or on a server.
    $userDataLocation = Get-RdtVariable $Variables 'UserDataLocation'
    if ($userDataLocation -ieq 'NONE') {
        return [pscustomobject]@{
            Mode = $Mode; Skipped = $true; SkipReason = 'UserDataLocation=NONE'
            Program = ''; StatePath = ''; UsmtPath = ''; Arguments = @()
        }
    }
    if ((Get-RdtVariable $Variables 'IsServerOS') -ieq 'TRUE') {
        return [pscustomobject]@{
            Mode = $Mode; Skipped = $true; SkipReason = 'IsServerOS=TRUE'
            Program = ''; StatePath = ''; UsmtPath = ''; Arguments = @()
        }
    }

    # State store: an explicit OSDStateStorePath wins, then the Lite Touch
    # wizard's StatePath, then a UserDataLocation that is already a UNC or
    # local path, and finally UDShare\UDDir (falling back to the computer
    # name for UDDir).
    $statePath = ''
    foreach ($candidate in @(
            (Get-RdtVariable $Variables 'OSDStateStorePath'),
            (Get-RdtVariable $Variables 'StatePath'),
            $userDataLocation)) {
        if ($candidate -and ($candidate.StartsWith('\') -or $candidate -match '^[A-Za-z]:')) {
            $statePath = $candidate
            break
        }
    }
    if (-not $statePath -and $userDataLocation -ieq 'AUTO') {
        $baseDrive = (Get-RdtVariable $Variables 'OSDisk' $env:SystemDrive).TrimEnd('\')
        if ($baseDrive) { $statePath = "$baseDrive\MININT\SMSOSD\StateStore" }
    }
    if (-not $statePath) {
        $udShare = Get-RdtVariable $Variables 'UDShare'
        if ($udShare) {
            $udDir = Get-RdtVariable $Variables 'UDDir'
            if (-not $udDir) { $udDir = Get-RdtVariable $Variables 'COMPUTERNAME' ([Environment]::MachineName) }
            $statePath = Join-Path $udShare $udDir
        }
    }

    # USMT tools ship under the deployment point's Tools folder.
    $architecture = Get-RdtVariable $Variables 'Architecture'
    if (-not $architecture) { $architecture = 'X64' }
    $deployRoot = Get-RdtVariable $Variables 'DEPLOYROOT'
    $usmtPath = if ($deployRoot) { Join-Path $deployRoot "Tools\$architecture\USMT5" } else { '' }

    # Migration XMLs and the USMT config file.
    $migFiles = @()
    $rawMigFiles = Get-RdtVariable $Variables 'USMTMigFiles'
    if ($rawMigFiles) {
        $migFiles = @($rawMigFiles -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    }
    else {
        $migFiles = @('MigApp.xml', 'MigDocs.xml')
        if ((Get-RdtVariable $Variables 'OSVersion') -eq 'WinPE') { $migFiles += 'UDIOffline.xml' }
    }
    $configFile = Get-RdtVariable $Variables 'USMTConfigFile'
    if (-not $configFile) { $configFile = 'ZTIUserState_Config.xml' }

    # Restore creates local accounts (/lac); capture overwrites an existing
    # store (/o). ScanStateArgs/LoadStateArgs override the defaults.
    $isRestore = $Mode -eq 'Restore'
    $baseArgs = if ($isRestore) { Get-RdtVariable $Variables 'LoadStateArgs' } else { Get-RdtVariable $Variables 'ScanStateArgs' }
    if (-not $baseArgs) {
        $additional = if ($isRestore) {
            Get-RdtVariable $Variables 'OSDMigrateAdditionalRestoreOptions'
        }
        else {
            Get-RdtVariable $Variables 'OSDMigrateAdditionalCaptureOptions'
        }
        if ($additional) { $baseArgs = $additional }
        elseif ($isRestore) { $baseArgs = '/v:5 /c /lac' }
        else { $baseArgs = '/v:5 /c /o' }
    }

    $arguments = [System.Collections.Generic.List[string]]::new()
    if ($statePath) { [void]$arguments.Add($statePath) }
    foreach ($arg in [regex]::Matches($baseArgs, '(?:[^\s"]+|"[^"]*")+|"')) {
        if ($arg.Value -eq '"') { throw 'Unclosed quote in USMT options' }
        $arguments.Add($arg.Value.Replace('"', ''))
    }
    foreach ($mig in $migFiles) {
        $migPath = if ([IO.Path]::IsPathRooted($mig) -or -not $usmtPath) { $mig } else { Join-Path $usmtPath $mig }
        [void]$arguments.Add("/i:$migPath")
    }
    if ($configFile) {
        $configPath = if ([IO.Path]::IsPathRooted($configFile) -or -not $usmtPath) { $configFile } else { Join-Path $usmtPath $configFile }
        [void]$arguments.Add("/config:$configPath")
    }
    $profiles = Get-RdtVariable $Variables 'UDProfiles'
    foreach ($user in (@($profiles -split ',') | ForEach-Object { $_.Trim() } | Where-Object { $_ })) {
        [void]$arguments.Add("/ui:$user")
    }
    $encryptionKey = ''
    if ((Get-RdtVariable $Variables 'ForceEncryption') -ieq 'YES') {
        $encryptionKey = Get-RdtVariable $Variables 'UserDataKey'
        if ([string]::IsNullOrWhiteSpace($encryptionKey)) { throw 'ForceEncryption requires UserDataKey' }
        $arguments.Add($(if ($isRestore) { '/decrypt' } else { '/encrypt' }))
    }

    [pscustomobject]@{
        Mode          = $Mode
        Skipped       = $false
        SkipReason    = ''
        Program       = if ($isRestore) { 'loadstate.exe' } else { 'scanstate.exe' }
        StatePath     = $statePath
        UsmtPath      = $usmtPath
        Arguments     = @($arguments)
        EncryptionKey = $encryptionKey
    }
}

function Invoke-RdtUserState {
    <#
        .SYNOPSIS
            Runs the ZTIUserState step: USMT state capture or restore.
        .DESCRIPTION
            Planning lives in Get-RdtUserStatePlan. This executor applies
            the skip rules, validates the state store on restore and
            runs scanstate/loadstate from the deployment point's Tools
            folder. USMT exit code 3 (USMT_WOULD_HAVE_FAILED under /c) is
            treated as success, mirroring ZTIUserState.wsf.
    #>
    param(
        [Parameter(Mandatory)][hashtable]$Context,
        [Parameter(Mandatory)][ValidateSet('Capture', 'Restore')][string]$Mode
    )

    try {
        $plan = Get-RdtUserStatePlan -Variables $Context.Variables -Mode $Mode
    }
    catch {
        Write-RdtLog -Message "user state: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
        return 1
    }

    if ($plan.Skipped) {
        Write-RdtLog -Message "user state: skipped ($($plan.SkipReason))" -Path $Context.LogPath
        return 0
    }

    $verb = if ($Mode -eq 'Restore') { 'restore' } else { 'capture' }
    Write-RdtLog -Message "user state: $verb -> $($plan.StatePath)" -Path $Context.LogPath
    # A local store must survive LTIApply CleanDrive, which keeps only OSDStateStorePath.
    if ($Mode -eq 'Capture' -and $plan.StatePath -match '^[A-Za-z]:' -and -not (Get-RdtVariable $Context.Variables 'OSDStateStorePath')) {
        $Context.Variables['OSDStateStorePath'] = $plan.StatePath
    }
    if ($Context.Simulate) { return 0 }

    if (-not $plan.StatePath -or -not (Test-Path -LiteralPath $plan.StatePath)) {
        if ($Mode -eq 'Restore') {
            if (-not $plan.StatePath) {
                Write-RdtLog -Message 'user state: no state store path configured for restore' -Level WARN -Path $Context.LogPath
                return 0
            }
            Write-RdtLog -Message "user state: expected store unavailable at '$($plan.StatePath)'" -Path $Context.LogPath -Level ERROR
            return 1
        }
        # Capture: ZTI pre-creates the destination so a bad path fails fast.
        try { New-Item -ItemType Directory -Path $plan.StatePath -Force -ErrorAction Stop | Out-Null }
        catch { Write-RdtLog -Level WARN -Path $Context.LogPath -Message "user state: cannot prepare capture directory: $($_.Exception.Message)" }
    }

    if (-not $plan.UsmtPath) {
        Write-RdtLog -Message 'user state: DEPLOYROOT is not set; cannot locate USMT tools' -Level ERROR -Path $Context.LogPath
        return 1
    }

    $tool = Join-Path $plan.UsmtPath $plan.Program
    if (-not (Test-Path -LiteralPath $tool)) {
        Write-RdtLog -Message "user state: $tool not found; deploy USMT under Tools" -Level ERROR -Path $Context.LogPath
        return 1
    }

    $runArgs = @($plan.Arguments | Where-Object {
        if ($_ -like '/config:*') {
            $cfg = $_.Substring(8)
            if (-not (Get-RdtVariable $Context.Variables 'USMTConfigFile') -and -not (Test-Path -LiteralPath $cfg)) { return $false }
        }
        $true
    })
    $keyFile = ''
    try {
        if ($plan.EncryptionKey) {
            Add-RdtSecret $plan.EncryptionKey
            $keyFile = Join-Path ([IO.Path]::GetTempPath()) ('rdt-usmt-key-' + [guid]::NewGuid().ToString('N') + '.txt')
            [IO.File]::Open($keyFile, 'CreateNew', 'Write', 'None').Dispose()
            $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            & icacls.exe $keyFile /inheritance:r /grant:r '*S-1-5-18:F' '*S-1-5-32-544:F' "*${me}:F" *> $null
            if ($LASTEXITCODE -ne 0) { throw "cannot restrict access to USMT key file (icacls exit $LASTEXITCODE)" }
            [IO.File]::WriteAllText($keyFile, $plan.EncryptionKey, [Text.UTF8Encoding]::new($false))
            $runArgs += "/keyfile:$keyFile"
        }
        & $tool @runArgs 2>&1 | ForEach-Object {
            if ("$_") { Write-RdtLog -Message "[user state] $_" -Path $Context.LogPath }
        }
        $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
    }
    catch {
        Write-RdtLog -Message "user state: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
        return 1
    }
    finally {
        if ($keyFile -and (Test-Path -LiteralPath $keyFile)) { Remove-Item -LiteralPath $keyFile -Force -ErrorAction SilentlyContinue }
    }

    # USMT exit code 3 means /c skipped errors (USMT_WOULD_HAVE_FAILED); still success.
    if ($exit -eq 3) {
        Write-RdtLog -Message 'user state: completed with USMT_WOULD_HAVE_FAILED (rc 3)' -Path $Context.LogPath
        return 0
    }
    if ($exit -ne 0) {
        Write-RdtLog -Message "user state: $($plan.Program) exited $exit" -Level ERROR -Path $Context.LogPath
        return 1
    }
    return 0
}

function Get-RdtGroupsPlan {
    <#
        Pure ZTIGroups logic. CaptureGroups=NO skips; ALL adds every local
        group (Name,Description) not already listed; an empty list defaults
        to Administrators and Power Users. Capture specs look up members in
        the supplied LocalGroups facts; restore specs read member list
        variables named after the group with spaces removed.
    #>
    param(
        $Variables,
        [Parameter(Mandatory)][ValidateSet('Capture', 'Restore')][string]$Mode,
        [AllowNull()][object[]]$LocalGroups
    )

    if ($null -eq $LocalGroups) { $LocalGroups = @() }
    $notes = [System.Collections.Generic.List[string]]::new()
    $entries = [System.Collections.Generic.List[string]]::new()
    foreach ($entry in @(Get-RdtListVariable -Variables $Variables -Name 'Groups')) {
        $entries.Add([string]$entry)
    }

    if ($Mode -eq 'Capture') {
        $captureGroups = [string](Get-RdtVariable $Variables 'CaptureGroups')
        if ($captureGroups -ieq 'NO') {
            return [pscustomobject]@{
                Mode = 'Capture'; Skipped = $true; SkipReason = 'CaptureGroups=NO'
                Groups = @(); GroupList = @(); Notes = @($notes)
            }
        }
        if ($captureGroups -ieq 'ALL') {
            foreach ($local in @($LocalGroups)) {
                if ($null -eq $local) { continue }
                $name = [string]$local.Name
                $description = [string]$local.Description
                $combined = if ($description) { "$name,$description" } else { $name }
                $exists = $false
                foreach ($existing in $entries) {
                    if ($existing -ieq $name -or $existing -ieq $combined) { $exists = $true; break }
                }
                if (-not $exists) {
                    $entries.Add($combined)
                    $notes.Add("Adding $name to the list of groups to capture.")
                }
            }
        }
        if ($entries.Count -eq 0) {
            $entries.Add('Administrators')
            $entries.Add('Power Users')
        }
        $specs = [System.Collections.Generic.List[object]]::new()
        foreach ($entry in $entries) {
            $name = $entry
            $description = ''
            $comma = $entry.IndexOf(',')
            if ($comma -ge 0) {
                $name = $entry.Substring(0, $comma).Trim()
                $description = $entry.Substring($comma + 1)
            }
            else { $name = $entry.Trim() }
            if (-not $name) { continue }
            $variableName = $name -replace '\s', ''
            $members = [System.Collections.Generic.List[string]]::new()
            $match = @($LocalGroups | Where-Object { $null -ne $_ -and [string]$_.Name -ieq $name }) | Select-Object -First 1
            if ($null -ne $match -and $null -ne $match.Members) {
                foreach ($member in @($match.Members)) {
                    if ($member -and -not $members.Contains([string]$member)) { $members.Add([string]$member) }
                }
            }
            $specs.Add([pscustomobject]@{
                Name = $name; Description = $description
                VariableName = $variableName; Members = @($members)
            })
        }
        return [pscustomobject]@{
            Mode = 'Capture'; Skipped = $false; SkipReason = ''
            Groups = @($specs); GroupList = @($entries); Notes = @($notes)
        }
    }

    if ($entries.Count -eq 0) {
        $entries.Add('Administrators')
        $entries.Add('Power Users')
    }
    $specs = [System.Collections.Generic.List[object]]::new()
    foreach ($entry in $entries) {
        $name = $entry
        $description = ''
        $comma = $entry.IndexOf(',')
        if ($comma -ge 0) {
            $name = $entry.Substring(0, $comma).Trim()
            $description = $entry.Substring($comma + 1)
        }
        else { $name = $entry.Trim() }
        if (-not $name) { continue }
        $variableName = $name -replace '\s', ''
        $members = @(Get-RdtListVariable -Variables $Variables -Name $variableName)
        $specs.Add([pscustomobject]@{
            Name = $name; Description = $description
            VariableName = $variableName; Members = @($members)
        })
    }
    return [pscustomobject]@{
        Mode = 'Restore'; Skipped = $false; SkipReason = ''
        Groups = @($specs); GroupList = @($entries); Notes = @($notes)
    }
}

function Get-RdtLocalGroupName {
    <# Translate well-known English group names to the local name via SID. #>
    param([Parameter(Mandatory)][string]$Name, [string]$LogPath)

    $sids = @{
        Administrators = 'S-1-5-32-544'
        Users          = 'S-1-5-32-545'
        Guests         = 'S-1-5-32-546'
        'Power Users'  = 'S-1-5-32-547'
    }
    if (-not $sids.ContainsKey($Name)) { return $Name }
    if (-not $IsWindows) { return $Name }
    try {
        $group = Get-LocalGroup -SID $sids[$Name] -ErrorAction Stop
        if ($group) { return $group.Name }
    }
    catch { Write-RdtLog -Level WARN -Path $LogPath -Message "groups: cannot translate '$Name' by SID, using original name: $($_.Exception.Message)" }
    return $Name
}

function Invoke-RdtGroups {
    param(
        [Parameter(Mandatory)][hashtable]$Context,
        [Parameter(Mandatory)][ValidateSet('Capture', 'Restore')][string]$Mode
    )

    $variables = $Context.Variables
    $localGroups = @()
    if ($Mode -eq 'Capture' -and $IsWindows) {
        try {
            $captureAll = ([string](Get-RdtVariable $variables 'CaptureGroups')) -ieq 'ALL'
            foreach ($group in @(Get-LocalGroup -ErrorAction Stop)) {
                $members = @()
                if ($captureAll) {
                    try {
                        $members = @(Get-LocalGroupMember -Group $group.Name -ErrorAction Stop |
                            ForEach-Object { [string]$_.Name })
                    }
                    catch { Write-RdtLog -Level WARN -Path $Context.LogPath -Message "groups: cannot read members of '$($group.Name)': $($_.Exception.Message)" }
                }
                $localGroups += [pscustomobject]@{
                    Name = $group.Name; Description = $group.Description; Members = @($members)
                }
            }
        }
        catch {
            Write-RdtLog -Message "groups: cannot enumerate local groups: $($_.Exception.Message)" `
                -Level WARN -Path $Context.LogPath
        }
    }

    $plan = Get-RdtGroupsPlan -Variables $variables -Mode $Mode -LocalGroups $localGroups
    if ($plan.Skipped) {
        Write-RdtLog -Message "groups: skipped ($($plan.SkipReason))" -Path $Context.LogPath
        return 0
    }
    foreach ($note in $plan.Notes) { Write-RdtLog -Message "groups: $note" -Path $Context.LogPath }

    if ($Context.Simulate) {
        foreach ($spec in $plan.Groups) {
            Write-RdtLog -Message "groups: simulate $Mode '$($spec.Name)' ($($spec.VariableName))" -Path $Context.LogPath
        }
        return 0
    }

    if ($Mode -eq 'Capture') {
        foreach ($spec in $plan.Groups) {
            $translated = Get-RdtLocalGroupName -Name $spec.Name -LogPath $Context.LogPath
            $actual = @($localGroups | Where-Object { $_.Name -ieq $translated -or $_.Name -ieq $spec.Name }) | Select-Object -First 1
            $members = [System.Collections.Generic.List[string]]::new()
            if ($null -ne $actual) {
                if ($null -ne $actual.Members -and @($actual.Members).Count -gt 0) {
                    foreach ($m in @($actual.Members)) { if (-not $members.Contains([string]$m)) { $members.Add([string]$m) } }
                }
                else {
                    try {
                        foreach ($m in @(Get-LocalGroupMember -Group $actual.Name -ErrorAction Stop)) {
                            $memberName = [string]$m.Name
                            if (-not $members.Contains($memberName)) { $members.Add($memberName) }
                        }
                    }
                    catch {
                        Write-RdtLog -Message "groups: cannot read members of '$($actual.Name)': $($_.Exception.Message)" `
                            -Level WARN -Path $Context.LogPath
                    }
                }
            }
            else {
                foreach ($m in @($spec.Members)) { if (-not $members.Contains([string]$m)) { $members.Add([string]$m) } }
            }
            Set-RdtListVariable -Variables $variables -Name $spec.VariableName -Values @($members)
            Write-RdtLog -Message "groups: captured $($members.Count) member(s) from '$($spec.Name)' into $($spec.VariableName)" `
                -Path $Context.LogPath
        }
        Set-RdtListVariable -Variables $variables -Name 'Groups' -Values @($plan.GroupList)
        return 0
    }

    foreach ($spec in $plan.Groups) {
        $translated = Get-RdtLocalGroupName -Name $spec.Name -LogPath $Context.LogPath
        $present = $false
        try {
            $existing = @(Get-LocalGroup -ErrorAction Stop | Where-Object {
                $_.Name -ieq $spec.Name -or $_.Name -ieq $translated
            })
            $present = $existing.Count -gt 0
        }
        catch { Write-RdtLog -Level WARN -Path $Context.LogPath -Message "groups: cannot check for '$($spec.Name)': $($_.Exception.Message)" }
        if (-not $present) {
            Write-RdtLog -Message "groups: creating group '$($spec.Name)'" -Path $Context.LogPath
            try {
                if ($spec.Description) {
                    New-LocalGroup -Name $spec.Name -Description $spec.Description -ErrorAction Stop | Out-Null
                }
                else {
                    New-LocalGroup -Name $spec.Name -ErrorAction Stop | Out-Null
                }
            }
            catch {
                Write-RdtLog -Message "groups: cannot create group '$($spec.Name)': $($_.Exception.Message)" `
                    -Level ERROR -Path $Context.LogPath
                return 1
            }
        }
        $members = @($spec.Members)
        if ($members.Count -eq 0) {
            Write-RdtLog -Message "groups: no members specified for '$($spec.Name)'" -Path $Context.LogPath
            continue
        }
        foreach ($member in $members) {
            try {
                Add-LocalGroupMember -Group $translated -Member $member -ErrorAction Stop
                Write-RdtLog -Message "groups: added '$member' to '$($spec.Name)'" -Path $Context.LogPath
            }
            catch {
                $message = $_.Exception.Message
                if ($message -match 'already a member|exists') {
                    Write-RdtLog -Message "groups: '$member' is already a member of '$($spec.Name)'" -Path $Context.LogPath
                }
                else {
                    Write-RdtLog -Message "groups: unable to add '$member' to '$($spec.Name)': $message" `
                        -Level WARN -Path $Context.LogPath
                }
            }
        }
    }
    return 0
}
