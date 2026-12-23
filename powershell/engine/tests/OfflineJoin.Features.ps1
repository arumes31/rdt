# Offline domain join: fetched once before the disk is erased, written by djoin or by Windows Setup, and forgotten.
$ojModule = Get-Module Rdt
$ojDir = New-TempDir
$data = 'QUJD' * 20
$answers = @'
<unattend xmlns="urn:schemas-microsoft-com:unattend"><settings pass="specialize"><component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64"><ComputerName>PC-1</ComputerName></component><component name="Microsoft-Windows-UnattendedJoin" processorArchitecture="amd64"><Identification><JoinDomain>example.com</JoinDomain><Credentials><Password>Example-1</Password></Credentials></Identification></component></settings></unattend>
'@
try {
    $edit = { param($xml, $blob) & $ojModule { param($x, $b) Set-RdtOfflineJoinAnswer -Xml $x -AccountData $b } $xml $blob }
    $plain = & $edit $answers ''
    Assert-True ($plain -notmatch 'JoinDomain|Example-1|AccountData' -and $plain -match 'PC-1') 'after djoin the answer file names no domain and no account'
    $setup = [xml](& $edit $answers $data)
    $component = $setup.unattend.settings.component | Where-Object name -EQ 'Microsoft-Windows-UnattendedJoin'
    Assert-Equal $data $component.Identification.Provisioning.AccountData 'without djoin Windows Setup gets the join'
    Assert-True ($setup.OuterXml -notmatch 'JoinDomain|Example-1') 'Windows Setup joins with that data only'
    $bare = [xml](& $edit '<unattend xmlns="urn:schemas-microsoft-com:unattend"></unattend>' $data)
    Assert-Equal "specialize|$data" "$($bare.unattend.settings.pass)|$($bare.unattend.settings.component.Identification.Provisioning.AccountData)" 'an answer file without the component gets one'

    $target = Join-Path $ojDir 'target'
    $pe = Join-Path $ojDir 'pe'
    $command = { & $ojModule { param($t, $p) Get-RdtOfflineJoinCommand -Target $t -DataFile 'X:\f' -SystemRoot $p } $target $pe }
    Assert-True ($null -eq (& $command)) 'without djoin anywhere there is no command'
    Write-TestFile (Join-Path $target 'Windows/System32/djoin.exe') 'x'
    Assert-Equal "$target\Windows\System32\djoin.exe" (& $command).Program 'the new Windows lends its djoin'
    Assert-Equal "/requestODJ /loadfile X:\f /windowspath $target\Windows" ((& $command).Arguments -join ' ') 'djoin writes into the new Windows, never into the running one'
    Write-TestFile (Join-Path $pe 'System32/djoin.exe') 'x'
    Assert-Equal "$pe\System32\djoin.exe" (& $command).Program 'djoin of WinPE goes first'

    # The way through a deployment, with server and djoin replaced inside the module.
    $realPost = & $ojModule { ${function:Send-RdtServerPost} }
    $realPlan = & $ojModule { ${function:Invoke-RdtCommandPlan} }
    & $ojModule { param($d)
        $script:ojAsked = [Collections.Generic.List[object]]::new(); $script:ojData = $d; $script:ojExit = 0; $script:ojFile = ''; $script:ojStatus = 200
        function script:Send-RdtServerPost { param($Uri, $Token, $Body, $TimeoutSeconds) $null = $Token, $TimeoutSeconds
            $script:ojAsked.Add(@{ Uri = $Uri; Body = $Body.Clone() })
            [pscustomobject]@{ Status = $script:ojStatus; Error = $(if ($script:ojStatus -ne 200) { 'No offline domain join is prepared for PC-1' } else { '' }); Body = [pscustomobject]@{ data = $script:ojData; domain = 'example.com' } } }
        function script:Invoke-RdtCommandPlan { param($Commands, $Context, $StepName, $OnOutput) $null = $Context, $StepName, $OnOutput
            $script:ojFile = $Commands[0].Arguments[2]; $script:ojSeen = [IO.File]::ReadAllText($script:ojFile); $script:ojExit }
    } $data
    $log = Join-Path $ojDir 'oj.log'
    $vars = & $ojModule { param($v) New-RdtVariableTable -Initial $v } @{ OfflineDomainJoin = 'YES'; OSDComputerName = 'PC-1'; LTIGUID = '{1}'; EventService = 'https://rdt.example.com'; EventToken = 't'; UUID = 'U-1'; SerialNumber = 'S-1' }
    $fetch = { & $ojModule { param($v, $l) Initialize-RdtOfflineJoin -Variables $v -LogPath $l } $vars $log }
    & $fetch; & $fetch
    $asked = @(& $ojModule { $script:ojAsked })
    Assert-Equal 'https://rdt.example.com/events/offline-join|PC-1|take|U-1|S-1|1' "$($asked[0].Uri)|$($asked[0].Body.computer)|$($asked[0].Body.step)|$($asked[0].Body.pc)|$($asked.Count)" 'the PC takes its own join, once'
    Assert-Equal 'example.com' $vars['JoinDomain'] 'the domain is known for the later checks'
    $state = & $ojModule { param($v, $d) (ConvertTo-RdtStateVariables -Variables $v -Dir $d -PlainKey)['RdtOfflineJoinSecret'] } $vars (Join-Path $ojDir 'state')
    Assert-True ($state.StartsWith('rdt:aes256:')) 'the saved deployment state has it encrypted only'

    $context = @{ Variables = $vars; LogPath = $log; Simulate = $false }
    Assert-Equal 'joined' (& $ojModule { param($c, $t) Invoke-RdtOfflineJoin -Context $c -Target $t } $context $target) 'djoin did it'
    Assert-True ((& $ojModule { $script:ojSeen }) -ceq $data -and -not (Test-Path -LiteralPath (& $ojModule { $script:ojFile }))) 'djoin reads the data from a file that is gone afterwards'
    & $ojModule { $script:ojExit = 5 }
    Assert-Equal 'setup' (& $ojModule { param($c, $t) Invoke-RdtOfflineJoin -Context $c -Target $t } $context $target) 'a djoin that fails leaves it to Windows Setup'
    $file = Join-Path $ojDir 'Unattend.xml'
    Write-TestFile $file $answers
    & $ojModule { param($c, $f) Complete-RdtOfflineJoin -Context $c -Path $f -Mode setup } $context $file
    Assert-Contains (Get-Content -LiteralPath $file -Raw) "<AccountData>$data</AccountData>" 'the PC''s own answer file has the join'
    Assert-True ($vars['RdtOfflineJoinSecret'] -eq $data -and @(& $ojModule { $script:ojAsked })[-1].Body.step -eq 'take') 'until the image step is done the join stays for a repeat'
    & $ojModule { param($c) Close-RdtOfflineJoin -Context $c } $context
    [xml]$installs = '<sequence><group name="g"><step name="i" type="BDD_InstallOS"><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action></step></group></sequence>'
    [xml]$applications = '<sequence><step name="i" type="BDD_InstallOS" disable="true"><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action></step><step name="a"><action>cmd /c exit 0</action></step></sequence>'
    Assert-Equal 'True|False' ((& $ojModule { param($s) foreach ($x in $s) { Test-RdtWindowsInstall -Sequence $x -Variables @{} } } @($installs, $applications)) -join '|') 'only a sequence that installs Windows asks for a join'
    Assert-Equal '|done' "$($vars['RdtOfflineJoinSecret'])|$(@(& $ojModule { $script:ojAsked })[-1].Body.step)" 'the join is forgotten here and on the server'
    Assert-True (-not (Select-String -LiteralPath $log -Pattern $data -Quiet)) 'the join is not in the log'

    $why = { param($v) try { & $ojModule { param($x) Initialize-RdtOfflineJoin -Variables $x } (& $ojModule { param($x) New-RdtVariableTable -Initial $x } $v); '' } catch { $_.Exception.Message } }
    Assert-Contains (& $why @{ OfflineDomainJoin = 'YES' }) 'needs the computer name' 'a PC without a name stops before the disk is erased'
    & $ojModule { $script:ojStatus = 404 }
    Assert-Contains (& $why @{ OfflineDomainJoin = 'YES'; OSDComputerName = 'PC-1'; LTIGUID = '{1}'; EventService = 'https://rdt.example.com'; EventToken = 't' }) 'No offline domain join is prepared for PC-1' 'a missing join is named'
    & $ojModule { $script:ojAsked.Clear() }
    Assert-Equal '' (& $why @{ OSDComputerName = 'PC-1' }) 'without the rule nothing happens'
    Assert-Equal 0 (& $ojModule { $script:ojAsked.Count }) 'without the rule nobody is asked'

    $windows = Join-Path $ojDir 'os'
    Write-TestFile (Join-Path $windows 'Windows/Panther/unattend.xml') (Get-Content -LiteralPath $file -Raw)
    & $ojModule { param($t) Clear-RdtUnattendSecrets -TargetRoot $t } $windows
    Assert-True (-not (Get-Content -LiteralPath (Join-Path $windows 'Windows/Panther/unattend.xml') -Raw).Contains($data)) 'the cleanup removes the join from the answer files of Windows'
} finally {
    if (Get-Variable realPost -ErrorAction Ignore) { & $ojModule { param($p, $c) Set-Item -Path function:script:Send-RdtServerPost -Value $p; Set-Item -Path function:script:Invoke-RdtCommandPlan -Value $c } $realPost $realPlan }
    & $ojModule { Remove-RdtStateSecrets }
    Remove-Item -LiteralPath $ojDir -Recurse -Force -ErrorAction SilentlyContinue
}
