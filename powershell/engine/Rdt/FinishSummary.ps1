# Deployment finish summary: sent with the log to the RDT server at the end of a deployment and shown from there.
# The summary is not saved on the PC; its log follows the deployment's log cleanup. Part of the Rdt module: dot-sourced by Rdt.psm1.

$script:RdtFinishTask = 'RDT Finish'

function ConvertFrom-RdtStepSeconds {
    <# RdtStepSeconds ('key=seconds key=seconds') as an ordered map. #>
    param([string]$Text)
    $map = [ordered]@{}
    foreach ($pair in $Text.Split(' ', [StringSplitOptions]::RemoveEmptyEntries)) {
        $key, $seconds = $pair.Split('=', 2)
        if ($seconds -match '^\d+$') { $map[$key] = [int]$seconds }
    }
    $map
}

function Update-RdtFinishRecord {
    <#
        What the summary needs and the progress screen forgets at a restart, kept in variables the saved
        state carries: each step's run time (RdtStepSeconds) and each application's result
        (RdtApplicationResults, JSON, latest status and install time per name).
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Key, [string]$Status, [object[]]$Items)
    if ($null -ne $Items) {
        if (-not $Context.ContainsKey('ApplicationStarted')) { $Context.ApplicationStarted = @{} }
        $started = $Context.ApplicationStarted
        $results = [ordered]@{}
        foreach ($r in @(ConvertFrom-RdtApplicationResults (Get-RdtVariable $Context.Variables 'RdtApplicationResults'))) { $results[$r.Name] = $r }
        foreach ($item in $Items) {
            $name = [string]$item['Name']
            $result = [ordered]@{ Name = $name; Status = [string]$item['Status'] }
            if ($result.Status -eq 'running') {
                if (-not $started.ContainsKey($name)) { $started[$name] = [Environment]::TickCount64 }
            } elseif ($started.ContainsKey($name)) {
                $result.Seconds = [int](([Environment]::TickCount64 - $started[$name]) / 1000)
                $started.Remove($name)
            } elseif ($results.Contains($name) -and $results[$name].Contains('Seconds')) {
                $result.Seconds = $results[$name].Seconds
            }
            $results[$name] = $result
        }
        $Context.Variables['RdtApplicationResults'] = ConvertTo-Json -Compress -InputObject @($results.Values)
    }
    if (-not $Key) { return }
    if (-not $Context.ContainsKey('StepStarted')) { $Context.StepStarted = @{} }
    if ($Status -eq 'running') { $Context.StepStarted[$Key] = [Environment]::TickCount64; return }
    if ($Status -notin 'done', 'failed', 'rebooting' -or -not $Context.StepStarted.ContainsKey($Key)) { return }
    $map = ConvertFrom-RdtStepSeconds (Get-RdtVariable $Context.Variables 'RdtStepSeconds')
    $elapsed = [int](([Environment]::TickCount64 - $Context.StepStarted[$Key]) / 1000)
    $prev = if ($map.Contains($Key)) { [int]$map[$Key] } else { 0 }
    $map[$Key] = $prev + $elapsed
    [void]$Context.StepStarted.Remove($Key)
    $Context.Variables['RdtStepSeconds'] = @($map.Keys | ForEach-Object { "$_=$($map[$_])" }) -join ' '
}

function ConvertFrom-RdtApplicationResults {
    param([string]$Text)
    if (-not $Text) { return @() }
    try {
        @(foreach ($entry in @($Text | ConvertFrom-Json -ErrorAction Stop)) {
                $result = [ordered]@{ Name = [string]$entry.Name; Status = [string]$entry.Status }
                $seconds = $entry.PSObject.Properties['Seconds']?.Value
                if ($null -ne $seconds) { $result.Seconds = [int]$seconds }
                $result
            })
    } catch { @() }
}

