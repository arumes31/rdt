# Finish a deployment later: a small record stays on a PC whose Windows works but whose sequence did not get to its end,
# or passed over failed steps. From it a technician runs single steps, or the rest. Part of the Rdt module: dot-sourced by Rdt.psm1.
#
# The record holds no passwords: they come from the rules, the server or the technician again. Only the token of this
# deployment, with which its PC speaks to the server, is kept beside it for administrators, bound to this PC.

# They belong to the run that ended, or to its files.
$script:RdtRunVariables = 'RdtStartFiles', 'RdtSequenceHash', 'RdtAnswerHash', 'OSDAnswerFilePath', 'OSDAnswerFilePathSysprep', 'RdtRebootPending', 'BootPE',
    'SMSTSRebootRequested', 'SMSTSRetryRequested', 'RdtApplicationRebootPending', 'RdtPreviousPowerScheme', 'RdtHighPerformanceApplied', 'RdtDefenderAddedExclusions',
    'RdtProgressPercent', 'RdtFirmwareRounds', 'RdtCanFinish', 'RdtFinishRun', 'RdtOpenSteps', 'RdtForcedSteps', 'RdtHeldApplications', 'RdtOldSystemDrive'

# Tokens of this deployment, kept in a file of their own.
$script:RdtTokenNames = 'RdtReportToken', 'RdtReportProofToken'

function Get-RdtFinishFolder {
    <# In Program Files, where users can neither write nor put a folder before RDT does. #>
    "$env:ProgramFiles\RDT Deployment"
}

function ConvertFrom-RdtStepResults {
    <# RdtStepResults ('key=code key=code'): the steps that failed, with their exit code. #>
    param([string]$Text)
    $map = [ordered]@{}
    foreach ($pair in $Text.Split(' ', [StringSplitOptions]::RemoveEmptyEntries)) {
        $key, $code = $pair.Split('=', 2)
        if ($code -match '^-?\d{1,10}$') { $map[$key] = [int]$code }
    }
    $map
}

function Set-RdtStepResult {
    <# Remember that a step failed, also when the sequence goes on; 0 forgets it. -Stopped: the sequence ended there. #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][string]$Key, [int]$ExitCode, [switch]$Stopped)
    $map = ConvertFrom-RdtStepResults (Get-RdtVariable $Variables 'RdtStepResults')
    if ($ExitCode) { $map[$Key] = $ExitCode } else { $map.Remove($Key) }
    $Variables['RdtStepResults'] = @($map.Keys | ForEach-Object { "$_=$($map[$_])" }) -join ' '
    if ($Stopped) { $Variables['RdtStopStep'] = $Key }
    elseif ((Get-RdtVariable $Variables 'RdtStopStep') -eq $Key) { $Variables['RdtStopStep'] = '' }
}

function Test-RdtCanFinish {
    <# Whether something is left that can be done later in the installed Windows. #>
    param([Parameter(Mandatory)]$Variables, [string]$Phase, [switch]$Succeeded)
    if ($Phase -ne 'FullOS' -or -not (Test-RdtYes $Variables 'RdtInstalledWindows')) { return $false }
    -not $Succeeded -or [bool](Get-RdtVariable $Variables 'RdtStepResults') -or @(Get-RdtListVariable $Variables 'RdtOptionalApplicationFailures').Count -gt 0
}

function Get-RdtSequenceSteps {
    <# Every step of a sequence that is not turned off, with the key the engine counts it by. #>
    param([Parameter(Mandatory)][xml]$Sequence)
    $walk = {
        param($Parent, [string]$Path)
        $index = 0
        foreach ($node in Get-RdtChildElements $Parent | Where-Object { $_.LocalName -in 'group', 'step' }) {
            $index++
            $key = if ($Path) { "$Path/$index" } else { "$index" }
            if ($node.GetAttribute('disable') -eq 'true') { continue }
            if ($node.LocalName -eq 'group') { & $walk $node $key } else { [pscustomobject]@{ Key = $key; Node = $node } }
        }
    }
    & $walk $Sequence.DocumentElement ''
}

