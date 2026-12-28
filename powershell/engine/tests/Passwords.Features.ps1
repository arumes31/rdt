# Passwords on request on the main share: asking the server, its refusals, and answer files.
$pwModule = Get-Module Rdt
$pwDir = New-TempDir
$share = Join-Path $pwDir 'share'
try {
    Write-TestFile (Join-Path $share 'Control/CustomSettings.ini') "[Settings]`nPriority=Default`n[Default]`nEventService=https://127.0.0.1:9`nHighPerformancePowerPlan=NO`nDefenderStagingExclusions=NO`nEventToken=event-token-1`nAdminPassword=`nTaskSequenceID=W11`nSkipWizard=YES`nOSDComputerName=PC-1`n"
    Write-TestFile (Join-Path $share 'Control/W11/TS.xml') '<sequence name="W11"><step name="Name" type="SMS_TaskSequence_SetVariableAction"><defaultVarList><variable name="VariableName">Seen</variable><variable name="VariableValue">%AdminPassword%</variable></defaultVarList><action>x</action></step></sequence>'
    $answerFile = Join-Path $share 'Control/W11/Unattend.xml'
    Write-TestFile $answerFile '<unattend><AdministratorPassword><Value></Value></AdministratorPassword></unattend>'
    Write-TestFile (Join-Path $share 'Control/Machines.xml') '<machines><machine guid="{A}"><SerialNumber>S-1</SerialNumber><variables><variable name="BDEPin"></variable></variables></machine></machines>'

    Assert-True ($null -eq (& $pwModule { param($r) Get-RdtPasswordStore $r } $share)) 'without the marker the passwords are in the files'
    Write-TestFile (Join-Path $share 'Control/PasswordStore.json') '{"version":1,"id":"00000000000000000000000000000000","files":["control/customsettings.ini","control/w11/unattend.xml","control/machines.xml"]}'
    Assert-Equal 'a0be5ccc5300039f22da49f5bab6d84e00d9749ec99ae205ed0bc1c92911f357' (& $pwModule { Get-RdtDeploymentToken -Key 'local key' -Purpose 'screen' -Deployment '{1}' }) 'the proof of a deployment is the one the server expects'

    # The server, replaced inside the module.
    $real = & $pwModule { ${function:Send-RdtServerPost} }
    & $pwModule {
        $script:pwAsked = [Collections.Generic.List[object]]::new()
        $script:pwStatus = [Collections.Generic.Queue[int]]::new()
        function script:Send-RdtServerPost { param($Uri, $Token, $Body, $TimeoutSeconds) $null = $TimeoutSeconds
            $script:pwAsked.Add(@{ Uri = $Uri; Token = $Token; Body = $Body.Clone() })
            $status = if ($script:pwStatus.Count) { $script:pwStatus.Dequeue() } else { 200 }
            if ($status -ne 200) { return [pscustomobject]@{ Status = $status; Body = $null; Error = $(if ($status) { '' } else { 'no route' }) } }
            $secrets = if ($Body.ContainsKey('answer')) { , [pscustomobject]@{ section = 'answer:Control/W11/Unattend.xml'; name = '0/1'; value = 'Example-3' } }
            else { [pscustomobject]@{ section = 'Default'; name = 'AdminPassword'; value = 'Example-1' }, [pscustomobject]@{ section = 'machine:{A}'; name = 'BDEPin'; value = '24680' } }
            [pscustomobject]@{ Status = 200; Error = ''; Body = [pscustomobject]@{ secrets = @($secrets) } }
        }
        function script:Get-RdtGatherData { @{ SerialNumber = 'S-1'; UUID = 'U-1'; MacAddress001 = '02:00:00:00:00:01'; Architecture = 'x64' } }
    }
    $log = Join-Path $pwDir 'run/rdt.log'
    $done = Start-RdtDeployment -Share $share -Phase FullOS -LogPath $log -TargetRoot (Join-Path $pwDir 'target')
    Assert-Equal 'Example-1|24680' "$($done.Variables['Seen'])|$($done.Variables['BDEPin'])" 'the deployment has the passwords of the rules and of its machine record'
    $asked = @(& $pwModule { $script:pwAsked })
    Assert-Equal 'https://127.0.0.1:9/events/passwords' $asked[0].Uri 'the PC asks the server named in the rules'
    Assert-Equal 'S-1|U-1|02:00:00:00:00:01' "$($asked[0].Body.serialNumber)|$($asked[0].Body.uuid)|$($asked[0].Body.macAddresses -join ',')" 'the PC says which one it is'
    Assert-True ($asked[0].Token -notmatch 'event-token-1' -and $asked[0].Body.deployment -eq $done.Variables['LTIGUID']) 'the token itself does not travel, and the proof is for this deployment'
    Assert-Equal 'Control/W11/Unattend.xml' $asked[1].Body.answer 'the answer file of the sequence is asked for before the first step'
    Assert-True (-not (Select-String -LiteralPath $log -Pattern 'Example-1|24680|Example-3' -Quiet)) 'no password is in the log'

    $copy = Join-Path $pwDir 'copy.xml'
    Copy-Item -LiteralPath $answerFile -Destination $copy
    & $pwModule { param($s, $c, $v) Restore-RdtAnswerFile -Source $s -Path $c -Variables $v -LogPath '' } $answerFile $copy $done.Variables
    Assert-Contains (Get-Content -LiteralPath $copy -Raw) '<Value>Example-3</Value>' 'the PC''s own copy of the answer file is complete'
    Assert-Equal 2 (& $pwModule { $script:pwAsked.Count }) 'the passwords of an answer file are asked for once'
    Assert-True (-not (Get-Content -LiteralPath $answerFile -Raw).Contains('Example-3')) 'the share stays without passwords'

    # Refusals and silence.
    $ask = { param($answers, $v)
        & $pwModule { param($a) $script:pwAsked.Clear(); $script:pwStatus.Clear(); foreach ($s in $a) { $script:pwStatus.Enqueue($s) } } $answers
        try { $null = & $pwModule { param($x) Invoke-RdtServerRequest -Variables $x -Purpose p -Path '/x' -Body @{} -What 'The passwords' -Attempts 3 -DelaySeconds 0 } $v; '' } catch { $_.Exception.Message } }
    $known = @{ EventService = 'https://rdt.example.com'; EventToken = 't'; LTIGUID = '{1}' }
    Assert-Equal '' (& $ask @(0, 503) $known) 'a server that is back after a moment is no failure'
    Assert-Contains (& $ask @(0, 0, 0) $known) 'does not answer: no route' 'a silent server is named with the reason'
    Assert-Contains (& $ask @(401) $known) 'RDT_EVENT_TOKEN' 'a wrong token says which setting is wrong'
    Assert-Equal 1 (& $pwModule { $script:pwAsked.Count }) 'a refusal is not asked again'
    # A PC with a token of its own sends that one, and gets a new one when the server has forgotten it.
    $realRequest = & $pwModule { ${function:Request-RdtReportToken} }
    try {
        & $pwModule { function script:Request-RdtReportToken { param($Context) $Context.Variables['RdtReportToken'] = 'own-2'; $true } }
        $owner = $known + @{ RdtReportToken = 'own-1'; RdtReportProofToken = 'p' }
        Assert-Equal '' (& $ask @(401, 200) $owner) 'a forgotten token is renewed once'
        Assert-Equal 'own-1|own-2' ((& $pwModule { $script:pwAsked.Token }) -join '|') 'the PC proves itself with its own token'
        Assert-Contains (& $ask @(401, 401) $owner) 'RDT_EVENT_TOKEN' 'a second refusal ends it'
    } finally { & $pwModule { param($f) Set-Item -Path function:script:Request-RdtReportToken -Value $f } $realRequest }
    Assert-Contains (& $ask @(410) $known) 'is over' 'a finished deployment gets nothing more'
    Assert-Contains (& $ask @() @{ LTIGUID = '{1}' }) 'no EventService and EventToken' 'missing rules are named'
    Assert-Contains (& $ask @() @{ EventService = 'http://rdt.example.com'; EventToken = 't'; LTIGUID = '{1}' }) 'only travel over HTTPS' 'passwords never travel over HTTP'
    Assert-Equal 0 (& $pwModule { $script:pwAsked.Count }) 'nothing is sent over HTTP'

    & $pwModule { $script:pwStatus.Clear(); 1..6 | ForEach-Object { $script:pwStatus.Enqueue(403) } }
    $stopped = try { $null = Start-RdtDeployment -Share $share -Phase FullOS -LogPath (Join-Path $pwDir 'run2/rdt.log') -TargetRoot (Join-Path $pwDir 'target'); '' } catch { $_.Exception.Message }
    Assert-Contains $stopped 'was not changed' 'without its passwords the deployment stops before the first step'
    & $pwModule { $script:pwAsked.Clear() }
    $null = Start-RdtDeployment -Share $share -Phase FullOS -Simulate -LogPath (Join-Path $pwDir 'run3/rdt.log')
    Assert-Equal 0 (& $pwModule { $script:pwAsked.Count }) 'a simulation asks for no passwords'

    & $pwModule { param($f) Set-Item -Path function:script:Send-RdtServerPost -Value $f } $real
    $silent = & $pwModule { Send-RdtServerPost -Uri 'http://127.0.0.1:9/x' -Token 't' -Body @{ a = 1 } -TimeoutSeconds 2 }
    Assert-True ($silent.Status -eq 0 -and $silent.Error) 'a server that is not there is no exception'
    $answers = & $pwModule {
        function script:Invoke-WebRequest { $null = $args; [pscustomobject]@{ StatusCode = $script:pwReply[0]; Content = $script:pwReply[1] } }
        try {
            foreach ($reply in @(200, '{"a":"x"}'), @(403, '{"error":"not for you"}'), @(204, ''), @(502, '<html>')) {
                $script:pwReply = $reply
                $got = Send-RdtServerPost -Uri 'http://127.0.0.1:9/x' -Token 't' -Body @{ a = 1 }
                "$($got.Status)=$($got.Error)"
            }
        } finally { Remove-Item function:Invoke-WebRequest }
    }
    Assert-Equal '200=|403=not for you|204=|502=' ($answers -join '|') 'an answer of the server comes back with its status and its reason, also without a body'
} finally {
    & $pwModule { $script:RdtAnswerPasswords.Clear() }
    # Get-RdtGatherData was replaced: load the real one again.
    & $pwModule { . (Join-Path $script:RdtEngineRoot 'Rdt/Gather.ps1') }
    Remove-Item -LiteralPath $pwDir -Recurse -Force -ErrorAction SilentlyContinue
}
