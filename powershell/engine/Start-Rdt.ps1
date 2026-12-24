#Requires -Version 7.0
<#
.SYNOPSIS
    Entry point for the RDT target engine.

.DESCRIPTION
    Loads the Rdt module and runs one deployment phase. Exit codes follow
    legacy conventions: 0 success, 3010 success + reboot required, non-zero
    failure. The caller (WinPE launcher or full-OS scheduled task) owns the
    actual restart and the next phase invocation.

    With -StatePath (or a handoff state found on a local volume) the engine
    resumes a deployment handed off at a reboot instead of starting a fresh
    run. In the full OS a pending reboot restarts the machine. Simulation
    traverses reboot boundaries in memory until the sequence finishes.

    -Finish opens the window that repeats steps of a deployment that ended,
    or runs the rest of it (Finish-Rdt.cmd starts it with administrator rights).
#>
[CmdletBinding()]
param(
    [string]$Share,
    [string]$TaskSequenceId,
    [string]$TaskSequencePath,
    [string]$Phase,
    [switch]$Simulate,
    [switch]$SkipGather,
    [string]$LogPath,
    [string]$TargetRoot,
    [string]$StatePath,
    [switch]$Finish
)

$ErrorActionPreference = 'Stop'

Import-Module (Join-Path $PSScriptRoot 'Rdt.psm1') -Force
if ($Finish) { exit @(Show-RdtFinishWindow)[-1] }

function Wait-RdtFailure {
    <# In WinPE winpeshl reboots as soon as this script exits, losing X:\ and its
       logs. Like LiteTouch's failure screen, keep the machine up: show the log
       tail and open a command prompt; closing it restarts the machine. #>
    param([string]$Log)
    if ($Simulate -or (Get-RdtCurrentPhase) -ne 'WinPE') { return }
    if (-not $Log) { $Log = 'X:\MININT\SMSOSD\OSDLOGS\RDT.log' }
    Set-RdtConsoleWindow 9  # SW_RESTORE: the technician reads the details here
    if (Test-Path -LiteralPath $Log) { Get-Content -LiteralPath $Log -Tail 25 | Write-Host }
    Write-Host "RDT: deployment failed. Log: $Log. Close the command prompt to restart."
    Start-Process -FilePath "$env:SystemRoot\System32\cmd.exe" -Wait
}

function Set-RdtConsoleWindow {
    param([int]$Command)
    try {
        if (-not ('RdtConsole' -as [type])) {
            Add-Type -Name RdtConsole -Namespace '' -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern System.IntPtr GetConsoleWindow();
[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr hWnd, int nCmdShow);
'@
        }
        $hwnd = [RdtConsole]::GetConsoleWindow()
        if ($hwnd -ne [IntPtr]::Zero) { [void][RdtConsole]::ShowWindow($hwnd, $Command) }
    } catch {
        Write-RdtLog -Level WARN -Path $LogPath -Message "cannot change console visibility: $($_.Exception.Message)"
    }
}

$script:RdtProgressTask = 'RDT Deployment Progress'

function Start-RdtProgressTask {
    <#
        The full-OS phases run as SYSTEM in session 0, which has no desktop: a
        task for the Users group shows the screen in the logged-on (autologon)
        session, now and at the next logon. The file sits in MININT, which
        users can read.
    #>
    if ((Get-RdtCurrentPhase) -ne 'FullOS') { return }
    try {
        $dir = Join-Path $env:SystemDrive 'MININT'
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        # Not deleted here: a second start at logon must not blank a running or failed deployment's screen.
        $env:RDT_PROGRESS = Join-Path $dir 'RDTProgress.json'
        $pwsh = (Get-Process -Id $PID).Path
        $ui = Join-Path $PSScriptRoot 'Show-RdtProgress.ps1'
        $action = New-ScheduledTaskAction -Execute $pwsh -Argument ("-NoLogo -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$ui`" -ProgressPath `"$env:RDT_PROGRESS`" -EnginePid $PID")
        $principal = New-ScheduledTaskPrincipal -GroupId 'S-1-5-32-545' -RunLevel Limited
        Register-ScheduledTask -TaskName $script:RdtProgressTask -Action $action -Principal $principal `
            -Settings (New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries) `
            -Trigger (New-ScheduledTaskTrigger -AtLogOn) -Force | Out-Null
        Start-ScheduledTask -TaskName $script:RdtProgressTask
        $env:RDT_RETRY = '1'  # a failed step can ask on this screen
    } catch {
        Write-Host "RDT: progress screen task not started: $($_.Exception.Message)"
    }
}

function Stop-RdtProgressTask {
    Unregister-ScheduledTask -TaskName $script:RdtProgressTask -Confirm:$false -ErrorAction SilentlyContinue
}