function New-RdtFinishSummary {
    <#
        The summary the server's finish page shows. Only these fields: never the variables
        themselves, which hold passwords. Steps are the progress screen's steps (Key, Name, Group,
        Status); durations and applications come from the variables Update-RdtFinishRecord keeps.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Steps = @(), [switch]$Succeeded, [int]$ExitCode, [string]$Message,
        [string]$LogText = '', [string]$OperatingSystem, [string]$ProfileName, [object[]]$Network = @(),
        [datetime]$Finished = [datetime]::UtcNow)
    $v = $Variables
    $seconds = ConvertFrom-RdtStepSeconds (Get-RdtVariable $v 'RdtStepSeconds')
    [ordered]@{
        UniqueId        = Get-RdtVariable $v 'LTIGUID'
        ComputerName    = Get-RdtVariable $v 'OSDComputerName' (Get-RdtVariable $v 'HostName' $env:COMPUTERNAME)
        SerialNumber    = Get-RdtVariable $v 'SerialNumber'
        AssetTag        = Get-RdtVariable $v 'AssetTag'
        TaskSequence    = Get-RdtVariable $v 'TaskSequenceName' (Get-RdtVariable $v 'TaskSequenceID')
        TaskSequenceId  = Get-RdtVariable $v 'TaskSequenceID'
        Model           = Get-RdtVariable $v 'Model'
        EngineVersion   = $script:RdtVersion
        OperatingSystem = $OperatingSystem
        DriverModel     = Get-RdtDriverModel $v
        DriversUsed     = @((Get-RdtVariable $v 'RdtDriversUsed') -split ';' | Where-Object { $_ })
        DriverPackUsed  = Get-RdtVariable $v 'RdtDriverPackUsed'
        Profile         = $ProfileName
        Result          = if ($Succeeded) { 'Success' } else { 'Failed' }
        ExitCode        = if ($ExitCode) { $ExitCode } else { $null }
        Message         = Hide-RdtSecrets $Message
        Started         = Get-RdtVariable $v 'RdtStarted'
        Finished        = $Finished.ToUniversalTime().ToString('u')
        ActiveSeconds   = [int](Get-RdtVariable $v 'RdtActiveSeconds' '0')
        TimingBreakdown = (Format-RdtTimingBreakdown -Steps $Steps -StepSeconds $seconds)
        Warnings        = [regex]::Matches($LogText, '(?m)^\S+ \S+ \[WARN\]').Count
        Errors          = [regex]::Matches($LogText, '(?m)^\S+ \S+ \[ERROR\]').Count
        Steps           = @(foreach ($s in $Steps) {
                [ordered]@{ Name = $s['Name']; Group = $s['Group']; Status = $s['Status']
                    Seconds = if ($seconds.Contains([string]$s['Key'])) { $seconds[[string]$s['Key']] } else { $null } } })
        Applications    = @(ConvertFrom-RdtApplicationResults (Get-RdtVariable $v 'RdtApplicationResults'))
        Compliance      = @(ConvertFrom-RdtComplianceResults (Get-RdtVariable $v 'RdtComplianceResults'))
        Network         = @($Network | ForEach-Object { [ordered]@{ Name = $_.Name; Address = $_.Address; Prefix = $_.Prefix
                    Dhcp = $_.Dhcp; Speed = $_.Speed; Gateway = $_.Gateway } })
    }
}

function Get-RdtCatalogName {
    <# The Name of a share catalog entry (Applications.xml, OperatingSystems.xml) by GUID, or $Default. #>
    param([string]$Path, [string]$Guid, [string]$Default = '')
    if (-not $Guid -or -not $Path) { return $Default }
    try {
        $doc = [xml](Get-Content -LiteralPath $Path -Raw -ErrorAction Stop)
        foreach ($node in @($doc.SelectNodes('//*[@guid]'))) {
            if ($node.GetAttribute('guid') -ieq $Guid) {
                $name = [string]$node.SelectSingleNode('Name')?.InnerText
                if ($name) { return $name }
            }
        }
    } catch { Write-Verbose "catalog ${Path}: $($_.Exception.Message)" }
    return $Default
}

function Get-RdtFinishBrowserCommand {
    <# Edge as a small InPrivate app window (no tabs, no address bar, the keyed URL kept out of the history); without Edge, the default browser. #>
    param([Parameter(Mandatory)][string]$Url, [string]$EdgePath)
    if ($EdgePath) {
        return [pscustomobject]@{ FilePath = $EdgePath; Arguments = @("--app=$Url", '--window-size=980,760', '--no-first-run', '--inprivate') }
    }
    [pscustomobject]@{ FilePath = $Url; Arguments = @() }
}

