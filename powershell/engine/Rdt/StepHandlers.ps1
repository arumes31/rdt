# What each kind of step runs. Part of the Rdt module: dot-sourced by Rdt.psm1.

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
    if ($Type -eq 'RDTFirmwareUpdate') { return 'firmware' }
    if ($Type -eq 'RDTFirmwareSettings') { return 'firmwaresettings' }
    if ($Type -eq 'RDTRemoveApps') { return 'removeapps' }
    if ($Type -eq 'RDTCompliance') { return 'compliance' }
    if ($Type -eq 'RDTSecureWipe') { return 'securewipe' }
    return ''
}

function Invoke-RdtCommandPlan {
    param($Commands, [hashtable]$Context, [string]$StepName, [scriptblock]$OnOutput)

    foreach ($command in $Commands) {
        Assert-RdtStepTime
        $display = "$($command.Program) $($command.Arguments -join ' ')"
        Write-RdtLog -Message "${StepName}: $display" -Path $Context.LogPath
        if ($Context.Simulate) { continue }

        try {
            & $command.Program @($command.Arguments) 2>&1 | ForEach-Object {
                $line = "$_"
                if ($line) {
                    Write-RdtLog -Message "[$StepName] $line" -Path $Context.LogPath
                    if ($OnOutput) { & $OnOutput $line }
                }
            }
            $exitCode = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
        } catch {
            Write-RdtLog -Message "${StepName}: cannot run $($command.Program): $($_.Exception.Message)" `
                -Level ERROR -Path $Context.LogPath
            return 1
        }
        if ($exitCode -ne 0) {
            Write-RdtLog -Message "${StepName}: $($command.Description) failed with $exitCode" `
                -Level ERROR -Path $Context.LogPath
            if ($exitCode -ne 3010) { Set-RdtStepError -Context $Context -Source (Get-RdtErrorSource $command.Program) -Code $exitCode }
            return $exitCode
        }
    }
    return 0
}

function Split-RdtParameterString {
    param([AllowNull()][AllowEmptyString()][string]$Text)

    $result = [System.Collections.Generic.List[string]]::new()
    if (-not $Text) { return @() }
    foreach ($match in [regex]::Matches($Text, '(?:[^\s"'']+|"[^"]*"|''[^'']*'')+')) {
        $token = $match.Value
        $cleaned = $token -replace '^"(.*)"$', '$1' -replace "^'(.*)'$", '$1' -replace '([:=])"([^"]*)"', '$1$2' -replace "([:=])'([^']*)'", '$1$2'
        $result.Add($cleaned)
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
    if (-not $ScriptPath) {
        return [pscustomobject]@{
            ScriptName = $scriptName; ScriptPath = ''; Exists = $false; ErrorCode = 10901
            Parameters = $parameters; Program = $PowerShellPath; ArgumentList = @()
        }
    }
    $arguments = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath) + @(Split-RdtParameterString -Text $parameters)
    return [pscustomobject]@{
        ScriptName = $scriptName; ScriptPath = $ScriptPath; Exists = $true; ErrorCode = 0
        Parameters = $parameters; Program = $PowerShellPath; ArgumentList = @($arguments)
    }
}

function Get-RdtScriptErrorText {
    <# What a script said last on its way out, as ": text" for the log and the failure screen. PowerShell puts it behind a bar, below the line of the script. #>
    param([string[]]$Lines)
    $text = @($Lines | Where-Object { $_ -match '^\s*\|\s*[^~\s]' } | ForEach-Object { ($_ -replace '^\s*\|\s*').Trim() }) -join ' '
    if (-not $text -and $Lines) { $text = $Lines[-1].Trim() }
    if ($text) { ": $text" }
}

function Get-RdtOwnScriptProblems {
    <# Scripts written in a sequence that PowerShell cannot read: found before the disk is erased, not when their step is due. #>
    param([Parameter(Mandatory)][xml]$Sequence)
    foreach ($node in $Sequence.SelectNodes("//step$script:RdtEnabledStep/defaultVarList/variable[@name='ScriptText' or @property='ScriptText']")) {
        $found = $null
        $null = [Management.Automation.Language.Parser]::ParseInput($node.InnerText, [ref]$null, [ref]$found)
        if ($found) { "The script of the step '$($node.ParentNode.ParentNode.GetAttribute('name'))' has an error in line $($found[0].Extent.StartLineNumber): $($found[0].Message)" }
    }
}

