# Deployments from a site agent: what a sequence reads from the share, the wait for it, and the passwords.
$siteModule = Get-Module Rdt
$siteDir = New-TempDir
$main = Join-Path $siteDir 'main'
$share = Join-Path $siteDir 'site'
try {
    $sequence = @'
<sequence name="S"><group name="Install">
  <step name="Script" type="SMS_TaskSequence_RunCommandLineAction"><action>cmd /c "%SCRIPTROOT%\before.cmd"</action></step>
  <step name="Off" type="BDD_InstallApplication" disable="true"><defaultVarList><variable name="ApplicationGUID">{OFF}</variable></defaultVarList><action>x</action></step>
  <step name="Apply" type="BDD_InstallOS"><defaultVarList><variable name="OSGUID">{OS}</variable></defaultVarList><action>x</action></step>
  <step name="Drivers" type="BDD_InjectDrivers"><action>x</action></step>
  <step name="Next" type="SMS_TaskSequence_RunCommandLineAction"><action>cscript ZTINextPhase.wsf</action></step>
 </group>
 <group name="Restore"><condition><expression type="SMS_TaskSequence_VariableConditionExpression"><variable name="Variable">PHASE</variable><variable name="Operator">equals</variable><variable name="Value">STATERESTORE</variable></expression></condition>
  <step name="Apps" type="BDD_InstallApplication"><action>x</action></step>
  <step name="Never" type="BDD_InstallApplication"><condition><expression type="SMS_TaskSequence_VariableConditionExpression"><variable name="Variable">Kind</variable><variable name="Operator">equals</variable><variable name="Value">server</variable></expression></condition>
   <defaultVarList><variable name="ApplicationGUID">{SRV}</variable></defaultVarList><action>x</action></step>
 </group></sequence>
'@
    $applications = @'
<applications>
 <application guid="{A}" enable="True"><Name>A</Name><CommandLine>.\install.cmd</CommandLine><WorkingDirectory>.\Applications\A work</WorkingDirectory><Source>.\Applications\A</Source><Dependency>{D}</Dependency></application>
 <application guid="{D}" enable="True"><Name>D</Name><CommandLine>powershell -File "%DEPLOYROOT%\Applications\Shared Tools\run.ps1"</CommandLine><Source>.\Applications\D</Source><ContentPath>Extra\Fonts</ContentPath></application>
 <application guid="{OFF}" enable="True"><Name>Off</Name><CommandLine>x</CommandLine><Source>.\Applications\Off</Source></application>
 <application guid="{SRV}" enable="True"><Name>Server</Name><CommandLine>x</CommandLine><Source>.\Applications\Server</Source></application>
 <application guid="{OLD}" enable="True"><Name>Old</Name><CommandLine>x</CommandLine><Source>.\Applications\Old</Source><ReplacedBy>{A}</ReplacedBy><UninstallReplaced>True</UninstallReplaced><UninstallCommand>.\remove.cmd /S</UninstallCommand></application>
 <application guid="{OLDER}" enable="True"><Name>Older</Name><CommandLine>x</CommandLine><Source>.\Applications\Older</Source><ReplacedBy>{A}</ReplacedBy><UninstallReplaced>True</UninstallReplaced><UninstallCommand>msiexec /x x /qn</UninstallCommand></application>
</applications>
'@
    foreach ($root in $main, $share) {
        Write-TestFile (Join-Path $root 'Control/Applications.xml') $applications
        Write-TestFile (Join-Path $root 'Control/OperatingSystems.xml') '<oss><os guid="{OS}"><Name>W</Name><ImageFile>.\Operating Systems\W\install.wim</ImageFile><ImageIndex>1</ImageIndex></os></oss>'
        Write-TestFile (Join-Path $root 'DriverPacks/Lenovo/21AB/DriverPack.txt') 'pack'
        Write-TestFile (Join-Path $root 'Scripts/before.cmd') "copy `"$root\Applications\Certificates\root.cer`" C:\`r`ncall more.cmd"
        Write-TestFile (Join-Path $root 'Scripts/more.cmd') 'xcopy %DEPLOYROOT%\Packages\Fonts\* C:\'
    }
    $side = '<WIM><IMAGE INDEX="1"><DISPLAYNAME>Windows 11 Pro</DISPLAYNAME><WINDOWS><ARCH>9</ARCH></WINDOWS></IMAGE></WIM>'
    Write-TestFile (Join-Path $share 'Operating Systems/W/install.wim.rdt-image.xml') $side
    Write-TestFile (Join-Path $share '.rdt-agent/client.json') (@{ api = 1; site = 'Branch'; address = '127.0.0.1'; port = 9; fingerprint = 'a' * 64; key = 'local-key-123' } | ConvertTo-Json)

    # The image is known before it is there.
    $wim = Join-Path $share 'Operating Systems/W/install.wim'
    Assert-Equal 'Windows 11 Pro' (& $siteModule { param($p) (Get-RdtWimImageEditions -Path $p).Name } $wim) 'the wizard lists the editions of an image that is not at the site yet'
    Assert-Equal 'x64' (& $siteModule { param($p) Get-RdtWimImageArchitecture -Path $p -Index 1 } $wim) 'the architecture comes from the metadata'
    Assert-True (& $siteModule { param($p) Test-RdtImageFile $p } $wim) 'the checks accept an image the agent can fetch'
    Assert-True (-not (& $siteModule { param($p) Test-RdtImageFile $p } (Join-Path $main 'Operating Systems/W/install.wim'))) 'an image that is missing on the main share still fails the checks'

    # What the sequence reads.
    $vars = @{ DEPLOYROOT = $share; TaskSequenceID = 'S'; Make = 'LENOVO'; Model = '21ABCDEF'; Applications001 = '{A}'; Kind = 'client'; DriverPack = 'Lenovo\21AB'; Architecture = 'x64' }
    $content = & $siteModule { param($s, $v) Get-RdtSiteContent -Sequence ([xml]$s) -Variables (New-RdtVariableTable -Initial $v) } $sequence $vars
    Assert-Equal 'Operating Systems\W\install.wim' (($content.Required -replace '/', '\') -join '|') 'only the image is required: a missing application folder fails as on the main share'
    $optional = @($content.Optional -replace '/', '\')
    foreach ($path in 'Applications\A', 'Applications\A work', 'Applications\D', 'Extra\Fonts', 'Applications\Shared Tools', 'DriverPacks\Lenovo\21AB', 'Operating Systems\W\$OEM$', 'Operating Systems\W\install.wim.hash.json', 'Operating Systems\W\install.wim.pieces.json', 'Applications\Old') {
        Assert-True ($path -in $optional) "the build data includes $path"
    }
    Assert-True ('Applications\Certificates' -in $optional) 'content that a script of a step reads is included'
    Assert-True ('Packages\Fonts' -in $optional) 'content of a script that a script starts is included'
    Assert-True ('Applications\Off' -notin $optional -and 'Applications\Server' -notin $optional -and 'Applications\Older' -notin $optional) 'steps that cannot run fetch nothing'

    # Content that only shows when the steps are followed in order.
    $plan = { param($steps, $more) $x = [xml]"<sequence name='S'>$steps</sequence>"; $v = $vars + @{ OSVersion = 'WinPE' }; foreach ($k in @($more.Keys)) { $v[$k] = $more[$k] }
        $c = & $siteModule { param($s, $v) Get-RdtSiteContent -Sequence $s -Variables (New-RdtVariableTable -Initial $v) } $x $v; @($c.Required) + @($c.Optional) -join '|' }
    $run = 'SMS_TaskSequence_RunCommandLineAction'
    Assert-Equal 'Applications\Foo' (& $plan "<step name='a' type='$run' startIn='%DEPLOYROOT%\Applications\Foo'><action>setup.exe /s</action></step>" @{}) 'the folder a command starts in is fetched'
    Assert-Equal 'Applications\Foo' (& $plan "<step name='a' type='BDD_RunPowerShellAction'><defaultVarList><variable name='ScriptName'>x.ps1</variable><variable name='Parameters'>-Path &quot;%DEPLOYROOT%\Applications\Foo&quot;</variable></defaultVarList><action>x</action></step>" @{}) 'the parameters of a script are read'
    Assert-Equal 'Applications\Picked|DriverPacks\Lenovo\21AB|Wallpapers' ((& $plan "<step name='s' type='SMS_TaskSequence_SetVariableAction'><defaultVarList><variable name='VariableName'>Pick</variable><variable name='VariableValue'>Picked</variable></defaultVarList><action>x</action></step><step name='a' type='$run'><action>x &quot;%DEPLOYROOT%\Applications\%Pick%\i.cmd&quot; &quot;%DEPLOYROOT%\Wallpapers\*&quot; &quot;%DEPLOYROOT%\DriverPacks\Lenovo\21AB\*&quot;</action></step>" @{}).Split('|') | Sort-Object | Join-String -Separator '|') 'variables of earlier steps, own top folders and single driver packs are recognized'
    Assert-Equal 'Applications\Late' (& $plan "<step name='a' type='$run'><condition><expression type='SMS_TaskSequence_VariableConditionExpression'><variable name='Variable'>OSVersion</variable><variable name='Operator'>notEquals</variable><variable name='Value'>WinPE</variable></expression></condition><action>&quot;%DEPLOYROOT%\Applications\Late\x.cmd&quot;</action></step>" @{}) 'a step for the new Windows is not taken for one that never runs'
    $late = & $plan "<step name='a' type='BDD_InstallOS'><defaultVarList><variable name='OSGUID'>%Wanted%</variable></defaultVarList><action>x</action></step>" @{ OSGUID = '' }
    Assert-Equal '' $late 'an image that only shows later does not stop the deployment'
    Assert-Contains (& $plan "<step name='a' type='BDD_InstallOS'><defaultVarList><variable name='OSGUID'>{OS}</variable></defaultVarList><action>x</action></step>" @{ ProvisioningPackage = 'Packages\corp.ppkg' }) 'Packages\corp.ppkg' 'a provisioning package is fetched'
    $thrown = try { & $plan "<step name='Boot PE' type='$run'><action>cscript LTIApply.wsf /PE</action></step>" @{}; '' } catch { $_.Exception.Message }
    Assert-Contains $thrown 'Run this sequence from the main share' 'a capture that a site cannot do stops before the first step'

    # What is not released for the site has a reason a person understands, and a running deployment keeps its catalog.
    $file = { param($root, $id) & $siteModule { param($r, $i) Get-RdtCatalogFile @{ DEPLOYROOT = $r; LTIGUID = $i } 'Applications.xml' } $root $id }
    Assert-Equal (Join-Path $share 'Control\Applications.xml') (& $file $share '{RUN}') 'a deployment that has just begun reads the catalog of the site'
    # The name of the folder is the one of the agent (running.rs).
    $folder = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes('{RUN}'))).ToLowerInvariant().Substring(0, 32)
    $keptFile = Join-Path $share ".rdt-agent/running/$folder/Applications.xml"
    Write-TestFile $keptFile $applications
    Assert-Equal $keptFile (& $file $share '{RUN}').Replace('/', [IO.Path]::DirectorySeparatorChar).Replace('\', [IO.Path]::DirectorySeparatorChar) 'a running deployment reads the catalog it began with'
    Assert-Equal (Join-Path $share 'Control\Applications.xml') (& $file $share '{OTHER}') 'another deployment does not'
    Assert-Equal (Join-Path $main 'Control\Applications.xml') (& $file $main '{RUN}') 'the main share has one catalog'
    $queue = & $siteModule { param($x) (Get-RdtApplicationQueue -Variables @{ ApplicationGUID = '{GONE}' } -Catalog ([xml]$x)).Skipped } $applications
    Assert-Contains $queue "not released for the site 'Branch'" 'an application the site does not get says so'
    $thrown = try { Start-RdtDeployment -Share $share -TaskSequenceId 'HQ' -Phase FullOS -Simulate -SkipGather -LogPath (Join-Path $siteDir 'hq.log'); '' } catch { $_.Exception.Message }
    Assert-Contains $thrown "task sequence 'HQ' not released for the site 'Branch'. Ask an administrator" 'a sequence the site does not get says so'

    # Share paths in scripts.
    $find = { param($text) (& $siteModule { param($t) @(Get-RdtTextContentPaths -Text $t -Root '\\10.20.0.2\Deploy$') -join '|' } $text) }
    Assert-Equal 'Applications\Tool' (& $find 'msiexec /i \\10.20.0.2\Deploy$\Applications\Tool\x64\a.msi /qn') 'the agent''s own address is recognized'
    Assert-Equal 'Applications\My Tool' (& $find '$f = "$share\Applications\My Tool\a.msi"') 'a content folder behind a script variable is recognized'
    Assert-Equal 'Applications\Tool' (& $find 'Join-Path $root ''Applications/Tool/a.msi''') 'forward slashes are recognized'
    Assert-Equal '' (& $find 'copy \\other\Applications$\x C:\ & dir C:\Windows') 'other places are left alone'
    Assert-Equal '' (& $find '"%DEPLOYROOT%\Applications\%AppName%\a.msi" $x = "$share\Applications"') 'a name from a variable, or all applications, is not fetched'

    # Passwords go back to where they were, and never over a value.
    $ini = ConvertFrom-RdtIniText "[Default]`nAdminPassword=`nEventToken=own`n[PC]`nBDEPin=`n"
    & $siteModule { param($i) Merge-RdtSiteSecrets -Ini $i -Secrets @(
            [pscustomobject]@{ section = 'default'; name = 'AdminPassword'; value = 'Example-1' }, [pscustomobject]@{ section = 'Default'; name = 'EventToken'; value = 'x' },
            [pscustomobject]@{ section = 'PC'; name = 'BDEPin'; value = '1234' }, [pscustomobject]@{ section = 'Gone'; name = 'A'; value = 'b' }) } $ini
    Assert-Equal 'Example-1|own|1234' "$($ini.Sections['Default']['AdminPassword'])|$($ini.Sections['Default']['EventToken'])|$($ini.Sections['PC']['BDEPin'])" 'passwords return to their section'
    $record = [pscustomobject]@{ Guid = '{1}'; Variables = [ordered]@{ AdminPassword = '' } }
    & $siteModule { param($r) Merge-RdtSiteMachineSecrets -Record $r -Secrets @([pscustomobject]@{ section = 'machine:{1}'; name = 'AdminPassword'; value = 'Example-2' }) } $record
    Assert-Equal 'Example-2' $record.Variables['AdminPassword'] 'a machine record gets its password back'

    $answer = '<unattend xmlns="urn:x"><AutoLogon><Password><Value></Value><PlainText>true</PlainText></Password></AutoLogon><AdministratorPassword><Value></Value></AdministratorPassword><Credentials><Password></Password></Credentials></unattend>'
    $restored = [xml](& $siteModule { param($t) Restore-RdtAnswerSecrets -Text $t -Secrets @([pscustomobject]@{ section = 'answer:x'; name = '0/3'; value = 'one' }, [pscustomobject]@{ section = 'answer:x'; name = '2/3'; value = 'a&b' }) } $answer)
    Assert-Equal 'one||a&b' "$($restored.unattend.AutoLogon.Password.Value)|$($restored.unattend.AdministratorPassword.Value)|$($restored.unattend.Credentials.Password)" 'passwords of an answer file return to their places'
    $thrown = try { & $siteModule { param($t) Restore-RdtAnswerSecrets -Text $t -Secrets @([pscustomobject]@{ section = 'answer:x'; name = '0/4'; value = 'one' }) } $answer; '' } catch { $_.Exception.Message }
    Assert-Contains $thrown 'changed on the server' 'passwords of another version of the answer file are not put into wrong places'
    $boot = Join-Path $siteDir 'Bootstrap.ini'
    Write-TestFile $boot "[Settings]`nPriority=Default`n[Default]`nEventToken=`nUserPassword=agent`n"
    $more = & $siteModule { param($p) Get-RdtSiteBootstrap -Path $p -Secrets @([pscustomobject]@{ section = 'bootstrap:Default'; name = 'EventToken'; value = 'token-1' }) } $boot
    Assert-Equal 'token-1|agent' "$($more['EventToken'])|$($more['UserPassword'])" 'passwords of Bootstrap.ini return, and the account of the agent stays'

    Assert-Equal 'a0be5ccc5300039f22da49f5bab6d84e00d9749ec99ae205ed0bc1c92911f357' (& $siteModule { Get-RdtScreenToken -Key 'local key' -Deployment '{1}' }) 'the token of the screen is the one the agent expects'
    Assert-Equal '3.0 of 10.0 GB, 80 MB/s, 2 min left' (& $siteModule { Format-RdtSiteProgress ([pscustomobject]@{ state = 'running'; done_bytes = 3GB; total_bytes = 10GB; bytes_per_second = 80MB; seconds_left = 100 }) }) 'the screen shows amount, speed and time left'
    Assert-Equal 'Waiting for the master' (& $siteModule { Format-RdtSiteProgress ([pscustomobject]@{ state = 'waiting'; done_bytes = 0; total_bytes = 0; bytes_per_second = 0; seconds_left = 0 }) }) 'the screen says what it waits for'
    $row = & $siteModule { Get-RdtProgressDisplayRows -Rows @([pscustomobject]@{ Name = 'P'; Status = 'running'; Group = ''; Items = @(); Percent = 30; Note = '3 of 10 GB' }) }
    Assert-Equal "3 of 10 GB $([char]0x00B7) 30%" $row.Note 'the download shows on the line of its step'

    # The wait, with the agent replaced inside the module.
    $real = & $siteModule { ${function:Invoke-RdtSiteRequest} }
    & $siteModule {
        $script:siteCalls = [Collections.Generic.List[object]]::new()
        $script:siteAnswers = [Collections.Generic.Queue[object]]::new()
        function script:Invoke-RdtSiteRequest { param($Site, $Method = 'GET', $Path, $Body, $TimeoutSeconds)
            $script:siteCalls.Add(@{ Method = $Method; Path = $Path; Body = $Body; Limit = $TimeoutSeconds; Site = $Site })
            if ($Path -notlike '/prepare*') { return [pscustomobject]@{ Status = 202; Body = $null; Error = '' } }
            if ($script:siteAnswers.Count) { $script:siteAnswers.Dequeue() } else { [pscustomobject]@{ Status = 200; Error = ''; Body = [pscustomobject]@{ state = 'ready'; message = ''; total_bytes = 1GB; done_bytes = 1GB; download_bytes = 1GB; bytes_per_second = 0; seconds_left = 0; age_seconds = 0 } } }
        }
    }
    $answer = { param($status, $state, $message) [pscustomobject]@{ Status = $status; Error = ''; Body = [pscustomobject]@{ state = $state; message = $message; total_bytes = 1GB; done_bytes = 0; download_bytes = 1GB; bytes_per_second = 0; seconds_left = 0; age_seconds = 0; error = $message } } }
    $wait = { param($answers)
        & $siteModule { param($list) $script:siteCalls.Clear(); $script:siteAnswers.Clear(); foreach ($a in $list) { $script:siteAnswers.Enqueue($a) } } $answers
        & $siteModule { Wait-RdtSitePreparation -Site 'x' -Request @{ deployment = '{1}'; paths = @('a') } -PollMilliseconds 1 -SilentSeconds 1 }
    }
    Assert-Equal '' (& $wait @((& $answer 200 'running' ''), (& $answer 404 '' ''), (& $answer 200 'running' ''))) 'the preparation ends when everything is there'
    Assert-Equal 2 @(& $siteModule { $script:siteCalls } | Where-Object { $_.Method -eq 'POST' }).Count 'an agent that restarted is asked again with the list'
    Assert-Equal 'disk too small' (& $wait @(, (& $answer 200 'failed' 'disk too small'))) 'the reason of a failure is passed on'
    Assert-Contains (& $wait @(, (& $answer 401 '' 'wrong key'))) 'wrong key' 'a refusal ends the wait at once'

    # Who may look: the site's agent, or the main server when it takes reports. Never without either.
    $access = { param($v) & $siteModule { param($x) Get-RdtScreenAccess -Variables (New-RdtVariableTable -Initial $x) } $v }
    $atSite = & $access @{ DEPLOYROOT = $share; LTIGUID = '{1}' }
    Assert-Equal 'https://127.0.0.1:9/screen?deployment=%7B1%7D&control=1' $atSite.Uri 'the screen of a PC at a site goes to its agent'
    Assert-True ($atSite.Token -and -not (ConvertTo-Json $atSite).Contains('local-key-123')) 'the progress screen never gets the key of the agent'
    $atMain = & $access @{ DEPLOYROOT = $main; LTIGUID = '{1}'; EventToken = 'event-token-1'; EventService = 'https://rdt.example.com'; ScreenView = 'VIEW' }
    Assert-Equal 'https://rdt.example.com/events/screen?deployment=%7B1%7D&control=0' $atMain.Uri 'the screen of a PC of the main share goes to EventService, here to look only'
    Assert-True (-not (ConvertTo-Json $atMain).Contains('event-token-1')) 'the progress screen never gets the event token'
    Assert-True ($null -eq (& $access @{ DEPLOYROOT = $main; LTIGUID = '{1}' })) 'without EventService there is no screen view on the main share'
    Assert-True ($null -eq (& $access @{ DEPLOYROOT = $share; LTIGUID = '{1}'; ScreenView = 'NO' })) 'ScreenView=NO turns it off'

    # The picture. A locked or missing desktop refuses it, which the page explains.
    if ($IsWindows) {
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        & $siteModule { Initialize-RdtScreenView }
        # Only its size: the picture shows whoever runs the tests.
        $picture = [byte[]]::new(0); $refused = ''
        try { $picture = [RdtScreenView]::Capture(640, 55) } catch { $refused = $_.Exception.GetBaseException().Message }
        Write-Host "      screen picture: $($picture.Length) bytes $refused"
        # Windows ignores inputs of another size without an error.
        Assert-Equal $(if ([IntPtr]::Size -eq 8) { 40 } else { 28 }) ([RdtScreenView]::InputSize) 'mouse and keyboard have the size Windows expects'
        Assert-True ($refused -or ($picture.Length -gt 100 -and $picture[0] -eq 0xFF -and $picture[1] -eq 0xD8)) 'the screen is a JPEG, or its refusal is an error the loop handles'
    }

    # The step: before the sequence, with a retry, and nothing at all on the main share.
    $log = Join-Path $siteDir 'rdt.log'
    $newContext = { param($root) @{ Simulate = $false; LogPath = $log; Phase = 'WinPE'; StepNumber = 0; TotalSteps = 5; SequenceDoc = [xml]$sequence; TaskSequence = 'x'
            Completed = [Collections.Generic.HashSet[string]]::new(); Variables = (& $siteModule { param($v) New-RdtVariableTable -Initial $v } ($vars + @{ LTIGUID = '{RUN}' })) } }
    $context = & $newContext
    [void](& $wait @((& $answer 200 'failed' 'no line')))
    & $siteModule { param($a) $script:siteCalls.Clear(); $script:siteAnswers.Clear(); $script:siteAnswers.Enqueue($a) } (& $answer 200 'failed' 'no line')
    $asked = @{ Count = 0 }
    & $siteModule { param($c, $n) Invoke-RdtSitePreparation -Context $c -Choose { $n.Count++; 'Retry' } } $context $asked
    Assert-Equal 1 $asked.Count 'a failure asks the technician'
    Assert-True ('Control\S' -in (& $siteModule { $script:siteCalls } | Where-Object { $_.Path -eq '/prepare' -and $_.Body } | Select-Object -First 1).Body.optional) 'the agent keeps the folder of the sequence for this deployment'
    Assert-Equal 'prepare=done' "$($context.ProgressSteps[0].Key)=$($context.ProgressSteps[0].Status)" 'the preparation is the first step on the screen'
    Assert-True (@(& $siteModule { $script:siteCalls } | Where-Object { $_.Path -eq '/reports' }).Count -ge 1) 'monitoring goes by way of the agent, without an EventService'

    & $siteModule { param($a) $script:siteCalls.Clear(); $script:siteAnswers.Clear(); $script:siteAnswers.Enqueue($a) } (& $answer 200 'failed' 'no line')
    $thrown = try { & $siteModule { param($c) Invoke-RdtSitePreparation -Context $c -Choose { 'Cancel' } } (& $newContext); '' } catch { $_.Exception.Message }
    Assert-Contains $thrown 'was not changed' 'giving up stops the deployment before the first step'
    Assert-True (@(& $siteModule { $script:siteCalls } | Where-Object { $_.Method -eq 'DELETE' }).Count -eq 1) 'giving up is told to the agent'

    $context = & $newContext
    $context.Variables['RdtSitePasswordMissing'] = 'YES'
    $thrown = try { & $siteModule { param($c) Invoke-RdtSitePreparation -Context $c -Choose { 'Cancel' } } $context; '' } catch { $_.Exception.Message }
    Assert-Contains $thrown 'administrator password' 'Windows is not installed without an administrator password when nobody can give one'

    $context = & $newContext
    $context.Variables['SkipWizard'] = 'YES'
    $asked = @{ Count = 0 }
    & $siteModule { param($a) $script:siteAnswers.Clear(); 1..9 | ForEach-Object { $script:siteAnswers.Enqueue($a) } } (& $answer 200 'failed' 'no line')
    $thrown = try { & $siteModule { param($c, $n) Invoke-RdtSitePreparation -Context $c -Choose { $n.Count++; 'Retry' } } $context $asked; '' } catch { $_.Exception.Message }
    Assert-Equal '3|True' "$($asked.Count)|$($thrown.Contains('was not changed'))" 'an unattended PC tries three times and then reports the failure'

    & $siteModule { $script:siteCalls.Clear(); $script:siteAnswers.Clear() }
    $context = & $newContext
    $context.Variables['DEPLOYROOT'] = $main
    & $siteModule { param($c) Invoke-RdtSitePreparation -Context $c; Confirm-RdtSiteContent -Context $c -Handler 'application' } $context
    Assert-Equal 0 (& $siteModule { $script:siteCalls.Count }) 'the main share needs no preparation'
    Assert-True (-not $context.ContainsKey('ProgressSteps')) 'the main share shows no extra step'

    Assert-True (-not (Get-Content -LiteralPath $log -Raw).Contains('local-key-123')) 'the key of the agent is not in the log'
    & $siteModule { param($f) Set-Item -Path function:script:Invoke-RdtSiteRequest -Value $f } $real
    $silent = & $siteModule { param($r) Invoke-RdtSiteRequest -Site (Get-RdtSiteAgent $r) -Path '/prepare' -TimeoutSeconds 2 } $share
    Assert-True ($silent.Status -eq 0 -and $silent.Error) 'an agent that does not answer is no exception'
} finally {
    & $siteModule { $script:RdtSites.Clear() }
    Remove-Item -LiteralPath $siteDir -Recurse -Force -ErrorAction SilentlyContinue
}
