# Parallel application downloads and peer caching. The peers of these tests listen on 127.0.0.1 only: no firewall rule, no other PC.
$pcModule = Get-Module Rdt
$pcRoot = New-TempDir
$pcNodes = [Collections.Generic.List[object]]::new()
try {
    Write-Host "`n-- Peer caching --"
    & $pcModule { Initialize-RdtPeerCache }
    # A folder as the server lists it: 1 MB pieces over files of odd sizes, an empty one among them.
    $source = Join-Path $pcRoot 'share\Pack'
    $random = [Random]::new(7)
    $files = @(foreach ($f in @('a.bin', 3000000), @('sub\b.bin', 10), @('sub\empty', 0), @('z.bin', 5000001)) {
            $bytes = [byte[]]::new($f[1]); $random.NextBytes($bytes)
            $path = Join-Path $source $f[0]; [void](New-Item -ItemType Directory -Force (Split-Path $path)); [IO.File]::WriteAllBytes($path, $bytes)
            @{ path = $f[0]; size = $f[1]; modified = 1700000000000 }
        })
    $all = [byte[]]@($files | ForEach-Object { [IO.File]::ReadAllBytes((Join-Path $source $_.path)) } | ForEach-Object { $_ })
    $hash = { param([byte[]]$b) [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($b)).ToLowerInvariant() }
    $pieces = @(for ($at = 0; $at -lt $all.Length; $at += 1MB) { & $hash $all[$at..([Math]::Min($at + 1MB, $all.Length) - 1)] })
    $list = @{ sha256 = & $hash $all; size = $all.Length; pieceSize = 1MB; pieces = $pieces; files = $files }
    Write-TestFile (Join-Path $source 'rdt-files.json') ($list | ConvertTo-Json -Depth 4)
    $read = { & $pcModule { param($p) Read-RdtPeerContent $p } $source }
    $node = { param($targets = @(), $uploads = 4, $rate = 0)
        $n = [RdtPeerNode]::new([Net.IPAddress]::Loopback, 0, [Net.IPEndPoint[]]@($targets), $uploads, $rate); $pcNodes.Add($n); $n }
    $same = { param($folder) -not @($files | Where-Object { (Get-FileHash (Join-Path $folder $_.path)).Hash -ne (Get-FileHash (Join-Path $source $_.path)).Hash }).Count }
    $at = { param($n) [Net.IPEndPoint]::new([Net.IPAddress]::Loopback, $n.Port) }

    $first = & $node
    $one = & $read
    $result = $first.Fetch($one, $source, (Join-Path $pcRoot 'one'), 2, $null, $null)
    Assert-Equal "|0|$($all.Length)" "$($result.Error)|$($result.FromPeers)|$($result.FromShare)" 'without another PC everything comes from the share'
    Assert-True (& $same (Join-Path $pcRoot 'one')) 'the files are the same'
    Assert-Equal ([datetime]'2023-11-14T22:13:20Z').ToUniversalTime() (Get-Item (Join-Path $pcRoot 'one\a.bin')).LastWriteTimeUtc 'and have their time'

    $second = & $node @(& $at $first)
    $shown = @{ Done = 0L }
    $result = $second.Fetch((& $read), (Join-Path $pcRoot 'nowhere'), (Join-Path $pcRoot 'two'), 0, [Action[long, long]] { param($done, $total) $shown.Done = $done }, $null)
    Assert-Equal "|$($all.Length)|0|1" "$($result.Error)|$($result.FromPeers)|$($result.FromShare)|$($result.Peers)" 'a second PC fetches all of it from the first, without the share'
    Assert-True (& $same (Join-Path $pcRoot 'two')) 'its files are the same too'
    Assert-True ($first.Uploaded -eq $all.Length) 'the first PC counts what it sent'

    # Three start at the same time: together they read far less from the share than three copies.
    $trio = @(1..3 | ForEach-Object { & $node })
    $delay = [RdtPeerNode].GetField('ShareDelay', 'NonPublic, Static')
    $delay.SetValue($null, 300)
    $jobs = foreach ($i in 0..2) {
        $others = [Net.IPEndPoint[]]@(0..2 | Where-Object { $_ -ne $i } | ForEach-Object { & $at $trio[$_] })
        # Ask the others directly: broadcasts do not reach 127.0.0.1.
        $trio[$i].GetType().GetField('targets', 'NonPublic, Instance').SetValue($trio[$i], $others)
        $shell = [powershell]::Create().AddScript({ param($n, $c, $s, $t) $n.Fetch($c, $s, $t, 1, $null, $null) }).AddArgument($trio[$i]).AddArgument((& $read)).AddArgument($source).AddArgument((Join-Path $pcRoot "trio$i"))
        @{ Shell = $shell; Handle = $shell.BeginInvoke() }
    }
    $results = @(foreach ($job in $jobs) { $job.Shell.EndInvoke($job.Handle); $job.Shell.Dispose() })
    $delay.SetValue($null, 0)
    $fromShare = ($results | Measure-Object FromShare -Sum).Sum
    Assert-True (-not ($results.Error -join '') -and -not @(0..2 | Where-Object { -not (& $same (Join-Path $pcRoot "trio$_")) }).Count) 'three PCs that start together all get everything'
    Assert-True ($fromShare -lt 2 * $all.Length) "and read less than two copies from the share ($([Math]::Round($fromShare / $all.Length, 2)) copies)"

    # A PC that offers damaged data: found by the hash of the piece, and nothing of it is used.
    $bad = & $node
    $wrong = & $read
    $null = $bad.Fetch($wrong, $source, (Join-Path $pcRoot 'bad'), 2, $null, $null)
    foreach ($f in 'a.bin', 'z.bin') { $p = Join-Path $pcRoot "bad\$f"; $b = [IO.File]::ReadAllBytes($p); for ($i = 0; $i -lt $b.Length; $i += 1000) { $b[$i] = $b[$i] -bxor 1 }; [IO.File]::WriteAllBytes($p, $b) }
    $victim = & $node @(& $at $bad)
    $result = $victim.Fetch((& $read), $source, (Join-Path $pcRoot 'victim'), 2, $null, $null)
    Assert-Equal "|0|True" "$($result.Error)|$($result.FromPeers)|$(& $same (Join-Path $pcRoot 'victim'))" 'damaged pieces of another PC are refused and come from the share'

    # Somebody who knows only the number that goes over the network, not the hash.
    $client = [Net.Sockets.TcpClient]::new('127.0.0.1', $first.Port); $client.ReceiveTimeout = 5000
    $stream = $client.GetStream()
    $number = [Security.Cryptography.SHA256]::HashData([Text.Encoding]::ASCII.GetBytes("rdt peer $($list.sha256)"))
    $request = [byte[]]@([Text.Encoding]::ASCII.GetBytes('RDT1') + 2 + $number + [byte[]]::new(4) + [byte[]]::new(16) + [byte[]]::new(32))
    $stream.Write($request, 0, $request.Length)
    $answer = try { $stream.ReadByte() } catch { -1 }
    $client.Dispose()
    Assert-Equal -1 $answer 'a request that is not signed with the hash of the share gets no answer'

    # The share holds something else than the server recorded.
    $changed = & $read
    $z = Join-Path $source 'z.bin'; $b = [IO.File]::ReadAllBytes($z); $keep = $b[5]; $b[5] = $b[5] -bxor 1; [IO.File]::WriteAllBytes($z, $b)
    $result = (& $node).Fetch($changed, $source, (Join-Path $pcRoot 'changed'), 1, $null, $null)
    Assert-Contains $result.Error 'other content than the server recorded' 'a changed file on the share is an error, not a wrong copy'
    $b[5] = $keep; [IO.File]::WriteAllBytes($z, $b)
    $result = (& $node).Fetch((& $read), $source, (Join-Path $pcRoot 'cancelled'), 1, $null, [Func[bool]] { $true })
    Assert-Equal 'cancelled' $result.Error 'a time limit of the step ends it'

    # Uploads: 2 MB/s for 8 MB take about four seconds.
    $slow = & $node @() 4 (2MB)
    $slowContent = & $read
    Assert-True $slowContent.Reuse((Join-Path $pcRoot 'one')) 'copies of an earlier phase are offered again'
    $slow.Offer($slowContent)
    $result = (& $node @(& $at $slow)).Fetch((& $read), 'nowhere', (Join-Path $pcRoot 'slow'), 0, $null, $null)
    Assert-True (-not $result.Error -and $result.Seconds -gt 2.5) "the upload limit holds ($([Math]::Round($result.Seconds, 1)) s)"
    $port = $slow.Port; $slow.Dispose()
    Assert-True (-not @(Get-NetTCPConnection -State Listen -LocalPort $port -ErrorAction Ignore | Where-Object OwningProcess -EQ $PID).Count) 'nothing listens after the end'


    # The same by way of the engine, with a node that is there already: starting one would open the firewall.
    $context = { param($n) @{ Variables = @{ DEPLOYROOT = (Join-Path $pcRoot 'share'); PeerCache = 'YES' }; Simulate = $false; LogPath = (Join-Path $pcRoot 'peer.log'); Phase = 'FullOS'; PeerNode = $n } }
    $delay.SetValue($null, 200)
    $c = & $context (& $node @(& $at $first))
    $copy = & $pcModule { param($c, $p, $d) Receive-RdtPeerContent -Context $c -Path $p -Drive $d } $c $source $pcRoot
    Assert-Equal "$(Join-Path $pcRoot "MININT\RDTPeer\$($one.Id)")|True" "$copy|$(& $same $copy)" 'the engine gets a driver pack from another PC'
    Assert-Contains (Get-Content (Join-Path $pcRoot 'peer.log') -Raw) 'GB from 1 other PC(s)' 'and logs where it came from'
    Assert-Equal '' (& $pcModule { param($c, $p, $d) Receive-RdtPeerContent -Context $c -Path $p -Drive $d -FreeAfter 1PB } $c $source $pcRoot) 'without room for a copy the share is used'
    Assert-Equal '' (& $pcModule { param($c, $p, $d) Receive-RdtPeerContent -Context $c -Path $p -Drive $d } $c (Join-Path $source 'z.bin') $pcRoot) 'and also without a list of pieces'
    $c = & $context (& $node)
    & $pcModule { param($c, $d) Resume-RdtPeerCache -Context $c -Drive $d } $c $pcRoot
    $result = (& $node @(& $at $c.PeerNode)).Fetch((& $read), 'nowhere', (Join-Path $pcRoot 'resumed'), 0, $null, $null)
    Assert-Equal "|$($all.Length)" "$($result.Error)|$($result.FromPeers)" 'after a restart a PC offers its copies again'
    $image = & $pcModule { param($c, $p) $list = "$p.pieces.json"; Set-Content -LiteralPath $list -Value '{}'; Test-RdtPeerImage $c $p; $c.Variables.VerifyImage = 'YES'; Test-RdtPeerImage $c $p } $c (Join-Path $pcRoot 'install.wim')
    $wim = Join-Path $pcRoot 'install.wim'; Write-TestFile $wim 'image'
    $fallback = { param($hash) Write-TestFile "$wim.hash.json" (@{ sha256 = $hash; size = (Get-Item $wim).Length } | ConvertTo-Json); $c.Variables.VerifyImage = ''
        try { "[$(& $pcModule { param($c, $p, $d) Get-RdtPeerImage -Context $c -ImageFile $p -Drive $d } $c $wim $pcRoot)]" } catch { $_.Exception.Message } }
    Assert-Equal '[]' (& $fallback (Get-FileHash $wim).Hash) 'an image whose list of pieces cannot be used is applied from the share'
    Assert-Contains (& $fallback ('0' * 64)) 'is not the one whose hash was recorded' 'but not before its own hash was compared'
    Assert-Equal 'True|False' ($image -join '|') 'an image that comes in checked pieces is not read as a whole before, unless VerifyImage=YES'

    $catalogXml = [xml]'<applications><application guid="{F}"><Name>F</Name><Source>.\Pack</Source><CommandLine>f.exe</CommandLine></application><application guid="{G}"><Name>G</Name><Source>.\Pack</Source><CommandLine>g.exe</CommandLine></application></applications>'
    $c = & $context (& $node @(& $at $first)); $c.StepNumber = 1
    $c.SequenceDoc = [xml]'<sequence><step type="BDD_InstallApplication" name="x"><defaultVarList><variable name="ApplicationGUID"></variable></defaultVarList><action>x</action></step></sequence>'
    $c.Variables.Applications001 = '{F}'; $c.Variables.Applications002 = '{G}'
    $copy = & $pcModule { param($c, $doc, $disk)
        Start-RdtApplicationPreload -Context $c -Catalog $doc -Drive $disk
        $null = $c.Preload.Handle.AsyncWaitHandle.WaitOne(60000)
        Get-RdtPreloadedFolder -Context $c -Guid '{G}'
        $c.Preload.Shared.Items[1].Note
    } $c $catalogXml $pcRoot
    Assert-True ((& $same $copy[0]) -and (Test-Path (Join-Path $copy[0] 'rdt-files.json')) -and $copy[1] -match 'from 1 other PC') 'with PeerCache=YES the next applications are copied from other PCs too'
    & $pcModule { param($c) Stop-RdtApplicationPreload -Context $c } $c

    $delay.SetValue($null, 0)
    foreach ($path in '..\x', 'C:\x', '\x', 'a\..\..\x', 'a:b', '') {
        $broken = @{} + $list; $broken.files = @(@{ path = $path; size = $all.Length; modified = 1 })
        Write-TestFile (Join-Path $pcRoot 'broken\rdt-files.json') ($broken | ConvertTo-Json -Depth 4)
        Assert-True ($null -eq (& $pcModule { param($p) Read-RdtPeerContent $p } (Join-Path $pcRoot 'broken'))) "a list with the path '$path' is not used"
    }

    $rules = & $pcModule { @(Get-RdtPeerFirewallCommands -Action Add -Port 47110 -Program 'X:\pwsh.exe' | ForEach-Object { $_ -join ' ' }); (Get-RdtPeerFirewallCommands -Action Remove) -join ' ' }
    Assert-Equal 3 $rules.Count 'one rule for TCP, one for UDP, and one command that removes both'
    Assert-Contains $rules[0] 'program=X:\pwsh.exe protocol=TCP localport=47110 remoteip=localsubnet' 'the port opens for this program and the own network only'
    Assert-Equal 'advfirewall firewall delete rule name=RDT peer cache' $rules[2] 'the rule is removed by its name'
    Assert-Contains (& $pcModule { Get-RdtCleanupScript -TargetRoot 'C:' }) 'delete rule "name=RDT peer cache"' 'the final cleanup removes a rule that was left'
    Assert-Equal '10.20.3.255' "$(& $pcModule { Get-RdtBroadcastAddress '10.20.1.7' '255.255.252.0' })" 'questions go to the broadcast address of the network'
    $off = @{ Variables = @{}; Simulate = $false; LogPath = '' }
    Assert-Equal '|False' "$(& $pcModule { param($c, $p) Receive-RdtPeerContent -Context $c -Path $p -Drive 'C:' } $off $source)|$($off.ContainsKey('PeerNode'))" 'without PeerCache=YES nothing starts'

    Write-Host "`n-- Parallel application downloads --"
    $deploy = Join-Path $pcRoot 'Deploy'
    $app = { param($id, $command, $more = '', $source = ".\Applications\$id") "<application guid=`"{$id}`"><Name>$id</Name><Source>$source</Source><CommandLine>$([Security.SecurityElement]::Escape($command))</CommandLine>$more</application>" }
    foreach ($id in 'A', 'B', 'C', 'S', 'R', 'U') { Write-TestFile (Join-Path $deploy "Applications\$id\setup.cmd") '@echo off' }
    Write-TestFile (Join-Path $deploy 'Applications\S\run.cmd') 'call "%~dp0..\B\setup.cmd"'
    Write-TestFile (Join-Path $deploy 'Applications\S\start.cmd') 'call run.cmd'
    $catalogXml = [xml]"<applications>$(& $app 'A' '.\setup.cmd')$(& $app 'B' '.\setup.cmd /S' '<WorkingDirectory>.\Applications\B</WorkingDirectory>')$(& $app 'C' 'setup.cmd' '<WorkingDirectory>.\Applications\C</WorkingDirectory>')$(& $app 'S' '.\start.cmd')$(& $app 'R' '.\setup.cmd' '<RunFromShare>True</RunFromShare>')$(& $app 'U' '%DEPLOYROOT%\Applications\U\setup.cmd')</applications>"
    $needs = & $pcModule { param($doc, $root) foreach ($n in $doc.SelectNodes('//application')) { "$($n.guid)=$([bool](Get-RdtShareNeed -App $n -Root $root))" } } $catalogXml $deploy
    Assert-Equal '{A}=False,{B}=False,{C}=False,{S}=True,{R}=True,{U}=True' ($needs -join ',') 'an application that names the share, also in a script of a script, runs from the share'

    $step = { param($id) "<step type=`"BDD_InstallApplication`" name=`"$id`"><defaultVarList><variable name=`"ApplicationGUID`">{$id}</variable></defaultVarList><action>x</action></step>" }
    $sequence = [xml]"<sequence>$('A', 'B', 'R', 'C' | ForEach-Object { & $step $_ })</sequence>"
    $context = { @{ Variables = @{ DEPLOYROOT = $deploy; ApplicationPreload = 'YES' }; Simulate = $false; LogPath = (Join-Path $pcRoot 'preload.log'); Phase = 'FullOS'; SequenceDoc = $sequence; StepNumber = 1 } }
    $run = { param($c, $body) & $pcModule { param($c, $doc, $disk, $body) & $body $c $doc $disk } $c $catalogXml $pcRoot ($body.Ast.GetScriptBlock()) }
    $c = & $context
    $folders = & $pcModule { param($c, $doc, $disk)
        Start-RdtApplicationPreload -Context $c -Catalog $doc -Drive $disk
        $null = $c.Preload.Handle.AsyncWaitHandle.WaitOne(60000)
        foreach ($id in '{A}', '{B}', '{R}', '{C}') { Get-RdtPreloadedFolder -Context $c -Guid $id; if ($id -ne '{C}') { Complete-RdtPreloadedApplication -Context $c -Guid $id } }
        Stop-RdtApplicationPreload -Context $c -Keep
    } $c $catalogXml $pcRoot
    $store = Join-Path $pcRoot 'MININT\RDTApps'
    Assert-Equal "|$store\B||$store\C" ($folders -join '|') 'the first application and one that needs the share run from there, the others from their copy'
    Assert-Equal 'False|True' "$(Test-Path "$store\B")|$(Test-Path "$store\C\setup.cmd")" 'before a restart only copies that are still needed stay'

    $marked = (Get-Item "$store\C\.rdt-complete").LastWriteTimeUtc
    $c = & $context; $c.StepNumber = 4
    $again = & $pcModule { param($c, $doc, $disk)
        Start-RdtApplicationPreload -Context $c -Catalog $doc -Drive $disk
        $null = $c.Preload.Handle.AsyncWaitHandle.WaitOne(60000)
        Get-RdtPreloadedFolder -Context $c -Guid '{C}'
    } $c $catalogXml $pcRoot
    Assert-Equal "$store\C|True" "$again|$((Get-Item "$store\C\.rdt-complete").LastWriteTimeUtc -eq $marked)" 'after the restart the complete copy is used as it is'
    & $pcModule { param($c) Stop-RdtApplicationPreload -Context $c } $c
    Assert-True (-not (Test-Path $store)) 'at the end nothing stays'

    Write-TestFile (Join-Path $deploy 'Control\Applications.xml') $catalogXml.OuterXml
    $started = & $pcModule { param($root, $local)
        function Invoke-RdtInstallerProcess { param($StartInfo, $TimeoutSeconds) $script:pcStart = "$($StartInfo.Arguments)|$($StartInfo.WorkingDirectory)"; [pscustomobject]@{ ExitCode = 0; StandardOutput = ''; StandardError = ''; TimedOut = $false } }
        $null = Install-RdtApplication -Guid '{B}' -Context @{ Variables = @{ DEPLOYROOT = $root }; LogPath = ''; Simulate = $false } -LocalFolder $local
        $script:pcStart
    } $deploy 'C:\L\B'
    Assert-Equal '/d /c ""C:\L\B\setup.cmd" /S"|C:\L\B' $started 'command and working directory point into the copy'
    $c = & $context; $c.Variables.ApplicationPreload = ''
    & $pcModule { param($c, $doc, $disk) Start-RdtApplicationPreload -Context $c -Catalog $doc -Drive $disk } $c $catalogXml $pcRoot
    Assert-True (-not $c.ContainsKey('Preload') -and -not (Test-Path $store)) 'without ApplicationPreload=YES nothing is copied'
} finally {
    foreach ($n in $pcNodes) { $n.Dispose() }
    Remove-Item -LiteralPath $pcRoot -Recurse -Force -ErrorAction SilentlyContinue
}
