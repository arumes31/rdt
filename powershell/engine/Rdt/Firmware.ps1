# BIOS and firmware updates with the tool of the PC's maker, as a step of its own (type RDTFirmwareUpdate).
# The vendor update step (Drivers.ps1) installs what needs no special care; this one installs what flashes the PC:
# only on mains power, with BitLocker suspended and with the restart done by RDT. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtFirmwareUpdatePlan {
    <# Pure planner: Skip, or Make, Tool, WingetId, Paths and Arguments for BIOS and firmware only. The step's presence turns it on, FirmwareUpdate=NO turns it off. #>
    param($Variables, [string]$Phase = 'FullOS', [string]$ProgramFiles = $env:ProgramFiles, [string]$ProgramFilesX86 = ${env:ProgramFiles(x86)}, [string]$SystemDrive = $env:SystemDrive)
    $skip = { param($why) [pscustomobject]@{ Skip = $why } }
    if ((Get-RdtVariable $Variables 'FirmwareUpdate') -ieq 'NO') { return & $skip 'turned off (FirmwareUpdate=NO)' }
    if ($Phase -eq 'WinPE') { return & $skip 'the tools need the installed Windows, move the step behind the restart' }
    if ((Get-RdtVariable $Variables 'IsVM') -ieq 'True') { return & $skip 'virtual machine' }
    if (-not $SystemDrive) { $SystemDrive = 'C:' }
    if (-not $ProgramFiles) { $ProgramFiles = "$SystemDrive\Program Files" }
    if (-not $ProgramFilesX86) { $ProgramFilesX86 = "$SystemDrive\Program Files (x86)" }
    $logDir = Get-RdtVariable $Variables 'LOGPATH' (Join-Path $SystemDrive 'MININT\SMSOSD\OSDLOGS')
    $password = [bool](Get-RdtVariable $Variables 'BIOSPassword')
    $make = Get-RdtVariable $Variables 'Make'
    switch -Regex ($make) {
        'Lenovo' {
            # https://docs.lenovocdrt.com/guides/sus/su_dg/su_dg_ch5/ : package types 3 BIOS and 4 firmware. Reboot types 1 (the
            # update restarts), 3 (needs a restart) and 5 (delayed restart); not 4, which turns the PC off in the middle of a deployment.
            $arguments = @('/CM', '-search', 'A', '-action', 'INSTALL', '-packagetypes', '3,4', '-includerebootpackages', '1,3,5', '-noreboot', '-noicon', '-nolicense')
            $repository = Get-RdtVariable $Variables 'VendorUpdateRepository'
            if ($repository) { $arguments += @('-repository', $repository) }
            return [pscustomobject]@{ Make = 'Lenovo'; Tool = 'Lenovo System Update'; WingetId = 'Lenovo.SystemUpdate'
                Paths = @(Join-Path $ProgramFilesX86 'Lenovo\System Update\tvsu.exe'); Arguments = $arguments; PasswordVia = '' }
        }
        '^Dell' {
            # Dell Command | Update reference guide, tables 1 and 2.
            return [pscustomobject]@{ Make = 'Dell'; Tool = 'Dell Command | Update'; WingetId = 'Dell.CommandUpdate.Universal'
                Paths = @((Join-Path $ProgramFiles 'Dell\CommandUpdate\dcu-cli.exe'), (Join-Path $ProgramFilesX86 'Dell\CommandUpdate\dcu-cli.exe'))
                Arguments = @('/applyUpdates', '-updateType=bios,firmware', '-silent', '-reboot=disable', '-autoSuspendBitLocker=enable', "-outputLog=$(Join-Path $logDir 'DellFirmware.log')")
                PasswordVia = $(if ($password) { 'configure' } else { '' }) }
        }
        '^(HP|Hewlett)' {
            # HP Image Assistant user guide, chapter 6.
            $arguments = @('/Operation:Analyze', '/Category:BIOS,Firmware', '/Selection:All', '/Action:Install', '/Silent',
                "/ReportFolder:$(Join-Path $logDir 'HPIA-Firmware')", "/SoftPaqDownloadFolder:$(Join-Path $SystemDrive 'SWSetup\HPIA-SoftPaqs')")
            if ($password) { $arguments += '/BIOSPwdEnv:RDT_BIOS_PASSWORD' }
            return [pscustomobject]@{ Make = 'HP'; Tool = 'HP Image Assistant'; WingetId = 'HP.ImageAssistant'
                Paths = @(Join-Path $SystemDrive 'SWSetup\HPImageAssistant\HPImageAssistant.exe'); Arguments = $arguments; PasswordVia = $(if ($password) { 'environment' } else { '' }) }
        }
    }
    & $skip "no firmware update tool for make '$make'"
}

