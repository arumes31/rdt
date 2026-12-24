# A deployment that is interrupted, stopped or sent back: what the next start does with the disk. Everything happens in temporary
# folders. bcdedit, schtasks, the restart mark and the registry of this PC are replaced and never touched.
$hoModule = Get-Module Rdt
$hoDir = New-TempDir
$hoRetry = $env:RDT_RETRY; $env:RDT_RETRY = ''
$plant = { param($name, $values, $variables = @{})
    $root = Join-Path $hoDir $name
    $file = Join-Path $root 'RDT\state\handoff.json'
    $state = @{ TaskSequence = 'ts.xml'; DeployRoot = $hoDir; EngineRoot = 'C:\RDT\Engine'; Completed = @(); Variables = $variables } + $values
    Write-TestFile $file ($state | ConvertTo-Json)
    [pscustomobject]@{ Root = $root; File = $file; Dir = Split-Path -Parent $file }
}
$find = { param($root, $phase) & $hoModule { param($r, $p) function Get-RdtCurrentPhase { $p }; try { "found $((Find-RdtHandoffState -Roots @($r)) -ne '')" } catch { $_.Exception.Message } } $root $phase }
try {
    # --- A refresh interrupted between deleting the old Windows and applying the new one.
    $local = @{ DeploymentType = 'REFRESH'; OSDStateStorePath = 'C:\StateStore' }
    $half = & $plant 'half' @{ Phase = 'FullOS'; NextPhase = 'WinPE' } $local
    Assert-Equal 'found True' (& $find $half.Root 'WinPE') 'a refresh goes on although the disk holds no Windows yet'
    $data = & $plant 'data' @{ Phase = 'WinPE'; NextPhase = 'FullOS' }
    Assert-Equal 'found False' (& $find $data.Root 'WinPE') 'another handoff without its Windows still counts for nothing'
    $asked = & $plant 'asked' @{ Phase = 'FullOS'; NextPhase = 'WinPE' } ($local + @{ RdtFailedStep = '3'; RdtFailedUntil = '1' })
    Assert-Equal 'found True' (& $find $asked.Root 'WinPE') 'a question nobody answered in time does not give a refresh up'
    Write-TestFile $asked.File '{"Phase":'
    Assert-Contains (& $find $asked.Root 'WinPE') 'Unreadable deployment state' 'a damaged state stops, it starts no new deployment'

    # --- Stopped for good: the user's files decide whether a new deployment may begin.
    $stop = { param($file) & $hoModule { param($f) Stop-RdtHandoff $f } $file }
    Assert-Equal 'handoff.stopped.json' (& $stop $half.File) 'a stopped refresh with a local store is marked'
    $refused = & $find $half.Root 'WinPE'
    Assert-True ($refused.Contains('C:\StateStore') -and $refused.Contains('handoff.stopped.json')) 'the next start names the files and stops'
    Assert-Equal 'found False' (& $find $half.Root 'FullOS') 'the old Windows may start the refresh again'
    Remove-Item -LiteralPath (Join-Path $half.Dir 'handoff.stopped.json')
    Assert-Equal 'found False' (& $find $half.Root 'WinPE') 'after a person deleted the mark a new deployment begins'
    $applied = & $plant 'applied' @{ Phase = 'WinPE'; NextPhase = 'FullOS' } ($local + @{ RdtAnswerHash = 'AB' })
    $null = & $stop $applied.File
    Assert-Contains (& $find $applied.Root 'FullOS') 'Copy them first' 'the new Windows may not capture its own empty profiles over the old ones'
    foreach ($other in @{ DeploymentType = 'REFRESH'; OSDStateStorePath = '\\srv\state' }, @{ DeploymentType = 'NEWCOMPUTER'; OSDStateStorePath = 'E:\Store' }, @{}) {
        Assert-Equal 'handoff.failed.json' (& $stop (& $plant "other$($other.Count)" @{ Phase = 'FullOS'; NextPhase = 'WinPE' } $other).File) 'nothing of the user is on the disk: as before'
    }

    # --- The WinPE half of a refresh fails: the same through the real resume.
    $refresh = & $plant 'refresh' @{ Phase = 'FullOS'; NextPhase = 'WinPE' } $local
    Write-TestFile (Join-Path $refresh.Dir 'TS.xml') '<sequence version="3.00"><step name="Fails" type="SMS_TaskSequence_RunCommandLineAction"><action>exit 5</action></step></sequence>'
    $resume = { param($file, $phase, $actual) & $hoModule { param($f, $p, $a, $d)
            function Get-RdtCurrentPhase { $a }
            function bcdedit.exe { $global:LASTEXITCODE = 0 }
            function schtasks.exe { $global:LASTEXITCODE = 0 }
            function Set-RdtRestartPending { }
            if (Get-Command bcdedit.exe, schtasks.exe | Where-Object CommandType -NE Function) { throw 'the boot settings are not faked' }
            try { Resume-RdtDeployment -StatePath $f -Phase $p -LogPath "$d\run.log" } catch { $_.Exception.Message }
        } $file $phase $actual $hoDir }
    $failed = & $resume $refresh.File 'WinPE' 'WinPE'
    Assert-Equal '5|C:' "$($failed.ExitCode)|$($failed.Variables['RdtOldSystemDrive'])" 'the WinPE half knows the drive letter of the old Windows'
    Assert-True (Test-Path -LiteralPath (Join-Path $refresh.Dir 'handoff.stopped.json')) 'its failure keeps the next start from erasing the disk'

    # --- WinPE calls the volume F:, the old Windows called it C:.
    $kept = & $hoModule {
        function Test-RdtCleanDriveTarget { '' }
        Set-Item function:Test-Path { $true }
        Set-Item function:Get-ChildItem { param($LiteralPath, [switch]$Directory, [switch]$File, [switch]$Force) $null = $LiteralPath, $File, $Force; if ($Directory) { 'F:\Windows', 'F:\StateStore' | ForEach-Object { [pscustomobject]@{ FullName = $_ } } } }
        function Get-RdtCleanDrivePlan { param($Folders, $StateStorePath) $null = $Folders; $script:hoStore = $StateStorePath }
        foreach ($old in 'C:', '') { Clear-RdtTargetDrive -Context @{ Simulate = $false; LogPath = ''; Variables = New-RdtVariableTable @{ OSDStateStorePath = 'C:\StateStore\USMT'; RdtOldSystemDrive = $old } } -Drive 'F:'; $script:hoStore }
    }
    Assert-Equal 'F:\StateStore\USMT,C:\StateStore\USMT' ($kept -join ',') 'CleanDrive keeps the store under the letter it has now'

    # --- The new Windows does not start.
    $loop = & $plant 'loop' @{ Phase = 'WinPE'; NextPhase = 'FullOS' }
    Write-TestFile (Join-Path $loop.Dir 'rdt.key') 'key'
    $back = foreach ($i in 1..5) { (& $resume $loop.File 'WinPE' 'WinPE').RebootRequired }
    Assert-Equal 'True,True,True,True,True' ($back -join ',') 'WinPE sends the PC back to its installed Windows five times'
    (Get-Content -LiteralPath $loop.File -Raw) + ' ' | Set-Content -LiteralPath $loop.File
    Assert-True (& $resume $loop.File 'WinPE' 'WinPE').RebootRequired 'a state that changed means that Windows ran: the count begins again'
    foreach ($i in 2..5) { $null = & $resume $loop.File 'WinPE' 'WinPE' }
    $gaveUp = & $resume $loop.File 'WinPE' 'WinPE'
    Assert-Contains $gaveUp 'The next start of this PC in Windows PE begins a new deployment.' 'the sixth time it stops and says what comes next'
    Assert-Equal 'False|False|found False' "$(Test-Path -LiteralPath $loop.File)|$(Test-Path -LiteralPath (Join-Path $loop.Dir 'rdt.key'))|$(& $find $loop.Root 'WinPE')" 'state and key are out of the way'

    # --- The old Windows starts although WinPE should.
    $wrong = & $plant 'wrong' @{ Phase = 'FullOS'; NextPhase = 'WinPE' }
    Write-TestFile (Join-Path $wrong.Dir 'rdt.key') 'key'
    Assert-Contains (& $resume $wrong.File 'WinPE' 'FullOS') 'goes on in Windows PE' 'the WinPE steps never run in the installed Windows'
    Assert-True ((Test-Path -LiteralPath $wrong.File) -and (Test-Path -LiteralPath (Join-Path $wrong.Dir 'rdt.key'))) 'WinPE can still go on with the state and its key'

    # --- A failed start, then another try with other answers.
    $share = Join-Path $hoDir 'share'
    $sequence = Join-Path $share 'again.xml'
    Write-TestFile $sequence '<sequence version="3.00"><step name="See" type="SMS_TaskSequence_SetVariableAction"><defaultVarList><variable name="VariableName">SEEN</variable><variable name="VariableValue">%OSDComputerName%</variable></defaultVarList><action/></step><step name="Exit" type="SMS_TaskSequence_RunCommandLineAction"><action>exit %Code%</action></step></sequence>'
    $tries = foreach ($rules in "OSDComputerName=OLD`r`nCode=5", "OSDComputerName=NEW`r`nCode=0") {
        Write-TestFile (Join-Path $share 'Control\CustomSettings.ini') "[Settings]`r`nPriority=Default`r`n[Default]`r`nSkipWizard=YES`r`nAdminPassword=Example-1`r`n$rules"
        $r = Start-RdtDeployment -Share $share -TaskSequencePath $sequence -Phase WinPE -SkipGather -LogPath (Join-Path $hoDir 'again\rdt.log') -TargetRoot (Join-Path $hoDir 'again-target')
        "$($r.ExitCode) $($r.Variables['SEEN'])"
    }
    Assert-Equal '5 OLD,0 NEW' ($tries -join ',') 'after a failure the next start is a new deployment with its own answers'

    # --- The first sign-in.
    $signed = & $hoModule {
        $script:hoDesktop = $null
        Set-Item function:Get-Process { $script:hoDesktop }
        function Send-RdtMonitorEvent { }
        $ask = { param($v) if (Test-RdtSignedIn $v) { 'yes' } else { 'no' } }
        $restart = { param($v) Request-RdtPhaseReboot -StepName 's' -Context @{ Variables = $v; Phase = 'FullOS'; Simulate = $false; MarkRestart = $false; StatePath = ''; TaskSequence = ''; Completed = @(); LogPath = ''; Reboots = [Collections.Generic.List[object]]::new() } }
        $v = New-RdtVariableTable @{ RdtPhaseNumber = '5' }
        "bare metal without autologon $(& $ask $v)"
        & $restart $v
        "after a restart $(& $ask $v)"
        $script:hoDesktop = 'explorer'
        & $restart $v
        $script:hoDesktop = $null
        "somebody had signed in before the restart $(& $ask $v)"
        Enter-RdtResumedPhase -Variables $v -Phase WinPE -NextNumber 6
        Enter-RdtResumedPhase -Variables $v -Phase FullOS -NextNumber 7
        "refresh $(& $ask $v)"
    }
    Assert-Equal 'bare metal without autologon no,after a restart no,somebody had signed in before the restart yes,refresh no' ($signed -join ',') 'cleanup waits for the first sign-in of the new Windows, whatever the phase number'
    if ($IsWindows) {
        # With autologon: LTIBootstrap.vbs starts SetupComplete.cmd with "logon".
        $fake = Join-Path $hoDir 'launcher.cmd'
        [IO.File]::WriteAllText($fake, "@echo signed in %RDT_SIGNED_IN%`r`n")
        $hook = Join-Path $hoDir 'SetupComplete.cmd'
        New-RdtSetupCompleteContent -EngineRoot 'C:\none' -ShareRoot 'C:\none' -StateFile 'C:\none' -Phase FullOS -Launcher $fake | Set-Content -LiteralPath $hook -Encoding ascii
        Assert-Equal 'signed in 1' ([string](& cmd.exe /d /c $hook logon)).Trim() 'the first-logon command tells the engine that somebody signed in'
    }
    $env:RDT_SIGNED_IN = '1'
    $auto = & $plant 'auto' @{ Phase = 'WinPE'; NextPhase = 'FullOS' } @{ DefenderStagingExclusions = 'NO' }
    Write-TestFile (Join-Path $auto.Dir 'TS.xml') '<sequence version="3.00"/>'
    Assert-Equal 'YES' (& $resume $auto.File 'FullOS' 'FullOS').Variables['RdtSignedIn'] 'the deployment remembers it across restarts'
    $env:RDT_SIGNED_IN = ''

    # --- Failed or stopped in the new Windows: no more autologon.
    $logons = & $hoModule { param($root)
        $calls = [Collections.Generic.List[string]]::new()
        function schtasks.exe { }
        Set-Item function:Set-ItemProperty { param($Path, $Name, $Value, $ErrorAction) $null = $Path, $ErrorAction; $calls.Add("$Name=$Value") }
        Set-Item function:Remove-ItemProperty { param($Path, $Name, $ErrorAction) $null = $Path, $ErrorAction; $calls.Add("-$($Name -join '-')") }
        if (Get-Command Set-ItemProperty, Remove-ItemProperty, schtasks.exe | Where-Object CommandType -NE Function) { throw 'the registry is not faked' }
        $oldDrive = $env:SystemDrive
        try {
            $env:SystemDrive = $root
            foreach ($variables in @{}, @{ RdtAnswerHash = 'AB' }) {
                $calls.Clear()
                $null = Complete-RdtPhase -Result @{ Variables = $variables; Completed = @(); ExitCode = 1; RebootRequired = $false } -Phase FullOS -TaskSequence 'x' -DeployRoot $root
                "[$($calls -join ' ')]"
            }
        } finally { $env:SystemDrive = $oldDrive }
    } $hoDir
    Assert-Equal '[],[AutoAdminLogon=0 -DefaultPassword-AutoLogonCount]' ($logons -join ',') 'a failure ends the autologon of the deployment, not that of a PC whose refresh never began'

    # --- Rights below the target: what runs as SYSTEM is not for users to change.
    if ($IsWindows) {
        $target = Join-Path $hoDir 'rights'
        [void][IO.Directory]::CreateDirectory($target)
        & icacls.exe $target /grant '*S-1-5-11:(OI)(CI)M' '*S-1-5-32-545:(OI)(CI)M' /Q *> $null
        Write-TestFile (Join-Path $target 'MININT\RDTApps\setup.cmd') 'rem'
        Write-TestFile (Join-Path $hoDir 'rights.xml') '<sequence/>'
        $null = Start-RdtPhaseHandoff -TargetRoot $target -TaskSequence (Join-Path $hoDir 'rights.xml') -DeployRoot $hoDir -Phase WinPE -Variables @{ AdminPassword = 'Example-1' }
        $rights = { param($path) @((Get-Acl -LiteralPath (Join-Path $target $path)).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) |
                Where-Object { [string]$_.IdentityReference -in 'S-1-5-11', 'S-1-5-32-545' } | ForEach-Object { "$($_.FileSystemRights)" } | Select-Object -Unique) -join '+' }
        Assert-Equal 'ReadAndExecute, Synchronize' (& $rights 'RDT\Engine\Start-Rdt.ps1') 'users can start the progress screen, not change the engine'
        Assert-Equal 'ReadAndExecute, Synchronize' (& $rights 'MININT\RDTApps\setup.cmd') 'users cannot change an application copied ahead'
        Assert-Equal '' (& $rights 'RDT\state\handoff.json') 'users cannot read the saved state'
        # The answer of the failure screen: a user writes into the file that the engine made for it.
        $answer = Join-Path $target 'MININT\RDTProgress.json.answer'
        [IO.File]::WriteAllText($answer, '')
        & icacls.exe $answer /grant '*S-1-5-32-545:M' *> $null
        Assert-Contains (& $rights 'MININT\RDTProgress.json.answer') 'Modify' 'the answer file stays writable for the signed-in user'
    }

    # --- Capture over an image that is there.
    $capture = { param($code) & $hoModule { param($d, $c)
            function Invoke-RdtCommandPlan { param($Commands) $null = $Commands; if (Test-Path -LiteralPath "$d\gold.wim.new") { throw 'a leftover is in the way' }; Set-Content -LiteralPath "$d\gold.wim.new" -Value 'new' -NoNewline; $c }
            Invoke-RdtNativeStep -Handler capture -Context @{ Variables = New-RdtVariableTable @{ OSDisk = 'C:'; BackupFile = "$d\gold.wim" }; Simulate = $false; LogPath = "$d\run.log" }
        } $hoDir $code }
    [IO.File]::WriteAllText("$hoDir\gold.wim", 'old')
    $first = & $capture 2
    Assert-Equal '2 old' "$first $([IO.File]::ReadAllText("$hoDir\gold.wim"))" 'a capture that fails keeps the image from before'
    $second = & $capture 0
    Assert-Equal '0 new False' "$second $([IO.File]::ReadAllText("$hoDir\gold.wim")) $(Test-Path -LiteralPath "$hoDir\gold.wim.new")" 'a repeat works and replaces it'
} finally {
    $env:RDT_RETRY = $hoRetry; $env:RDT_SIGNED_IN = ''
    & $hoModule { Remove-RdtStateSecrets }
    Remove-Item -LiteralPath $hoDir -Recurse -Force -ErrorAction SilentlyContinue
}
