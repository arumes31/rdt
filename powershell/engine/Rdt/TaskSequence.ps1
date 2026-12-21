# Task sequence runner: steps, logging, progress. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtNativeHandler {
    param([string]$Type, [string]$Action)

    if ($Type -match 'PartitionDiskAction') { return 'partition' }
    if ($Type -in @('BDD_InstallOS', 'BDD_ApplyImage', 'SMS_TaskSequence_ApplyOperatingSystemImageAction')) {
        return 'apply'
    }
    if ($Type -match 'CaptureSystemImageAction' -or $Type -eq 'BDD_CaptureImage') { return 'capture' }
    if ($Type -eq 'BDD_Gather' -or $Action -match 'ZTIGather\.wsf') { return 'gather' }
    if ($Action -match 'ZTIDiskpart\.wsf') { return 'partition' }
    if ($Action -match 'ZTIBackup\.wsf') { return 'capture' }
    # Application install step
    if ($Type -eq 'BDD_InstallApplication' -or $Type -eq 'SMS_TaskSequence_InstallApplicationAction' -or $Action -match 'ZTIApplications\.wsf') {
        return 'application'
    }
    # Driver injection step
    if ($Type -eq 'BDD_InjectDrivers' -or $Action -match 'ZTIDrivers\.wsf') {
        return 'drivers'
    }
    # Offline update/patch step
    if ($Type -eq 'BDD_InstallUpdatesOffline' -or $Action -match 'ZTIPatches\.wsf') {
        return 'patches'
    }
    # Windows Update step (online)
    if ($Action -match 'ZTIWindowsUpdate\.wsf') {
        return 'windowsupdate'
    }
    # LTIApply also handles /PE (boot image), /PE /BCD and /post (cleanup);
    # only the bare invocation applies the OS image.
    if ($Action -match 'LTIApply\.wsf' -and $Action -notmatch '/PE|/post|/BCD') { return 'apply' }
    # ZTIUserState migrates user state with USMT; /restore restores,
    # the bare invocation (legacy templates use /capture) captures.
    if ($Action -match 'ZTIUserState\.wsf') {
        if ($Action -match '/restore') { return 'userstate-restore' }
        return 'userstate-capture'
    }
    # ZTIWipeDisk sanitises every local disk before a refresh/replace.
    if ($Action -match 'ZTIWipeDisk\.wsf') { return 'wipedisk' }
    # ZTIValidate runs the pre-flight safety checks.
    if ($Action -match 'ZTIValidate\.wsf') { return 'validate' }
    # ZTIConfigure applies unattend/INI settings driven by CustomSettings.ini.
    if ($Type -eq 'BDD_Configure' -or $Action -match 'ZTIConfigure\.wsf') { return 'configure' }
    # ZTIGroups captures or restores local group membership.
    if ($Action -match 'ZTIGroups\.wsf') {
        if ($Action -match '/restore') { return 'groups-restore' }
        return 'groups-capture'
    }
    # ZTIDomainJoin verifies and recovers domain membership in State Restore.
    if ($Type -eq 'BDD_RecoverDomainJoin' -or $Action -match 'ZTIDomainJoin\.wsf') { return 'domainjoin' }
    # ZTIOSRole installs or removes server roles and features.
    if ($Type -in @('BDD_InstallRoles', 'BDD_UninstallRoles') -or $Action -match 'ZTIOSRole\.wsf') {
        if ($Type -eq 'BDD_UninstallRoles' -or $Action -match '/uninstall') { return 'osrole-uninstall' }
        return 'osrole-install'
    }
    # ZTILangPacksOnline installs language pack cabs in the full OS.
    if ($Action -match 'ZTILangPacksOnline\.wsf') { return 'langpacks' }
    # ZTIPowerShell runs an arbitrary PowerShell script from the Scripts folder.
    if ($Type -eq 'BDD_RunPowerShellAction' -or $Action -match 'ZTIPowerShell\.wsf') { return 'powershell' }
    # ZTINextPhase advances PHASE, which gates the template's phase groups.
    if ($Action -match 'ZTINextPhase\.wsf') { return 'nextphase' }
    if ($Action -match 'LTIApply\.wsf' -and $Action -match '/post') { return 'postapply' }
    if ($Action -match 'LTIApply\.wsf' -and $Action -match '/PE') {
        if ($Action -match '/BCD') { return 'bootpe-bcd' }
        if ($Action -match '/STAGE') { return 'bootpe-stage' }
        return 'bootpe'
    }
    if ($Action -match 'LTISysprep\.wsf') { return 'sysprep' }
    if ($Action -match 'LTICopyScripts\.wsf') { return 'copyscripts' }
    if ($Action -match 'LTIOEM\.wsf') { return 'oem' }
    if ($Action -match 'ZTISetupRollback\.wsf') { return 'setuprollback' }
    if ($Action -match 'ZTITatoo\.wsf') { return 'tattoo' }
    if ($Action -match 'ZTIBde\.wsf') { return 'bitlocker' }
    if ($Action -match 'ZTIDisableBDEProtectors\.wsf') { return 'bde-suspend' }
    if ($Action -match 'ZTINicConfig\.wsf') { return 'nicconfig' }
    if ($Action -match 'ZTIOptIn\.wsf') { return 'optin' }
    if ($Action -match 'ZTIApplyGPOPack\.wsf') { return 'gpopack' }
    if ($Action -match 'ZTIBIOSCheck\.wsf') { return 'bioscheck' }
    if ($Action -match 'ZTIWinRE\.wsf') { return 'winre' }
    if ($Action -match 'ZTIAppXmlGen\.wsf') { return 'appxmlgen' }
    if ($Action -match 'ZTIVHDCreate\.wsf') { return 'vhdcreate' }
    if ($Type -eq 'RDTAutopilotHash' -or $Action -match 'RDTAutopilotHash') { return 'autopilot-hash' }
    if ($Type -eq 'RDTVendorUpdate') { return 'vendorupdate' }
    return ''
}