function Get-RdtPowerState {
    <# Mains power and battery as Windows sees them. #>
    Add-Type -AssemblyName System.Windows.Forms
    $status = [System.Windows.Forms.SystemInformation]::PowerStatus
    $battery = -not ($status.BatteryChargeStatus -band [System.Windows.Forms.BatteryChargeStatus]::NoSystemBattery)
    [pscustomobject]@{ OnMains = $status.PowerLineStatus -eq 'Online'; HasBattery = [bool]$battery; Percent = [int][Math]::Round(100 * [Math]::Min(1, $status.BatteryLifePercent)) }
}

function Test-RdtFirmwarePower {
    <# Why the firmware must not be flashed now, or ''. A PC without a battery runs on mains power whatever Windows reports. #>
    param([Parameter(Mandatory)]$Power, [int]$MinimumPercent = 30)
    if (-not $Power.HasBattery) { return '' }
    if (-not $Power.OnMains) { return 'the PC runs on battery, connect the power adapter' }
    if ($Power.Percent -lt $MinimumPercent) { return "the battery is at $($Power.Percent)%, charge it to at least $MinimumPercent%" }
    ''
}

function Suspend-RdtSystemProtection {
    <#
        Suspends BitLocker on the Windows drive for the next two starts: changed firmware would ask for the recovery key.
        Windows turns it on again by itself. Returns whether it was on; throws when it cannot be suspended.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Label)
    if (-not (Get-Command Get-BitLockerVolume -ErrorAction SilentlyContinue)) { return $false }
    $volume = Get-BitLockerVolume -MountPoint $env:SystemDrive -ErrorAction Stop
    if ($volume.ProtectionStatus -ne 'On') { return $false }
    Suspend-BitLocker -MountPoint $env:SystemDrive -RebootCount 2 -ErrorAction Stop | Out-Null
    if ((Get-BitLockerVolume -MountPoint $env:SystemDrive -ErrorAction Stop).ProtectionStatus -eq 'On') { throw 'BitLocker stayed on' }
    Write-RdtLog -Message "${Label}: BitLocker is suspended for the next two starts" -Path $Context.LogPath
    $true
}

function Resume-RdtSystemProtection {
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Label)
    try {
        Resume-BitLocker -MountPoint $env:SystemDrive -ErrorAction Stop | Out-Null
        Write-RdtLog -Message "${Label}: nothing changed, BitLocker is on again" -Path $Context.LogPath
    } catch { Write-RdtLog -Message "${Label}: BitLocker turns on again after two starts: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
}

function Invoke-RdtFirmwareTool {
    <# One call of a vendor tool, its output in the log. Returns the exit code, or $null when it ran longer than two hours. $Hidden leaves the arguments out of the log. #>
    param([Parameter(Mandatory)][string]$Path, [string[]]$Arguments, [hashtable]$Environment = @{}, [Parameter(Mandatory)][hashtable]$Context, [switch]$Hidden)
    Write-RdtLog -Message "firmware update: $Path $(if ($Hidden) { '(options with a password)' } else { $Arguments -join ' ' })" -Path $Context.LogPath
    $start = [Diagnostics.ProcessStartInfo]::new($Path)
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    foreach ($name in $Environment.Keys) { $start.Environment[$name] = [string]$Environment[$name] }
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $result = Invoke-RdtInstallerProcess -StartInfo $start -TimeoutSeconds 7200 -LogPath $Context.LogPath
    if ($result.TimedOut) { return $null }
    [int]$result.ExitCode
}

