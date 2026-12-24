# Phase handoff across reboots. Part of the Rdt module: dot-sourced by Rdt.psm1.
#
# WinPE's X: drive is volatile, so the deployment state (variables, completed
# steps, task-sequence path) must be snapshotted onto the target OS volume
# before the reboot, and a resume trigger must be planted there so the first
# boot of the applied OS re-enters the engine and continues the sequence.

$script:RdtRestartKey = 'SOFTWARE\RDTRestartPending'

function Set-RdtRestartPending {
    <# A volatile key: Windows (and WinPE, whose registry lives in RAM) drops it at the next start, so while it exists the requested restart has not happened. #>
    # Without it a resume on the same boot would skip the restart, so the handoff must not go ahead.
    try { [Microsoft.Win32.Registry]::LocalMachine.CreateSubKey($script:RdtRestartKey, $true, [Microsoft.Win32.RegistryOptions]::Volatile).Dispose() }
    catch { throw "cannot mark the pending restart, so the restart is cancelled: $($_.Exception.Message)" }
}

function Test-RdtRestartPending {
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($script:RdtRestartKey)
    if ($key) { $key.Dispose(); return $true }
    $false
}

function Find-RdtHandoffState {
    param([string[]]$Roots)

    $phase = Get-RdtCurrentPhase
    if (-not $Roots) {
        $Roots = if ($phase -eq 'FullOS') { "$env:SystemDrive\" }
        else { [IO.DriveInfo]::GetDrives() | Where-Object { $_.DriveType -eq 'Fixed' -and $_.Name -notmatch '^X:' } | ForEach-Object Name }
    }
    $candidate = ''
    foreach ($root in $Roots) {
        $file = (Get-RdtHandoffPaths -TargetRoot $root).StateFile
        if (-not (Test-Path -LiteralPath $file -PathType Leaf -ErrorAction Ignore)) {
            Assert-RdtNoStoppedRefresh -File "$(Split-Path -Parent $file)\handoff.stopped.json" -Phase $phase
            continue
        }
        $state = Read-RdtCheckpoint $file
        # A refresh deletes the old Windows before it applies the new one. Interrupted there, the disk holds no Windows, but perhaps the user's files.
        $refresh = $state.PSObject.Properties['Phase']?.Value -eq 'FullOS' -and $state.PSObject.Properties['NextPhase']?.Value -eq 'WinPE'
        if (-not $refresh -and -not (Test-Path -LiteralPath (Join-Path $root 'Windows\System32\config\SYSTEM') -PathType Leaf)) { continue }
        if (Test-RdtAbandonedFailure $state) {
            # The PC was switched off at the failure screen. Nobody answered in time, so this start is a new one.
            Remove-Item -LiteralPath "$(Split-Path -Parent $file)\rdt.key" -Force -ErrorAction SilentlyContinue
            Move-Item -LiteralPath $file -Destination (Join-Path (Split-Path -Parent $file) 'handoff.failed.json') -Force
            Write-Warning "The failed deployment in $file was given up: its time to answer is over."
            continue
        }
        if ($state.NextPhase -notin 'WinPE', 'FullOS' -or -not $state.DeployRoot) { throw "Invalid handoff at $file" }
        if ($phase -eq 'FullOS' -and $state.NextPhase -ne 'FullOS') { throw "Handoff at $file requires WinPE." }
        if ($candidate) { throw "Multiple Windows handoffs ($candidate, $file). Choose one with -StatePath." }
        $candidate = $file
    }
    return $candidate
}

function Assert-RdtNoStoppedRefresh {
    <# A refresh stopped with the user's files on this disk (Stop-RdtHandoff): a new deployment could erase or overwrite the only copy, so a person decides. #>
    param([string]$File, [string]$Phase)
    if (-not (Test-Path -LiteralPath $File -PathType Leaf -ErrorAction Ignore)) { return }
    $saved = (Read-RdtCheckpoint $File).Variables
    # The old Windows still runs: its user's files are where they always were.
    if ($Phase -eq 'FullOS' -and -not $saved.PSObject.Properties['RdtAnswerHash']?.Value) { return }
    throw "The refresh of this PC stopped, and the user's files may only be on its disk ($($saved.PSObject.Properties['OSDStateStorePath']?.Value)). Copy them first. Then delete $File and start again."
}

function Stop-RdtHandoff {
    <#
        No later start may resume a stopped deployment: without its secrets it cannot go on. The state is kept for
        troubleshooting as handoff.failed.json, or as handoff.stopped.json when a refresh left the user's files on this
        disk. Then the next start stops too (Assert-RdtNoStoppedRefresh). Returns the new name, or ''.
    #>
    param([string]$StateFile)
    if (-not (Test-Path -LiteralPath $StateFile -PathType Leaf)) { return '' }
    $saved = try { (Read-RdtCheckpoint $StateFile).Variables } catch { [pscustomobject]@{} }
    $name = if ($saved.PSObject.Properties['DeploymentType']?.Value -eq 'REFRESH' -and [string]$saved.PSObject.Properties['OSDStateStorePath']?.Value -match '^[A-Za-z]:') { 'handoff.stopped.json' } else { 'handoff.failed.json' }
    Move-Item -LiteralPath $StateFile -Destination "$(Split-Path -Parent $StateFile)\$name" -Force -ErrorAction SilentlyContinue
    $name
}

function Add-RdtWindowsReturn {
    <# How often WinPE sent this PC back to its installed Windows with the same state. A state that changed since means that Windows ran, and counts anew. #>
    param([Parameter(Mandatory)][string]$StateFile)
    $file = "$(Split-Path -Parent $StateFile)\winpe-returns.txt"
    $hash = (Get-FileHash -LiteralPath $StateFile).Hash
    $count = 1
    if ([string](Get-Content -LiteralPath $file -Raw -ErrorAction Ignore) -match "\A$hash (\d{1,4})\s*\z") { $count = 1 + [int]$Matches[1] }
    Set-Content -LiteralPath $file -Value "$hash $count" -Encoding ascii
    $count
}

function Protect-RdtFolder {
    <#
        Rights for a folder of the deployment on the target. What runs from it runs as SYSTEM, but a new folder of a drive
        inherits that every signed-in user may change it. -UsersRead: the progress screen runs in the user's session.
        By SID, because Windows translates the names.
    #>
    param([Parameter(Mandatory)][string]$Path, [switch]$UsersRead, [string]$LogPath)
    [void][IO.Directory]::CreateDirectory($Path)
    if (-not $IsWindows) { return }
    $grants = @('*S-1-5-18:(OI)(CI)F', '*S-1-5-32-544:(OI)(CI)F'; if ($UsersRead) { '*S-1-5-32-545:(OI)(CI)RX' })
    # Without administrator rights (tests) this account would lock itself out.
    $me = [Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not [Security.Principal.WindowsPrincipal]::new($me).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { $grants += "*$($me.User.Value):(OI)(CI)F" }
    if ((Get-RdtCurrentPhase) -eq 'WinPE') {
        # A refresh keeps the folder: a user of the old Windows may have made it and own what is in it.
        & icacls.exe $Path /setowner '*S-1-5-32-544' /T /C /Q *> $null
        & icacls.exe $Path /reset /T /C /Q *> $null
    }
    & icacls.exe $Path /inheritance:r /grant:r @grants /Q *> $null
    if ($LASTEXITCODE) { Write-RdtLog -Level WARN -Path $LogPath -Message "cannot restrict the rights of $Path (icacls exit $LASTEXITCODE)" }
}

function Test-RdtTrustedFolder {
    <# Whether only administrators can have put something into this folder. Every user may create one in the root of the drive. #>
    param([Parameter(Mandatory)][string]$Path)
    $trusted = 'S-1-5-18', 'S-1-5-32-544', 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464', 'S-1-3-0', [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $change = 0x500D0156  # write, append, delete, change the rights or the owner, and the general rights to write
    if ((Get-Item -LiteralPath $Path -Force).LinkType) { return $false }
    $rights = Get-Acl -LiteralPath $Path
    if ($rights.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) { return $false }
    foreach ($rule in $rights.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        if ($rule.AccessControlType -eq 'Allow' -and ([int]$rule.FileSystemRights -band $change) -and $rule.IdentityReference.Value -notin $trusted) { return $false }
    }
    $true
}

function Test-RdtSignedIn {
    <# Whether somebody has signed in to the new Windows, so that the first-logon command of the answer file has run. #>
    param($Variables)
    (Test-RdtYes $Variables 'RdtSignedIn') -or [bool](Get-Process -Name explorer -ErrorAction SilentlyContinue)
}

function Test-RdtAbandonedFailure {
    <# A question of the failure screen that Windows PE saved on the disk, and that nobody answered in time. #>
    param($State)
    $until = 0L
    $State.Phase -eq 'WinPE' -and $State.NextPhase -eq 'WinPE' -and $State.Variables.PSObject.Properties['RdtFailedStep']?.Value -and
        [long]::TryParse([string]$State.Variables.PSObject.Properties['RdtFailedUntil']?.Value, [ref]$until) -and
        $until -le [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
}

function Read-RdtCheckpoint {
    param([string]$Path)
    try {
        $state = [IO.File]::ReadAllText($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)) | ConvertFrom-Json -ErrorAction Stop
        if (-not $state.TaskSequence -or $state.Completed -isnot [array] -or $state.Variables -isnot [pscustomobject]) {
            throw 'Missing sequence, completed steps or variables'
        }
        $state
    } catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { return $null }
    catch { throw "Unreadable deployment state at $Path. Restore a valid checkpoint or move it aside for a fresh start." }
}

function Write-RdtCheckpoint {
    param([string]$Path, $State)
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($full))
    $temp = "$full.$([guid]::NewGuid()).tmp"
    $bytes = [Text.Encoding]::UTF8.GetBytes(($State | ConvertTo-Json -Depth 6))
    try {
        $stream = [IO.File]::Open($temp, 'CreateNew', 'Write', 'None')
        try { $stream.Write($bytes, 0, $bytes.Length); $stream.Flush($true) }
        finally { $stream.Dispose() }
        [IO.File]::Move($temp, $full, $true)
    } finally { [IO.File]::Delete($temp) }
}

function Test-RdtHandoffWaitsForWindows {
    <# A handoff WinPE wrote for the installed Windows, found by a later WinPE boot (a PC that boots the network first). #>
    param($State, [string]$Phase)

    $Phase -eq 'WinPE' -and [string]$State.PSObject.Properties['NextPhase']?.Value -eq 'FullOS'
}

function Get-RdtHandoffPaths {
    <#
        .SYNOPSIS
            Durable handoff paths on the target volume for the WinPE -> FullOS
            transition.
        .OUTPUTS
            PSCustomObject with TargetRoot, StateDir, StateFile,
            SetupScriptsDir, SetupCompleteFile and ResumeTaskFile.
    #>
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$TargetRoot
    )

    # Plain concatenation: Join-Path throws for a drive this session cannot see
    # (the new OS volume while simulating, or before PowerShell maps it).
    $root = $TargetRoot.TrimEnd('\')
    $stateDir = "$root\RDT\state"
    $setupDir = "$root\Windows\Setup\Scripts"
    [pscustomobject]@{
        TargetRoot        = $root
        StateDir          = $stateDir
        StateFile         = "$stateDir\handoff.json"
        SetupScriptsDir   = $setupDir
        SetupCompleteFile = "$setupDir\SetupComplete.cmd"
        ResumeTaskFile    = "$stateDir\rdt-resume.xml"
        BootstrapFile     = "$root\LTIBootstrap.vbs"
    }
}

function Save-RdtPhaseState {
    <#
        .SYNOPSIS
            Writes the deployment state snapshot that Resume-RdtDeployment
            reloads after the reboot.
    #>
    param(
        [Parameter(Mandatory)][string]$Path,
        [string]$Phase,
        [string]$NextPhase,
        [string]$TaskSequence,
        [string]$DeployRoot,
        [string]$EngineRoot,
        $Completed = @(),
        $Variables = @{}
    )

    # WinPE cannot unwrap the full OS's DPAPI blob: keep the key plain while WinPE writes or reads it.
    $Path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    $map = ConvertTo-RdtStateVariables -Variables $Variables -Dir (Split-Path -Parent $Path) `
        -PlainKey:($Phase -eq 'WinPE' -or $NextPhase -eq 'WinPE')
    $state = [ordered]@{
        Phase        = $Phase
        NextPhase    = $NextPhase
        PhaseNumber  = Get-RdtPhaseNumber $Variables
        NextPhaseNumber = (Get-RdtPhaseNumber $Variables) + 1
        TaskSequence = $TaskSequence
        DeployRoot   = $DeployRoot
        EngineRoot   = $EngineRoot
        Completed    = @($Completed)
        Variables    = $map
        Updated      = (Get-Date).ToString('o')
    }
    Write-RdtCheckpoint $Path $state
}

function Read-RdtPhaseState {
    <#
        .SYNOPSIS
            Loads a handoff snapshot; returns $null only when missing.
    #>
    [OutputType([pscustomobject])]
    param(
        [Parameter(Mandatory)][string]$Path,
        [switch]$ReadOnly
    )

    $Path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    $state = Read-RdtCheckpoint $Path
    if (-not $state) { return $null }
    ConvertFrom-RdtStateVariables -State $state -Dir (Split-Path -Parent $Path) -ReadOnly:$ReadOnly
    $state
}

function Format-RdtQuotedPath {
    param([string]$Path)
    if (-not $Path) { return '' }
    $trimmed = $Path.TrimEnd('\')
    if ($trimmed -match '^[A-Za-z]:$') { return "$trimmed\\" }
    return $trimmed
}

function New-RdtSetupCompleteContent {
    <#
        .SYNOPSIS
            SetupComplete.cmd body that re-enters the RDT engine in the FullOS
            phase (the legacy LiteTouch resume hook equivalent).
    #>
    param(
        [Parameter(Mandatory)][string]$EngineRoot,
        [Parameter(Mandatory)][string]$ShareRoot,
        [Parameter(Mandatory)][string]$StateFile,
        [Parameter(Mandatory)][string]$Phase,
        [string]$Launcher = ''
    )

    foreach ($val in @($EngineRoot, $ShareRoot, $StateFile, $Phase, $Launcher)) {
        if ($val -match '["\r\n]') { throw "SetupComplete value must not contain quotes or line breaks: $val" }
    }
    $esc = { param($v) ((Format-RdtQuotedPath $v) -replace '%(?!SystemDrive%)', '%%') }
    $eEngine = & $esc $EngineRoot
    $eShare = & $esc $ShareRoot
    $eState = & $esc $StateFile
    $eLauncher = & $esc $Launcher
    $ePhase = $Phase -replace '%', '%%'

    @"
@echo off
rem RDT: re-enter the deployment engine in the FullOS phase.
rem Generated by the RDT phase handoff; safe to re-run (idempotent).
set "RDT_ENGINE=$eEngine"
set "RDT_SHARE=$eShare"
set "RDT_STATE=$eState"
set "RDT_PWSH=$eLauncher"
if not defined RDT_PWSH if exist "%RDT_ENGINE%\..\PowerShell\pwsh.exe" set "RDT_PWSH=%RDT_ENGINE%\..\PowerShell\pwsh.exe"
if not defined RDT_PWSH set "RDT_PWSH=pwsh"
rem With an enabled autologon in the answer file, run after logon (LTIBootstrap.vbs passes "logon"),
rem: as SYSTEM before logon the progress screen cannot be seen. A disabled or missing
rem autologon runs here, or the deployment would wait for a sign-in that never comes.
if /i "%~1"=="logon" (set "RDT_SIGNED_IN=1" & goto run)
"%RDT_PWSH%" -NoLogo -NoProfile -Command "try { `$u = [xml](Get-Content -Raw `$env:WINDIR\Panther\Unattend.xml -ErrorAction Stop); if (@(`$u.GetElementsByTagName('AutoLogon') | Where-Object { `$_.Enabled -eq 'true' }).Count -and @(`$u.GetElementsByTagName('FirstLogonCommands') | Where-Object { `$_.InnerText -match 'LTIBootstrap\.vbs' }).Count) { exit 0 } } catch { }; exit 1"
if not errorlevel 1 exit /b 0
:run
"%RDT_PWSH%" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%RDT_ENGINE%\Start-Rdt.ps1" -Share "%RDT_SHARE%" -StatePath "%RDT_STATE%" -Phase "$ePhase"
"@
}

function New-RdtResumeTaskXml {
    <#
        .SYNOPSIS
            Scheduled-task XML that resumes the RDT engine at boot as SYSTEM.
            Register with: schtasks /Create /XML <file> /TN RDT\Resume
    #>
    param(
        [Parameter(Mandatory)][string]$EngineRoot,
        [Parameter(Mandatory)][string]$ShareRoot,
        [Parameter(Mandatory)][string]$StateFile,
        [Parameter(Mandatory)][string]$Phase,
        [string]$Launcher = ''
    )

    if (-not $Launcher) { $Launcher = 'pwsh' }
    $script = Join-Path $EngineRoot 'Start-Rdt.ps1'
    $arguments = '-NoLogo -NoProfile -ExecutionPolicy Bypass -File "{0}" -Share "{1}" -StatePath "{2}" -Phase {3}' -f `
        (Format-RdtQuotedPath $script), (Format-RdtQuotedPath $ShareRoot), (Format-RdtQuotedPath $StateFile), $Phase
    $escaped = [System.Security.SecurityElement]::Escape($arguments)
    $escapedCommand = [System.Security.SecurityElement]::Escape($Launcher)

    @"
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>RDT deployment resume (FullOS phase)</Description>
    <URI>\RDT\Resume</URI>
  </RegistrationInfo>
  <Triggers>
    <BootTrigger>
      <Enabled>true</Enabled>
    </BootTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>$escapedCommand</Command>
      <Arguments>$escaped</Arguments>
    </Exec>
  </Actions>
</Task>
"@
}

function Register-RdtResumeTask {
    <#
        RDT\Resume for the full OS phase running now, so a restart nobody planned (power loss, a crash)
        continues the deployment at the step it interrupted (not yet in the completed list). The XML is
        written here with this boot's paths, never WinPE's %SystemDrive% copy. Complete-RdtPhase removes
        the task when the deployment finishes or fails. Best effort: without it the deployment still runs.
    #>
    param([Parameter(Mandatory)][string]$TargetRoot, [Parameter(Mandatory)][string]$StatePath, [string]$DeployRoot, [string]$LogPath, [string]$Launcher = (Get-Process -Id $PID).Path)

    $paths = Get-RdtHandoffPaths -TargetRoot $TargetRoot
    try {
        $xml = New-RdtResumeTaskXml -EngineRoot "$($paths.TargetRoot)\RDT\Engine" -ShareRoot $DeployRoot `
            -StateFile $StatePath -Phase FullOS -Launcher $Launcher
        Set-Content -LiteralPath $paths.ResumeTaskFile -Value $xml -Encoding unicode -ErrorAction Stop
        & schtasks.exe /Create /XML $paths.ResumeTaskFile /TN 'RDT\Resume' /F *> $null
        if ($LASTEXITCODE -ne 0) { throw "schtasks exit $LASTEXITCODE" }
    } catch {
        Write-RdtLog -Message "resume task not registered, a restart will not continue the deployment: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}

function ConvertTo-RdtBootPath {
    <# A path on the target volume as the booted target OS sees it: %SystemDrive%-relative when the target is not the running system drive. #>
    param([string]$Path, [string]$TargetDrive, [string]$SystemDrive = $env:SystemDrive)
    if (-not $Path -or -not $TargetDrive -or $TargetDrive -ieq $SystemDrive) { return $Path }
    if ($Path.StartsWith($TargetDrive, [System.StringComparison]::OrdinalIgnoreCase)) {
        return '%SystemDrive%' + $Path.Substring($TargetDrive.Length)
    }
    $Path
}

function Start-RdtPhaseHandoff {
    <#
        .SYNOPSIS
            Persists deployment state and plants FullOS resume triggers on the
            target volume so the task sequence continues after the reboot.
            Call at the reboot boundary, before restarting into the applied OS.
        .OUTPUTS
            PSCustomObject describing the artifacts written (or planned when
            -Simulate).
    #>
    [OutputType([pscustomobject])]
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$TargetRoot,
        [string]$TaskSequence,
        [string]$DeployRoot,
        [string]$EngineRoot,
        [string]$Phase = 'WinPE',
        [string]$NextPhase,
        $Variables = @{},
        $Completed = @(),
        [switch]$Simulate
    )

    $paths = Get-RdtHandoffPaths -TargetRoot $TargetRoot
    $engine = $EngineRoot
    if (-not $engine -and $DeployRoot) { $engine = Join-Path $DeployRoot 'Engine' }
    if (-not $engine) { $engine = $paths.TargetRoot }

    # Default: the reboot hands the sequence to the opposite phase.
    $nextPhase = if ($NextPhase) { $NextPhase } elseif ($Phase -eq 'WinPE') { 'FullOS' } else { 'WinPE' }

    $written = @()
    $plan = [ordered]@{
        TargetRoot        = $paths.TargetRoot
        Phase             = $Phase
        NextPhase         = $nextPhase
        PhaseNumber       = Get-RdtPhaseNumber $Variables
        NextPhaseNumber   = (Get-RdtPhaseNumber $Variables) + 1
        Reboot            = $true
        StateFile         = $paths.StateFile
        SetupCompleteFile = $paths.SetupCompleteFile
        ResumeTaskFile    = $paths.ResumeTaskFile
        BootstrapFile     = $paths.BootstrapFile
        EngineRoot        = $engine
        Simulated         = [bool]$Simulate
        Written           = $written
    }
    if ($Simulate) { return [pscustomobject]$plan }

    # A fresh image has no engine or pwsh and no share connection when
    # SetupComplete.cmd runs as SYSTEM: carry both onto the target volume.
    $rdtDir = Join-Path $paths.TargetRoot 'RDT'
    $logDir = Get-RdtVariable $Variables 'LOGPATH'
    $log = if ($logDir) { Join-Path $logDir 'RDT.log' } else { '' }
    Protect-RdtFolder $rdtDir -UsersRead -LogPath $log
    Protect-RdtFolder $paths.StateDir -LogPath $log
    # Applications copied ahead run from here too.
    Protect-RdtFolder "$($paths.TargetRoot)\MININT" -UsersRead -LogPath $log
    $engine = Join-Path $rdtDir 'Engine'
    if ($script:RdtEngineRoot -ne $engine) {
        New-Item -ItemType Directory -Path $engine -Force | Out-Null
        Get-ChildItem -LiteralPath $script:RdtEngineRoot -Exclude 'tests' |
            Copy-Item -Destination $engine -Recurse -Force
    }
    $localPwsh = Join-Path $rdtDir 'PowerShell'
    if ($PSHOME -like 'X:*' -and -not (Test-Path -LiteralPath $localPwsh)) {
        $copied = $false
        if (Get-Command robocopy.exe -ErrorAction SilentlyContinue) {
            & robocopy.exe $PSHOME $localPwsh /E /MT:16 /R:2 /W:1 /NFL /NDL /NJH /NJS /NC /NS /NP *> $null
            if ($LASTEXITCODE -lt 8) { $copied = $true }
        }
        if (-not $copied) {
            New-Item -ItemType Directory -Path $localPwsh -Force -ErrorAction Stop | Out-Null
            Get-ChildItem -LiteralPath $PSHOME -Force -ErrorAction Stop |
                Copy-Item -Destination $localPwsh -Recurse -Force -ErrorAction Stop
        }
    }
    $launcher = Join-Path $localPwsh 'pwsh.exe'
    if (-not (Test-Path -LiteralPath $launcher)) { $launcher = (Get-Process -Id $PID).Path }
    $plan.EngineRoot = $engine

    # WinPE sees the new OS volume as E: or F:, but it boots as the system
    # drive: the resume hooks must not carry the WinPE letter.
    $targetDrive = [System.IO.Path]::GetPathRoot($paths.TargetRoot).TrimEnd('\')
    $hookEngine = ConvertTo-RdtBootPath -Path $engine -TargetDrive $targetDrive
    $hookState = ConvertTo-RdtBootPath -Path $paths.StateFile -TargetDrive $targetDrive
    $hookLauncher = ConvertTo-RdtBootPath -Path $launcher -TargetDrive $targetDrive

    # The next phase resumes from this copy (Resume-RdtDeployment), never from the share an admin may edit meanwhile.
    $sequenceCopy = "$($paths.StateDir)\TS.xml"
    if ([IO.Path]::GetFullPath($TaskSequence) -ne [IO.Path]::GetFullPath($sequenceCopy)) {
        Copy-Item -LiteralPath $TaskSequence -Destination $sequenceCopy -Force -ErrorAction Stop
    }
    $TaskSequence = $sequenceCopy
    $written += $sequenceCopy

    Save-RdtPhaseState -Path $paths.StateFile -Phase $Phase -NextPhase $nextPhase `
        -TaskSequence $TaskSequence -DeployRoot $DeployRoot -EngineRoot $engine `
        -Completed $Completed -Variables $Variables
    $written += $paths.StateFile
    Remove-Item -LiteralPath "$($paths.StateDir)\handoff.stopped.json" -Force -ErrorAction SilentlyContinue

    $setup = New-RdtSetupCompleteContent -EngineRoot $hookEngine -ShareRoot $DeployRoot `
        -StateFile $hookState -Phase $nextPhase -Launcher $hookLauncher
    New-Item -ItemType Directory -Path $paths.SetupScriptsDir -Force | Out-Null
    Set-Content -LiteralPath $paths.SetupCompleteFile -Value $setup -Encoding ascii
    $written += $paths.SetupCompleteFile

    # legacy answer files run %SystemDrive%\LTIBootstrap.vbs at first logon (LTIApply
    # puts it there); hand that to the same idempotent resume hook.
    Set-Content -LiteralPath $paths.BootstrapFile -Encoding ascii -Value @'
CreateObject("WScript.Shell").Run "cmd.exe /c ""%SystemDrive%\Windows\Setup\Scripts\SetupComplete.cmd"" logon", 1, True
'@
    $written += $paths.BootstrapFile

    $task = New-RdtResumeTaskXml -EngineRoot $hookEngine -ShareRoot $DeployRoot `
        -StateFile $hookState -Phase $nextPhase -Launcher $hookLauncher
    Set-Content -LiteralPath $paths.ResumeTaskFile -Value $task -Encoding unicode
    $written += $paths.ResumeTaskFile

    $plan.Written = $written
    return [pscustomobject]$plan
}