function New-RdtFinishRecord {
    <# The record of a deployment that ended, from its variables and completed steps. Without passwords, or anything that contains one. #>
    param([Parameter(Mandatory)][xml]$Sequence, [Parameter(Mandatory)]$Variables, $Completed, [string]$DeployRoot)
    Register-RdtSecrets $Variables
    $words = { param($name) @((Get-RdtVariable $Variables $name).Split(' ', [StringSplitOptions]::RemoveEmptyEntries)) }
    $done = [Collections.Generic.HashSet[string]]::new([string[]]@($Completed), [StringComparer]::OrdinalIgnoreCase)
    $open = & $words 'RdtOpenSteps'
    $skipped = & $words 'RDTSkippedSteps'
    $before = & $words 'RdtWinPESteps'
    $codes = ConvertFrom-RdtStepResults (Get-RdtVariable $Variables 'RdtStepResults')
    $stopped = Get-RdtVariable $Variables 'RdtStopStep'
    $steps = @(foreach ($step in Get-RdtSequenceSteps $Sequence) {
            $key = $step.Key
            [ordered]@{ Key = $key; Name = $step.Node.GetAttribute('name'); ExitCode = $codes[$key] ?? 0; Stopped = $key -eq $stopped; InWinPE = $key -in $before
                State = if ($codes.Contains($key)) { 'failed' } elseif ($key -in $open) { 'open' } elseif ($key -in $skipped) { 'skipped' } elseif ($done.Contains($key)) { 'done' } else { 'open' } }
        })
    $kept = [ordered]@{}; $secrets = @()
    foreach ($name in @($Variables.Keys) | Sort-Object) {
        $value = [string]$Variables[$name]
        if ($name -in $script:RdtRunVariables -or $name -in $script:RdtFailureVariables) { continue }
        if (Test-RdtSecretName $name) { if ($value -and $name -notin $script:RdtTokenNames) { $secrets += [string]$name }; continue }
        if ((Hide-RdtSecrets $value) -cne $value) { $secrets += [string]$name; continue }
        $kept[[string]$name] = $value
    }
    [ordered]@{ Version = 1; Deployment = Get-RdtVariable $Variables 'LTIGUID'; Written = [datetime]::UtcNow.ToString('u')
        SequenceId = Get-RdtVariable $Variables 'TaskSequenceID'; DeployRoot = $DeployRoot; Steps = $steps; Secrets = $secrets; Shortcuts = @(); Variables = $kept }
}

