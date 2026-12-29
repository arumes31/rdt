# Task sequence runner: steps, logging, progress. Part of the Rdt module: dot-sourced by Rdt.psm1.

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
    $forced = Test-RdtForcedStep -Context $Context -Key $Key
    if (-not (Test-RdtStepPhase -Step $Step -CurrentPhase $Context.Phase)) {
        Write-RdtLog -Message "skip (phase mismatch): $name (requires $($Step.GetAttribute('runIn')), current $($Context.Phase))" -Path $Context.LogPath
        Write-RdtProgress -Context $Context -Key $Key -Status skipped
        return
    }

    $condition = $Step.SelectSingleNode('condition')
    if ($null -ne $condition -and -not $forced -and -not (Test-RdtCondition -Condition $condition -Variables $variables)) {
        Write-RdtLog -Message "skip (condition): $name" -Path $Context.LogPath
        Write-RdtProgress -Context $Context -Key $Key -Status skipped
        return
    }

    # A script that is written in the step stays out of the variables: it is run as it is, and later steps do not inherit it.
    $Context.StepScript = ''
    $defaultVars = $Step.SelectSingleNode('defaultVarList')
    if ($null -ne $defaultVars) {
        foreach ($variable in (Get-RdtChildElements $defaultVars)) {
            if ($variable.LocalName -ne 'variable') { continue }
            $varName = $variable.GetAttribute('name')
            if (-not $varName) { $varName = $variable.GetAttribute('property') }
            if (Test-RdtImageChosen $varName $variables) { continue }
            if ($varName -eq 'ScriptText') { $Context.StepScript = $variable.InnerText; continue }
            if ($varName) {
                $value = Expand-RdtVariables -Text $variable.InnerText -Variables $variables
                if ($varName -eq 'JoinDomain') {
                    # A domain in the step counts more than the workgroup of the rules. Without one the rules decide.
                    if (-not $value) { continue }
                    $variables['JoinWorkgroup'] = ''
                }
                $variables[$varName] = $value
            }
        }
    }

    Register-RdtSecrets $variables
    Confirm-RdtImageFile -Context $Context -Step $Step
    $type = $Step.GetAttribute('type')
    # Use document order so resumed monitoring includes earlier phases.
    $Context.StepNumber = Get-RdtStepPosition -Step $Step
    Write-RdtProgress -Context $Context -Key $Key -Status running
    # The log viewer of the console cuts the log here.
    Write-RdtLog -Message "step: $name" -Path $Context.LogPath
    Send-RdtMonitorEvent -Context $Context -MessageId 41001 -Message "Running step $name" -StepName $name
    $successCodes = @(0, 3010)
    $rawCodes = $Step.GetAttribute('successCodeList')
    if ($rawCodes) {
        $successCodes = @($rawCodes -split '\s+' | Where-Object { $_ } | ForEach-Object { [int]$_ })
    }
    $continueOnError = $GroupContinueOnError -or ($Step.GetAttribute('continueOnError') -eq 'true')
    Start-RdtStepWatch -Context $Context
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
            Confirm-RdtSiteContent -Context $Context -Handler $handler -Action $rawAction -StartIn $Step.GetAttribute('startIn')

            if ($handler) {
                $Context.Action = $rawAction
                $exitCode = Invoke-RdtStepInTime -Handler $handler -Context $Context -Step $Step
            } else {
                $command = Expand-RdtVariables -Text $rawAction -Variables $variables

                if (-not $command) {
                    Write-RdtLog -Message "skip (no action): $name" -Level WARN -Path $Context.LogPath
                } elseif ($Context.Simulate) {
                    Write-RdtLog -Message "simulate: $command" -Path $Context.LogPath
                } else {
                    $startIn = Expand-RdtVariables -Text $Step.GetAttribute('startIn') -Variables $variables
                    $pushed = $false
                    $ownModules = $env:PSModulePath
                    try {
                        if ($startIn) {
                            Push-Location -LiteralPath $startIn -ErrorAction Stop
                            $pushed = $true
                        }
                        $comspec = if ($env:ComSpec) { $env:ComSpec } else { 'cmd.exe' }
                        if ($modules = Get-RdtSystemModulePath) { $env:PSModulePath = $modules }
                        & $comspec /d /c $command 2>&1 | ForEach-Object {
                            Write-RdtLog -Message "[$name] $_" -Path $Context.LogPath
                        }
                        $exitCode = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
                        if ($successCodes -notcontains $exitCode) { Set-RdtStepError -Context $Context -Source (Get-RdtErrorSource $command) -Code $exitCode }
                    } catch {
                        Write-RdtLog -Message "[$name] $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
                        $exitCode = 1
                    } finally {
                        $env:PSModulePath = $ownModules
                        if ($pushed) { Pop-Location }
                    }
                }
            }
        }
    }

    # A step may ask for a restart (SMSTSRebootRequested) and to run again
    # afterwards (SMSTSRetryRequested), like the ConfigMgr TS engine honours.
    $retry = $false
    $overTime = Stop-RdtStepWatch -Context $Context -Name $name
    if ($overTime) { $exitCode = 1460 }
    $ok = -not $overTime -and $successCodes -contains $exitCode
    # The caller pauses and runs the step again (Invoke-RdtStepWithRecovery).
    if (-not $ok -and [int]$Context['StepRetriesLeft'] -gt 0) {
        Write-RdtLog -Message "failed: $name exited $exitCode" -Level ERROR -Path $Context.LogPath
        $Context.StepRetryCode = $exitCode
        return
    }
    if ($ok) { Set-RdtStepResult -Variables $variables -Key $Key }
    elseif ($continueOnError) { Set-RdtStepResult -Variables $variables -Key $Key -ExitCode $(if ($exitCode) { $exitCode } else { 1 }) }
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