function Start-RdtProgressUI {
    <# The progress screen runs in its own process: if it fails, the deployment goes on. #>
    if ($Simulate -or $env:RDT_PROGRESSUI -eq 'NO') { return }
    if ((Get-Process -Id $PID).SessionId -eq 0) { Start-RdtProgressTask; return }
    if (-not [Environment]::UserInteractive) { return }
    try {
        $env:RDT_PROGRESS = Join-Path ([IO.Path]::GetTempPath()) 'RDTProgress.json'
        Remove-Item -LiteralPath $env:RDT_PROGRESS -Force -ErrorAction SilentlyContinue
        $pwsh = (Get-Process -Id $PID).Path
        $ui = Join-Path $PSScriptRoot 'Show-RdtProgress.ps1'
        Start-Process -FilePath $pwsh -WindowStyle Hidden -ArgumentList @('-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass',
            '-File', "`"$ui`"", '-ProgressPath', "`"$env:RDT_PROGRESS`"", '-EnginePid', $PID) | Out-Null
        $env:RDT_RETRY = '1'  # a failed step can ask on this screen
        Set-RdtConsoleWindow 6  # SW_MINIMIZE
    } catch {
        Write-Host "RDT: progress screen not started: $($_.Exception.Message)"
    }
}

$resumeLock = $null
try {
    # A deployment already in flight (e.g. a refresh rebooted into WinPE)
    # continues from its handoff state instead of starting over.
    if (-not $StatePath -and -not $Simulate -and -not $TaskSequenceId -and -not $TaskSequencePath) {
        $StatePath = Find-RdtHandoffState
    }
    if ($StatePath -and -not $Simulate) {
        # The boot task and first logon can race. Hold one handle through final cleanup, outside the state directory.
        $StatePath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($StatePath)
        $lockPath = Join-Path (Split-Path -Parent $StatePath) 'resume.lock'
        if ($StatePath -match '\\RDT\\state\\handoff\.json$') {
            $lockPath = Join-Path (Split-Path -Parent (Split-Path -Parent $StatePath)) 'resume.lock'
        }
        try { $resumeLock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None') }
        catch [IO.IOException] {
            if (($_.Exception.HResult -band 0xffff) -ne 32) { throw }
            Write-Host 'RDT: another launcher is already resuming this deployment.'
            exit 0
        }
        catch [UnauthorizedAccessException] {
            # The first sign-in of a user without administrator rights. The boot task goes on as SYSTEM.
            Write-Host 'RDT: this account cannot resume the deployment, its boot task does.'
            exit 0
        }
    }
    Start-RdtProgressUI
    # Only the Windows that is running is cleaned up: a handoff on another volume belongs to another installation.
    $cleanUp = $StatePath -and -not $Simulate -and (Get-RdtCurrentPhase) -eq 'FullOS' -and
        [IO.Path]::GetPathRoot($StatePath).TrimEnd('\') -eq $env:SystemDrive
    # A finished sequence then ends on its cleanup step instead of "complete" (Add-RdtCleanupStep).
    if ($cleanUp) { $env:RDT_CLEANUP = '1' }
    if ($StatePath) {
        $result = Resume-RdtDeployment -StatePath $StatePath -Phase $Phase `
            -LogPath $LogPath -Simulate:$Simulate
    } else {
        $startParams = @{} + $PSBoundParameters
        [void]$startParams.Remove('StatePath')
        $result = Start-RdtDeployment @startParams
    }
    Write-Host ("RDT: exit {0}, reboot required: {1}" -f $result.ExitCode, $result.RebootRequired)
    if ($Simulate) { Write-Host "RDT: simulated $($result.Reboots.Count) reboot(s), ending in phase $($result.PhaseNumber) ($($result.Phase))" }
    if ($result.LogPath) {
        Write-Host ("RDT: log {0}" -f $result.LogPath)
    }
    if ($result.RebootRequired) {
        # WinPE restarts when winpeshl's app exits; the full OS must be told to.
        if (-not $Simulate -and (Get-RdtCurrentPhase) -eq 'FullOS') {
            & shutdown.exe /r /t 3 /c 'RDT deployment restart'
            if ($LASTEXITCODE) { throw "Restart failed (shutdown exit $LASTEXITCODE)" }
        }
        exit 3010
    }
    if ([int]$result.ExitCode -ne 0) { Wait-RdtFailure -Log $result.LogPath }
    elseif ($cleanUp) {
        $keptLog = Complete-RdtFinish -Result $result -CleanUp
        Stop-RdtProgressTask
        Write-Host $(if ($keptLog) { "RDT: deployment complete, logs in $keptLog" } else { 'RDT: deployment complete, cleaning up' })
    } else { $null = Complete-RdtFinish -Result $result }
    exit ([int]$result.ExitCode)
} catch {
    # The topmost progress screen steps back once it shows a failed state.
    Write-RdtStatus -Message $_.Exception.Message -State failed -LogPath $LogPath -KeepFailure
    [Console]::Error.WriteLine("RDT: deployment failed: $($_.Exception.Message)")
    [Console]::Error.WriteLine($_.ScriptStackTrace)
    Wait-RdtFailure -Log $LogPath
    exit 1
} finally {
    if ($resumeLock) { $resumeLock.Dispose() }
}