function Invoke-RdtFirmwareUpdate {
    <#
        Installs BIOS and firmware updates and asks for the restart that flashes them. A problem only warns, unless
        FirmwareUpdateRequired=YES. An update may restart the PC by itself: the state is saved before, so that the
        deployment goes on with this step, which then finds what is still missing (three rounds at most).
    #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $v = $Context.Variables
    $log = { param($m, $level = 'INFO') Write-RdtLog -Message "firmware update: $m" -Level $level -Path $Context.LogPath }
    $plan = Get-RdtFirmwareUpdatePlan -Variables $v -Phase $Context.Phase
    if ($plan.PSObject.Properties['Skip']) { & $log "skipped ($($plan.Skip))"; $Context.StepSkipped = $true; return 0 }
    $required = Test-RdtYes $v 'FirmwareUpdateRequired'
    $giveUp = { param($why, $code = 1)
        & $log $why $(if ($required) { 'ERROR' } else { 'WARN' })
        if (-not $required) { Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message "Firmware update: $why" }
        if ($required) { $code } else { 0 } }

    $rounds = 0; [void][int]::TryParse((Get-RdtVariable $v 'RdtFirmwareRounds'), [ref]$rounds)
    if ($rounds -ge 3) { $v['RdtFirmwareRounds'] = ''; return & $giveUp 'still not finished after three rounds' }
    if (-not $Context.Simulate) {
        $minimum = 30; $rule = Get-RdtVariable $v 'FirmwareMinimumBattery'
        if ($rule -and -not ([int]::TryParse($rule, [ref]$minimum) -and $minimum -ge 0 -and $minimum -le 100)) { & $log "FirmwareMinimumBattery '$rule' is not a number from 0 to 100, using 30" 'WARN'; $minimum = 30 }
        $why = Test-RdtFirmwarePower -Power (Get-RdtPowerState) -MinimumPercent $minimum
        if ($why) { return & $giveUp "not started: $why" }
    }
    $tool = Install-RdtVendorTool -Context $Context -Plan $plan -Label 'firmware update' -Level $(if ($required) { 'ERROR' } else { 'WARN' })
    if ($Context.Simulate -or $tool.Restart) { return 0 }
    if (-not $tool.Path) { return $(if ($required) { 1 } else { 0 }) }

    $suspended = $false
    try { $suspended = Suspend-RdtSystemProtection -Context $Context -Label 'firmware update' }
    catch { return & $giveUp "not started: BitLocker cannot be suspended, the PC would ask for the recovery key: $($_.Exception.Message)" }
    $v['RdtFirmwareRounds'] = "$($rounds + 1)"
    Save-RdtState -Path $Context.StatePath -TaskSequence $Context.TaskSequence -Completed $Context.Completed -Variables $v

    $password = Get-RdtVariable $v 'BIOSPassword'
    $code = $null
    try {
        $environment = if ($plan.PasswordVia -eq 'environment') { @{ RDT_BIOS_PASSWORD = $password } } else { @{} }
        if ($plan.PasswordVia -eq 'configure') { [void](Invoke-RdtFirmwareTool -Path $tool.Path -Arguments @('/configure', "-biosPassword=$password", '-silent') -Context $Context -Hidden) }
        try { $code = Invoke-RdtFirmwareTool -Path $tool.Path -Arguments $plan.Arguments -Environment $environment -Context $Context }
        finally {
            # The tool keeps the password in its settings otherwise.
            if ($plan.PasswordVia -eq 'configure') { [void](Invoke-RdtFirmwareTool -Path $tool.Path -Arguments @('/configure', '-biosPassword=', '-silent') -Context $Context) }
        }
    } catch {
        if ($suspended) { Resume-RdtSystemProtection -Context $Context -Label 'firmware update' }
        $v['RdtFirmwareRounds'] = ''
        return & $giveUp "cannot run $($plan.Tool): $($_.Exception.Message)"
    }
    if ($plan.Make -eq 'Lenovo') {
        # tvsu.exe hands the work to Tvsukernel.exe and can return before it is done.
        Get-Process -Name 'Tvsukernel' -ErrorAction SilentlyContinue | Wait-Process -Timeout 7200 -ErrorAction SilentlyContinue
    }
    $result = if ($null -eq $code) { 'fail' } else { Get-RdtVendorUpdateResult -Make $plan.Make -ExitCode $code }
    # System Update does not say what it installed: without the restart, a prepared BIOS update would wait for the user.
    if ($plan.Make -eq 'Lenovo' -and $result -eq 'ok') { $result = 'reboot' }
    & $log $(if ($null -eq $code) { "$($plan.Tool) did not finish within two hours and was ended" } else { "$($plan.Tool) exit $code ($result)" })
    if ($result -eq 'retry') {
        # A restart was pending before: nothing is installed yet, run again after it.
        $v['SMSTSRebootRequested'] = 'true'; $v['SMSTSRetryRequested'] = 'true'
        return 0
    }
    $v['RdtFirmwareRounds'] = ''
    if ($result -in 'ok', 'reboot') { $v['SMSTSRebootRequested'] = 'true'; return 0 }
    if ($suspended) { Resume-RdtSystemProtection -Context $Context -Label 'firmware update' }
    if ($result -eq 'none') { & $log 'BIOS and firmware are up to date'; return 0 }
    if ($null -ne $code) { Set-RdtStepError -Context $Context -Source $plan.Make.ToLowerInvariant() -Code $code }
    & $giveUp "$($plan.Tool) failed" $(if ($code) { $code } else { 1 })
}
