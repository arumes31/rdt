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
            (Get-Item -LiteralPath $path).LastWriteTimeUtc = [datetime]::UnixEpoch.AddMilliseconds(1700000000000)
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

    Assert-True (((Get-Item (Join-Path $pcRoot 'one\z.bin')).Attributes -band [IO.FileAttributes]::SparseFile) -or [IO.DriveInfo]::new($pcRoot).DriveFormat -ne 'NTFS') 'pieces written in any order do not make Windows fill the file with zeros first'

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

    # The same PC may have other content in order.
    $small = Join-Path $pcRoot 'share\Small'; Write-TestFile (Join-Path $small 's.bin') 'small'
    $smallBytes = [IO.File]::ReadAllBytes((Join-Path $small 's.bin')); $smallSha = & $hash $smallBytes
    $smallContent = { [RdtPeerContent]::new($smallSha, $smallBytes.Length, 1MB, [string[]]@($smallSha), [string[]]@('s.bin'), [long[]]@($smallBytes.Length), [long[]]@(1700000000000)) }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $null = $bad.Fetch((& $smallContent), $small, (Join-Path $pcRoot 'bad-small'), 1, $null, $null)
    $result = $victim.Fetch((& $smallContent), 'nowhere', (Join-Path $pcRoot 'victim-small'), 0, $null, [Func[bool]] { $clock.Elapsed.TotalSeconds -gt 20 })
    Assert-Equal "|$($smallBytes.Length)" "$($result.Error)|$($result.FromPeers)" 'a PC that failed with one content still serves another'

    # PCs that never finish an answer: one sends a byte now and then instead of a list, the other instead of a piece.
    if (-not ('RdtTestDrip' -as [type])) {
        Add-Type @'
using System; using System.IO; using System.Net; using System.Net.Sockets; using System.Threading;
public class RdtTestDrip : IDisposable {
    public int Port; TcpListener tcp; UdpClient udp; int behind;
    public RdtTestDrip(int behind) {
        this.behind = behind;
        for (int i = 0; ; i++) { Port = Random.Shared.Next(20000, 60000); tcp = new TcpListener(IPAddress.Loopback, Port); try { tcp.Start(); udp = new UdpClient(new IPEndPoint(IPAddress.Loopback, Port)); break; } catch (SocketException) { tcp.Stop(); if (i > 50) throw; } }
        Run(() => { while (true) { var from = new IPEndPoint(IPAddress.Any, 0); var b = udp.Receive(ref from); if (b[4] != (byte)(char)63) continue; b[4] = 33; b[37] = (byte)(Port >> 8); b[38] = (byte)Port; b[39] ^= 1; udp.Send(b, b.Length, from); } });
        Run(() => { while (true) { var client = tcp.AcceptTcpClient(); Run(() => One(client)); } });
    }
    static void Run(Action a) { new Thread(() => { try { a(); } catch (Exception) { } }) { IsBackground = true }.Start(); }
    void One(TcpClient client) {
        var s = client.GetStream(); var t = behind == 0 ? null : new TcpClient("127.0.0.1", behind).GetStream();
        while (true) {
            var ask = new byte[89]; s.ReadExactly(ask);
            if (t == null) { s.WriteByte(1); while (true) { s.WriteByte(0); Thread.Sleep(300); } }
            t.Write(ask); int state = t.ReadByte(); s.WriteByte((byte)state); if (state != 1) continue;
            var head = new byte[32]; t.ReadExactly(head); s.Write(head); var data = new byte[BitConverter.ToInt32(head, 0)]; t.ReadExactly(data);
            if (ask[4] == 1) s.Write(data); else foreach (var b in data) { s.WriteByte(b); Thread.Sleep(300); }
        }
    }
    public void Dispose() { tcp.Stop(); udp.Dispose(); }
}
'@
    }
    $limit = [RdtPeerNode].GetField('RequestLimit', 'NonPublic, Static')
    $slowShare = [RdtPeerNode].GetField('ShareDelay', 'NonPublic, Static')
    $drips = @([RdtTestDrip]::new($first.Port), [RdtTestDrip]::new(0), [RdtTestDrip]::new(0))
    try {
        $limit.SetValue($null, 3000); $slowShare.SetValue($null, 300)
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $result = (& $node @($drips | ForEach-Object { & $at $_ })).Fetch((& $read), $source, (Join-Path $pcRoot 'drip'), 2, $null, [Func[bool]] { $clock.Elapsed.TotalSeconds -gt 40 })
        Assert-Equal '|True' "$($result.Error)|$(& $same (Join-Path $pcRoot 'drip'))" 'PCs that never finish an answer do not stop a fetch'
        Assert-True ($clock.Elapsed.TotalSeconds -lt 20) "and nobody waits for them at the end ($([int]$clock.Elapsed.TotalSeconds) s)"
    } finally { $limit.SetValue($null, 30000); $slowShare.SetValue($null, 0); foreach ($d in $drips) { $d.Dispose() } }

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
    $b[5] = $keep; [IO.File]::WriteAllBytes($z, $b); (Get-Item $z).LastWriteTimeUtc = [datetime]::UnixEpoch.AddMilliseconds(1700000000000)
    # Slow enough that a busy PC asks before everything is there.
    $delay.SetValue($null, 500)
    $result = (& $node).Fetch((& $read), $source, (Join-Path $pcRoot 'cancelled'), 1, $null, [Func[bool]] { $true })
    $delay.SetValue($null, 0)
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
    # A driver that came after the list was made.
    $added = Join-Path $source 'nvme\stor.inf'; Write-TestFile $added 'new'
    $fetch = { & $pcModule { param($c, $p, $d) Receive-RdtPeerContent -Context $c -Path $p -Drive $d } $c $source $pcRoot }
    Assert-Equal '' (& $fetch) 'a folder with a file the list does not have comes from the share'
    Assert-Contains (Get-Content (Join-Path $pcRoot 'peer.log') -Raw) 'nvme\stor.inf changed after the server listed it' 'and the log names the file'
    Remove-Item -LiteralPath (Split-Path $added) -Recurse
    (Get-Item (Join-Path $source 'sub\b.bin')).LastWriteTimeUtc = [datetime]::UtcNow
    Assert-Equal '' (& $fetch) 'so does one with a file that was replaced'
    $atSite = & $pcModule { param($c, $p, $d) function Get-RdtSiteAgent { @{ Name = 'Example' } }; Receive-RdtPeerContent -Context $c -Path $p -Drive $d } $c $source $pcRoot
    Assert-True ([bool]$atSite) 'at a site the time is that of the download and does not count'
    (Get-Item (Join-Path $source 'sub\b.bin')).LastWriteTimeUtc = [datetime]::UnixEpoch.AddMilliseconds(1700000000000)
    $c = & $context (& $node)
    & $pcModule { param($c, $d) Resume-RdtPeerCache -Context $c -Drive $d } $c $pcRoot
    $result = (& $node @(& $at $c.PeerNode)).Fetch((& $read), 'nowhere', (Join-Path $pcRoot 'resumed'), 0, $null, $null)
    Assert-Equal "|$($all.Length)" "$($result.Error)|$($result.FromPeers)" 'after a restart a PC offers its copies again'
    # The check before the disk is erased. It reads the whole image unless the list of pieces is of this very image.
    $wim = Join-Path $pcRoot 'install.wim'; Write-TestFile $wim 'image'
    $noteList = { $f = Get-Item $wim; $h = (Get-FileHash $wim).Hash; Write-TestFile "$wim.pieces.json" (@{ sha256 = $h; size = $f.Length; pieceSize = 1MB; pieces = @($h)
                files = @(@{ path = 'install.wim'; size = $f.Length; modified = [long]($f.LastWriteTimeUtc - [datetime]::UnixEpoch).TotalMilliseconds }) } | ConvertTo-Json -Depth 4) }
    $noteHash = { param($hash = (Get-FileHash $wim).Hash) Write-TestFile "$wim.hash.json" (@{ sha256 = $hash; size = (Get-Item $wim).Length } | ConvertTo-Json) }
    $erase = { param($verify = '')
        $c.Variables.VerifyImage = $verify; $c.Variables.RdtVerifiedImage = ''; [void]$c.Remove('ImageCheckSkipped'); Remove-Item (Join-Path $pcRoot 'peer.log') -ErrorAction Ignore
        & $pcModule { param($c, $wim)
            function Get-RdtNextImage { $wim }
            function Get-RdtStepSafety { [pscustomobject]@{ Erases = $true; Handler = 'partition' } }
            function Write-RdtProgress { }
            function Send-RdtMonitorEvent { }
            try { Confirm-RdtImageFile -Context $c -Step $null } catch { return "refused: $($_.Exception.Message)" }
            if ((Get-Content -LiteralPath $c.LogPath -Raw) -match 'the image is intact') { 'read' } else { 'pieces' }
        } $c $wim }
    & $noteList; & $noteHash
    Assert-Equal 'pieces|read' "$(& $erase)|$(& $erase 'YES')" 'an image that comes in checked pieces is not read as a whole before, unless VerifyImage=YES'
    & $noteHash ('0' * 64)
    Assert-Contains (& $erase) 'refused: The image file' 'a replaced image is refused, although the job has renewed its list of pieces'
    & $noteHash; Write-TestFile $wim 'other'; (Get-Item $wim).LastWriteTimeUtc = [datetime]::UtcNow.AddMinutes(5)
    Assert-Contains (& $erase) 'refused: The image file' 'and also when the list still belongs to the old image'
    Write-TestFile "$wim.pieces.json" '{}'; & $noteHash
    Assert-Equal 'read' (& $erase) 'with a damaged list the whole image is read'
    & $noteList; $null = & $erase; Write-TestFile "$wim.pieces.json" '{}'
    $fallback = { param($hash) & $noteHash $hash
        try { "[$(& $pcModule { param($c, $p, $d) Get-RdtPeerImage -Context $c -ImageFile $p -Drive $d } $c $wim $pcRoot)]" } catch { $_.Exception.Message } }
    Assert-Equal '[]' (& $fallback (Get-FileHash $wim).Hash) 'an image whose list of pieces cannot be used is applied from the share'
    Assert-Contains (& $fallback ('0' * 64)) 'is not the one whose hash was recorded' 'but not before its own hash was compared'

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
    $ask = { param($port) $w = [Diagnostics.Stopwatch]::StartNew(); (& $node @([Net.IPEndPoint]::new([Net.IPAddress]::Loopback, $port))).Fetch((& $read), 'nowhere', (Join-Path $pcRoot 'asked'), 0, $null, [Func[bool]] { $w.Elapsed.TotalSeconds -gt 4 }).Error }
    Assert-Equal '' (& $ask $c.PeerNode.Port) 'other PCs get them from this one'
    & $pcModule { param($c) Stop-RdtApplicationPreload -Context $c } $c
    Assert-Equal 'cancelled' (& $ask $c.PeerNode.Port) 'a copy that was removed is no longer offered'
    # A site: the files have the time of their download.
    (Get-Item (Join-Path $source 'z.bin')).LastWriteTimeUtc = [datetime]::UtcNow
    $copy = & $pcModule { param($c, $doc, $disk)
        function Get-RdtSiteAgent { @{ Name = 'Example' } }
        Start-RdtApplicationPreload -Context $c -Catalog $doc -Drive $disk
        $null = $c.Preload.Handle.AsyncWaitHandle.WaitOne(60000)
        Get-RdtPreloadedFolder -Context $c -Guid '{G}'
        $c.Preload.Shared.Items[1].Note
    } $c $catalogXml $pcRoot
    Assert-True ((& $same $copy[0]) -and (Test-Path (Join-Path $copy[0] 'rdt-files.json')) -and $copy[1] -match 'from 1 other PC') 'applications of a site come from other PCs as well'
    Assert-Equal '' (& $ask $c.PeerNode.Port) 'and are offered to them'
    & $pcModule { param($c) Stop-RdtApplicationPreload -Context $c } $c
    (Get-Item (Join-Path $source 'z.bin')).LastWriteTimeUtc = [datetime]::UnixEpoch.AddMilliseconds(1700000000000)

    $delay.SetValue($null, 0)
    foreach ($path in '..\x', 'C:\x', '\x', 'a\..\..\x', 'a:b', '') {
        $broken = @{} + $list; $broken.files = @(@{ path = $path; size = $all.Length; modified = 1 })
        Write-TestFile (Join-Path $pcRoot 'broken\rdt-files.json') ($broken | ConvertTo-Json -Depth 4)
        Assert-True ($null -eq (& $pcModule { param($p) Read-RdtPeerContent $p } (Join-Path $pcRoot 'broken'))) "a list with the path '$path' is not used"
    }

    $order = & $pcModule {
        $script:pcOrder = @(); $c = @{ Variables = @{}; LogPath = '' }
        function Set-RdtPeerFirewall { param($Action) $script:pcOrder += $Action }
        function New-RdtPeerNode { $script:pcOrder += 'listen'; throw 'in use' }
        $null = Get-RdtPeerNode $c
        $script:pcOrder -join ','
    }
    Assert-Equal 'Remove,Add,listen,Remove' $order 'the firewall rule is there before the port opens, and goes when that fails'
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