function Invoke-RdtCommandPlan {
    param($Commands, [hashtable]$Context, [string]$StepName)

    foreach ($command in $Commands) {
        $display = "$($command.Program) $($command.Arguments -join ' ')"
        Write-RdtLog -Message "${StepName}: $display" -Path $Context.LogPath
        if ($Context.Simulate) { continue }

        try {
            $output = & $command.Program @($command.Arguments) 2>&1
            $exitCode = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
        } catch {
            Write-RdtLog -Message "${StepName}: cannot run $($command.Program): $($_.Exception.Message)" `
                -Level ERROR -Path $Context.LogPath
            return 1
        }
        foreach ($line in @($output)) {
            if ("$line") {
                Write-RdtLog -Message "[$StepName] $line" -Path $Context.LogPath
            }
        }
        if ($exitCode -ne 0) {
            Write-RdtLog -Message "${StepName}: $($command.Description) failed with $exitCode" `
                -Level ERROR -Path $Context.LogPath
            return $exitCode
        }
    }
    return 0
}

function Split-RdtParameterString {
    param([AllowNull()][AllowEmptyString()][string]$Text)

    $result = [System.Collections.Generic.List[string]]::new()
    if (-not $Text) { return @() }
    foreach ($match in [regex]::Matches($Text, '"([^"]*)"|''([^'']*)''|(\S+)')) {
        if ($match.Groups[1].Success) { $result.Add($match.Groups[1].Value) }
        elseif ($match.Groups[2].Success) { $result.Add($match.Groups[2].Value) }
        else { $result.Add($match.Groups[3].Value) }
    }
    return @($result)
}

function Get-RdtPowerShellStepPlan {
    <#
        Pure ZTIPowerShell logic: resolve ScriptName via FindFile and build
        the PS7 invocation for the Parameters variable. Missing script
        reports the 10901 result code.
    #>
    param(
        $Variables,
        [AllowNull()][AllowEmptyString()][string]$ScriptPath,
        [AllowEmptyString()][string]$PowerShellPath = 'pwsh'
    )

    $scriptName = [string](Get-RdtVariable $Variables 'ScriptName')
    if (-not $ScriptPath -and $scriptName) {
        $ScriptPath = Find-RdtFile -FileName $scriptName -Variables $Variables
    }
    $parameters = [string](Get-RdtVariable $Variables 'Parameters')
    if (-not $scriptName -or -not $ScriptPath) {
        return [pscustomobject]@{
            ScriptName = $scriptName; ScriptPath = ''; Exists = $false; ErrorCode = 10901
            Parameters = $parameters; Program = $PowerShellPath; ArgumentList = @()
        }
    }
    $arguments = @('-NoProfile', '-File', $ScriptPath) + @(Split-RdtParameterString -Text $parameters)
    return [pscustomobject]@{
        ScriptName = $scriptName; ScriptPath = $ScriptPath; Exists = $true; ErrorCode = 0
        Parameters = $parameters; Program = $PowerShellPath; ArgumentList = @($arguments)
    }
}

function Invoke-RdtPowerShellStep {
    param([Parameter(Mandatory)][hashtable]$Context)

    $hostPath = try { (Get-Process -Id $PID).Path } catch { 'pwsh' }
    $plan = Get-RdtPowerShellStepPlan -Variables $Context.Variables -PowerShellPath $hostPath
    if (-not $plan.Exists) {
        Write-RdtLog -Message "powershell: unable to locate script '$($plan.ScriptName)'" `
            -Level ERROR -Path $Context.LogPath
        return 10901
    }
    Write-RdtLog -Message "powershell: $($plan.Program) $($plan.ArgumentList -join ' ')" -Path $Context.LogPath
    if ($Context.Simulate) { return 0 }
    try {
        $arguments = @($plan.ArgumentList)
        $output = & $plan.Program @arguments 2>&1
        $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
        foreach ($line in @($output)) {
            if ("$line") { Write-RdtLog -Message "[powershell] $line" -Path $Context.LogPath }
        }
        if ($exit -ne 0) {
            Write-RdtLog -Message "powershell: script exited $exit" -Level WARN -Path $Context.LogPath
        }
        return $exit
    }
    catch {
        Write-RdtLog -Message "powershell: launch failed: $($_.Exception.Message)" `
            -Level ERROR -Path $Context.LogPath
        return 1
    }
}

function New-RdtCommand {
    param([string]$Program, [string[]]$Arguments, [string]$Description)
    [pscustomobject]@{ Program = $Program; Arguments = $Arguments; Description = $Description }
}

function Invoke-RdtLegacyNoOp {
    <#
        ZTIWinRE.wsf only acts for Windows 7 / 2008 R2 images (ImageBuild 6.1)
        and ZTIAppXmlGen.wsf only for USMT 3; both are no-ops on supported OSes.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Step)

    $build = Get-RdtVariable $Context.Variables 'ImageBuild'
    if ($Step -eq 'WinRE' -and (Get-RdtVariable $Context.Variables 'PrepareWinRE') -eq 'YES' -and $build -like '6.1*') {
        Write-RdtLog -Message 'WinRE: Windows 7 / 2008 R2 recovery staging is not supported by RDT' -Level ERROR -Path $Context.LogPath
        return 10501
    }
    Write-RdtLog -Message "${Step}: nothing to do on this OS" -Path $Context.LogPath
    return 0
}

function Get-RdtNextPhase {
    # ZTINextPhase.wsf; OSD (ConfigMgr) deployments skip INSTALL.
    param([hashtable]$Variables)
    switch ([string](Get-RdtVariable $Variables 'PHASE')) {
        'VALIDATION' { 'STATECAPTURE' }
        'STATECAPTURE' { 'PREINSTALL' }
        'PREINSTALL' { if ((Get-RdtVariable $Variables 'DeploymentMethod') -eq 'OSD') { 'POSTINSTALL' } else { 'INSTALL' } }
        'INSTALL' { 'POSTINSTALL' }
        'POSTINSTALL' { 'STATERESTORE' }
        'STATERESTORE' { '' }
        default { [string](Get-RdtVariable $Variables 'PHASE') }
    }
}