function Get-RdtFinishLaunchScript {
    <# Windows PowerShell that opens the finish page in the user's session, falling back to the default browser. #>
    param([Parameter(Mandatory)][string]$Url, [string]$EdgePath)
    $quote = { "'" + ([string]$args[0] -replace "'", "''") + "'" }
    $command = Get-RdtFinishBrowserCommand -Url $Url -EdgePath $EdgePath
    $start = "Start-Process -FilePath $(& $quote $command.FilePath)"
    if ($command.Arguments) { $start += " -ArgumentList $(@($command.Arguments | ForEach-Object { & $quote $_ }) -join ',')" }
    "try { $start -ErrorAction Stop } catch { Start-Process -FilePath $(& $quote $Url) }"
}

function Open-RdtFinishPage {
    <#
        Shows the finish page on the signed-in desktop of the full OS. The engine runs as SYSTEM in
        session 0 there, which has no desktop: a one-shot task for the Users group opens it in the
        user's session, like the progress screen, and is removed once it has run.
    #>
    param([Parameter(Mandatory)][string]$Url, [string]$LogPath)
    if ((Get-RdtCurrentPhase) -ne 'FullOS' -or -not (Get-Process -Name explorer -ErrorAction SilentlyContinue)) {
        Write-RdtLog -Message 'finish summary: no desktop, the page is not opened' -Path $LogPath
        return
    }
    $edge = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    $script = Get-RdtFinishLaunchScript -Url $Url -EdgePath $edge
    if ((Get-Process -Id $PID).SessionId -ne 0) { & ([scriptblock]::Create($script)); return }
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -EncodedCommand $encoded"
    $principal = New-ScheduledTaskPrincipal -GroupId 'S-1-5-32-545' -RunLevel Limited
    $before = (Get-Date).AddSeconds(-2)
    Register-ScheduledTask -TaskName $script:RdtFinishTask -Action $action -Principal $principal -Force -ErrorAction Stop `
        -Settings (New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries) | Out-Null
    try {
        Start-ScheduledTask -TaskName $script:RdtFinishTask -ErrorAction Stop
        # The launcher only starts the browser and ends; remove the task once it has run (at most 15 seconds).
        for ($i = 0; $i -lt 30; $i++) {
            Start-Sleep -Milliseconds 500
            $task = Get-ScheduledTask -TaskName $script:RdtFinishTask -ErrorAction Stop
            if ($task.State -ne 'Running' -and (Get-ScheduledTaskInfo -InputObject $task).LastRunTime -ge $before) { break }
        }
    } finally {
        Unregister-ScheduledTask -TaskName $script:RdtFinishTask -Confirm:$false -ErrorAction SilentlyContinue
    }
}

function Send-RdtFinishSummary {
    <#
        At the end of a deployment, success or failure: posts the summary and the log (its last
        2 MB) to EventService's /events/summary with EventToken, then opens the page the server
        returns. Best effort, like monitoring: a summary never fails a deployment. Legacy reporting
        (no EventToken) has no finish screen. A success whose FinishAction restarts or shuts down the
        PC (within 30 seconds) opens no page; the summary is still on the server's History page.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [switch]$Succeeded, [string]$Message, [string]$LogText)
    if ($Context.Simulate) { return }
    $v = $Context.Variables
    $token = Get-RdtReportToken $v
    $site = Get-RdtSiteAgent (Get-RdtVariable $v 'DEPLOYROOT')
    if (-not $token -and -not $site) { return }
    try {
        $service = if ($token) { Get-RdtEventService -Variables $v -LogPath $Context.LogPath }
        if (-not $service -and -not $site) { return }
        $log = if ($PSBoundParameters.ContainsKey('LogText')) { $LogText }
            elseif ($Context.LogPath -and (Test-Path -LiteralPath $Context.LogPath)) { [string](Get-Content -LiteralPath $Context.LogPath -Raw) } else { '' }
        $root = Get-RdtVariable $v 'DEPLOYROOT'
        $os = if ($root) { Get-RdtCatalogName -Path (Get-RdtCatalogFile $v 'OperatingSystems.xml') -Guid (Get-RdtVariable $v 'OSGUID') }
        if (-not $os -and (Get-RdtCurrentPhase) -eq 'FullOS') { $os = [string](Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue).Caption }
        $bundle = @(foreach ($id in (Split-RdtApplicationProfiles (Get-RdtVariable $v 'ApplicationProfile'))) {
            if ($root) { Get-RdtCatalogName -Path (Get-RdtCatalogFile $v 'Applications.xml') -Guid $id -Default $id }
            else { $id }
        }) -join ', '
        $steps = if ($Context.ContainsKey('ProgressSteps')) { @($Context.ProgressSteps) } else { @() }
        $summary = New-RdtFinishSummary -Variables $v -Steps $steps -Succeeded:$Succeeded -ExitCode $Context.ExitCode -Message $Message `
            -LogText $log -OperatingSystem $os -ProfileName $bundle -Network @(Get-RdtNetworkStatus)
        # The server knows a second try of the same summary by it.
        $summary.SubmissionId = [guid]::NewGuid().ToString('N')
        if ($Context['Failure']) {
            foreach ($field in 'Source', 'Code', 'Cause', 'Action') { $summary["Error$field"] = [string]$Context.Failure[$field] }
        }
        $skippedAfterError = @((Get-RdtVariable $v 'RdtSkippedAfterError') -split "`n" | Where-Object { $_ })
        if ($skippedAfterError) { $summary.SkippedAfterError = $skippedAfterError }
        if (Test-RdtYes $v 'RdtCanFinish') { $summary.CanFinish = $true }
        $hardware = Get-RdtHardwareInventory -Variables $v -LogPath $Context.LogPath
        if ($hardware) { $summary.Hardware = $hardware }
        if ($summary.TimingBreakdown) {
            Write-RdtLog -Message "timing breakdown: $($summary.TimingBreakdown)" -Path $Context.LogPath
        }
        # Counted on the whole log above; only its tail is sent.
        if ($log.Length -gt 2MB) { $log = $log.Substring($log.Length - 2MB) }
        if ($site) {
            $answer = Send-RdtSiteReport -Site $site -Kind summary -Body @{ summary = $summary; log = $log } -TimeoutSeconds 60
            if ($Succeeded) { Complete-RdtSiteDeployment -Variables $v }
            if ($answer.Status -eq 202) { Write-RdtLog -Message 'finish summary: kept by the rdt-anywhere agent until the master answers' -Path $Context.LogPath; return }
            if ($answer.Status -ne 200) { throw "the rdt-anywhere agent did not take it $($answer.Error)" }
            $reply = $answer.Body
            # The page is on the master's web server. Without its address, only the server's History page shows it.
            if (-not $service) { Write-RdtLog -Message 'finish summary sent by way of the rdt-anywhere agent' -Path $Context.LogPath; return }
        } else {
        $body = [Text.Encoding]::UTF8.GetBytes((@{ summary = $summary; log = $log } | ConvertTo-Json -Depth 6 -Compress))
        # The logs of a successful deployment are gone from the PC by now: a server that restarts just then must not cost them.
        for ($try = 1; ; $try++) {
            try {
                $reply = Invoke-RestMethod -Method Post -Uri "$service/events/summary" -Headers @{ Authorization = "Bearer $token" } `
                    -ContentType 'application/json; charset=utf-8' -Body $body -MaximumRedirection 0 -TimeoutSec 30 -ErrorAction Stop
                break
            } catch {
                $status = [int]($_.Exception.PSObject.Properties['Response']?.Value?.StatusCode ?? 0)
                if ($try -ge 3 -or ($status -and $status -lt 500)) { throw }
                Write-RdtLog -Message "finish summary: $($_.Exception.Message), trying again in 10 s" -Level WARN -Path $Context.LogPath
                Start-Sleep -Seconds 10
            }
        }
        }
        if ([string]$reply.url -notmatch '^/finish/[0-9a-f]{32}\?k=[0-9a-f]{64}$') { throw 'the server sent no finish page address' }
        Write-RdtLog -Message "finish summary sent, kept on the server for $($reply.days) days" -Path $Context.LogPath
        if ($Succeeded -and (Get-RdtFinishCommand -FinishAction (Get-RdtVariable $v 'FinishAction'))) {
            Write-RdtLog -Message "finish summary: FinishAction $(Get-RdtVariable $v 'FinishAction') ends the session, the page is not opened (see Monitoring)" -Path $Context.LogPath
        } else {
            Open-RdtFinishPage -Url "$service$($reply.url)" -LogPath $Context.LogPath
        }
    } catch {
        Write-RdtLog -Message "finish summary: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    }
}

function Add-RdtCleanupStep {
    <# The cleanup after a successful deployment, as the running last step on the progress screen (Complete-RdtFinish runs it). #>
    param([Parameter(Mandatory)][hashtable]$Context)
    if (-not $Context.ContainsKey('ProgressSteps')) { Write-RdtProgress -Context $Context }
    if (-not $Context.ContainsKey('ProgressSteps')) { return }
    $Context.ProgressSteps.Add([ordered]@{ Key = 'cleanup'; Name = 'Clean up'; Group = ''; Kind = 'cleanup'; Status = 'pending' })
    Write-RdtProgress -Context $Context -Key 'cleanup' -Status running
}

function Wait-RdtProgressClosed {
    <# The finish page must not open behind the topmost progress screen: waits (15 seconds at most) until it has closed. #>
    for ($i = 0; $i -lt 30; $i++) {
        $open = @(Get-CimInstance Win32_Process -Filter "Name='pwsh.exe'" -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandLine -like '*Show-RdtProgress.ps1*' })
        if (-not $open.Count) { return }
        Start-Sleep -Milliseconds 500
    }
}

function Complete-RdtFinish {
    <#
        The end of a successful deployment. With -CleanUp the cleanup runs as the last progress step
        (Add-RdtCleanupStep put it on screen), the screen steps aside, and only then the summary goes to the
        server and its page opens. FinishAction and the task that removes the RDT folder follow the summary:
        they would cut its upload or its page short. Nothing is written to the PC after the cleanup: the log is
        read before it, and only a kept log (KeepDeploymentLogs) is written to after. Returns the kept log, or ''.
    #>
    param([Parameter(Mandatory)]$Result, [switch]$CleanUp)
    $context = $Result.PSObject.Properties['FinishContext']?.Value
    $logPath = [string]$Result.PSObject.Properties['LogPath']?.Value
    if (-not $CleanUp) {
        if ($context) { Send-RdtFinishSummary -Context $context -Succeeded }
        return ''
    }
    $step = if ($context -and $context.ContainsKey('ProgressSteps')) { $context.ProgressSteps | Where-Object { $_.Key -eq 'cleanup' } | Select-Object -First 1 }
    # The screen reads its file twice a second: it shows the step before the cleanup removes the file.
    if ($step) { Start-Sleep -Milliseconds 1500 }
    $log = if ($logPath -and (Test-Path -LiteralPath $logPath)) { [string](Get-Content -LiteralPath $logPath -Raw) } else { '' }
    $kept = ''
    try {
        $kept = Complete-RdtDeployment -LogPath $logPath -Variables $Result.Variables -Deferred
        if ($step) {
            # A file outside MININT (a start on the desktop) goes too: the screen closes once its file is gone.
            if ($env:RDT_PROGRESS) { Remove-Item -LiteralPath $env:RDT_PROGRESS -Force -ErrorAction SilentlyContinue }
            Wait-RdtProgressClosed
            $step.Status = 'done'
            Update-RdtFinishRecord -Context $context -Key 'cleanup' -Status done
        }
        if ($context) {
            $context.LogPath = $kept
            Send-RdtFinishSummary -Context $context -Succeeded -LogText $log
        }
    } finally {
        Start-RdtFinalCleanup -Variables $Result.Variables
    }
    $kept
}

function Copy-RdtPhaseLog {
    <# Appends WinPE's log (on its RAM disk, gone at the restart) to the target's log, which the next phase continues. #>
    param([string]$LogPath, [Parameter(Mandatory)][string]$TargetRoot)
    if (-not $LogPath -or $LogPath -notmatch '^X:' -or -not (Test-Path -LiteralPath $LogPath -PathType Leaf)) { return }
    $target = "$($TargetRoot.TrimEnd('\'))\MININT\SMSOSD\OSDLOGS\RDT.log"
    try {
        New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force | Out-Null
        Add-Content -LiteralPath $target -Value (Get-Content -LiteralPath $LogPath -Raw) -Encoding utf8 -NoNewline -ErrorAction Stop
    } catch {
        Write-RdtLog -Message "cannot carry the WinPE log to ${target}: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}
