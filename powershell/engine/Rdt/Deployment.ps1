# Deployment start, machine records, completion. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Write-RdtStatus {
    <# Progress screen text before the task sequence has steps (network, share),
       and the failed state when startup fails, so the screen does not hide the error.
       With -KeepFailure, a failure that a step has already written there stays: it says more. #>
    param([string]$Message, [string]$State = 'running', [string]$LogPath, [switch]$KeepFailure)
    if (-not $env:RDT_PROGRESS) { return }
    try {
        if ($KeepFailure -and (Test-Path -LiteralPath $env:RDT_PROGRESS -PathType Leaf)) {
            $known = try { [IO.File]::ReadAllText($env:RDT_PROGRESS) | ConvertFrom-Json -ErrorAction Stop } catch { $null }
            if ($known -and $known.State -eq 'failed' -and @($known.PSObject.Properties['Steps']?.Value).Count) { return }
        }
        $dir = Split-Path -Parent $env:RDT_PROGRESS
        if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
        $tmp = "$($env:RDT_PROGRESS).$([guid]::NewGuid().ToString('N')).tmp"
        $json = [ordered]@{ Look = $script:RdtLook; TaskSequence = ''; ComputerName = $env:COMPUTERNAME; Phase = Get-RdtCurrentPhase; State = $State; Message = (Hide-RdtSecrets $Message); LogPath = $LogPath; Current = -1; Steps = @() } | ConvertTo-Json
        try {
            [IO.File]::WriteAllText($tmp, $json, [Text.UTF8Encoding]::new($false))
            [IO.File]::Move($tmp, $env:RDT_PROGRESS, $true)
        } finally { if (Test-Path -LiteralPath $tmp) { [IO.File]::Delete($tmp) } }
    } catch {
        Write-RdtLog -Level WARN -Path $LogPath -Message "cannot write startup progress: $($_.Exception.Message)"
    }
}

function Get-RdtMachineRecord {
    <#
        Find the pre-staged record for this PC in Control\Machines.xml (the
        legacy database's ComputerIdentity, kept as a share file so media carry
        it). Matches SerialNumber, UUID or any gathered MAC address.
        Returns $null when no record matches; refuses ambiguous assignments.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [string]$ControlRoot
    )

    if (-not $ControlRoot) { return $null }
    $path = Join-Path $ControlRoot 'Machines.xml'
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return $null }
    [xml]$doc = Get-Content -LiteralPath $path -Raw

    $norm = { param($mac) ConvertTo-RdtMacAddress $mac }
    $serial = ([string](Get-RdtVariable $Variables 'SerialNumber')).Trim()
    $uuid = ([string](Get-RdtVariable $Variables 'UUID')).Trim()
    $blocked = @((Get-RdtVariable $Variables 'MachineMacDenyList') -split '[,;\s]+' |
        ForEach-Object { & $norm $_ } | Where-Object { $_ })
    $macs = @(@(Get-RdtVariable $Variables 'MacAddress') + @(Get-RdtListVariable -Variables $Variables -Name 'MacAddress') |
        ForEach-Object { & $norm $_ } | Where-Object { $_ -and $_ -notin $blocked })

    $records = @(foreach ($machine in $doc.SelectNodes('/machines/machine')) {
        $text = { param($name) ([string]$machine.SelectSingleNode($name)?.InnerText).Trim() }
        $matched = if ($serial -and (& $text 'SerialNumber') -eq $serial) { "serial number $serial" }
        elseif ($uuid -and (& $text 'UUID') -eq $uuid) { "UUID $uuid" }
        else {
            $hit = @($machine.SelectNodes('MACAddress') | ForEach-Object { & $norm $_.InnerText } | Where-Object { $_ -and $macs -contains $_ })
            if ($hit.Count) { "MAC address $($hit[0])" }
        }
        if (-not $matched) { continue }
        $recordVariables = [ordered]@{}
        foreach ($v in @($machine.SelectNodes('variables/variable'))) {
            $name = $v.GetAttribute('name')
            if ($name) { $recordVariables[$name] = $v.InnerText }
        }
        [pscustomobject]@{
            Guid = $machine.GetAttribute('guid')
            Description = & $text 'Description'
            MatchedBy = $matched
            Variables = $recordVariables
            Applications = @($machine.SelectNodes('applications/application') | ForEach-Object { $_.InnerText.Trim() } | Where-Object { $_ })
        }
    })
    if ($records.Count -gt 1) {
        $matchingRecords = $records | ForEach-Object { "$($_.Guid) $($_.Description) ($($_.MatchedBy))" }
        throw "Conflicting Machines.xml records match this computer: $($matchingRecords -join ', '). Correct the records or add shared dock MAC addresses to MachineMacDenyList."
    }
    if ($records.Count) { return $records[0] }
    return $null
}

function Merge-RdtMachineRecord {
    <#
        Apply a machine record over the resolved CustomSettings values: its
        variables win (legacy database rules usually follow Default), and its
        applications are added to the Applications001... list the wizard and
        install step use.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        $Record
    )

    if (-not $Record) { return }
    foreach ($name in $Record.Variables.Keys) { $Variables[$name] = [string]$Record.Variables[$name] }
    if ($Record.Applications.Count) {
        $apps = [System.Collections.Generic.List[string]]::new()
        foreach ($app in @(Get-RdtListVariable -Variables $Variables -Name 'Applications') + $Record.Applications) {
            if (-not ($apps | Where-Object { $_ -eq $app })) { $apps.Add($app) }
        }
        Set-RdtListVariable -Variables $Variables -Name 'Applications' -Values @($apps)
    }
}

function Resolve-RdtSequenceFile {
    param([string]$DeployRoot, [string]$Id)
    $standard = Join-Path $DeployRoot "Control\$Id\TS.xml"
    if (Test-Path -LiteralPath $standard -PathType Leaf) { return $standard }
    $legacy = Join-Path $DeployRoot 'Task Sequences'
    $folder = Join-Path $legacy $Id
    if (Test-Path -LiteralPath $folder -PathType Container) {
        $body = Get-ChildItem -LiteralPath $folder -Filter '*.xml' -File | Select-Object -First 1
        if ($body) { return $body.FullName }
    }
    foreach ($candidate in @("$folder.xml", $folder)) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
}