function Invoke-RdtNativeStep {
    param([string]$Handler, [hashtable]$Context)

    switch ($Handler) {
        'partition' { return Invoke-RdtPartitionDisk -Context $Context }
        'bootpe' { return Invoke-RdtBootPE -Context $Context }
        'bootpe-stage' { return Invoke-RdtBootPE -Context $Context -Stage }
        'bootpe-bcd' { return Invoke-RdtBootPE -Context $Context -BcdOnly }
        'postapply' { return Invoke-RdtPostApplyCleanup -Context $Context }
        'sysprep' { return Invoke-RdtSysprep -Context $Context }
        'copyscripts' { return Invoke-RdtCopyScripts -Context $Context }
        'oem' { return Invoke-RdtOemCopy -Context $Context }
        'setuprollback' { return Invoke-RdtSetupRollback -Context $Context }
        'tattoo' { $null = Invoke-RdtAutopilotHash -Context $Context; return Invoke-RdtTattoo -Context $Context }
        'autopilot-hash' { return Invoke-RdtAutopilotHash -Context $Context }
        'bitlocker' { return Invoke-RdtBitLocker -Context $Context }
        'bde-suspend' { return Invoke-RdtDisableBdeProtectors -Context $Context }
        'nicconfig' { return Invoke-RdtNicConfig -Context $Context -Arguments ([string]$Context.Action) }
        'optin' { return Invoke-RdtOptIn -Context $Context -Arguments ([string]$Context.Action) }
        'gpopack' { return Invoke-RdtGpoPack -Context $Context }
        'bioscheck' { return Invoke-RdtBiosCheck -Context $Context }
        'winre' { return Invoke-RdtLegacyNoOp -Context $Context -Step 'WinRE' }
        'appxmlgen' { return Invoke-RdtLegacyNoOp -Context $Context -Step 'AppXmlGen' }
        'vhdcreate' { return Invoke-RdtVhdCreate -Context $Context }
        'nextphase' {
            $next = Get-RdtNextPhase -Variables $Context.Variables
            if ($next -ne (Get-RdtVariable $Context.Variables 'PHASE')) {
                $Context.Variables['PHASE'] = $next
                $Context.Variables['RdtPhaseNumber'] = [string]((Get-RdtPhaseNumber $Context.Variables) + 1)
            }
            Write-RdtLog -Message "next phase $(Get-RdtPhaseNumber $Context.Variables): PHASE=$next" -Path $Context.LogPath
            return 0
        }
        'gather' { return Invoke-RdtGatherStep -Context $Context }
        'apply' {
            $hookRoot = Get-RdtVariable $Context.Variables 'SCRIPTROOT'
            if (-not $Context.Simulate -and -not (Invoke-RdtHook -Name Apply -Phase Before -Variables $Context.Variables -ScriptRoot $hookRoot)) {
                Write-RdtLog -Message 'apply image: skipped by hook' -Level WARN -Path $Context.LogPath
                return 0
            }
            $winPEPlan = ($Context['Phase'] -eq 'WinPE' -or
                (Get-RdtVariable $Context.Variables 'OSVersion') -eq 'WinPE' -or (-not $Context.Simulate -and (Get-RdtCurrentPhase) -eq 'WinPE'))
            $verifyTarget = $winPEPlan -and -not $Context.Simulate
            try {
                if (-not $Context.Simulate) {
                    $issues = Get-RdtInstallImageIssues -Variables $Context.Variables
                    if ($issues.Reasons.Count) { throw ($issues.Reasons -join '; ') }
                }
                $plan = Get-RdtApplyImagePlan -Variables $Context.Variables -WinPE:$winPEPlan -ResolveRefreshBoot:$verifyTarget
            } catch {
                Write-RdtLog -Message "apply image: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                return 1
            }
            if ($verifyTarget) {
                try {
                    Assert-RdtImageTarget -Variables $Context.Variables -Plan $plan
                    Clear-RdtTargetDrive -Context $Context -Drive $plan.Destination
                    Assert-RdtImageTarget -Variables $Context.Variables -Plan $plan
                } catch {
                    Write-RdtLog -Message "apply image: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                    throw
                }
            }
            $exit = Invoke-RdtCommandPlan -Commands $plan.Commands -Context $Context -StepName 'Apply image'
            if ($exit -eq 0 -and $plan.AnswerFile) {
                Write-RdtLog -Message "apply image: $($plan.AnswerFile) -> $($plan.Unattend)" -Path $Context.LogPath
                if (-not $Context.Simulate) {
                    try {
                        [void](New-Item -ItemType Directory -Path (Split-Path -Parent $plan.Unattend) -Force)
                        Copy-Item -LiteralPath $plan.AnswerFile -Destination $plan.Unattend -Force -ErrorAction Stop
                        $copy = Join-Path $plan.Destination 'RDT\state\Sysprep.xml'
                        [void][IO.Directory]::CreateDirectory((Split-Path -Parent $copy))
                        Copy-RdtPrivateAnswerFile $plan.AnswerFile $copy
                        $Context.Variables['RdtAnswerHash'] = (Get-FileHash -LiteralPath $plan.AnswerFile).Hash
                    } catch {
                        Write-RdtLog -Message "apply image: copying the answer file failed: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                        $exit = 1
                    }
                }
            }
            if ($exit -eq 0 -and -not $Context.Simulate -and $plan.BootManagerCheck) {
                # /bootex copies Windows\Boot\EFI_EX, which older images ship PCA 2011-signed:
                # firmware that trusts only CA 2023 would then not boot the new OS.
                $issuer = try { (Get-AuthenticodeSignature -LiteralPath $plan.BootManagerCheck).SignerCertificate.Issuer } catch { '' }
                if (-not (Test-RdtSecureBootCa -Issuer $issuer -Ca '2023')) {
                    Write-RdtLog -Message "apply image: SecureBootCA=2023, but $($plan.BootManagerCheck) is signed by '$issuer'; the OS image has no Windows UEFI CA 2023 boot manager (service it with a current cumulative update)" -Level ERROR -Path $Context.LogPath
                    $exit = 1
                }
            }
            if ($exit -eq 0) {
                $oem = Get-RdtOemCommands -Variables $Context.Variables -ImageFile $plan.ImageFile
                if ($oem) { $exit = Invoke-RdtCommandPlan -Commands $oem -Context $Context -StepName 'Apply $OEM$' }
            }
            $osDisk = [string](Get-RdtVariable $Context.Variables 'OSDisk')
            # Only offline, into the Windows this step just wrote (the provisioner targets OSDisk), never the running system.
            if ($exit -eq 0 -and (Get-RdtVariable $Context.Variables 'OSVersion') -eq 'WinPE' -and
                $osDisk -match '^[A-Za-z]:' -and "$($osDisk.Substring(0, 2).ToUpperInvariant())\" -eq $plan.Destination) {
                # The image replaced whatever a Configure step before it provisioned: do it for the new Windows.
                $Context.Variables['AutopilotProfileDone'] = ''; $Context.Variables['ProvisioningPackageDone'] = ''
                $null = Invoke-RdtAutopilotProvision -Context $Context
            }
            if (-not $Context.Simulate) { [void](Invoke-RdtHook -Name Apply -Phase After -Variables $Context.Variables -ScriptRoot $hookRoot) }
            return $exit
        }
        'capture' {
            try {
                $plan = Get-RdtCaptureImagePlan -Variables $Context.Variables
                # DISM does not create the destination folder (a new BackupDir on the share).
                $imageDir = Split-Path -Parent $plan.ImageFile
                if (-not $Context.Simulate -and -not (Test-Path -LiteralPath $imageDir)) { New-Item -ItemType Directory -Path $imageDir -Force | Out-Null }
            } catch {
                Write-RdtLog -Message "capture image: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                return 1
            }
            return Invoke-RdtCommandPlan -Commands $plan.Commands -Context $Context -StepName 'Capture image'
        }
        'application' {
            return Invoke-RdtInstallApplication -Context $Context
        }
        'drivers' {
            return Invoke-RdtInjectDrivers -Context $Context
        }
        'patches' {
            return Invoke-RdtInstallUpdatesOffline -Context $Context
        }
        'windowsupdate' {
            return Invoke-RdtWindowsUpdate -Context $Context
        }
        'vendorupdate' { return Invoke-RdtVendorUpdate -Context $Context }
        'userstate-capture' {
            return Invoke-RdtUserState -Context $Context -Mode 'Capture'
        }
        'userstate-restore' {
            return Invoke-RdtUserState -Context $Context -Mode 'Restore'
        }
        'wipedisk' {
            return Invoke-RdtWipeDisk -Context $Context
        }
        'validate' {
            return Invoke-RdtValidate -Context $Context
        }
        'configure' {
            $null = Invoke-RdtAutopilotProvision -Context $Context
            return Invoke-RdtConfigure -Context $Context
        }
        'groups-capture' {
            return Invoke-RdtGroups -Context $Context -Mode 'Capture'
        }
        'groups-restore' {
            return Invoke-RdtGroups -Context $Context -Mode 'Restore'
        }
        'domainjoin' {
            return Invoke-RdtDomainJoin -Context $Context
        }
        'osrole-install' {
            return Invoke-RdtOSRole -Context $Context -Mode 'Install'
        }
        'osrole-uninstall' {
            return Invoke-RdtOSRole -Context $Context -Mode 'Uninstall'
        }
        'langpacks' {
            return Invoke-RdtLangPacks -Context $Context
        }
        'powershell' {
            return Invoke-RdtPowerShellStep -Context $Context
        }
        default {
            Write-RdtLog -Message "no native handler '$Handler'" -Level ERROR -Path $Context.LogPath
            return 1
        }
    }
}