function Save-RdtFinishRecord {
    <# Write the record, the copy of the sequence, the starter and its shortcuts. Never the reason why a deployment ends differently. #>
    param([Parameter(Mandatory)][string]$TaskSequence, [Parameter(Mandatory)]$Variables, $Completed, [string]$DeployRoot, [string]$LogPath)
    try {
        $folder = Get-RdtFinishFolder
        Protect-RdtFolder $folder -LogPath $LogPath
        $record = New-RdtFinishRecord -Sequence (Import-RdtTaskSequence -Path $TaskSequence) -Variables $Variables -Completed $Completed -DeployRoot $DeployRoot
        Copy-Item -LiteralPath $TaskSequence -Destination "$folder\TS.xml" -Force -ErrorAction Stop
        Copy-Item -LiteralPath (Join-Path $script:RdtEngineRoot 'Finish-Rdt.ps1') -Destination $folder -Force -ErrorAction Stop
        $tokens = @{}
        foreach ($name in $script:RdtTokenNames) { $value = Get-RdtVariable $Variables $name; if ($value) { $tokens[$name] = $value } }
        if ($tokens.Count) {
            [IO.File]::WriteAllBytes("$folder\token.dat", [Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes(($tokens | ConvertTo-Json -Compress)), $null, 'LocalMachine'))
        } else { Remove-Item -LiteralPath "$folder\token.dat" -Force -ErrorAction SilentlyContinue }
        $record.Shortcuts = @(New-RdtFinishShortcut -Folder $folder)
        [IO.File]::WriteAllText("$folder\record.json", ($record | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
        Write-RdtLog -Path $LogPath -Message "finish later: $(@($record.Steps | Where-Object State -EQ 'failed').Count) failed and $(@($record.Steps | Where-Object State -EQ 'open').Count) open step(s) are kept in $folder"
    } catch { Write-RdtLog -Level WARN -Path $LogPath -Message "finish later: the deployment cannot be finished from a shortcut: $($_.Exception.Message)" }
}

function New-RdtFinishShortcut {
    <# On the desktop and in the start menu, marked to ask for administrator rights. Returns their paths. #>
    param([Parameter(Mandatory)][string]$Folder)
    $shell = New-Object -ComObject WScript.Shell
    foreach ($place in 'CommonDesktopDirectory', 'CommonPrograms') {
        $path = Join-Path ([Environment]::GetFolderPath($place)) "$(Get-RdtText 'Finish RDT deployment').lnk"
        $link = $shell.CreateShortcut($path)
        $link.TargetPath = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
        $link.Arguments = "-NoLogo -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$Folder\Finish-Rdt.ps1`""
        $link.Description = Get-RdtText 'Repeat failed steps of the Windows deployment, or run the rest of it'
        $link.IconLocation = "$env:SystemRoot\System32\imageres.dll,109"
        $link.Save()
        # The flag "run as administrator" of the file format, which the shell object does not offer.
        $bytes = [IO.File]::ReadAllBytes($path); $bytes[21] = $bytes[21] -bor 0x20; [IO.File]::WriteAllBytes($path, $bytes)
        $path
    }
}

function Remove-RdtFinishRecord {
    <# Everything is done, or nobody wants to go on. #>
    param([string]$LogPath)
    $folder = Get-RdtFinishFolder
    if (-not (Test-Path -LiteralPath $folder)) { return }
    $record = try { Read-RdtFinishRecord } catch { $null }
    foreach ($path in @(${record}?.Shortcuts)) { if ($path -like '*.lnk') { Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue } }
    # First what makes it a record: the window can still run from the PowerShell in there.
    Remove-Item -LiteralPath "$folder\record.json", "$folder\token.dat" -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $folder) { Write-RdtLog -Path $LogPath -Message "finish later: $folder is still in use and goes with the cleanup" }
}

function Read-RdtFinishRecord {
    <# The record, or one made from what a failed deployment of an older engine left in RDT\state. $null when there is nothing to finish. #>
    param([string]$Folder = (Get-RdtFinishFolder), [string]$StateDir = "$env:SystemDrive\RDT\state")
    if (Test-Path -LiteralPath "$Folder\record.json" -PathType Leaf) {
        $record = [IO.File]::ReadAllText("$Folder\record.json") | ConvertFrom-Json -ErrorAction Stop
        if ($record.Version -ne 1) { throw 'A newer RDT wrote the record of this deployment. Start Finish-Rdt.cmd from the Engine folder of the share.' }
        $sequence = Import-RdtTaskSequence -Path "$Folder\TS.xml"
    } else {
        $file = 'handoff.failed.json', 'handoff.stopped.json' | ForEach-Object { "$StateDir\$_" } | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if (-not $file -or -not (Test-Path -LiteralPath "$StateDir\TS.xml" -PathType Leaf)) { return $null }
        # What stands in there runs with all rights.
        foreach ($place in (Split-Path $StateDir), $StateDir) { if (-not (Test-RdtTrustedFolder $place)) { throw (Get-RdtText '{0} could be changed by every user of this PC, so RDT does not go on from it.' $place) } }
        $state = Read-RdtCheckpoint $file
        if ($state.PSObject.Properties['NextPhase']?.Value -ne 'FullOS') { return $null }
        $variables = New-RdtVariableTable
        foreach ($p in $state.Variables.PSObject.Properties) { $variables[$p.Name] = [string]$p.Value }
        $sequence = Import-RdtTaskSequence -Path "$StateDir\TS.xml"
        $record = New-RdtFinishRecord -Sequence $sequence -Variables $variables -Completed $state.Completed -DeployRoot $state.DeployRoot | ConvertTo-Json -Depth 5 | ConvertFrom-Json
    }
    $table = New-RdtVariableTable
    foreach ($p in $record.Variables.PSObject.Properties) { $table[$p.Name] = [string]$p.Value }
    $record.Variables = $table
    $record | Add-Member -NotePropertyName Sequence -NotePropertyValue $sequence -Force
    $record
}

function Get-RdtFinishVariables {
    <#
        The variables to go on with: the saved ones, and what was left out of the record from the rules of today. As at the
        start of a deployment, a site or a server with passwords on request hands those out to this deployment only.
    #>
    param([Parameter(Mandatory)]$Record, [Parameter(Mandatory)][string]$DeployRoot, [string]$LogPath, [string]$Folder = (Get-RdtFinishFolder))
    $v = New-RdtVariableTable -Initial $Record.Variables
    foreach ($pair in @('DEPLOYROOT', ''), @('DEPLOYSHARE', ''), @('SCRIPTROOT', '\Scripts'), @('ENGINEROOT', '\Engine'), @('TOOLROOT', '\Tools')) { $v[$pair[0]] = "$($DeployRoot.TrimEnd('\'))$($pair[1])" }
    if (Test-Path -LiteralPath "$Folder\token.dat" -PathType Leaf) {
        try {
            $text = [Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes("$Folder\token.dat"), $null, 'LocalMachine'))
            foreach ($p in ($text | ConvertFrom-Json).PSObject.Properties) { if ($p.Name -in $script:RdtTokenNames) { $v[$p.Name] = [string]$p.Value; Add-RdtSecret $v[$p.Name] } }
        } catch { Write-RdtLog -Level WARN -Path $LogPath -Message "finish later: the token of this deployment cannot be read: $($_.Exception.Message)" }
    }
    $rules = Join-Path $DeployRoot 'Control\CustomSettings.ini'
    $site = Get-RdtSiteAgent $DeployRoot
    $secrets = @(if ($site) { (Get-RdtSiteSecrets -Site $site -Deployment $v['LTIGUID'] -LogPath $LogPath).Secrets }
        elseif (Get-RdtPasswordStore $DeployRoot) { (Get-RdtStoredPasswords -Variables $v -RulesPath $rules -LogPath $LogPath).Secrets })
    $take = { param($found) foreach ($name in @($found.Keys)) { if (-not $v.ContainsKey($name) -and $found[$name]) { $v[$name] = [string]$found[$name] } } }
    # Without their scripts: those ran at the start.
    foreach ($file in @((Join-Path $DeployRoot 'Control\Bootstrap.ini'), 'bootstrap:'), @($rules, '')) {
        if (-not (Test-Path -LiteralPath $file[0] -PathType Leaf)) { continue }
        $ini = Read-RdtIni $file[0]
        Merge-RdtSiteSecrets -Ini $ini -Secrets @($secrets | Where-Object { [string]$_.section -like "$($file[1])*" } | ForEach-Object { [pscustomobject]@{ section = ([string]$_.section).Substring($file[1].Length); name = $_.name; value = $_.value } })
        & $take (Resolve-RdtSettings -Simulate -Ini $ini -Variables $v -WarningAction SilentlyContinue)
    }
    $machine = Get-RdtMachineRecord -Variables $v -ControlRoot (Join-Path $DeployRoot 'Control')
    if ($machine) { Merge-RdtSiteMachineSecrets -Record $machine -Secrets $secrets; & $take $machine.Variables }
    Register-RdtSecrets $v
    $v
}

