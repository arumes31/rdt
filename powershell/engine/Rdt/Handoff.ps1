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
        if (-not (Test-Path -LiteralPath $file -PathType Leaf -ErrorAction Ignore)) { continue }
        if (-not (Test-Path -LiteralPath (Join-Path $root 'Windows\System32\config\SYSTEM') -PathType Leaf)) { continue }
        $state = Read-RdtCheckpoint $file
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
if /i "%~1"=="logon" goto run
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
    param([Parameter(Mandatory)][string]$TargetRoot, [Parameter(Mandatory)][string]$StatePath, [string]$DeployRoot, [string]$LogPath)

    $paths = Get-RdtHandoffPaths -TargetRoot $TargetRoot
    try {
        $xml = New-RdtResumeTaskXml -EngineRoot "$($paths.TargetRoot)\RDT\Engine" -ShareRoot $DeployRoot `
            -StateFile $StatePath -Phase FullOS -Launcher (Get-Process -Id $PID).Path
        Set-Content -LiteralPath $paths.ResumeTaskFile -Value $xml -Encoding unicode -ErrorAction Stop
        & schtasks.exe /Create /XML $paths.ResumeTaskFile /TN 'RDT\Resume' /F *> $null
        if ($LASTEXITCODE -ne 0) { throw "schtasks exit $LASTEXITCODE" }
    } catch {
        Write-RdtLog -Message "resume task not registered, a restart will not continue the deployment: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}

function Add-RdtUnattendResume {
    <#
        .SYNOPSIS
            Injects a FirstLogonCommands resume hook into an unattend.xml so the
            RDT engine re-enters in the FullOS phase on first logon.
        .DESCRIPTION
            Adds a SynchronousCommand to the oobeSystem pass's
            Microsoft-Windows-Shell-Setup component, creating the component and
            FirstLogonCommands nodes when the unattend does not already have
            them. The command runs Start-Rdt.ps1 with the handoff state.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$UnattendPath,
        [Parameter(Mandatory)][string]$EngineRoot,
        [Parameter(Mandatory)][string]$ShareRoot,
        [Parameter(Mandatory)][string]$StateFile,
        [Parameter(Mandatory)][string]$Phase,
        [string]$Launcher = ''
    )

    if (-not (Test-Path -LiteralPath $UnattendPath)) {
        throw "unattend file not found: $UnattendPath"
    }
    if (-not $Launcher) { $Launcher = 'pwsh' }

    [xml]$doc = Get-Content -LiteralPath $UnattendPath -Raw
    $ns = [string]$doc.DocumentElement.NamespaceURI
    $wcm = 'http://schemas.microsoft.com/WMIConfig/2002/State'

    $settings = $null
    foreach ($node in @($doc.DocumentElement.ChildNodes)) {
        if ($node.LocalName -eq 'settings' -and $node.GetAttribute('pass') -eq 'oobeSystem') {
            $settings = $node
            break
        }
    }
    if (-not $settings) {
        $settings = $doc.CreateElement('settings', $ns)
        $settings.SetAttribute('pass', 'oobeSystem')
        [void]$doc.DocumentElement.AppendChild($settings)
    }

    $component = $null
    foreach ($node in @($settings.ChildNodes)) {
        if ($node.LocalName -eq 'component' -and $node.GetAttribute('name') -eq 'Microsoft-Windows-Shell-Setup') {
            $component = $node
            break
        }
    }
    if (-not $component) {
        $component = $doc.CreateElement('component', $ns)
        $component.SetAttribute('name', 'Microsoft-Windows-Shell-Setup')
        $component.SetAttribute('processorArchitecture', 'amd64')
        $component.SetAttribute('publicKeyToken', '31bf3856ad364e35')
        $component.SetAttribute('language', 'neutral')
        $component.SetAttribute('versionScope', 'nonSxS')
        [void]$settings.AppendChild($component)
    }
    if (-not $component.GetAttribute('xmlns:wcm')) {
        $component.SetAttribute('xmlns:wcm', $wcm)
    }

    $commands = $null
    foreach ($node in @($component.ChildNodes)) {
        if ($node.LocalName -eq 'FirstLogonCommands') {
            $commands = $node
            break
        }
    }
    if (-not $commands) {
        $commands = $doc.CreateElement('FirstLogonCommands', $ns)
        [void]$component.AppendChild($commands)
    }

    # Order the new command after any existing FirstLogonCommands.
    $nextOrder = 1
    foreach ($node in @($commands.ChildNodes)) {
        foreach ($child in @($node.ChildNodes)) {
            if ($child.LocalName -eq 'Order' -and $child.InnerText -match '^\d+$') {
                $value = [int]$child.InnerText + 1
                if ($value -gt $nextOrder) { $nextOrder = $value }
            }
        }
    }

    $command = $doc.CreateElement('SynchronousCommand', $ns)
    $action = $doc.CreateAttribute('wcm', 'action', $wcm)
    $action.Value = 'add'
    [void]$command.Attributes.Append($action)

    $order = $doc.CreateElement('Order', $ns)
    $order.InnerText = [string]$nextOrder
    [void]$command.AppendChild($order)

    $description = $doc.CreateElement('Description', $ns)
    $description.InnerText = 'Resume RDT deployment in the FullOS phase'
    [void]$command.AppendChild($description)

    $engine = Join-Path $EngineRoot 'Start-Rdt.ps1'
    $line = $doc.CreateElement('CommandLine', $ns)
    $line.InnerText = ('{0} -NoLogo -NoProfile -ExecutionPolicy Bypass -File "{1}" -Share "{2}" -StatePath "{3}" -Phase {4}' -f `
            $Launcher, (Format-RdtQuotedPath $engine), (Format-RdtQuotedPath $ShareRoot), (Format-RdtQuotedPath $StateFile), $Phase)
    [void]$command.AppendChild($line)

    [void]$commands.AppendChild($command)

    $doc.Save($UnattendPath)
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
        [string]$UnattendPath,
        [string]$Launcher = '',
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
        UnattendPatched   = $false
        Simulated         = [bool]$Simulate
        Written           = $written
    }
    if ($Simulate) { return [pscustomobject]$plan }

    # A fresh image has no engine or pwsh and no share connection when
    # SetupComplete.cmd runs as SYSTEM: carry both onto the target volume.
    $rdtDir = Join-Path $paths.TargetRoot 'RDT'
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
    if (-not $Launcher -and (Test-Path -LiteralPath (Join-Path $localPwsh 'pwsh.exe'))) {
        $Launcher = Join-Path $localPwsh 'pwsh.exe'
    }
    if (-not $Launcher) {
        $Launcher = (Get-Process -Id $PID).Path
    }
    $plan.EngineRoot = $engine

    # WinPE sees the new OS volume as E: or F:, but it boots as the system
    # drive: the resume hooks must not carry the WinPE letter.
    $targetDrive = [System.IO.Path]::GetPathRoot($paths.TargetRoot).TrimEnd('\')
    $hookEngine = ConvertTo-RdtBootPath -Path $engine -TargetDrive $targetDrive
    $hookState = ConvertTo-RdtBootPath -Path $paths.StateFile -TargetDrive $targetDrive
    $hookLauncher = ConvertTo-RdtBootPath -Path $Launcher -TargetDrive $targetDrive

    # The next phase resumes from this copy (Resume-RdtDeployment), never from the share an admin may edit meanwhile.
    $sequenceCopy = "$($paths.StateDir)\TS.xml"
    if ([IO.Path]::GetFullPath($TaskSequence) -ne [IO.Path]::GetFullPath($sequenceCopy)) {
        New-Item -ItemType Directory -Path $paths.StateDir -Force | Out-Null
        Copy-Item -LiteralPath $TaskSequence -Destination $sequenceCopy -Force -ErrorAction Stop
    }
    $TaskSequence = $sequenceCopy
    $written += $sequenceCopy

    Save-RdtPhaseState -Path $paths.StateFile -Phase $Phase -NextPhase $nextPhase `
        -TaskSequence $TaskSequence -DeployRoot $DeployRoot -EngineRoot $engine `
        -Completed $Completed -Variables $Variables
    $written += $paths.StateFile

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

    New-Item -ItemType Directory -Path $paths.StateDir -Force | Out-Null
    $task = New-RdtResumeTaskXml -EngineRoot $hookEngine -ShareRoot $DeployRoot `
        -StateFile $hookState -Phase $nextPhase -Launcher $hookLauncher
    Set-Content -LiteralPath $paths.ResumeTaskFile -Value $task -Encoding unicode
    $written += $paths.ResumeTaskFile

    if ($UnattendPath -and (Test-Path -LiteralPath $UnattendPath)) {
        Add-RdtUnattendResume -UnattendPath $UnattendPath -EngineRoot $hookEngine `
            -ShareRoot $DeployRoot -StateFile $hookState -Phase $nextPhase `
            -Launcher $hookLauncher
        $plan.UnattendPatched = $true
        $written += $UnattendPath
    }

    $plan.Written = $written
    return [pscustomobject]$plan
}