function Invoke-RdtPowerShellStep {
    param([Parameter(Mandatory)][hashtable]$Context)

    $hostPath = try { (Get-Process -Id $PID).Path } catch { 'pwsh' }
    $own = ''
    if ($Context['StepScript']) {
        $own = Join-Path ([IO.Path]::GetTempPath()) "RDT-step-$([guid]::NewGuid().ToString('N')).ps1"
        # With a byte order mark, so that every PowerShell reads umlauts right.
        if (-not $Context.Simulate) { [IO.File]::WriteAllText($own, ([string]$Context.StepScript).Replace("`r`n", "`n").Replace("`n", [Environment]::NewLine), [Text.UTF8Encoding]::new($true)) }
    }
    $plan = Get-RdtPowerShellStepPlan -Variables $Context.Variables -PowerShellPath $hostPath -ScriptPath $own
    if (-not $plan.Exists) {
        Write-RdtLog -Message "powershell: unable to locate script '$($plan.ScriptName)'" `
            -Level ERROR -Path $Context.LogPath
        return 10901
    }
    Write-RdtLog -Message "powershell: $($plan.Program) $($plan.ArgumentList -join ' ')" -Path $Context.LogPath
    if ($Context.Simulate) { return 0 }
    try {
        $arguments = @($plan.ArgumentList)
        $errors = [Collections.Generic.List[string]]::new()
        & $plan.Program @arguments 2>&1 | ForEach-Object {
            $line = "$_" -replace "`e\[[0-9;]*m"
            if (-not $line.Trim()) { return }
            if ($_ -is [Management.Automation.ErrorRecord]) { $errors.Add($line) }
            Write-RdtLog -Message "[powershell] $line" -Path $Context.LogPath
        }
        $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
        if ($exit -ne 0) {
            Write-RdtLog -Message "powershell: script exited $exit$(Get-RdtScriptErrorText $errors)" -Level WARN -Path $Context.LogPath
            if ($exit -ne 3010) { Set-RdtStepError -Context $Context -Code $exit }
        }
        return $exit
    }
    catch {
        Write-RdtLog -Message "powershell: launch failed: $($_.Exception.Message)" `
            -Level ERROR -Path $Context.LogPath
        return 1
    } finally { if ($own) { Remove-Item -LiteralPath $own -Force -ErrorAction SilentlyContinue } }
}

function New-RdtCommand {
    param([string]$Program, [string[]]$Arguments, [string]$Description)
    [pscustomobject]@{ Program = $Program; Arguments = $Arguments; Description = $Description }
}

function Invoke-RdtLegacyNoOp {
    <#
        ZTIWinRE.wsf only acts for Windows 7 / 2008 R2 images (ImageBuild 6.1)
        and ZTIAppXmlGen.wsf only for USMT 3; both are no-ops on supported OSes.
        LTICopyScripts.wsf copied the scripts to the PC: the handoff does that for the engine.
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

# DISM's percent for the progress screen, a line in steps of two. The caller sets DismPercent of the context to -2.
$script:RdtDismProgress = { param($line)
    if ($line -match '\[\s*=*\s*(\d+(?:\.\d+)?)\s*%\s*\]' -or $line -match '(?<!\d)(\d+(?:\.\d+)?)%') {
        $pct = [int][Math]::Floor([double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture))
        if ($pct -ge $Context.DismPercent + 2 -or $pct -eq 100) {
            $Context.DismPercent = $pct
            Write-RdtProgress -Context $Context -StepPercent $pct
        }
    }
}

function Invoke-RdtNativeStep {
    param([string]$Handler, [hashtable]$Context, [Xml.XmlElement]$Step)

    switch ($Handler) {
        'partition' { return Invoke-RdtPartitionDisk -Context $Context }
        'bootpe' { return Invoke-RdtBootPE -Context $Context }
        'bootpe-stage' { return Invoke-RdtBootPE -Context $Context -Stage }
        'bootpe-bcd' { return Invoke-RdtBootPE -Context $Context -BcdOnly }
        'postapply' { return Invoke-RdtPostApplyCleanup -Context $Context }
        'sysprep' { return Invoke-RdtSysprep -Context $Context }
        'copyscripts' { return Invoke-RdtLegacyNoOp -Context $Context -Step 'CopyScripts' }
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
                    $freshDrive = [string](Get-RdtVariable $Context.Variables 'RdtFreshlyPartitionedDrive')
                    $hasUnexpected = $false
                    if ($freshDrive -and ($freshDrive.TrimEnd('\') -ieq $plan.Destination.TrimEnd('\'))) {
                        $hasUnexpected = [bool](@(Get-ChildItem -LiteralPath $plan.Destination -Force -ErrorAction SilentlyContinue |
                                Where-Object Name -NE 'System Volume Information').Count)
                    }
                    $skipClean = ((Get-RdtVariable $Context.Variables 'DeploymentType') -ieq 'NEWCOMPUTER') -and
                        $freshDrive -and ($freshDrive.TrimEnd('\') -ieq $plan.Destination.TrimEnd('\')) -and -not $hasUnexpected
                    Assert-RdtImageTarget -Variables $Context.Variables -Plan $plan
                    if (-not $skipClean) {
                        Clear-RdtTargetDrive -Context $Context -Drive $plan.Destination
                        Assert-RdtImageTarget -Variables $Context.Variables -Plan $plan
                    }
                    $Context.Variables['RdtFreshlyPartitionedDrive'] = ''
                } catch {
                    Write-RdtLog -Message "apply image: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                    throw
                }
            }
            if ($verifyTarget) {
                $copy = Get-RdtPeerImage -Context $Context -ImageFile $plan.ImageFile -Drive $plan.Destination
                if ($copy) { $plan.Commands[0].Arguments = @($plan.Commands[0].Arguments | ForEach-Object { $_ -replace '^/ImageFile:.*', "/ImageFile:$($copy.Replace('$', '$$'))" }) }
            }
            $Context.DismPercent = -2
            $exit = Invoke-RdtCommandPlan -Commands $plan.Commands -Context $Context -StepName 'Apply image' -OnOutput $script:RdtDismProgress
            $offlineJoin = ''
            if ($exit -eq 0 -and $winPEPlan) {
                $offlineJoin = Invoke-RdtOfflineJoin -Context $Context -Target $plan.Destination
                if ($offlineJoin -and -not $plan.AnswerFile) { throw 'An offline domain join needs an answer file (Unattend.xml) for the sequence.' }
            }
            if ($exit -eq 0 -and $plan.AnswerFile) {
                Write-RdtLog -Message "apply image: $($plan.AnswerFile) -> $($plan.Unattend)" -Path $Context.LogPath
                if (-not $Context.Simulate) {
                    try {
                        [void](New-Item -ItemType Directory -Path (Split-Path -Parent $plan.Unattend) -Force)
                        $copy = Join-Path $plan.Destination 'RDT\state\Sysprep.xml'
                        [void][IO.Directory]::CreateDirectory((Split-Path -Parent $copy))
                        Copy-RdtPrivateAnswerFile $plan.AnswerFile $copy
                        Restore-RdtAnswerFile -Source $plan.AnswerFile -Path $copy -Variables $Context.Variables -LogPath $Context.LogPath
                        if ($offlineJoin) { Complete-RdtOfflineJoin -Context $Context -Path $copy -Mode $offlineJoin }
                        Copy-Item -LiteralPath $copy -Destination $plan.Unattend -Force -ErrorAction Stop
                        $Context.Variables['RdtAnswerHash'] = (Get-FileHash -LiteralPath $copy).Hash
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
            if ($exit -eq 0 -and $winPEPlan) {
                Set-RdtOfflineFirstLogonOptimization -TargetRoot $plan.Destination -Variables $Context.Variables -LogPath $Context.LogPath -Simulate:$Context.Simulate
            }
            if ($exit -eq 0 -and $offlineJoin) { Close-RdtOfflineJoin -Context $Context }
            if (-not $Context.Simulate) { [void](Invoke-RdtHook -Name Apply -Phase After -Variables $Context.Variables -ScriptRoot $hookRoot) }
            return $exit
        }
        'capture' {
            try {
                $plan = Get-RdtCaptureImagePlan -Variables $Context.Variables
                # DISM does not create the destination folder (a new BackupDir on the share).
                $imageDir = Split-Path -Parent $plan.ImageFile
                if (-not $Context.Simulate) {
                    if (-not (Test-Path -LiteralPath $imageDir)) { New-Item -ItemType Directory -Path $imageDir -Force | Out-Null }
                    # Half written by a try before this one.
                    [IO.File]::Delete($plan.NewFile)
                }
            } catch {
                Write-RdtLog -Message "capture image: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                return 1
            }
            $Context.DismPercent = -2
            $exit = Invoke-RdtCommandPlan -Commands $plan.Commands -Context $Context -StepName 'Capture image' -OnOutput $script:RdtDismProgress
            if ($exit -eq 0 -and -not $Context.Simulate) {
                try { [IO.File]::Move($plan.NewFile, $plan.ImageFile, $true) }
                catch {
                    Write-RdtLog -Message "capture image: the new image is complete in $($plan.NewFile), but it cannot replace $($plan.ImageFile): $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                    return 1
                }
            }
            return $exit
        }
        'application' {
            return Invoke-RdtInstallApplication -Context $Context
        }
        'drivers' {
            return Invoke-RdtInjectDrivers -Context $Context
        }
        'patches' {
            return Invoke-RdtInstallUpdatesOffline -Context $Context -Step $Step
        }
        'windowsupdate' {
            return Invoke-RdtWindowsUpdate -Context $Context
        }
        'vendorupdate' { return Invoke-RdtVendorUpdate -Context $Context }
        'firmware' { return Invoke-RdtFirmwareUpdate -Context $Context }
        'firmwaresettings' { return Invoke-RdtFirmwareSettings -Context $Context }
        'removeapps' { return Invoke-RdtRemoveApps -Context $Context }
        'compliance' { return Invoke-RdtCompliance -Context $Context }
        'securewipe' { return Invoke-RdtSecureWipe -Context $Context }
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