function Find-RdtCurrentStep {
    <# The same step in the sequence as it is on the share now: the same name below groups of the same names. $null when that is not clear. #>
    param([Parameter(Mandatory)][Xml.XmlElement]$Step, [xml]$Current)
    if (-not $Current) { return $null }
    $place = { param($node) @($node.SelectNodes('ancestor-or-self::*[self::group or self::step]') | ForEach-Object { $_.GetAttribute('name') }) -join "`n" }
    $wanted = & $place $Step
    $old = @($Step.OwnerDocument.SelectNodes('//step') | Where-Object { (& $place $_) -eq $wanted })
    $new = @($Current.SelectNodes('//step') | Where-Object { (& $place $_) -eq $wanted })
    # Several of one name are told apart by their order, as long as none came or went.
    if ($old.Count -ne $new.Count) { return $null }
    $new[[array]::IndexOf($old, $Step)]
}

function Get-RdtFinishBlock {
    <# Why a step can never run from here, or ''. #>
    param([Parameter(Mandatory)][Xml.XmlElement]$Step, [bool]$InWinPE)
    $safety = Get-RdtStepSafety $Step
    if ($safety.Erases -or $safety.Handler -in 'securewipe', 'vhdcreate') { return Get-RdtText 'erases data or applies an image' }
    if ($safety.Handler -in 'capture', 'sysprep', 'userstate-capture' -or $safety.Handler -like 'bootpe*' -or [string]$Step.SelectSingleNode('action')?.InnerText -match '(?i)\bsysprep(\.exe)?\b') { return Get-RdtText 'prepares or takes an image' }
    # Drivers that Windows PE put into the image can be installed again in Windows.
    $limited = $Step.SelectNodes('ancestor-or-self::*[@runIn]') | Where-Object { $_.GetAttribute('runIn').Trim() -eq 'WinPE' }
    if ($limited -or ($InWinPE -and $safety.Handler -ne 'drivers')) { return Get-RdtText 'belongs to Windows PE' }
    ''
}