function Start-RdtDeployment {
    <#
        Resolve bootstrap rules, gather local data, resolve CustomSettings
        rules and run a task sequence. `-Share` may be a deployment share or
        offline media root; when omitted, the share is implied by the engine
        location and Bootstrap.ini.
    #>
    param(
        [string]$Share,
        [string]$TaskSequenceId,
        [string]$TaskSequencePath,
        [string]$Phase,
        [switch]$Simulate,
        [switch]$SkipGather,
        [string]$LogPath,
        [string]$TargetRoot
    )

    # Launched from a running OS this must not mean PREINSTALL/bare metal.
    if (-not $Phase) { $Phase = Get-RdtCurrentPhase }

    $controlRoot = $null
    $deployRoot = $Share
    if ($Share) {
        foreach ($candidate in @(
            (Join-Path $Share 'Control'),
            (Join-Path $Share 'Content\Deploy\Control')
        )) {
            if (Test-Path -LiteralPath $candidate) {
                $controlRoot = $candidate
                # The deployment root is the parent of Control, so a media
                # root passed as -Share resolves to its Content\Deploy tree.
                $deployRoot = Split-Path -Parent $candidate
                break
            }
        }
        if (-not $controlRoot) { $controlRoot = Join-Path $Share 'Control' }
    } else {
        $candidate = Join-Path (Split-Path -Parent $script:RdtEngineRoot) 'Control'
        if (Test-Path -LiteralPath $candidate) { $controlRoot = $candidate }
    }

    # Bootstrap.ini belongs to the launch media/share; its DeployRoot decides
    # where CustomSettings.ini and content live (blank for offline media).
    $bootstrap = $null
    $bootstrapPath = if ($controlRoot) { Join-Path $controlRoot 'Bootstrap.ini' }
    if ($bootstrapPath -and -not (Test-Path -LiteralPath $bootstrapPath)) {
        # The boot image keeps it beside the scripts (X:\Deploy\Scripts, as LiteTouchPE.xml does). Without it a
        # network boot never learns DeployRoot; offline media attached to the PC still goes first.
        $beside = Join-Path (Split-Path -Parent $controlRoot) 'Scripts\Bootstrap.ini'
        if ((Test-Path -LiteralPath $beside) -and -not (Find-RdtMediaRoot)) { $bootstrapPath = $beside }
    }
    $startupLog = if ($LogPath) { $LogPath } elseif ($env:SystemDrive -eq 'X:') { 'X:\MININT\SMSOSD\OSDLOGS\RDT.log' } else { Join-Path $env:TEMP 'RDT\rdt.log' }
    if ($bootstrapPath -and (Test-Path -LiteralPath $bootstrapPath)) {
        $bootstrap = Resolve-RdtSettings -Simulate:$Simulate -Ini (Read-RdtIni $bootstrapPath) `
            -ScriptRoot (Join-Path (Split-Path -Parent $controlRoot) 'Scripts')
        if ($bootstrap.ContainsKey('DeployRoot') -and $bootstrap['DeployRoot']) {
            $deployRoot = [string]$bootstrap['DeployRoot']
        }
    }
    if ($deployRoot -and $deployRoot -notmatch '^[A-Za-z]:\\$') { $deployRoot = $deployRoot.TrimEnd('\') }
    # The boot image knows the keyboard, the share the colors: once more below, with all rules.
    if ($bootstrap) { Set-RdtLook -Variables $bootstrap -LogPath $startupLog }
    if ($deployRoot) {
        if (-not $Simulate) { Connect-RdtDeployRoot -Root $deployRoot -Settings $(if ($bootstrap) { $bootstrap } else { @{} }) -LogPath $startupLog }
        $candidate = Join-Path $deployRoot 'Control'
        if (Test-Path -LiteralPath $candidate) { $controlRoot = $candidate }
    }
    # LiteTouch.wsf: offline media is the drive holding Deploy\Scripts\Media.tag.
    # It is used when the launch folder has no rules of its own (WinPE's X:\Deploy).
    $mediaRoot = ''
    if (-not ($controlRoot -and (Test-Path -LiteralPath (Join-Path $controlRoot 'CustomSettings.ini')))) {
        $mediaRoot = Find-RdtMediaRoot
        if ($mediaRoot) {
            $deployRoot = $mediaRoot
            $controlRoot = Join-Path $mediaRoot 'Control'
        }
    }
    if (-not $deployRoot) {
        throw 'no deployment share: pass -Share or set DeployRoot in Bootstrap.ini'
    }
    if (-not $controlRoot) { $controlRoot = Join-Path $deployRoot 'Control' }

    # Bootstrap values seed the bag first-wins (ZTIGather applies Bootstrap.ini
    # before gathered data), so Bootstrap-declared hooks are visible below.
    $gather = New-RdtVariableTable
    if ($bootstrap) {
        foreach ($key in $bootstrap.Keys) {
            if (-not $gather.ContainsKey([string]$key)) {
                $gather[[string]$key] = [string]$bootstrap[[string]$key]
            }
        }
    }
    $gather['DEPLOYROOT'] = $deployRoot
    $gather['DEPLOYSHARE'] = $deployRoot
    $gather['SCRIPTROOT'] = Join-Path $deployRoot 'Scripts'
    $gather['ENGINEROOT'] = Join-Path $deployRoot 'Engine'
    $gather['TOOLROOT'] = Join-Path $deployRoot 'Tools'
    if ($mediaRoot) {
        $gather['DeploymentMethod'] = 'MEDIA'
        $gather['ResourceRoot'] = $mediaRoot
    }
    # ZTIGather reports OSVersion=WinPE inside PE; PHASE is the deployment
    # phase (VALIDATION..STATERESTORE), set below like LiteTouch.wsf does.
    if ($Phase -eq 'WinPE') { $gather['OSVersion'] = 'WinPE' }

    # Hook point Gather/Before: scripts may seed or override properties before
    # CIM data is collected; first-wins merge keeps hook-set values.
    if ($Simulate -or (Invoke-RdtHook -Name Gather -Phase Before -Variables $gather -ScriptRoot $gather['SCRIPTROOT'])) {
        if (-not $SkipGather) {
            # Until the wizard opens, this is all that somebody at the PC sees.
            Write-RdtStatus 'Looking at this PC' -LogPath $startupLog
            $data = Get-RdtGatherData
            foreach ($key in $data.Keys) {
                if (-not $gather.ContainsKey([string]$key)) {
                    $gather[[string]$key] = [string]$data[[string]$key]
                }
            }
        }
    }

    # Hook point Gather/After.
    if (-not $Simulate) { [void](Invoke-RdtHook -Name Gather -Phase After -Variables $gather -ScriptRoot $gather['SCRIPTROOT']) }

    $vars = $gather
    $customPath = if ($controlRoot) { Join-Path $controlRoot 'CustomSettings.ini' } else { '' }
    # A site agent keeps no passwords in its rules: the master hands them out for this deployment.
    $site = if (-not $Simulate) { Get-RdtSiteAgent $deployRoot }
    $siteSecrets = $null
    # With passwords on request the main share keeps none either: its server hands them out.
    $onRequest = if (-not $site) { Get-RdtPasswordStore $deployRoot }
    if ($onRequest -and $Simulate) { Write-RdtLog -Level WARN -Path $startupLog -Message 'Simulation omitted the passwords, which are on the server' }
    elseif ($site -or $onRequest) {
        if (-not $gather['LTIGUID']) { $gather['LTIGUID'] = [guid]::NewGuid().ToString('B') }
        $siteSecrets = if ($site) { Get-RdtSiteSecrets -Site $site -Deployment $gather['LTIGUID'] -LogPath $startupLog }
        else { Get-RdtStoredPasswords -Variables $gather -RulesPath $customPath -LogPath $startupLog -SyncClock:($Phase -eq 'WinPE') }
        if ($bootstrapPath -and (Test-Path -LiteralPath $bootstrapPath)) {
            $more = Get-RdtSiteBootstrap -Path $bootstrapPath -Secrets $siteSecrets.Secrets -ScriptRoot $gather['SCRIPTROOT']
            foreach ($key in @($more.Keys)) { if (-not $gather[[string]$key]) { $gather[[string]$key] = [string]$more[$key] } }
        }
    }
    $ini = $null
    if ($customPath -and (Test-Path -LiteralPath $customPath)) {
        $ini = Read-RdtIni $customPath
        if ($siteSecrets) { Merge-RdtSiteSecrets -Ini $ini -Secrets $siteSecrets.Secrets }
        $vars = Resolve-RdtSettings -Simulate:$Simulate -Ini $ini -Variables $gather `
        -ScriptRoot $gather['SCRIPTROOT']
    }

    # Pre-staged machine record (Control\Machines.xml) wins over CustomSettings.
    $machine = Get-RdtMachineRecord -Variables $vars -ControlRoot $controlRoot
    if ($siteSecrets) { Merge-RdtSiteMachineSecrets -Record $machine -Secrets $siteSecrets.Secrets }
    Merge-RdtMachineRecord -Variables $vars -Record $machine
    if ($siteSecrets -and $siteSecrets.Offline -and -not (Get-RdtVariable $vars 'AdminPassword')) {
        # Neither the master nor the site has it: the technician must enter one.
        $vars['SkipAdminPassword'] = 'NO'
        # Without a wizard nobody can. A sequence that installs Windows stops then, before the first step.
        $vars['RdtSitePasswordMissing'] = if ($ini -and @($ini.Sections.Values | Where-Object { $_.Contains('AdminPassword') }).Count) { 'YES' } else { 'NO' }
    }

    # LiteTouch.wsf: a fresh start in PE begins at PREINSTALL (bare metal),
    # in a full OS at VALIDATION (refresh/upgrade).
    if (-not $vars['PHASE']) {
        if ($Phase -eq 'WinPE') {
            $vars['PHASE'] = 'PREINSTALL'
            if (-not $vars['DeploymentType']) { $vars['DeploymentType'] = 'NEWCOMPUTER' }
        } else {
            $vars['PHASE'] = 'VALIDATION'
            if ($vars['IsOSUpgrade'] -eq '1') { $vars['DeploymentType'] = 'UPGRADE' }
            elseif (-not $vars['DeploymentType']) { $vars['DeploymentType'] = 'REFRESH' }
        }
    }

    Set-RdtLook -Variables $vars -DeployRoot $deployRoot -LogPath $startupLog
    $wizardRan = ''
    # Deployment Wizard: ask for whatever the rules left open, unless told not to.
    if (-not $Simulate -and -not $TaskSequencePath -and -not (Test-RdtYes $vars 'SkipWizard') -and
        [Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
        $choices = Get-RdtWizardChoices -DeployRoot $deployRoot -Variables $vars
        $wipe = Select-RdtSecureWipe -Choices $choices -DeployRoot $deployRoot -Variables $vars -Phase $Phase -LogPath $startupLog
        if ($wipe) { $TaskSequenceId = $wipe; $wizardRan = 'secure wipe approved' }
        else { $wizardRan = Invoke-RdtDeploymentWizard -Variables $vars -TaskSequences $choices.TaskSequences -Applications $choices.Applications -Profiles $choices.Profiles -DisabledTaskSequences $choices.DisabledTaskSequences }
    }

    # -LogPath, else LOGPATH from the rules, else the local default.
    $localLog = if ($env:SystemDrive -eq 'X:') { 'X:\MININT\SMSOSD\OSDLOGS\RDT.log' } else { Join-Path $env:TEMP 'RDT\rdt.log' }
    # The state stays local when the rules move the log: their LOGPATH can be one share folder for every PC.
    $stateDir = Split-Path -Parent $(if ($LogPath) { $LogPath } else { $localLog })
    if (-not $LogPath -and $vars.ContainsKey('LOGPATH') -and $vars['LOGPATH']) {
        $configuredLogDir = [string]$vars['LOGPATH']
        if ($configuredLogDir.StartsWith('\\')) {
            $pc = (Get-RdtVariable $vars 'OSDComputerName' $env:COMPUTERNAME) -replace '[^\w.-]', '_'
            if ($pc) { $configuredLogDir = Join-Path $configuredLogDir $pc }
        }
        $LogPath = Join-Path $configuredLogDir 'RDT.log'
    }
    if (-not $LogPath) { $LogPath = $localLog }
    $vars['LOGPATH'] = Split-Path -Parent $LogPath
    Write-RdtLog -Message "engine $script:RdtVersion, deploy root $deployRoot" -Path $LogPath
    if ($Simulate) { Write-RdtLog -Message 'Simulation omitted Gather, Apply and PostApply hooks and UserExit scripts' -Path $LogPath }
    if ($wizardRan) { Write-RdtLog -Message "deployment wizard: $wizardRan" -Path $LogPath }
    $machineNote = if ($machine) { "machine record $($machine.Guid) $($machine.Description) matched by $($machine.MatchedBy)" } else { "no machine record matches this computer" }
    Write-RdtLog -Message $machineNote -Path $LogPath
    if ($Phase -eq 'WinPE' -and -not $Simulate) { Sync-RdtClock -Variables $vars -LogPath $LogPath }

    if (-not $TaskSequencePath) {
        $id = if ($TaskSequenceId) { $TaskSequenceId } elseif ($vars.ContainsKey('TaskSequenceID')) { $vars['TaskSequenceID'] } else { '' }
        if (-not $id) {
            throw 'no task sequence: pass -TaskSequenceId/-TaskSequencePath or set TaskSequenceID in CustomSettings.ini'
        }
        $vars['TaskSequenceID'] = $id
        $TaskSequencePath = Resolve-RdtSequenceFile -DeployRoot $deployRoot -Id $id
        if (-not $TaskSequencePath) { throw "task sequence '$id' $(Get-RdtMissingReason -DeployRoot $deployRoot -Otherwise "not found under $deployRoot")" }
        if ($onRequest -and -not $Simulate) { Initialize-RdtAnswerPasswords -Folder (Split-Path -Parent $TaskSequencePath) -Variables $vars -LogPath $LogPath }
    }

    Initialize-RdtImageChoice -Variables $vars -DeployRoot $deployRoot -TaskSequencePath $TaskSequencePath -LogPath $LogPath

    # The setting stays in the machine record: a sequence that installs no Windows has no use for a join.
    if (-not $Simulate -and -not $script:RdtWipeApproval -and (Test-RdtYes $vars 'OfflineDomainJoin') -and
        (Test-RdtWindowsInstall -Sequence (New-RdtXmlDocument -Text ([IO.File]::ReadAllText((Convert-Path -LiteralPath $TaskSequencePath)))) -Variables $vars)) {
        Initialize-RdtOfflineJoin -Variables $vars -LogPath $LogPath
    }
    if (-not $Simulate -and -not $script:RdtWipeApproval -and $Phase -eq 'WinPE' -and
        (Test-RdtWindowsInstall -Sequence (New-RdtXmlDocument -Text ([IO.File]::ReadAllText((Convert-Path -LiteralPath $TaskSequencePath)))) -Variables $vars)) {
        Start-RdtDriverPackLoad -Variables $vars -LogPath $LogPath
    }
    $statePath = Join-Path $stateDir 'RDT-state.json'
    $runSequence = $TaskSequencePath
    if (-not $Simulate) {
        # Run (and later resume) the sequence as it was at the start: a save on the share must not stop this deployment.
        # Named after the source: a rerun with another sequence must not resume this one's state.
        $sourceKey = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($TaskSequencePath.ToUpperInvariant())))
        $runSequence = Join-Path $stateDir "RDT-TS-$($sourceKey.Substring(0, 16)).xml"
        # A retry resumes from the copy its saved state names; only a fresh start copies the share's sequence.
        $savedSequence = (Read-RdtCheckpoint $statePath)?.TaskSequence
        if ($savedSequence -ne $runSequence -or -not (Test-Path -LiteralPath $runSequence -PathType Leaf)) {
            if (-not (Test-Path -LiteralPath $stateDir)) { New-Item -ItemType Directory -Path $stateDir -Force | Out-Null }
            Copy-Item -LiteralPath $TaskSequencePath -Destination $runSequence -Force -ErrorAction Stop
        }
        # The finish removes exactly these, also after restarts: LOGPATH can change, and other files in the folder are not ours.
        $vars['RdtStartFiles'] = "$statePath|$runSequence"
    }
    $markRestart = if ($Phase -eq 'WinPE') { (Get-RdtCurrentPhase) -eq 'WinPE' }
        else { -not $TargetRoot -or $TargetRoot.TrimEnd('\') -eq $env:SystemDrive }
    $result = Invoke-RdtTaskSequence -MarkRestart:$markRestart -Path $runSequence -Variables $vars `
        -LogPath $LogPath -StatePath $statePath -Phase $Phase -Simulate:$Simulate -SimulateReboots:$Simulate

    $handoff = Complete-RdtPhase -Result $result -Phase $Phase -TaskSequence $runSequence `
        -DeployRoot $deployRoot -TargetRoot $TargetRoot -LogPath $LogPath -Simulate:$Simulate

    [pscustomobject]@{
        ExitCode         = $result.ExitCode
        RebootRequired   = $result.RebootRequired
        DeployRoot       = $deployRoot
        LogPath          = $LogPath
        StatePath        = $statePath
        Phase            = $result.Phase
        PhaseNumber      = $result.PhaseNumber
        Reboots          = $result.Reboots
        TaskSequencePath = $TaskSequencePath
        Variables        = $result.Variables
        Completed        = $result.Completed
        Handoff          = $handoff
        FinishContext    = $result.PSObject.Properties['FinishContext']?.Value
    }
}

function Complete-RdtPhase {
    <#
        .SYNOPSIS
            Reboot boundary / end of deployment, for fresh and resumed runs.
        .DESCRIPTION
            On a pending reboot, snapshots state onto the volume that survives
            it (the applied OSDisk from WinPE, the system drive in the full OS)
            and plants the resume triggers; in the full OS the boot-time resume
            task is registered. When the sequence finishes, the task and the
            handoff state are removed (LTICleanup's job in legacy).
    #>
    param(
        [Parameter(Mandatory)]$Result,
        [string]$Phase,
        [string]$TaskSequence,
        [string]$DeployRoot,
        [string]$TargetRoot,
        [string]$LogPath,
        [switch]$Simulate
    )

    $vars = $Result.Variables
    $sysDrive = if ($env:SystemDrive) { $env:SystemDrive } else { 'C:' }
    if (-not $TargetRoot) {
        $TargetRoot = if ($Phase -eq 'WinPE') { Get-RdtVariable $vars 'OSDisk' } else { $sysDrive }
    }
    if (-not $Result.RebootRequired -and $Result.ExitCode -eq 0 -and -not $Simulate) {
        $postRoot = Get-RdtVariable $vars 'SCRIPTROOT' $(if ($DeployRoot) { Join-Path $DeployRoot 'Scripts' })
        [void](Invoke-RdtHook -Name PostApply -Phase After -Variables $vars -ScriptRoot $postRoot)
    }
    if (-not $TargetRoot -and $Result.RebootRequired -and -not $Simulate) { throw 'Cannot restart without a durable handoff target.' }
    # The resume task belongs to the running OS, so only touch it for that volume.
    $isHostOs = ([string]$TargetRoot).TrimEnd('\') -eq $sysDrive.TrimEnd('\')
    if (-not $Result.RebootRequired) {
        if (-not $Simulate) { Remove-RdtStartFiles $vars }
        if (-not $TargetRoot) { return $null }
        if (-not $Simulate) {
            # Finished or failed, no later boot re-enters this deployment.
            $handoffPaths = Get-RdtHandoffPaths -TargetRoot $TargetRoot
            if ($Phase -ne 'WinPE' -and $isHostOs) {
                & schtasks.exe /Delete /TN 'RDT\Resume' /F *> $null
                if (Test-RdtCanFinish -Variables $vars -Phase $Phase -Succeeded:($Result.ExitCode -eq 0)) {
                    Save-RdtFinishRecord -TaskSequence $TaskSequence -Variables $vars -Completed $Result.Completed -DeployRoot $DeployRoot -LogPath $LogPath
                } elseif ($Result.ExitCode -eq 0) { Remove-RdtFinishRecord -LogPath $LogPath }
            }
            if ($Result.ExitCode -ne 0) {
                [void](Stop-RdtHandoff $handoffPaths.StateFile)
                if ($Phase -ne 'WinPE' -and $isHostOs) { Clear-RdtAutoLogon $vars }
            } elseif ($Phase -ne 'WinPE') {
                Remove-Item -LiteralPath $handoffPaths.StateDir -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
        if (-not $Simulate -and (Get-RdtVariable $vars 'RdtAnswerHash')) {
            Remove-Item -LiteralPath (Join-Path $TargetRoot 'RDT\state\Sysprep.xml') -Force -ErrorAction SilentlyContinue
        }
        # Finished or failed: shred the key (a failed deployment restarts from scratch, it cannot resume with secrets).
        if (-not $Simulate) { Remove-RdtStateSecrets -Dirs @((Get-RdtHandoffPaths -TargetRoot $TargetRoot).StateDir) }
        return $null
    }
    if (-not $TargetRoot) { return $null }
    $engineRoot = Get-RdtVariable $vars 'ENGINEROOT' (Join-Path $DeployRoot 'Engine')
    # WinPE resumes in the applied OS; a full OS only reboots into WinPE when
    # LTIApply /PE staged it (BootPE), otherwise it restarts into itself.
    $nextPhase = Get-RdtNextBootPhase -Phase $Phase -Variables $vars
    # Before the state names the next phase: Resume-RdtDeployment waits until the computer has restarted.
    # Only this computer's own boot: WinPE's registry, or the running OS whose volume is the target.
    if (-not $Simulate -and (($Phase -eq 'WinPE' -and (Get-RdtCurrentPhase) -eq 'WinPE') -or ($Phase -ne 'WinPE' -and $isHostOs))) {
        try { Set-RdtRestartPending } catch {
            # Request-RdtPhaseReboot already reported the restart; monitoring must see that it was cancelled.
            $report = @{ Variables = $vars; LogPath = ''; Simulate = $false; StepNumber = 0; TotalSteps = 0 }
            Send-RdtMonitorEvent -Context $report -MessageId 41014 -Severity 3 -Message 'Cannot mark the restart as pending. Restart cancelled.'
            throw
        }
    }
    # WinPE's log lives on its RAM disk: the next phase appends to it on the target, so the finish summary has it all.
    if ($Phase -eq 'WinPE' -and -not $Simulate) { Copy-RdtPhaseLog -LogPath $LogPath -TargetRoot $TargetRoot }
    $handoff = Start-RdtPhaseHandoff -TargetRoot $TargetRoot -TaskSequence $TaskSequence `
        -DeployRoot $DeployRoot -EngineRoot $engineRoot -Phase $Phase -NextPhase $nextPhase `
        -Variables $vars -Completed $Result.Completed -Simulate:$Simulate
    if ($Phase -ne 'WinPE' -and -not $Simulate -and $isHostOs) {
        # SetupComplete.cmd only fires after OS setup; later full-OS reboots need the task.
        try {
            & schtasks.exe /Create /XML $handoff.ResumeTaskFile /TN 'RDT\Resume' /F *> $null
            if ($LASTEXITCODE -ne 0) { throw "Resume task registration failed (schtasks exit $LASTEXITCODE)." }
            & schtasks.exe /Query /TN 'RDT\Resume' *> $null
            if ($LASTEXITCODE -ne 0) { throw "Resume task verification failed (schtasks exit $LASTEXITCODE)." }
        } catch {
            $report = @{ Variables = $vars; LogPath = ''; Simulate = $false; StepNumber = 0; TotalSteps = 0 }
            Send-RdtMonitorEvent -Context $report -MessageId 41014 -Severity 3 -Message 'Cannot confirm the resume task. Restart cancelled.'
            throw
        }
    }
    return $handoff
}

function Remove-RdtStartFiles {
    <#
        Finished or failed, here or after restarts: the next start with the start's log folder is a new deployment of the
        share's sequence, with the answers given then, not a resume of this one's state and copy. Only paths: WinPE's X: is gone after it.
    #>
    param($Variables)
    $files = Get-RdtVariable $Variables 'RdtStartFiles'
    if ($files) { Remove-Item -LiteralPath ($files -split '\|') -Force -ErrorAction SilentlyContinue }
}

function Clear-RdtAutoLogon {
    <# LTICleanup: the deployment's autologon and its plain-text password end with it. With $Variables only when an answer file of this deployment set it up: a PC whose refresh failed at the start keeps its own. #>
    param($Variables)
    if ($null -ne $Variables -and -not (Get-RdtVariable $Variables 'RdtAnswerHash')) { return }
    $winlogon = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
    Set-ItemProperty -Path $winlogon -Name AutoAdminLogon -Value '0' -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path $winlogon -Name DefaultPassword, AutoLogonCount -ErrorAction SilentlyContinue
}

function Find-RdtMediaRoot {
    <# The Deploy folder of offline media: the first drive with Deploy\Scripts\Media.tag (LiteTouch.wsf). #>
    param([string[]]$Roots)

    if (-not $Roots) {
        # X: is WinPE's RAM disk; its Deploy copy carries the tag but no content.
        $Roots = @(Get-PSDrive -PSProvider FileSystem -ErrorAction SilentlyContinue |
            Where-Object { $_.Root -notmatch '^X:' } | ForEach-Object Root)
    }
    foreach ($root in $Roots) {
        $deploy = Join-Path $root 'Deploy'
        # Ignore: a locked or not-ready drive must not stop the search.
        if (Test-Path -LiteralPath (Join-Path $deploy 'Scripts\Media.tag') -PathType Leaf -ErrorAction Ignore) { return $deploy }
    }
    return ''
}

function Get-RdtFinishCommand {
    <# LTICleanup's FinishAction as a shutdown.exe argument list; empty for none or LOGOFF (no session to log off when running as SYSTEM). #>
    param([string]$FinishAction)
    switch ($FinishAction.Trim().ToUpperInvariant()) {
        'SHUTDOWN' { return @('/s', '/t', '30', '/c', 'RDT deployment complete') }
        { $_ -in 'REBOOT', 'RESTART' } { return @('/r', '/t', '30', '/c', 'RDT deployment complete') }
        default { return @() }
    }
}

function Get-RdtCleanupScript {
    <#
        Windows PowerShell script that removes what the deployment left on the
        PC. It runs as its own task after the engine has ended, because the
        engine and its pwsh run from <root>\RDT and cannot delete themselves.
        -RemoveBootstrap also deletes LTIBootstrap.vbs: only safe once the
        answer file's first-logon command has run (a user has signed in).
        Setup's copies of the answer file go once LTIBootstrap.vbs is gone;
        before the first sign-in the task stays for the next start.
        With a record to finish the deployment later, PowerShell and the engine
        move to it: the PC has no other. Without one its folder goes too.
        A handoff of another deployment (not -DeploymentId, its LTIGUID) makes
        the task remove only itself: the RDT folder and tasks are then not ours.
    #>
    param([Parameter(Mandatory)][string]$TargetRoot, [switch]$RemoveBootstrap, [string]$DeploymentId,
        [string[]]$DefenderExclusions = @(), [string]$PowerScheme = '')
    $root = $TargetRoot.TrimEnd('\')
    $files = @("$root\Windows\Setup\Scripts\SetupComplete.cmd"; if ($RemoveBootstrap) { "$root\LTIBootstrap.vbs" })
    $panther = "'$root\Windows\Panther\Unattend.xml', '$root\Windows\Panther\unattend\unattend.xml'"
    $restoreLines = [System.Collections.Generic.List[string]]::new()
    $cleanExcl = @($DefenderExclusions | Where-Object { $_ } | ForEach-Object { "'" + ([string]$_ -replace "'", "''") + "'" })
    if ($cleanExcl.Count) {
        $restoreLines.Add("try { if (Get-Command Remove-MpPreference -ErrorAction SilentlyContinue) { Remove-MpPreference -ExclusionPath @($($cleanExcl -join ', ')) -ErrorAction SilentlyContinue } } catch { Write-Warning `$_.Exception.Message }")
    }
    if ($PowerScheme -and $PowerScheme -match '\A[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\z') {
        $restoreLines.Add("& powercfg.exe /setactive $PowerScheme *> `$null")
    }
    $restoreBlock = if ($restoreLines.Count) { ($restoreLines -join "`r`n") + "`r`n" } else { '' }
    @"
`$ErrorActionPreference = 'SilentlyContinue'
`$later = '$((Get-RdtFinishFolder) -replace "'", "''")'
`$owner = (Get-Content -LiteralPath '$root\RDT\state\handoff.json' -Raw | ConvertFrom-Json).Variables.LTIGUID
if ((Test-Path -LiteralPath '$root\RDT\state\handoff.json') -and `$owner -ne '$($DeploymentId -replace "'", "''")') {
    Unregister-ScheduledTask -TaskPath '\' -TaskName 'RDT Cleanup' -Confirm:`$false
    exit 0
}
${restoreBlock}foreach (`$try in 1..12) {
    if (Test-Path -LiteralPath "`$later\record.json") {
        foreach (`$part in 'PowerShell', 'Engine') {
            if (-not (Test-Path -LiteralPath "$root\RDT\`$part")) { continue }
            Remove-Item -LiteralPath "`$later\`$part" -Recurse -Force
            Move-Item -LiteralPath "$root\RDT\`$part" -Destination `$later
        }
        # In use: the next start of Windows tries again.
        if (Test-Path -LiteralPath '$root\RDT\PowerShell') { Start-Sleep -Seconds 5; continue }
    } else { Remove-Item -LiteralPath `$later -Recurse -Force }
    Remove-Item -LiteralPath '$root\RDT' -Recurse -Force
    if (-not (Test-Path -LiteralPath '$root\RDT')) { break }
    Start-Sleep -Seconds 5
}
Remove-Item -LiteralPath $(($files | ForEach-Object { "'$_'" }) -join ', ') -Force
if (-not (Test-Path -LiteralPath '$root\LTIBootstrap.vbs')) { Remove-Item -LiteralPath $panther -Force }
Unregister-ScheduledTask -TaskName 'RDT Deployment Progress' -Confirm:`$false
Unregister-ScheduledTask -TaskName 'RDT Finish' -Confirm:`$false
& netsh.exe advfirewall firewall delete rule "name=$script:RdtPeerRule" *> `$null
Unregister-ScheduledTask -TaskPath '\RDT\' -TaskName 'Resume' -Confirm:`$false
`$service = New-Object -ComObject Schedule.Service; `$service.Connect()
try { `$service.GetFolder('\').DeleteFolder('RDT', 0) } catch { }
# Keep the retry trigger until every owned artifact is gone.
try {
    `$remaining = @(Get-ScheduledTask -ErrorAction Stop | Where-Object {
        (`$_.TaskPath -eq '\RDT\' -and `$_.TaskName -eq 'Resume') -or
        (`$_.TaskPath -eq '\' -and `$_.TaskName -in 'RDT Deployment Progress', 'RDT Finish')
    })
    if (`$remaining.Count) { throw ('Scheduled tasks remain: ' + (`$remaining.TaskName -join ', ')) }
    if (Test-Path -LiteralPath '$root\RDT' -ErrorAction Stop) { throw 'The RDT folder is still in use after 12 attempts.' }
    foreach (`$file in @($(($files | ForEach-Object { "'$_'" }) -join ', '))) {
        if (Test-Path -LiteralPath `$file -ErrorAction Stop) { throw "File remains: `$file" }
    }
    # Before the first sign-in LTIBootstrap.vbs and the answer file wait for it: the task stays for the next start.
    if (Test-Path -LiteralPath '$root\LTIBootstrap.vbs' -ErrorAction Stop) { exit 0 }
    foreach (`$file in @($panther)) { if (Test-Path -LiteralPath `$file -ErrorAction Stop) { throw "File remains: `$file" } }
    Unregister-ScheduledTask -TaskPath '\' -TaskName 'RDT Cleanup' -Confirm:`$false -ErrorAction Stop
} catch {
    `$warning = "RDT cleanup incomplete. `$(`$_.Exception.Message) Check Task Scheduler before handover."
    Write-Warning `$warning
    & eventcreate.exe /L APPLICATION /T WARNING /SO RDT /ID 125 /D `$warning
    & msg.exe console /TIME:45 `$warning
    exit 1
}
"@
}

function Register-RdtCleanup {
    <# Runs Get-RdtCleanupScript as SYSTEM in 20 seconds, and at every start until the RDT folder is gone. #>
    param([Parameter(Mandatory)][string]$TargetRoot, [string]$DeploymentId, [switch]$RemoveBootstrap,
        [string[]]$DefenderExclusions = @(), [string]$PowerScheme = '')
    try {
        $script = Get-RdtCleanupScript -TargetRoot $TargetRoot -RemoveBootstrap:$RemoveBootstrap -DeploymentId $DeploymentId `
            -DefenderExclusions $DefenderExclusions -PowerScheme $PowerScheme
        $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
        $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand $encoded"
        $trigger = @((New-ScheduledTaskTrigger -Once -At (Get-Date).AddSeconds(20)), (New-ScheduledTaskTrigger -AtStartup))
        $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        Register-ScheduledTask -TaskName 'RDT Cleanup' -Action $action -Trigger $trigger -Settings $settings `
            -Principal (New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -RunLevel Highest) -Force -ErrorAction Stop | Out-Null
    } catch {
        Write-Host "RDT: cleanup task not registered: $($_.Exception.Message)"
    }
}

function Complete-RdtDeployment {
    <#
        LTICleanup at the end of a successful deployment in the new OS: remove
        the local MININT folder, the secrets and the autologon, schedule the
        removal of the RDT folder, scripts and tasks, then apply FinishAction.
        The logs are removed with the rest; KeepDeploymentLogs=YES keeps them
        in %WINDIR%\Temp\DeploymentLogs. Returns the kept log path, or ''.
    #>
    param([Parameter(Mandatory)][string]$LogPath, $Variables = @{}, [string]$TargetRoot = $env:SystemDrive, [switch]$Deferred)
    $isHostOs = $TargetRoot.TrimEnd('\') -ieq $env:SystemDrive.TrimEnd('\')
    if ($isHostOs) {
        Remove-RdtTemporaryAccounts -Variables $Variables -LogPath $LogPath
        Remove-RdtDefenderStagingExclusions -Variables $Variables -LogPath $LogPath
        Restore-RdtPowerPlan -Variables $Variables -LogPath $LogPath
        Restore-RdtFirstLogonAnimation -Variables $Variables -LogPath $LogPath
    }
    $kept = Join-Path $env:windir 'Temp\DeploymentLogs'
    $keep = Test-RdtYes $Variables 'KeepDeploymentLogs'
    $logDir = Split-Path -Parent $LogPath
    # The kept logs get neither the state (encrypted secrets) nor its key.
    if ($keep -and (Test-Path -LiteralPath $logDir)) {
        New-Item -ItemType Directory -Path $kept -Force | Out-Null
        Copy-Item -Path (Join-Path $logDir '*') -Destination $kept -Recurse -Force -Exclude 'rdt.key*', 'RDT-state.json'
    }
    Remove-RdtStateSecrets -Dirs @($logDir, (Get-RdtHandoffPaths -TargetRoot $TargetRoot).StateDir)
    Remove-Item -LiteralPath "$($TargetRoot.TrimEnd('\'))\MININT" -Recurse -Force -ErrorAction SilentlyContinue
    Clear-RdtUnattendSecrets -TargetRoot $TargetRoot
    if ($isHostOs) { Clear-RdtAutoLogon }
    # Finishing during setup before first logon leaves a self-deleting LTIBootstrap.vbs.
    $bootstrap = "$($TargetRoot.TrimEnd('\'))\LTIBootstrap.vbs"
    $unattend = "$($TargetRoot.TrimEnd('\'))\Windows\Panther\Unattend.xml"
    if (-not (Test-RdtSignedIn $Variables) -and (Test-Path -LiteralPath $unattend) -and (Select-String -LiteralPath $unattend -Pattern '<(\w+:)?CommandLine>[^<]*LTIBootstrap' -Quiet)) {
        Set-Content -LiteralPath $bootstrap -Encoding ascii -Value 'CreateObject("Scripting.FileSystemObject").DeleteFile WScript.ScriptFullName' -ErrorAction SilentlyContinue
    } else { Remove-Item -LiteralPath $bootstrap -Force -ErrorAction SilentlyContinue }
    # -Deferred: the caller sends the finish summary first, then calls Start-RdtFinalCleanup.
    if (-not $Deferred) { Start-RdtFinalCleanup -Variables $Variables -TargetRoot $TargetRoot }
    if ($keep) { Join-Path $kept (Split-Path -Leaf $LogPath) } else { '' }
}

function Start-RdtFinalCleanup {
    <# The end of the cleanup: the task that removes the RDT folder, scripts and tasks, then FinishAction. #>
    param($Variables = @{}, [string]$TargetRoot = $env:SystemDrive)
    $finish = Get-RdtFinishCommand -FinishAction ([string](Get-RdtVariable $Variables 'FinishAction'))
    $excl = @(([string](Get-RdtVariable $Variables 'RdtDefenderAddedExclusions')) -split '\|' | Where-Object { $_ })
    $scheme = [string](Get-RdtVariable $Variables 'RdtPreviousPowerScheme')
    Register-RdtCleanup -TargetRoot $TargetRoot -DeploymentId (Get-RdtVariable $Variables 'LTIGUID') -RemoveBootstrap:(Test-RdtSignedIn $Variables) `
        -DefenderExclusions $excl -PowerScheme $scheme
    if ($finish) { & shutdown.exe @finish }
}

function Resume-RdtDeployment {
    <#
        .SYNOPSIS
            Continues a deployment after the WinPE -> FullOS reboot by
            reloading the handoff state and re-running the task sequence; steps
            recorded as completed are skipped.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$StatePath,
        [string]$Phase,
        [string]$LogPath,
        [switch]$Simulate
    )

    $StatePath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($StatePath)
    # The environment we actually booted into decides, not the planted NextPhase. Before the state is read: that would wrap its key for this Windows.
    if (-not $Simulate -and $Phase -eq 'WinPE' -and $StatePath -match '\\RDT\\state\\' -and (Get-RdtCurrentPhase) -eq 'FullOS') {
        throw "This deployment goes on in Windows PE, but the installed Windows started. Start this PC from the network or a boot stick, or delete $StatePath to give the deployment up."
    }
    $state = Read-RdtPhaseState -Path $StatePath -ReadOnly:$Simulate
    if (-not $state) {
        # Somebody gave the deployment up by deleting its state: no later start has anything to resume.
        if (-not $Simulate -and (Split-Path -Parent $StatePath) -ieq "$env:SystemDrive\RDT\state") { & schtasks.exe /Delete /TN 'RDT\Resume' /F *> $null }
        throw "no readable handoff state at $StatePath"
    }
    if (-not $state.TaskSequence) { throw "handoff state at $StatePath has no TaskSequence" }
    # The handoff carries its copy of the sequence; this phase can see its volume under another drive letter.
    $sequenceCopy = Join-Path (Split-Path -Parent $StatePath) 'TS.xml'
    if (Test-Path -LiteralPath $sequenceCopy) { $state.TaskSequence = [IO.Path]::GetFullPath($sequenceCopy) }
    $resolvedPhase = if ($Phase) { $Phase } else { Get-RdtCurrentPhase }

    # <root>\RDT\state\handoff.json: <root> is the volume the handoff lives on.
    $stateFull = [System.IO.Path]::GetFullPath($StatePath)
    $targetRoot = ''
    if ($stateFull -match '^(.*)\\RDT\\state\\[^\\]+$') { $targetRoot = $Matches[1] }
    # Never fall back to this host's system drive for a state file elsewhere.
    else { $targetRoot = Split-Path -Parent $stateFull }
    $overrides = @{}
    if ($state.Variables.PSObject.Properties['RdtAnswerHash']) {
        $overrides['OSDAnswerFilePath'] = Join-Path $targetRoot 'RDT\state\Sysprep.xml'
    }
    if (-not $Simulate -and $resolvedPhase -eq 'FullOS' -and $stateFull -match '^[A-Z]:\\RDT\\state\\' -and $targetRoot -ine $env:SystemDrive) {
        throw 'Cannot resume another Windows installation in the running OS.'
    }
    # Refresh WinPE half: the handoff volume is the old OS volume, whatever letter PE gave it.
    if ($resolvedPhase -eq 'WinPE' -and $stateFull -match '\\RDT\\state\\') {
        $overrides['OSDisk'] = Split-Path -Qualifier $stateFull
        # Its letter in the old Windows, which OSDStateStorePath still names (Clear-RdtTargetDrive).
        if ([string]$state.PSObject.Properties['EngineRoot']?.Value -match '^[A-Za-z]:') { $overrides['RdtOldSystemDrive'] = $Matches[0] }
    }
    # SetupComplete.cmd says that the answer file's first-logon command started this.
    if ($env:RDT_SIGNED_IN -eq '1') { $overrides['RdtSignedIn'] = 'YES' }
    if ($resolvedPhase -eq 'FullOS' -and $state.PSObject.Properties['Phase']?.Value -eq 'WinPE' -and -not $state.Variables.PSObject.Properties['RdtInstalledWindows']?.Value) {
        # From here on the rest can also be done later (FinishLater.ps1), but not what Windows PE did.
        $overrides['RdtInstalledWindows'] = 'YES'
        $overrides['RdtWinPESteps'] = @($state.Completed) -join ' '
    }

    $explicitLog = [bool]$LogPath
    if (-not $LogPath) {
        # Local, like the MININT\SMSOSD\OSDLOGS: the share may be read-only media.
        $LogPath = "$($targetRoot.TrimEnd('\'))\MININT\SMSOSD\OSDLOGS\RDT.log"
    }
    if ((Test-RdtHandoffWaitsForWindows -State $state -Phase $resolvedPhase) -and -not $Simulate) {
        # Windows Setup restarts by itself before the engine runs, so an unchanged state is normal for a few starts. After that this Windows does not start.
        if ((Add-RdtWindowsReturn $StatePath) -gt 5) {
            $name = Stop-RdtHandoff $StatePath
            Remove-RdtStateSecrets -Dirs @(Split-Path -Parent $StatePath)
            $next = if ($name -eq 'handoff.stopped.json') { "The user's files may only be on this disk: copy them, then delete $(Split-Path -Parent $StatePath)\$name before the next start." }
                else { 'The next start of this PC in Windows PE begins a new deployment.' }
            throw "Windows PE sent this PC back to its installed Windows 5 times, but that Windows did not go on with the deployment. It probably does not start (a missing storage driver, for example). $next"
        }
        # Its steps need the installed Windows (msiexec, WoW64): start that instead of running them here.
        Write-RdtLog -Message 'the handoff waits for the installed Windows: restarting into its boot manager' -Path $LogPath
        & bcdedit.exe /set '{fwbootmgr}' bootsequence '{bootmgr}' | Out-Null
        if ($LASTEXITCODE) { throw "this PC booted Windows PE again, but its installed Windows waits for the deployment: start the PC from its disk (bcdedit exit $LASTEXITCODE)" }
        return [pscustomobject]@{ ExitCode = 0; RebootRequired = $true; Phase = $resolvedPhase; LogPath = $LogPath; Reboots = @() }
    }

    $deployRoot = [string]$state.DeployRoot
    $isMedia = [string]$state.Variables.PSObject.Properties['DeploymentMethod']?.Value -ieq 'MEDIA'
    if ($isMedia -and (-not $deployRoot -or -not (Test-Path -LiteralPath (Join-Path $deployRoot 'Control\CustomSettings.ini')))) {
        $shifted = Find-RdtMediaRoot
        if ($shifted) {
            $deployRoot = $shifted
            $overrides['DEPLOYROOT'] = $shifted
            $overrides['DEPLOYSHARE'] = $shifted
            $overrides['SCRIPTROOT'] = Join-Path $shifted 'Scripts'
            $overrides['ENGINEROOT'] = Join-Path $shifted 'Engine'
            $overrides['TOOLROOT'] = Join-Path $shifted 'Tools'
            $overrides['ResourceRoot'] = $shifted
        }
    }
    if ($deployRoot -and -not $Simulate) {
        $settings = @{}
        foreach ($prop in $state.Variables.PSObject.Properties) { $settings[$prop.Name] = [string]$prop.Value }
        Set-RdtLook -Variables $settings -LogPath $LogPath
        Connect-RdtDeployRoot -Root $deployRoot -Settings $settings -LogPath $LogPath
        Set-RdtLook -Variables $settings -DeployRoot $deployRoot -LogPath $LogPath
    }
    if (-not (Test-Path -LiteralPath $state.TaskSequence)) {
        throw "task sequence not found: $($state.TaskSequence)"
    }

    # Preserve a remote SMB LOGPATH across reboots; otherwise stay local so WinPE's X: is never carried over.
    $savedLogDir = [string]$state.Variables.PSObject.Properties['LOGPATH']?.Value
    if (-not $explicitLog -and $savedLogDir -and $savedLogDir.StartsWith('\\')) {
        $LogPath = Join-Path $savedLogDir 'RDT.log'
    }
    $overrides['LOGPATH'] = Split-Path -Parent $LogPath
    Write-RdtLog -Message "resuming task sequence '$($state.TaskSequence)' in phase $resolvedPhase" -Path $LogPath
    if ($resolvedPhase -eq 'WinPE' -and -not $Simulate) {
        $clockVars = @{}
        foreach ($prop in $state.Variables.PSObject.Properties) { $clockVars[$prop.Name] = [string]$prop.Value }
        Sync-RdtClock -Variables $clockVars -LogPath $LogPath
    }
    # Only the running Windows' own deployment, like Complete-RdtPhase's task handling.
    $resumeTask = $resolvedPhase -eq 'FullOS' -and -not $Simulate -and $targetRoot.TrimEnd('\') -ieq $env:SystemDrive
    if ($resumeTask) { Register-RdtResumeTask -TargetRoot $targetRoot -StatePath $stateFull -DeployRoot $deployRoot -LogPath $LogPath }
    try {
        $result = Invoke-RdtTaskSequence -MarkRestart:($resumeTask -or (Get-RdtCurrentPhase) -eq 'WinPE') -Path $state.TaskSequence -Variables @{} -LogPath $LogPath `
            -StatePath $StatePath -Phase $resolvedPhase -Overrides $overrides -Simulate:$Simulate -SimulateReboots:$Simulate -ResumeState $state
    } catch {
        # Stopped: no later start continues it (and secrets are already shredded). Before a requested restart the task stays.
        if (-not (Test-RdtRestartPending)) {
            if ($resumeTask) {
                $cleanupVars = @{}
                foreach ($prop in $state.Variables.PSObject.Properties) { $cleanupVars[$prop.Name] = [string]$prop.Value }
                Remove-RdtDefenderStagingExclusions -Variables $cleanupVars -LogPath $LogPath
                Restore-RdtPowerPlan -Variables $cleanupVars -LogPath $LogPath
                & schtasks.exe /Delete /TN 'RDT\Resume' /F *> $null
                Clear-RdtAutoLogon $cleanupVars
                $last = try { Read-RdtCheckpoint $StatePath } catch { $null }
                if ($last) {
                    $lastVars = New-RdtVariableTable
                    foreach ($prop in $last.Variables.PSObject.Properties) { $lastVars[$prop.Name] = [string]$prop.Value }
                    if (Test-RdtCanFinish -Variables $lastVars -Phase $resolvedPhase) { Save-RdtFinishRecord -TaskSequence $state.TaskSequence -Variables $lastVars -Completed $last.Completed -DeployRoot $deployRoot -LogPath $LogPath }
                }
            }
            if (-not $Simulate) { [void](Stop-RdtHandoff $StatePath) }
        }
        throw
    }
    $handoff = Complete-RdtPhase -Result $result -Phase $resolvedPhase -TaskSequence $state.TaskSequence `
        -DeployRoot $deployRoot -TargetRoot $targetRoot -LogPath $LogPath -Simulate:$Simulate
    $result | Add-Member -NotePropertyName Handoff -NotePropertyValue $handoff -Force
    $result | Add-Member -NotePropertyName LogPath -NotePropertyValue $LogPath -Force
    return $result
}