function Write-RdtLog {
    param(
        [Parameter(Mandatory)][string]$Message,
        [ValidateSet('INFO', 'WARN', 'ERROR', 'DEBUG')][string]$Level = 'INFO',
        [string]$Path
    )

    $line = '{0} [{1}] {2}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Level, (Hide-RdtSecrets $Message)
    if ($Path) {
        try {
            $dir = Split-Path -Parent $Path
            if ($dir -and -not (Test-Path -LiteralPath $dir)) {
                New-Item -ItemType Directory -Path $dir -Force | Out-Null
            }
            Add-Content -LiteralPath $Path -Value $line -Encoding utf8
        } catch {
            Write-Warning "cannot write log ${Path}: $_"
        }
    }
    Write-Host $line
}

function Save-RdtState {
    param([string]$Path, [string]$TaskSequence, $Completed, $Variables)

    if (-not $Path) { return }
    $Path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    $map = ConvertTo-RdtStateVariables -Variables $Variables -Dir (Split-Path -Parent $Path)
    $state = [ordered]@{}
    # A resume saves its steps into the handoff file: keep what only the handoff carries (Phase, DeployRoot,
    # EngineRoot), or a retry after a failure in this phase cannot read it.
    $previous = Read-RdtCheckpoint $Path
    if ($previous) { foreach ($p in $previous.PSObject.Properties) { $state[$p.Name] = $p.Value } }
    $state['TaskSequence'] = $TaskSequence
    $state['Completed'] = @($Completed)
    $state['Variables'] = $map
    $state['PhaseNumber'] = Get-RdtPhaseNumber $Variables
    $state['NextPhaseNumber'] = if (Test-RdtYes $Variables 'RdtRebootPending') { (Get-RdtPhaseNumber $Variables) + 1 } else { $null }
    $state['Updated'] = (Get-Date).ToString('o')
    Write-RdtCheckpoint $Path $state
}

