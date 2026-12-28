# Finish summary: the summary builder, the browser command and the upload. No network, no browser, no tasks.
$finishModule = Get-Module Rdt
$finishDir = New-TempDir
try {
    $vars = @{ LTIGUID = '{RUN-1}'; OSDComputerName = 'PC-7'; TaskSequenceName = 'Windows 11'; RdtStarted = '2026-12-18 09:00:00Z'
        RdtActiveSeconds = '1830'; RdtStepSeconds = '1/1=75 1/2=bad 2=3'; AdminPassword = 'Sup3rSecret!'; EventToken = 'evt-secret-1' }
    $steps = @(
        [ordered]@{ Key = '1/1'; Name = 'Format disk'; Group = 'Install'; Status = 'done' },
        [ordered]@{ Key = '1/2'; Name = 'Apply'; Group = 'Install'; Status = 'failed' },
        [ordered]@{ Key = '2'; Name = 'Apps'; Group = ''; Status = 'done' })
    # Applications reported in an earlier phase: the summary's steps (rebuilt after a restart) carry none.
    $appCtx = @{ Variables = $vars }
    & $finishModule { param($c)
        Update-RdtFinishRecord -Context $c -Items @([ordered]@{ Name = '7-Zip'; Status = 'running' }, [ordered]@{ Name = 'Bad'; Status = 'pending' })
        Update-RdtFinishRecord -Context $c -Items @([ordered]@{ Name = '7-Zip'; Status = 'done' }, [ordered]@{ Name = 'Bad'; Status = 'failed' }) } $appCtx
    $logText = "2026-12-18 09:00:00 [INFO] go`n2026-12-18 09:00:01 [WARN] w1`n2026-12-18 09:00:02 [ERROR] e1`n2026-12-18 09:00:03 [WARN] w2`n"
    $summary = & $finishModule { param($v, $s, $l) Register-RdtSecrets $v; New-RdtFinishSummary -Variables $v -Steps $s -ExitCode 5 -Message 'failed with Sup3rSecret!' -LogText $l -OperatingSystem 'Windows 11 Pro' -ProfileName 'Office' -Network @([pscustomobject]@{ Name = 'Ethernet'; Address = '10.0.0.5'; Prefix = 24; Dhcp = $true; Speed = 1e9; Gateway = '10.0.0.1' }) -Finished ([datetime]::new(2026, 12, 18, 9, 30, 0, [DateTimeKind]::Utc)) } $vars $steps $logText
    Assert-Equal 'Failed' $summary.Result 'a failed deployment reports Failed'
    Assert-Equal 'PC-7|Windows 11|Windows 11 Pro|Office|{RUN-1}' ("$($summary.ComputerName)|$($summary.TaskSequence)|$($summary.OperatingSystem)|$($summary.Profile)|$($summary.UniqueId)") 'summary names the computer, sequence, OS, profile and deployment'
    Assert-Equal '2026-12-18 09:30:00Z|1830|5' ("$($summary.Finished)|$($summary.ActiveSeconds)|$($summary.ExitCode)") 'summary carries the end time, deployment time and exit code'
    Assert-Equal '2|1' ("$($summary.Warnings)|$($summary.Errors)") 'warnings and errors are counted from the log'
    Assert-Equal '75||3' (($summary.Steps | ForEach-Object { $_.Seconds }) -join '|') 'each step carries its recorded duration'
    Assert-Equal '7-Zip=done Bad=failed' (($summary.Applications | ForEach-Object { "$($_.Name)=$($_.Status)" }) -join ' ') 'applications keep their latest result across a restart'
    Assert-Equal '10.0.0.5' $summary.Network[0].Address 'the network is in the summary'
    $json = $summary | ConvertTo-Json -Depth 6
    Assert-True (-not $json.Contains('Sup3rSecret!') -and -not $json.Contains('evt-secret-1')) 'the summary carries no passwords or tokens'
    $ok = & $finishModule { New-RdtFinishSummary -Variables @{} -Succeeded }
    Assert-True ($ok.Result -eq 'Success' -and $null -eq $ok.ExitCode -and $ok.Steps.Count -eq 0) 'a success without steps still builds'

    $ctx = @{ Variables = @{}; }
    & $finishModule { param($c) Update-RdtFinishRecord -Context $c -Key '3' -Status running; $c.StepStarted['3'] -= 4200; Update-RdtFinishRecord -Context $c -Key '3' -Status done } $ctx
    Assert-Equal '3=4' $ctx.Variables['RdtStepSeconds'] 'a finished step records its seconds'
    & $finishModule { param($c) Update-RdtFinishRecord -Context $c -Key '4' -Status done } $ctx
    Assert-Equal '3=4' $ctx.Variables['RdtStepSeconds'] 'a step never seen running records nothing'

    $url = 'https://rdt.example/finish/0123456789abcdef0123456789abcdef?k=' + ('a' * 64)
    $edge = & $finishModule { param($u) Get-RdtFinishBrowserCommand -Url $u -EdgePath 'C:\Edge\msedge.exe' } $url
    Assert-Equal "C:\Edge\msedge.exe|--app=$url|--window-size=980,760|--no-first-run|--inprivate" (@($edge.FilePath) + $edge.Arguments -join '|') 'Edge opens the page as a small InPrivate app window'
    $plain = & $finishModule { param($u) Get-RdtFinishBrowserCommand -Url $u } $url
    Assert-True ($plain.FilePath -eq $url -and $plain.Arguments.Count -eq 0) 'without Edge the default browser opens the page'
    $launch = & $finishModule { param($u) Get-RdtFinishLaunchScript -Url $u -EdgePath "C:\It's\msedge.exe" } $url
    $launchErrors = $null; [void][System.Management.Automation.Language.Parser]::ParseInput($launch, [ref]$null, [ref]$launchErrors)
    Assert-Equal 0 @($launchErrors).Count 'the launch script parses with a quote in the path'
    Assert-Contains $launch "-FilePath 'C:\It''s\msedge.exe' -ArgumentList '--app=$url','--window-size=980,760'" 'the launch script starts Edge with the page'
    Assert-Contains $launch "catch { Start-Process -FilePath '$url' }" 'the launch script falls back to the default browser'

    $apps = Join-Path $finishDir 'Control\Applications.xml'
    Write-TestFile $apps '<applications><application guid="{B1}"><Name>Office bundle</Name></application></applications>'
    Assert-Equal 'Office bundle' (& $finishModule { param($p) Get-RdtCatalogName -Path $p -Guid '{b1}' } $apps) 'a profile GUID resolves to its name'
    Assert-Equal '{C9}' (& $finishModule { param($p) Get-RdtCatalogName -Path $p -Guid '{C9}' -Default '{C9}' } $apps) 'an unknown GUID keeps its value'

    # Upload: Invoke-RestMethod and the page opener are replaced inside the module for this block.
    $log = Join-Path $finishDir 'rdt.log'
    Write-TestFile $log '2026-12-18 09:00:00 [INFO] go'
    $opener = & $finishModule { ${function:Open-RdtFinishPage} }
    & $finishModule {
        $script:finishCalls = [System.Collections.Generic.List[object]]::new()
        function script:Invoke-RestMethod { [CmdletBinding()] param($Method, $Uri, $Headers, $ContentType, $Body, $MaximumRedirection, $TimeoutSec)
            $script:finishCalls.Add(@{ Uri = $Uri; Auth = $Headers.Authorization; Body = [Text.Encoding]::UTF8.GetString($Body) })
            [pscustomobject]@{ url = $script:finishReply; days = 14 } }
        function script:Open-RdtFinishPage { param($Url, $LogPath) $script:finishCalls.Add(@{ Opened = $Url }) }
    }
    try {
        $send = { param($c, $reply) $script:finishReply = $reply; Send-RdtFinishSummary -Context $c -Succeeded; $script:finishCalls }
        $context = @{ Variables = @{ EventService = 'https://rdt.example/'; EventToken = 'tok'; OSDComputerName = 'PC-7' }; LogPath = $log; Simulate = $false; ExitCode = 0 }
        $reply = '/finish/0123456789abcdef0123456789abcdef?k=' + ('b' * 64)
        $calls = & $finishModule $send $context $reply
        Assert-Equal 2 $calls.Count 'the summary is posted, then its page opened'
        Assert-Equal 'https://rdt.example/events/summary|Bearer tok' ("$($calls[0].Uri)|$($calls[0].Auth)") 'the summary goes to EventService with the event token'
        $posted = $calls[0].Body | ConvertFrom-Json
        Assert-True ($posted.summary.ComputerName -eq 'PC-7' -and $posted.log.Contains('[INFO] go')) 'the upload carries the summary and the log'
        Assert-Equal ('https://rdt.example/finish/0123456789abcdef0123456789abcdef?k=' + ('b' * 64)) $calls[1].Opened 'the page opens from the EventService host'
        & $finishModule { $script:finishCalls.Clear() }
        $bigLog = Join-Path $finishDir 'big.log'
        Write-TestFile $bigLog ("2026-12-18 09:00:00 [WARN] early`n" + ('x' * 2MB) + "`n2026-12-18 09:00:01 [INFO] go")
        $context.LogPath = $bigLog
        $posted = (& $finishModule $send $context $reply)[0].Body | ConvertFrom-Json
        Assert-True ($posted.summary.Warnings -eq 1 -and $posted.log.Length -eq 2MB -and -not $posted.log.Contains('early')) 'warnings are counted on the whole log, only its tail is sent'
        $context.LogPath = $log
        # A server that restarts just then: the same summary again. What the server refuses is not sent again.
        & $finishModule { $script:finishCalls.Clear(); $script:finishTries = 0; $script:finishKeep = ${function:Invoke-RestMethod}
            function script:Start-Sleep { }
            function script:Invoke-RestMethod { param($Method, $Uri, $Headers, $ContentType, $Body, $MaximumRedirection, $TimeoutSec, $ErrorAction)
                $script:finishTries++
                if ($script:finishRefuse) { throw [Microsoft.PowerShell.Commands.HttpResponseException]::new('refused', [Net.Http.HttpResponseMessage]::new($script:finishRefuse)) }
                $script:finishCalls.Add(@{ Uri = $Uri; Body = [Text.Encoding]::UTF8.GetString($Body) })
                if ($script:finishTries -eq 1) { throw [Net.Http.HttpRequestException]::new('no connection') }
                if ($script:finishTries -eq 2) { throw [Microsoft.PowerShell.Commands.HttpResponseException]::new('restarting', [Net.Http.HttpResponseMessage]::new(503)) }
                [pscustomobject]@{ url = $script:finishReply; days = 14 } } }
        try {
            & $finishModule { $script:finishRefuse = 0 }
            $calls = @(& $finishModule $send $context $reply)
            Assert-True ($calls.Count -eq 4 -and $calls[3].Opened) 'a summary that did not get through is sent up to three times'
            Assert-True ($calls[0].Body -ceq $calls[2].Body -and ($calls[0].Body | ConvertFrom-Json).summary.SubmissionId -cmatch '^[0-9a-f]{32}$') 'each try is the same summary with the same ID'
            foreach ($case in @(400, 1), @(500, 3)) {
                & $finishModule { param($status) $script:finishRefuse = $status; $script:finishTries = 0 } $case[0]
                $null = & $finishModule $send $context $reply
                Assert-Equal $case[1] (& $finishModule { $script:finishTries }) "HTTP $($case[0]) ends after $($case[1])"
            }
        } finally { & $finishModule { Remove-Item -LiteralPath function:Start-Sleep; Set-Item function:script:Invoke-RestMethod $script:finishKeep } }
        & $finishModule { $script:finishCalls.Clear() }
        $calls = & $finishModule $send $context 'https://evil.example/x'
        Assert-Equal 1 @($calls).Count 'a reply that is no finish page address opens nothing'
        Assert-Contains (Get-Content -LiteralPath $log -Raw) '[WARN] finish summary: the server sent no finish page address' 'a failed summary is a warning'
        foreach ($action in 'REBOOT', 'SHUTDOWN') {
            & $finishModule { $script:finishCalls.Clear() }
            $context.Variables.FinishAction = $action
            $calls = & $finishModule $send $context $reply
            Assert-True (@($calls).Count -eq 1 -and @($calls)[0].Uri) "FinishAction $action uploads the summary but opens no page"
        }
        Assert-Contains (Get-Content -LiteralPath $log -Raw) 'FinishAction SHUTDOWN ends the session, the page is not opened' 'a skipped page is logged'
        & $finishModule { $script:finishCalls.Clear() }
        $failed = { param($c, $reply) $script:finishReply = $reply; Send-RdtFinishSummary -Context $c; $script:finishCalls }
        Assert-Equal 2 @(& $finishModule $failed $context $reply).Count 'a failed deployment opens its page whatever FinishAction says'
        $context.Variables.Remove('FinishAction')
        foreach ($case in @(@{ Simulate = $true; Service = 'https://rdt.example' }, @{ Simulate = $false; Service = 'http://rdt.example' })) {
            & $finishModule { $script:finishCalls.Clear() }
            $context.Simulate = $case.Simulate; $context.Variables.EventService = $case.Service
            $calls = & $finishModule $send $context '/finish/x'
            Assert-Equal 0 @($calls).Count "no upload when simulating or over plain HTTP ($($case.Service), simulate $($case.Simulate))"
        }
        $context.Simulate = $false; $context.Variables.Remove('EventToken')
        Assert-Equal 0 @(& $finishModule $send $context '/finish/x').Count 'legacy reporting without EventToken sends no summary'
    } finally {
        & $finishModule { param($o) Remove-Item function:Invoke-RestMethod; Set-Item function:script:Open-RdtFinishPage $o } $opener
    }

    # The defaults of a task are not to start on battery, and to end when a laptop is unplugged.
    $engineDir = Split-Path -Parent $PSScriptRoot
    foreach ($file in @(Get-ChildItem $engineDir -Filter *.ps1 -File) + @(Get-ChildItem (Join-Path $engineDir 'Rdt') -Filter *.ps1)) {
        $ast = [Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$null, [ref]$null)
        foreach ($call in $ast.FindAll({ param($n) $n -is [Management.Automation.Language.CommandAst] -and $n.GetCommandName() -eq 'Register-ScheduledTask' }, $true)) {
            Assert-Contains $call.Extent.Text '-Settings ' "$($file.Name): the task runs on battery too"
        }
        # $name?.Text is the variable "name?", which is never set: such a line fails for every PC. It is ${name}?.Text.
        $wrong = @($ast.FindAll({ param($n) $n -is [Management.Automation.Language.VariableExpressionAst] -and $n.VariablePath.UserPath -match '.\?$' }, $true) | ForEach-Object { "$($_.Extent.Text) in line $($_.Extent.StartLineNumber)" })
        Assert-Equal '' ($wrong -join ', ') "$($file.Name): no variable name takes a question mark along"
    }

    $sequence = Join-Path $finishDir 'ts.xml'
    Write-TestFile $sequence '<sequence name="Timed"><step type="SMS_TaskSequence_RunCommandLineAction" name="One"><action>cmd /c exit 0</action></step></sequence>'
    $run = Invoke-RdtTaskSequence -Path $sequence -LogPath (Join-Path $finishDir 'ts.log') -Simulate
    Assert-True ($run.Variables['RdtStarted'] -match '^\d{4}-\d\d-\d\d \d\d:\d\d:\d\dZ$') 'a deployment records its start time'
    Assert-True ($run.Variables['RdtStepSeconds'] -match '^1=\d+$') 'a deployment records each step''s duration'
    Assert-True ($run.FinishContext -is [hashtable] -and $run.FinishContext.ProgressSteps.Count -eq 1) 'a finished sequence hands its context to the finish, which sends the summary'

    # The cleanup shows as the last step before the summary; after it nothing is written to the PC.
    $finishLog = Join-Path $finishDir 'finish\RDT.log'
    Write-TestFile $finishLog '2026-12-20 09:00:00 [INFO] last step done'
    $finishProgress = Join-Path $finishDir 'finish\RDTProgress.json'
    $savedProgress = $env:RDT_PROGRESS; $env:RDT_PROGRESS = $finishProgress
    try {
        # A sequence whose finish cleans up ends on that running step, not on "complete".
        $env:RDT_CLEANUP = '1'
        $null = Invoke-RdtTaskSequence -Path $sequence -LogPath (Join-Path $finishDir 'ts-clean.log') -Simulate
        $screen = Get-Content -LiteralPath $finishProgress -Raw | ConvertFrom-Json
        Assert-Equal 'running|cleanup|running|Clean up' ("$($screen.State)|$($screen.Steps[-1].Key)|$($screen.Steps[-1].Status)|$($screen.Steps[-1].Name)") 'the cleanup shows as the running last step before the deployment shows as complete'
        Remove-Item Env:RDT_CLEANUP
        $order = & $finishModule {
            param($ts, $log, $progress)
            $calls = [System.Collections.Generic.List[string]]::new()
            function Start-RdtFinalCleanup { param($Variables) $calls.Add('final') }
            function Complete-RdtDeployment { param($LogPath, $Variables, [switch]$Deferred)
                if (-not $Deferred) { throw 'the summary must go before FinishAction' }
                $file = Get-Content -LiteralPath $progress -Raw | ConvertFrom-Json
                $calls.Add("cleanup:$($file.State):$(@($file.Steps | Where-Object Key -EQ 'cleanup').Status)")
                Remove-Item -LiteralPath (Split-Path -Parent $LogPath) -Recurse -Force; '' }
            function Send-RdtFinishSummary { param($Context, [switch]$Succeeded, $LogText)
                $calls.Add("summary:${Succeeded}:$($LogText.Contains('last step done')):[$($Context.LogPath)]:$($Context.ProgressSteps[-1].Status)") }
            $context = @{ Completed = [Collections.Generic.HashSet[string]]::new(); Variables = @{}; TaskSequence = $ts; LogPath = $log; Phase = 'FullOS' }
            Write-RdtProgress -Context $context -Key '1' -Status done
            Add-RdtCleanupStep -Context $context
            $result = [pscustomobject]@{ LogPath = $log; Variables = @{}; FinishContext = $context }
            $null = Complete-RdtFinish -Result $result -CleanUp
            $calls -join ' | '
        } $sequence $finishLog $finishProgress
    } finally { $env:RDT_PROGRESS = $savedProgress }
    Assert-Equal 'cleanup:running:running | summary:True:True:[]:done | final' $order 'the cleanup runs as the last step, then the summary with the log read before it, then FinishAction'
    Assert-True (-not (Test-Path -LiteralPath (Split-Path -Parent $finishLog))) 'nothing is written to the PC after the cleanup'

    # Without a path or RDT_PROGRESS no progress file is written, but the summary still sees finished steps.
    $savedProgress = $env:RDT_PROGRESS; $env:RDT_PROGRESS = $null
    try {
        $noFile = @{ Completed = [Collections.Generic.HashSet[string]]::new(); Variables = @{}; TaskSequence = $sequence; LogPath = '' }
        & $finishModule { param($c) Write-RdtProgress -Context $c -Key '1' -Status done } $noFile
        Assert-Equal 'done' $noFile.ProgressSteps[0].Status 'a finished step is done in the summary without a progress file'
    } finally { $env:RDT_PROGRESS = $savedProgress }

    # WinPE's log moves to the target only from WinPE's RAM disk.
    $target = Join-Path $finishDir 'target'
    & $finishModule { param($t) Copy-RdtPhaseLog -LogPath 'C:\Nowhere\RDT.log' -TargetRoot $t } $target
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $target 'MININT'))) 'a log outside X: stays where it is'
    if (-not (Get-PSDrive -Name X -ErrorAction SilentlyContinue)) {
        # X: stands in for the RAM disk: a log with its own name (-LogPath) still reaches the target at the handoff.
        $ramDisk = Join-Path $finishDir 'ramdisk'
        Write-TestFile (Join-Path $ramDisk 'custom.log') 'winpe line'
        & $finishModule { param($disk, $t, $root)
            function Start-RdtPhaseHandoff { @{} }
            function Set-RdtRestartPending { }
            function Get-RdtCurrentPhase { 'WinPE' }
            $null = New-PSDrive -Name X -PSProvider FileSystem -Root $disk
            try { $null = Complete-RdtPhase -Result @{ Variables = @{}; Completed = @(); RebootRequired = $true } -Phase WinPE -TaskSequence 'fixture' -DeployRoot $root -TargetRoot $t -LogPath 'X:\custom.log' }
            finally { Remove-PSDrive -Name X }
        } $ramDisk $target $finishDir
        Assert-Contains (Get-Content -LiteralPath (Join-Path $target 'MININT\SMSOSD\OSDLOGS\RDT.log') -Raw) 'winpe line' 'a WinPE log with its own file name is carried to the target'
    }
} finally {
    Remove-Item -LiteralPath $finishDir -Recurse -Force -ErrorAction SilentlyContinue
}