function Get-RdtFinishRows {
    <#
        The steps for the window: State (done, failed, skipped, open), Block (why it can never run here), Met (its conditions),
        Source (saved, changed or same as on the share), Ticked and, for application steps, Apps with Guid, Name and State.
    #>
    param([Parameter(Mandatory)]$Record, [Parameter(Mandatory)]$Variables, [xml]$Current, [xml]$Catalog)
    $saved = @{}; foreach ($step in $Record.Steps) { $saved[[string]$step.Key] = $step }
    $results = @{}; foreach ($r in ConvertFrom-RdtApplicationResults (Get-RdtVariable $Variables 'RdtApplicationResults')) { $results[$r.Name] = $r.Status }
    $installed = @(Get-RdtListVariable $Variables 'InstalledApplications'); $failed = @(Get-RdtListVariable $Variables 'RdtOptionalApplicationFailures')
    foreach ($entry in Get-RdtSequenceSteps $Record.Sequence) {
        $about = $saved[$entry.Key]
        if (-not $about) { continue }
        $match = Find-RdtCurrentStep -Step $entry.Node -Current $Current
        $off = $match -and @($match.SelectNodes('ancestor-or-self::*[@disable]') | Where-Object { $_.GetAttribute('disable') -ieq 'true' }).Count -gt 0
        $node = if ($match) { $match } else { $entry.Node }
        $met = $true
        foreach ($part in $entry.Node.SelectNodes('ancestor::group') + @($node)) {
            $condition = $part.SelectSingleNode('condition')
            if ($condition -and -not (Test-RdtCondition -Condition $condition -Variables $Variables)) { $met = $false }
        }
        $block = Get-RdtFinishBlock -Step $entry.Node -InWinPE ([bool]$about.InWinPE)
        if (-not $block -and $match) { $block = Get-RdtFinishBlock -Step $match -InWinPE ([bool]$about.InWinPE) }
        if (-not $block -and $off) { $block = Get-RdtText 'turned off on the share' }
        $apps = @(if (-not $block -and $Catalog -and (Get-RdtNativeHandler -Type $node.GetAttribute('type') -Action ([string]$node.SelectSingleNode('action')?.InnerText)) -eq 'application') {
                $inputs = New-RdtVariableTable -Initial $Variables
                Set-RdtPreflightDefaults $inputs $node.SelectNodes('defaultVarList/variable')
                foreach ($guid in (Get-RdtApplicationQueue -Variables $inputs -Catalog $Catalog).Queue) {
                    $app = $Catalog.SelectNodes('//application') | Where-Object { $_.GetAttribute('guid') -ieq $guid } | Select-Object -First 1
                    if (-not $app -or -not $app.SelectSingleNode('CommandLine')?.InnerText) { continue }
                    $name = [string]$app.SelectSingleNode('Name')?.InnerText
                    [pscustomobject]@{ Guid = $guid; Name = $name; State = if ($guid -in $failed -or $results[$name] -in 'failed', 'running') { 'failed' } elseif ($guid -in $installed) { 'done' } else { 'open' } }
                }
            })
        $state = if ($about.State -eq 'done' -and @($apps | Where-Object State -EQ 'failed').Count) { 'failed' } else { [string]$about.State }
        [pscustomobject]@{ Key = $entry.Key; Name = $node.GetAttribute('name'); State = $state; ExitCode = [int]$about.ExitCode; Stopped = [bool]$about.Stopped; Block = $block; Met = $met
            Source = if (-not $match) { 'saved' } elseif ($match.OuterXml -ne $entry.Node.OuterXml) { 'changed' } else { 'same' }
            Ticked = -not $block -and $met -and $state -in 'failed', 'open'; Apps = $apps }
    }
}