function Write-RdtProgress {
    <# Publish step progress for the client progress screen (Show-RdtProgress.ps1).
       Best effort: a progress write never fails a deployment. #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Key, [string]$Status, [string]$State = 'running', [string]$Message, [object[]]$Items)
    try {
        # Each phase's starter sets RDT_PROGRESS; a resumed context may still carry WinPE's path.
        $Context.ProgressPath = if ($env:RDT_PROGRESS) { $env:RDT_PROGRESS }
            elseif ($Context.LogPath) { Join-Path (Split-Path -Parent $Context.LogPath) 'RDTProgress.json' } else { '' }
        # Skipped steps also count as completed: the saved variables keep them apart for the screen after a restart.
        $skipped = @(([string]$Context.Variables['RDTSkippedSteps']).Split(' ', [StringSplitOptions]::RemoveEmptyEntries))
        if (-not $Context.ContainsKey('ProgressSteps')) {
            $steps = [System.Collections.Generic.List[object]]::new()
            $walk = {
                param($Parent, [string]$Path, [string]$Group)
                $i = 0
                foreach ($n in @(Get-RdtChildElements $Parent | Where-Object { $_.LocalName -in @('group', 'step') })) {
                    $i++
                    $k = if ($Path) { "$Path/$i" } else { [string]$i }
                    if ($n.GetAttribute('disable') -eq 'true') { continue }  # never runs: not shown
                    if ($n.LocalName -eq 'group') { & $walk $n $k $n.GetAttribute('name') }
                    else { $steps.Add([ordered]@{ Key = $k; Name = $n.GetAttribute('name'); Group = $Group
                            Kind = Get-RdtNativeHandler -Type $n.GetAttribute('type') -Action ([string]$n.SelectSingleNode('action')?.InnerText)
                            Status = if ($k -in $skipped) { 'skipped' }
                            elseif ($Context.Completed.Contains($k)) { 'done' } else { 'pending' } }) }
                }
            }
            $doc = Import-RdtTaskSequence -Path $Context.TaskSequence
            & $walk $doc.DocumentElement '' ''
            $Context.ProgressSteps = $steps
            $Context.ProgressName = $doc.DocumentElement.GetAttribute('name')
        }
        # Only steps: a skipped group is evaluated again in the next phase (State Restore runs after WinPE).
        if ($Status -eq 'skipped' -and $Key -notin $skipped -and ($Context.ProgressSteps | Where-Object { $_.Key -eq $Key })) {
            $Context.Variables['RDTSkippedSteps'] = @($skipped + $Key) -join ' '
        } elseif ($Status -ne 'skipped' -and $Key -in $skipped) {
            # Skipped in an earlier phase, runs now: it must not show as skipped after the next restart.
            $Context.Variables['RDTSkippedSteps'] = @($skipped | Where-Object { $_ -ne $Key }) -join ' '
        }
        Update-RdtFinishRecord -Context $Context -Key $Key -Status $Status -Items $Items
        $current = -1
        # Updates turned off (WindowsUpdate=NO): their steps install nothing, so they are skipped from the start, not counted as work ahead.
        $updatesOff = (Get-RdtVariable $Context.Variables 'WindowsUpdate') -ieq 'NO'
        for ($i = 0; $i -lt $Context.ProgressSteps.Count; $i++) {
            $s = $Context.ProgressSteps[$i]
            # A group key marks every step beneath it (skipped group).
            if ($Key -and ($s.Key -eq $Key -or $s.Key.StartsWith("$Key/"))) { $s.Status = $Status; $current = $i }
            if ($updatesOff -and $s.Kind -eq 'windowsupdate' -and $s.Status -in 'pending', 'running') { $s.Status = 'skipped' }
        }
        if ($current -ge 0) { $Context.ProgressCurrent = $current }
        # Substeps (the applications) belong to the running step.
        if ($PSBoundParameters.ContainsKey('Items') -and $Context.ContainsKey('ProgressCurrent')) { $Context.ProgressSteps[$Context.ProgressCurrent].Items = @($Items) }
        $v = $Context.Variables
        # Time spent deploying, summed over every boot: the clocks of WinPE and Windows can disagree.
        if (-not $Context.ContainsKey('ProgressClock')) {
            $Context.ProgressClock = [Diagnostics.Stopwatch]::StartNew()
            $Context.ProgressBase = [double](Get-RdtVariable $v 'RdtActiveSeconds' '0')
        }
        $active = [int]($Context.ProgressBase + $Context.ProgressClock.Elapsed.TotalSeconds)
        $v['RdtActiveSeconds'] = [string]$active
        # The finish summary reads the steps above; only the file needs a path.
        if (-not $Context.ProgressPath) { return }
        $data = [ordered]@{
            TaskSequence = if ($v['TaskSequenceName']) { $v['TaskSequenceName'] } else { $Context.ProgressName }
            ComputerName = Get-RdtVariable $v 'OSDComputerName' $env:COMPUTERNAME
            Phase        = $Context.Phase
            PhaseNumber  = Get-RdtPhaseNumber $v
            ApplicationSeconds = Get-RdtVariable $v 'RdtEstimatedApplicationSeconds'
            ActiveSeconds = $active
            State        = $State
            Message      = Hide-RdtSecrets $Message
            LogPath      = $Context.LogPath
            Current      = if ($Context.ContainsKey('ProgressCurrent')) { $Context.ProgressCurrent } else { -1 }
            Close        = (Get-RdtVariable $v 'ProgressUI') -eq 'NO'
            Steps        = @($Context.ProgressSteps)
        }
        $tmp = "$($Context.ProgressPath).tmp"
        $data | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $tmp -Encoding utf8
        # The progress screen may be reading the file this instant: retry the replace briefly.
        for ($try = 1; ; $try++) {
            try { Move-Item -LiteralPath $tmp -Destination $Context.ProgressPath -Force -ErrorAction Stop; break }
            catch { if ($try -ge 10) { throw }; Start-Sleep -Milliseconds 100 }
        }
    } catch {
        Write-RdtLog -Message "progress: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    }
}

function Invoke-RdtStep {
    param(
        $Step,
        [string]$Key,
        [hashtable]$Context,
        [bool]$GroupContinueOnError
    )

    $name = $Step.GetAttribute('name')
    $variables = $Context.Variables

    if ($Context.Completed.Contains($Key)) {
        Write-RdtLog -Message "skip (completed): $name" -Path $Context.LogPath
        return
    }
    if ($Step.GetAttribute('disable') -eq 'true') {
        Write-RdtLog -Message "skip (disabled): $name" -Path $Context.LogPath
        Write-RdtProgress -Context $Context -Key $Key -Status skipped
        [void]$Context.Completed.Add($Key)
        if (-not $Context.Simulate) {
            Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence `
                -Completed $Context.Completed -Variables $variables
        }
        return
    }
    if (-not (Test-RdtStepPhase -Step $Step -CurrentPhase $Context.Phase)) {
        Write-RdtLog -Message "skip (phase mismatch): $name (requires $($Step.GetAttribute('runIn')), current $($Context.Phase))" -Path $Context.LogPath
        Write-RdtProgress -Context $Context -Key $Key -Status skipped
        return
    }

    $condition = $Step.SelectSingleNode('condition')
    if ($null -ne $condition -and -not (Test-RdtCondition -Condition $condition -Variables $variables)) {
        Write-RdtLog -Message "skip (condition): $name" -Path $Context.LogPath
        Write-RdtProgress -Context $Context -Key $Key -Status skipped
        [void]$Context.Completed.Add($Key)
        if (-not $Context.Simulate) {
            Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence `
                -Completed $Context.Completed -Variables $variables
        }
        return
    }

    $defaultVars = $Step.SelectSingleNode('defaultVarList')
    if ($null -ne $defaultVars) {
        foreach ($variable in (Get-RdtChildElements $defaultVars)) {
            if ($variable.LocalName -ne 'variable') { continue }
            $varName = $variable.GetAttribute('name')
            if (-not $varName) { $varName = $variable.GetAttribute('property') }
            if ($varName) {
                $variables[$varName] = Expand-RdtVariables -Text $variable.InnerText -Variables $variables
            }
        }
    }

    Register-RdtSecrets $variables
    $type = $Step.GetAttribute('type')
    # Use document order so resumed monitoring includes earlier phases.
    $Context.StepNumber = Get-RdtStepPosition -Step $Step
    Write-RdtProgress -Context $Context -Key $Key -Status running
    Send-RdtMonitorEvent -Context $Context -MessageId 41001 -Message "Running step $name" -StepName $name
    $successCodes = @(0, 3010)
    $rawCodes = $Step.GetAttribute('successCodeList')
    if ($rawCodes) {
        $successCodes = @($rawCodes -split '\s+' | Where-Object { $_ } | ForEach-Object { [int]$_ })
    }
    $continueOnError = $GroupContinueOnError -or ($Step.GetAttribute('continueOnError') -eq 'true')
    $exitCode = 0
    $reboot = $false
    $message = ''
    # A step turned off by its own setting (WindowsUpdate=NO) sets this: it shows as skipped, not done.
    $Context.StepSkipped = $false

    switch -Regex ($type) {
        'SetVariableAction' {
            $varName = if ($variables.ContainsKey('VariableName')) { $variables['VariableName'] } else { '' }
            $varValue = if ($variables.ContainsKey('VariableValue')) { $variables['VariableValue'] } else { '' }
            [void]$variables.Remove('VariableName')
            [void]$variables.Remove('VariableValue')
            if (-not $varName) {
                $exitCode = 1
                $message = 'SetVariable step has no VariableName'
            } else {
                $variables[$varName] = Expand-RdtVariables -Text $varValue -Variables $variables
                Register-RdtSecrets $variables
                Write-RdtLog -Message "set ${varName}=$($variables[$varName])" -Path $Context.LogPath
            }
        }
        'RebootAction' {
            $reboot = $true
            $message = 'reboot requested'
        }
        default {
            $actionNode = $Step.SelectSingleNode('action')
            $rawAction = if ($null -ne $actionNode) { $actionNode.InnerText.Trim() } else { '' }
            $handler = Get-RdtNativeHandler -Type $type -Action $rawAction

            if ($handler) {
                $Context.Action = $rawAction
                $exitCode = Invoke-RdtNativeStep -Handler $handler -Context $Context
            } else {
                $command = Expand-RdtVariables -Text $rawAction -Variables $variables

                if (-not $command) {
                    Write-RdtLog -Message "skip (no action): $name" -Level WARN -Path $Context.LogPath
                } elseif ($Context.Simulate) {
                    Write-RdtLog -Message "simulate: $command" -Path $Context.LogPath
                } else {
                    $startIn = $Step.GetAttribute('startIn')
                    if ($startIn) { Push-Location -LiteralPath $startIn }
                    try {
                        $comspec = if ($env:ComSpec) { $env:ComSpec } else { 'cmd.exe' }
                        $output = & $comspec /d /c $command 2>&1
                        $exitCode = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
                        foreach ($line in @($output)) {
                            Write-RdtLog -Message "[$name] $line" -Path $Context.LogPath
                        }
                    } finally {
                        if ($startIn) { Pop-Location }
                    }
                }
            }
        }
    }

    # A step may ask for a restart (SMSTSRebootRequested) and to run again
    # afterwards (SMSTSRetryRequested), like the ConfigMgr TS engine honours.
    $retry = $false
    $ok = $successCodes -contains $exitCode
    # A failed step stays failed even when it also asked for a restart; the request stays set.
    if (($ok -or $continueOnError) -and $variables['SMSTSRebootRequested'] -ieq 'true') {
        $variables['SMSTSRebootRequested'] = ''
        $reboot = $true
        if ($variables['SMSTSRetryRequested'] -ieq 'true') { $retry = $true }
        $variables['SMSTSRetryRequested'] = ''
    }
    if ($reboot -and $retry) {
        Write-RdtLog -Message "reboot required, retrying after restart: $name" -Path $Context.LogPath
        Request-RdtPhaseReboot -Context $Context -StepName $name
        return
    }
    if ($reboot) {
        Write-RdtLog -Message "reboot required after: $name" -Path $Context.LogPath
        [void]$Context.Completed.Add($Key)
        Request-RdtPhaseReboot -Context $Context -StepName $name
        return
    }

    if ($ok -and $exitCode -eq 3010) {
        # Done before the reboot request, whose state save then also keeps what the progress write changed.
        [void]$Context.Completed.Add($Key)
        Write-RdtProgress -Context $Context -Key $Key -Status $(if ($Context.StepSkipped) { 'skipped' } else { 'done' })
        Request-RdtPhaseReboot -Context $Context -StepName $name
        return
    }

    if (-not $ok) {
        if ($continueOnError) {
            Write-RdtLog -Message "continueOnError: $name exited $exitCode" -Level WARN -Path $Context.LogPath
            $exitCode = 0
        } else {
            Write-RdtLog -Message "failed: $name exited $exitCode" -Level ERROR -Path $Context.LogPath
            $Context.ExitCode = if ($exitCode -ne 0) { $exitCode } else { 1 }
            $Context.Stop = $true
            Write-RdtProgress -Context $Context -Key $Key -Status failed -State failed -Message "$name exited $exitCode"
            return
        }
    }

    [void]$Context.Completed.Add($Key)
    Write-RdtProgress -Context $Context -Key $Key -Status $(if ($Context.StepSkipped) { 'skipped' } else { 'done' })
    if (-not $Context.Simulate) {
        Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence `
            -Completed $Context.Completed -Variables $variables
    }
    if ($Context.Stop) { return }
    if ($message) {
        Write-RdtLog -Message "$message`: $name" -Path $Context.LogPath
    }
}

function Invoke-RdtNodes {
    param(
        $Nodes,
        [string]$Path,
        [hashtable]$Context,
        [bool]$GroupContinueOnError = $false
    )

    $index = 0
    foreach ($node in $Nodes) {
        if ($Context.Stop) { break }
        $index++
        $key = if ($Path) { "$Path/$index" } else { [string]$index }
        $local = $node.LocalName.ToLowerInvariant()

        if ($local -eq 'group') {
            $name = $node.GetAttribute('name')
            if ($node.GetAttribute('disable') -eq 'true') {
                Write-RdtLog -Message "skip (disabled group): $name" -Path $Context.LogPath
                Write-RdtProgress -Context $Context -Key $key -Status skipped
                continue
            }

            # Check runIn attribute for phase gating
            $runIn = $node.GetAttribute('runIn')
            if ($runIn) {
                $currentPhase = $Context.Phase
                $normalizedRunIn = $runIn.Trim()
                $normalizedCurrent = $currentPhase.Trim()

                # WinPEandFullOS matches any phase
                if ($normalizedRunIn -ne 'WinPEandFullOS' -and $normalizedRunIn -ne $normalizedCurrent) {
                    Write-RdtLog -Message "skip (phase mismatch): $name (requires $normalizedRunIn, current $normalizedCurrent)" -Path $Context.LogPath
                    Write-RdtProgress -Context $Context -Key $key -Status skipped
                    continue
                }
            }

            $condition = $node.SelectSingleNode('condition')
            if ($null -ne $condition -and
                -not (Test-RdtCondition -Condition $condition -Variables $Context.Variables)) {
                Write-RdtLog -Message "skip (group condition): $name" -Path $Context.LogPath
                Write-RdtProgress -Context $Context -Key $key -Status skipped
                continue
            }
            $children = @(Get-RdtChildElements $node | Where-Object { $_.LocalName -in @('group', 'step') })
            $continue = $GroupContinueOnError -or ($node.GetAttribute('continueOnError') -eq 'true')
            Invoke-RdtNodes -Nodes $children -Path $key -Context $Context -GroupContinueOnError $continue
        } elseif ($local -eq 'step') {
            Invoke-RdtStep -Step $node -Key $key -Context $Context -GroupContinueOnError $GroupContinueOnError
        }
    }
}

function Invoke-RdtTaskSequence {
    <#
        Execute a task sequence. `-Simulate` logs commands instead of running
        them; reboot steps always stop execution and report `RebootRequired`
        (the caller/start script owns the actual restart).
    #>
    param(
        [Parameter(Mandatory)][string]$Path,
        $Variables = @{},
        [string]$LogPath,
        [string]$StatePath,
        [string]$Phase,
        $Overrides = @{},
        [switch]$Simulate,
        [switch]$SimulateReboots,
        [switch]$MarkRestart,
        $ResumeState
    )

    $doc = Import-RdtTaskSequence -Path $Path
    $vars = New-RdtVariableTable -Initial $Variables
    Register-RdtSecrets $vars
    $completed = [System.Collections.Generic.HashSet[string]]::new(
        [System.StringComparer]::OrdinalIgnoreCase
    )
    $resumed = $false
    if (-not $Phase) { $Phase = Get-RdtCurrentPhase }

    if ($StatePath) { $StatePath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($StatePath) }
    $state = $ResumeState
    if (-not $state -and $StatePath -and -not $Simulate) {
        $state = Read-RdtCheckpoint $StatePath
        if ($state) { ConvertFrom-RdtStateVariables -State $state -Dir (Split-Path -Parent $StatePath) }
    }
    if ($state -and $state.TaskSequence -eq $Path) {
        foreach ($key in $state.Completed) { if ($key) { [void]$completed.Add([string]$key) } }
        foreach ($prop in $state.Variables.PSObject.Properties) { $vars[$prop.Name] = [string]$prop.Value }
        $resumed = $true
        Write-RdtLog -Message "resumed state: $($completed.Count) step(s) complete" -Path $LogPath
    }
    if ($resumed -and $state.PSObject.Properties['RdtSecretsLost']) {
        throw "the saved passwords of this deployment can no longer be read (they are removed when a deployment stops); delete $StatePath and start the deployment again"
    }
    if ($resumed) {
        $nextNumber = $state.PSObject.Properties['NextPhaseNumber']?.Value
        Enter-RdtResumedPhase -Variables $vars -Phase $Phase -NextNumber $nextNumber
    }
    foreach ($key in $Overrides.Keys) { $vars[[string]$key] = [string]$Overrides[$key] }
    # Completed steps are saved by position: resuming against an edited sequence would skip or repeat work.
    $sequenceHash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    $startedHash = Get-RdtVariable $vars 'RdtSequenceHash'
    if ($resumed -and $startedHash -and $startedHash -ne $sequenceHash) {
        throw "task sequence $Path changed since this deployment started; restore it, or delete $StatePath to start the deployment again"
    }
    # Resuming before the restart would skip it (an application's deferred restart included).
    if ($resumed -and -not $Simulate -and (Test-RdtRestartPending)) {
        throw 'Windows has not restarted since the deployment asked for a restart. Restart the computer to continue.'
    }
    $vars['RdtSequenceHash'] = $sequenceHash
    # The cleanup task compares it with a later deployment's handoff.
    if (-not (Get-RdtVariable $vars 'LTIGUID')) { $vars['LTIGUID'] = [guid]::NewGuid().ToString('B') }
    if (-not (Get-RdtVariable $vars 'RdtStarted')) { $vars['RdtStarted'] = [datetime]::UtcNow.ToString('u') }

    # Sequence-level defaults (<globalVarList>) apply before any group runs,
    # so conditions can use them even in the first phase.
    $globalVars = $doc.DocumentElement.SelectSingleNode('globalVarList')
    if (-not $resumed -and $null -ne $globalVars) {
        foreach ($variable in (Get-RdtChildElements $globalVars)) {
            if ($variable.LocalName -ne 'variable') { continue }
            $varName = $variable.GetAttribute('name')
            if (-not $varName) { $varName = $variable.GetAttribute('property') }
            # The disk the technician confirmed in the wizard wins over the sequence default (the wizard writes the identity key, even empty).
            if ($varName -eq 'TaskSequenceID' -and $vars['TaskSequenceID']) { continue }
            if ($varName -in 'OSDTargetDiskIndex', 'OSDTargetDiskIdentity' -and $vars.ContainsKey('OSDTargetDiskIdentity')) { continue }
            if ($varName) {
                $vars[$varName] = Expand-RdtVariables -Text $variable.InnerText -Variables $vars
            }
        }
    }

    Register-RdtSecrets $vars
    Set-RdtCaptureMode $doc $vars
    Write-RdtLog -Message "task sequence: $Path" -Path $LogPath

    $context = @{
        Variables      = $vars
        Completed      = $completed
        LogPath        = $LogPath
        StatePath      = $StatePath
        TaskSequence   = $Path
        Simulate       = [bool]$Simulate
        Stop           = $false
        RebootRequired = $false
        MarkRestart    = [bool]$MarkRestart
        ExitCode       = 0
        Phase          = $Phase
        StepNumber     = 0
        TotalSteps     = @($doc.SelectNodes("//step$script:RdtEnabledStep")).Count
    }

    $rootChildren = @(Get-RdtChildElements $doc.DocumentElement |
        Where-Object { $_.LocalName -in @('group', 'step') })
    try {
        if ($resumed) {
            Send-RdtMonitorEvent -Context $context -MessageId 41018 -Message "Resumed in $Phase"
        } else {
            $vars['RdtValidatedTpmVersion'] = ''
            Get-RdtApplicationPreflight -Variables $vars -Sequence $doc -Context $context
            if ($Simulate) {
                Write-RdtLog -Message 'Simulation omits live disk, firmware and servicing checks' -Path $LogPath
                foreach ($issue in @(Get-RdtTargetRequirements -Variables $vars -TaskSequencePath $Path -DeployRoot (Get-RdtVariable $vars 'DeployRoot'))) {
                    Write-RdtLog -Level WARN -Message "Simulation: $issue" -Path $LogPath
                }
            } else {
                $problems = @(Get-RdtTargetRequirements -Variables $vars -TaskSequencePath $Path -DeployRoot (Get-RdtVariable $vars 'DeployRoot'))
                if ($problems.Count) { throw ($problems -join '; ') }
                $vars['RdtValidatedTpmVersion'] = Get-RdtVariable $vars 'MinimumTpmVersion'
            }
        }
        Invoke-RdtSequencePhases -Nodes $rootChildren -Context $context -SimulateReboots:($Simulate -and $SimulateReboots)
    } catch {
        $stopped = $_
        # Include the failure in monitoring even when a safety guard bypasses the normal step result.
        Send-RdtMonitorEvent -Context $context -MessageId 41014 -Severity 3 -Message 'Deployment stopped by the engine. Check the deployment log.'
        # Like a failed exit (Complete-RdtPhase): a stopped deployment starts again, its saved secrets must not stay readable.
        if (-not $Simulate) {
            try { Remove-RdtStateSecrets -Dirs @($(if ($StatePath) { Split-Path -Parent $StatePath })) }
            catch { Write-RdtLog -Message "cannot remove the state key: $($_.Exception.Message)" -Level WARN -Path $LogPath }
        }
        # Only after the key is gone: the summary needs nothing but the variables already decrypted in memory.
        Send-RdtFinishSummary -Context $context -Message $stopped.Exception.Message
        throw $stopped
    }

    if ($context.ExitCode -eq 0) {
        # A finish that cleans up (Start-Rdt sets RDT_CLEANUP) ends on that step: "complete" must not show before it.
        if (-not $context.RebootRequired -and $env:RDT_CLEANUP -eq '1') { Add-RdtCleanupStep -Context $context }
        else { Write-RdtProgress -Context $context -State $(if ($context.RebootRequired) { 'rebooting' } else { 'succeeded' }) }
    }
    if ($context.ExitCode -ne 0) {
        Send-RdtMonitorEvent -Context $context -MessageId 41014 -Severity 3 -Message "Deployment failed, exit $($context.ExitCode)"
        Send-RdtFinishSummary -Context $context -Message "Deployment failed, exit $($context.ExitCode)"
    } elseif (-not $context.RebootRequired) {
        $context.StepNumber = $context.TotalSteps
        Send-RdtMonitorEvent -Context $context -MessageId 41015 -Message 'Deployment completed successfully'
        # The summary waits for the cleanup (Complete-RdtFinish): it reports a PC the deployment has left.
    }

    [pscustomobject]@{
        ExitCode       = $context.ExitCode
        RebootRequired = $context.RebootRequired
        Phase          = $context.Phase
        PhaseNumber    = Get-RdtPhaseNumber $vars
        Reboots        = @($context.Reboots)
        Completed      = @($completed)
        Variables      = $vars
        FinishContext  = $context
    }
}

$script:RdtEnabledStep = "[not(ancestor-or-self::*[translate(@disable,'TRUE','true')='true'])]"

function Get-RdtStepPosition {
    param([System.Xml.XmlElement]$Step)
    return 1 + $Step.SelectNodes("preceding::step$script:RdtEnabledStep").Count
}

function Get-RdtCurrentPhase {
    <#
        Determine current phase from system environment.
        In WinPE: X:\MININT or X:\WINDOWS\SYSTEM32\CSERVER.EXE exists
        In FullOS: C:\WINDOWS exists and not WinPE
    #>
    $systemDrive = $env:SystemDrive
    if ($systemDrive -eq 'X:' -or (Test-Path 'X:\MININT' -PathType Container)) {
        return 'WinPE'
    }

    # Check if we're in a full OS installation
    $windowsPath = Join-Path $systemDrive 'WINDOWS\system32'
    if (Test-Path $windowsPath -PathType Container) {
        # Check for WinPE indicator
        $winpeIndicator = Join-Path $windowsPath 'CSERVER.EXE'
        if (-not (Test-Path $winpeIndicator -PathType Leaf)) {
            return 'FullOS'
        }
    }

    # Default to WinPE if unsure (safer for deployment scenarios)
    return 'WinPE'
}

function Test-RdtStepPhase {
    <#
        Check if a step should run in the current phase.
        Returns $true if step has no runIn attribute or matches current phase.
    #>
    param(
        $Step,
        [string]$CurrentPhase
    )

    $runIn = $Step.GetAttribute('runIn')
    if (-not $runIn) {
        # No runIn attribute means step runs in all phases
        return $true
    }

    $stepPhase = $runIn.Trim()
    $current = $CurrentPhase.Trim()

    # WinPEandFullOS matches any phase
    if ($stepPhase -eq 'WinPEandFullOS') {
        return $true
    }

    # Exact match required
    return ($stepPhase -eq $current)
}