function Test-RdtForcedStep {
    <# Whether a technician chose this step, or one in this group, although its condition is not met (Finish RDT deployment). #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Key)
    foreach ($forced in (Get-RdtVariable $Context.Variables 'RdtForcedSteps').Split(' ', [StringSplitOptions]::RemoveEmptyEntries)) {
        if ($forced -eq $Key -or $forced.StartsWith("$Key/")) { return $true }
    }
    $false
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

            if (-not (Test-RdtStepPhase -Step $node -CurrentPhase $Context.Phase)) {
                Write-RdtLog -Message "skip (phase mismatch): $name (requires $($node.GetAttribute('runIn')), current $($Context.Phase))" -Path $Context.LogPath
                Write-RdtProgress -Context $Context -Key $key -Status skipped
                continue
            }

            $condition = $node.SelectSingleNode('condition')
            if ($null -ne $condition -and -not (Test-RdtForcedStep -Context $Context -Key $key) -and
                -not (Test-RdtCondition -Condition $condition -Variables $Context.Variables)) {
                Write-RdtLog -Message "skip (group condition): $name" -Path $Context.LogPath
                Write-RdtProgress -Context $Context -Key $key -Status skipped
                continue
            }
            $children = @(Get-RdtChildElements $node | Where-Object { $_.LocalName -in @('group', 'step') })
            $continue = $GroupContinueOnError -or ($node.GetAttribute('continueOnError') -eq 'true')
            Invoke-RdtNodes -Nodes $children -Path $key -Context $Context -GroupContinueOnError $continue
        } elseif ($local -eq 'step') {
            Invoke-RdtStepWithRecovery -Step $node -Key $key -Context $Context -GroupContinueOnError $GroupContinueOnError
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
    Assert-RdtWipeSequence -Sequence $doc -Simulate:$Simulate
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
        if ($Phase -eq 'FullOS' -and -not $Simulate) { Update-RdtWindowsFacts $vars }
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
    if (-not (Get-RdtVariable $vars 'RdtStarted')) {
        $vars['RdtStarted'] = [datetime]::UtcNow.ToString('u')
        # As the clock on the wall says it: Windows PE has another time zone than the new Windows.
        $vars['RdtStartedClock'] = Get-Date -Format 'HH:mm'
    }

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
            if (Test-RdtImageChosen $varName $vars) { continue }
            if ($varName) {
                $vars[$varName] = Expand-RdtVariables -Text $variable.InnerText -Variables $vars
            }
        }
    }

    Register-RdtSecrets $vars
    Set-RdtCaptureMode $doc $vars
    Write-RdtLog -Message "task sequence: $Path" -Path $LogPath
    if (-not $resumed) {
        foreach ($unknown in Get-RdtUnknownConditions $doc) {
            Write-RdtLog -Level WARN -Path $LogPath -Message "the condition of `"$($unknown.Name)`" uses $($unknown.Types -join ', '), which RDT does not know. It counts as not met"
        }
    }

    $context = @{
        Variables      = $vars
        Completed      = $completed
        LogPath        = $LogPath
        StatePath      = $StatePath
        TaskSequence   = $Path
        SequenceDoc    = $doc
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
        # Before the progress screen starts: its access is derived from this token.
        [void](Request-RdtReportToken -Context $context)
        if ($resumed) {
            Send-RdtMonitorEvent -Context $context -MessageId 41018 -Message $(if (Test-RdtYes $vars 'RdtFinishRun') { 'Finishing the deployment' } else { "Resumed in $Phase" })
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
        # A restart into Windows continues with files the agent keeps for this deployment. A repeated start in WinPE asks again.
        if (-not $resumed -or $Phase -eq 'WinPE') { Invoke-RdtSitePreparation -Context $context }
        Set-RdtHighPerformancePowerPlan -Variables $vars -LogPath $LogPath -Simulate:$Simulate
        if ($Phase -eq 'FullOS') {
            Set-RdtDefenderStagingExclusions -Variables $vars -LogPath $LogPath -Simulate:$Simulate
        }
        if ($resumed) { Resume-RdtPeerCache -Context $context }
        Invoke-RdtSequencePhases -Nodes $rootChildren -Context $context -SimulateReboots:($Simulate -and $SimulateReboots)
    } catch {
        $stopped = $_
        $vars['RdtCanFinish'] = if (Test-RdtCanFinish -Variables $vars -Phase $Phase) { 'YES' } else { '' }
        # Include the failure in monitoring even when a safety guard bypasses the normal step result.
        Send-RdtMonitorEvent -Context $context -MessageId 41014 -Severity 3 -Message 'Deployment stopped by the engine. Check the deployment log.'
        # Like a failed exit (Complete-RdtPhase): a stopped deployment starts again, its saved secrets must not stay readable.
        if (-not $Simulate) {
            try {
                $secretDirs = @($(if ($StatePath) { Split-Path -Parent $StatePath }))
                $osDisk = Get-RdtVariable $vars 'OSDisk'
                if ($osDisk -match '^[A-Za-z]:\\?$') { $secretDirs += (Get-RdtHandoffPaths -TargetRoot $osDisk).StateDir }
                Remove-RdtStateSecrets -Dirs $secretDirs
            }
            catch { Write-RdtLog -Message "cannot remove the state key: $($_.Exception.Message)" -Level WARN -Path $LogPath }
            if (-not $context.RebootRequired) {
                Remove-RdtStartFiles $vars
                Remove-RdtDefenderStagingExclusions -Variables $vars -LogPath $LogPath
                Restore-RdtPowerPlan -Variables $vars -LogPath $LogPath
            }
        }
        # Only after the key is gone: the summary needs nothing but the variables already decrypted in memory.
        Send-RdtFinishSummary -Context $context -Message $stopped.Exception.Message
        throw $stopped
    } finally {
        # Also after a failure: no socket, firewall rule or copy stays behind. Before a restart the copies wait for the next phase.
        Stop-RdtApplicationPreload -Context $context -Keep:$context.RebootRequired
        Stop-RdtPeerCache -Context $context -Keep:$context.RebootRequired
    }

    $vars['RdtCanFinish'] = if (Test-RdtCanFinish -Variables $vars -Phase $context.Phase -Succeeded:($context.ExitCode -eq 0)) { 'YES' } else { '' }
    $ended = "Deployment failed, exit $($context.ExitCode)"
    $open = if ($context.ExitCode -eq 0 -and -not $context.RebootRequired) { @((Get-RdtVariable $vars 'RdtOpenSteps').Split(' ', [StringSplitOptions]::RemoveEmptyEntries)).Count } else { 0 }
    if ($open) {
        # Only the chosen steps ran. Without the others the deployment is not complete: no cleanup, and the record stays.
        $ended = "The selected steps are done. $open more step(s) of the sequence are still open."
        Write-RdtLog -Message $ended -Path $LogPath
        $context.OpenSteps = $open
        Write-RdtProgress -Context $context -State succeeded
        $context.ExitCode = 1
        $vars['RdtCanFinish'] = 'YES'
    }
    if ($context.ExitCode -eq 0) {
        # A finish that cleans up (Start-Rdt sets RDT_CLEANUP) ends on that step: "complete" must not show before it.
        if (-not $context.RebootRequired -and $env:RDT_CLEANUP -eq '1') { Add-RdtCleanupStep -Context $context }
        elseif ($context.RebootRequired) { Write-RdtProgress -Context $context -State rebooting -RebootSeconds $(if ($context.Phase -eq 'WinPE') { 5 } else { 3 }) }
        else { Write-RdtProgress -Context $context -State succeeded }
    }
    if ($context.ExitCode -ne 0) {
        if (-not $Simulate -and -not $context.RebootRequired) {
            Remove-RdtDefenderStagingExclusions -Variables $vars -LogPath $LogPath
            Restore-RdtPowerPlan -Variables $vars -LogPath $LogPath
        }
        Send-RdtMonitorEvent -Context $context -MessageId 41014 -Severity $(if ($open) { 2 } else { 3 }) -Message $ended
        Send-RdtFinishSummary -Context $context -Message $ended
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