function New-RdtFinishRun {
    <#
        What the engine gets: the saved sequence with the current definition of the steps to run, the steps it must leave
        alone (Completed) and the variables. -Keys names the steps and -Apps the applications of them; without -Keys
        everything that is not done yet runs. Blocked steps never do, whatever was asked for.
    #>
    param([Parameter(Mandatory)]$Record, [Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][object[]]$Rows, [xml]$Current, [string[]]$Keys, [string[]]$Apps, [string[]]$Forced = @())
    $all = -not $PSBoundParameters.ContainsKey('Keys')
    $run = @($Rows | Where-Object { -not $_.Block -and $(if ($all) { $_.State -ne 'done' } else { $_.Key -in $Keys }) })
    if (-not $run.Count) { throw (Get-RdtText 'No step is chosen.') }
    $keysToRun = @($run | ForEach-Object Key)
    # What was not reached and could run stays open. The end of the run says so.
    $open = @(if (-not $all) { $Rows | Where-Object { $_.Key -notin $keysToRun -and -not $_.Block -and (($_.State -eq 'open' -and $_.Met) -or $_.Stopped) } | ForEach-Object Key })

    $sequence = [xml]$Record.Sequence.OuterXml
    $saved = @(Get-RdtSequenceSteps $Record.Sequence); $copies = @(Get-RdtSequenceSteps $sequence)
    $completed = @(for ($i = 0; $i -lt $copies.Count; $i++) {
            if ($copies[$i].Key -notin $keysToRun) { $copies[$i].Key; continue }
            $match = Find-RdtCurrentStep -Step $saved[$i].Node -Current $Current
            if ($match) { [void]$copies[$i].Node.ParentNode.ReplaceChild($sequence.ImportNode($match, $true), $copies[$i].Node) }
        })

    $v = New-RdtVariableTable -Initial $Variables
    $chosen = @(if ($all) { $run | ForEach-Object { $_.Apps } | Where-Object { $_ -and $_.State -ne 'done' } | ForEach-Object Guid } else { $Apps })
    $held = @($run | ForEach-Object { $_.Apps } | Where-Object { $_ -and $_.Guid -notin $chosen -and $_.State -ne 'done' } | ForEach-Object Guid)
    Set-RdtListVariable $v 'InstalledApplications' @(Get-RdtListVariable $v 'InstalledApplications' | Where-Object { $_ -notin $chosen })
    Set-RdtListVariable $v 'RdtOptionalApplicationFailures' @(Get-RdtListVariable $v 'RdtOptionalApplicationFailures' | Where-Object { $_ -notin $chosen })
    $v['RdtHeldApplications'] = $held -join ' '
    $v['RdtOptionalApplicationsOffered'] = if ($held.Count) { 'YES' } else { '' }
    $before = @((Get-RdtVariable $v 'RDTSkippedSteps').Split(' ', [StringSplitOptions]::RemoveEmptyEntries) | Where-Object { $_ -notin $keysToRun })
    $v['RDTSkippedSteps'] = @($before + $open | Select-Object -Unique) -join ' '
    $v['RdtOpenSteps'] = $open -join ' '
    $v['RdtForcedSteps'] = @($Forced | Where-Object { $_ -in $keysToRun }) -join ' '
    $names = @($run | ForEach-Object Name)
    $v['RdtSkippedAfterError'] = @((Get-RdtVariable $v 'RdtSkippedAfterError') -split "`n" | Where-Object { $_ -and $_ -notin $names }) -join "`n"
    $v['RdtFinishRun'] = 'YES'
    $v['RdtInstalledWindows'] = 'YES'
    [pscustomobject]@{ Sequence = $sequence; Completed = $completed; Variables = $v; Open = $open; Steps = $run }
}

function Close-RdtEndedScreen {
    <# The screen of the run that failed. It stays until somebody closes it, does not hear of the next run, and keeps the RDT folder in use. #>
    Get-CimInstance Win32_Process -Filter "Name='pwsh.exe'" -ErrorAction SilentlyContinue | Where-Object { $_.CommandLine -like '*Show-RdtProgress.ps1*' } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
}

function Start-RdtFinishRun {
    <# Plant the state of the run as at a restart in Windows and start the task that resumes it: from here on it is an ordinary deployment. #>
    param([Parameter(Mandatory)]$Run, [Parameter(Mandatory)][string]$DeployRoot)
    $paths = Get-RdtHandoffPaths -TargetRoot $env:SystemDrive
    if (Test-Path -LiteralPath $paths.StateFile -PathType Leaf) { throw (Get-RdtText 'A deployment is already running on this PC.') }
    if (Test-RdtRestartPending) { throw (Get-RdtText 'Windows waits for a restart. Restart this PC first.') }
    Close-RdtEndedScreen
    # Its files would vanish under this run.
    Unregister-ScheduledTask -TaskName 'RDT Cleanup' -Confirm:$false -ErrorAction SilentlyContinue
    $root = "$($paths.TargetRoot)\RDT"
    foreach ($folder in $root, "$($paths.TargetRoot)\MININT") {
        if ((Test-Path -LiteralPath $folder) -and -not (Test-RdtTrustedFolder $folder)) { Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction Stop }
    }
    Protect-RdtFolder $root -UsersRead
    Protect-RdtFolder $paths.StateDir
    Protect-RdtFolder "$($paths.TargetRoot)\MININT" -UsersRead
    if ($script:RdtEngineRoot -ine "$root\Engine") {
        [void][IO.Directory]::CreateDirectory("$root\Engine")
        Get-ChildItem -LiteralPath $script:RdtEngineRoot -Exclude 'tests' | Copy-Item -Destination "$root\Engine" -Recurse -Force -ErrorAction Stop
    }
    if ($PSHOME -ine "$root\PowerShell") {
        & robocopy.exe $PSHOME "$root\PowerShell" /E /MT:16 /R:2 /W:1 /NFL /NDL /NJH /NJS /NC /NS /NP *> $null
        if ($LASTEXITCODE -ge 8) { throw "cannot copy PowerShell to $root (robocopy exit $LASTEXITCODE)" }
    }
    try {
        # The one that is there is write-protected when it came from a DVD.
        Remove-Item -LiteralPath "$($paths.StateDir)\TS.xml" -Force -ErrorAction SilentlyContinue
        $Run.Sequence.Save("$($paths.StateDir)\TS.xml")
        Save-RdtPhaseState -Path $paths.StateFile -Phase FullOS -NextPhase FullOS -TaskSequence "$($paths.StateDir)\TS.xml" -DeployRoot $DeployRoot `
            -EngineRoot "$root\Engine" -Completed $Run.Completed -Variables $Run.Variables
        Register-RdtResumeTask -TargetRoot $paths.TargetRoot -StatePath $paths.StateFile -DeployRoot $DeployRoot -Launcher "$root\PowerShell\pwsh.exe"
        & schtasks.exe /Run /TN 'RDT\Resume' *> $null
        if ($LASTEXITCODE) { throw "the task RDT\Resume does not start (schtasks exit $LASTEXITCODE)" }
    } catch {
        Remove-Item -LiteralPath $paths.StateFile -Force -ErrorAction SilentlyContinue
        Remove-RdtStateSecrets -Dirs @($paths.StateDir)
        throw
    }
    Remove-Item -LiteralPath "$($paths.StateDir)\handoff.failed.json" -Force -ErrorAction SilentlyContinue
}
