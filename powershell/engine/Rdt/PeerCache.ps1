# Peer caching (PeerCache=YES): PCs that deploy at the same time in one network fetch images, driver packs and
# applications from each other instead of every PC from the share. The exchange itself is PeerCache.cs, the hashes
# come from the job 'Hashes for peer caching' of the server (crates/rdt-ui/src/apps/content.rs).
#
# Why not the means of Windows: BITS peer caching was removed with Windows 7, BranchCache needs a Windows file server and
# is not in Windows PE, and Delivery Optimization only serves content its cloud service knows.
#
# Everything ends with the deployment: the sockets with the process, the firewall rule before each restart and at
# the end, the copies with MININT. Part of the Rdt module: dot-sourced by Rdt.psm1.

$script:RdtPeerRule = 'RDT peer cache'

function Get-RdtWholeNumber {
    <# A whole number of a rule, or $Default when it is empty or out of range (named in the log). #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Name, [int]$Default, [int]$Minimum, [int]$Maximum)
    $raw = Get-RdtVariable $Context.Variables $Name
    if (-not $raw) { return $Default }
    $value = 0
    if ([int]::TryParse($raw, [ref]$value) -and $value -ge $Minimum -and $value -le $Maximum) { return $value }
    Write-RdtLog -Message "$Name '$raw' is not a number from $Minimum to $Maximum, using $Default" -Level WARN -Path $Context.LogPath
    $Default
}

function Get-RdtPeerFirewallCommands {
    <# netsh, because Windows PE has no firewall cmdlets. Add opens one port for this program and the own network only. #>
    param([Parameter(Mandatory)][ValidateSet('Add', 'Remove')][string]$Action, [int]$Port, [string]$Program)
    if ($Action -eq 'Remove') { return , @('advfirewall', 'firewall', 'delete', 'rule', "name=$script:RdtPeerRule") }
    foreach ($protocol in 'TCP', 'UDP') {
        , @('advfirewall', 'firewall', 'add', 'rule', "name=$script:RdtPeerRule", 'dir=in', 'action=allow', "program=$Program",
            "protocol=$protocol", "localport=$Port", 'remoteip=localsubnet', 'profile=any')
    }
}

function Set-RdtPeerFirewall {
    param([Parameter(Mandatory)][string]$Action, [int]$Port, [string]$LogPath)
    foreach ($arguments in @(Get-RdtPeerFirewallCommands -Action $Action -Port $Port -Program (Get-Process -Id $PID).Path)) {
        & netsh.exe @arguments *> $null
        if ($LASTEXITCODE -and $Action -eq 'Add') { Write-RdtLog -Message "peer cache: no firewall rule (netsh exit $LASTEXITCODE): other PCs cannot fetch from this one" -Level WARN -Path $LogPath; return }
    }
}

function Get-RdtBroadcastAddress {
    <# The broadcast address of an IPv4 network. #>
    param([Parameter(Mandatory)][Net.IPAddress]$Address, [Parameter(Mandatory)][Net.IPAddress]$Mask)
    $a = $Address.GetAddressBytes(); $m = $Mask.GetAddressBytes()
    [Net.IPAddress]::new([byte[]]@(0..3 | ForEach-Object { $a[$_] -bor (255 - $m[$_]) }))
}

function Get-RdtPeerTargets {
    <# Where this PC asks for others: every network it is in. #>
    param([int]$Port)
    foreach ($card in [Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
        if ($card.OperationalStatus -ne 'Up' -or $card.NetworkInterfaceType -eq 'Loopback') { continue }
        foreach ($ip in $card.GetIPProperties().UnicastAddresses) {
            if ($ip.Address.AddressFamily -eq 'InterNetwork' -and $ip.IPv4Mask -and "$($ip.IPv4Mask)" -notin '0.0.0.0', '255.255.255.255') { [Net.IPEndPoint]::new((Get-RdtBroadcastAddress $ip.Address $ip.IPv4Mask), $Port) }
        }
    }
}

function Initialize-RdtPeerCache {
    if (-not ('RdtPeerNode' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'PeerCache.cs') -ErrorAction Stop }
}

function Read-RdtPeerContent {
    <# The list of pieces of a file or folder of the share, or $null without a usable one. #>
    param([Parameter(Mandatory)][string]$Path)
    $list = if (Test-Path -LiteralPath $Path -PathType Container) { Join-Path $Path 'rdt-files.json' } else { "$Path.pieces.json" }
    if (-not (Test-Path -LiteralPath $list -PathType Leaf)) { return $null }
    Initialize-RdtPeerCache
    try {
        $data = Get-Content -LiteralPath $list -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
        [RdtPeerContent]::new([string]$data.sha256, [long]$data.size, [int]$data.pieceSize, [string[]]@($data.pieces), [string[]]@($data.files.path), [long[]]@($data.files.size), [long[]]@($data.files.modified))
    } catch { Write-Verbose "peer list ${list}: $($_.Exception.Message)"; $null }
}

function New-RdtPeerNode { param([int]$Port, [int]$Uploads, [long]$Rate) [RdtPeerNode]::new([Net.IPAddress]::Any, $Port, [Net.IPEndPoint[]]@(Get-RdtPeerTargets $Port), $Uploads, $Rate) }

function Test-RdtPeerCache { param([Parameter(Mandatory)][hashtable]$Context) -not $Context['Simulate'] -and $IsWindows -and (Test-RdtYes $Context.Variables 'PeerCache') }

function Get-RdtPeerNode {
    <# The exchange of this PC, started when it is first needed. $null when it cannot run: the share serves everything then. #>
    param([Parameter(Mandatory)][hashtable]$Context)
    if ($Context.ContainsKey('PeerNode')) { return $Context.PeerNode }
    $Context.PeerNode = $null
    try {
        Initialize-RdtPeerCache
        $port = Get-RdtWholeNumber $Context 'PeerCachePort' 47110 1024 65535
        $uploads = Get-RdtWholeNumber $Context 'PeerCacheUploads' 4 1 32
        $rate = Get-RdtWholeNumber $Context 'PeerCacheUploadMBps' 0 0 100000
        # A rule of a deployment that was cut off goes first. The new one comes before the listener, or Windows asks the user about it.
        Set-RdtPeerFirewall -Action Remove
        Set-RdtPeerFirewall -Action Add -Port $port -LogPath $Context.LogPath
        $Context.PeerNode = New-RdtPeerNode -Port $port -Uploads $uploads -Rate ([long]$rate * 1MB)
        Write-RdtLog -Message "peer cache: listening on port $port, at most $uploads uploads$(if ($rate) { ", $rate MB/s" })" -Path $Context.LogPath
    } catch {
        Set-RdtPeerFirewall -Action Remove
        Write-RdtLog -Message "peer cache: off, everything comes from the share: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    }
    $Context.PeerNode
}

function Get-RdtPeerStore { param([Parameter(Mandatory)][string]$Drive) "$($Drive.TrimEnd('\'))\MININT\RDTPeer" }

function Format-RdtPeerResult {
    param([Parameter(Mandatory)]$Result)
    $gb = { param($bytes) ($bytes / 1GB).ToString('0.00', [cultureinfo]::InvariantCulture) }
    "$(& $gb $Result.FromPeers) GB from $($Result.Peers) other PC(s), $(& $gb $Result.FromShare) GB from the share, $([int]$Result.Seconds) s"
}

function Receive-RdtPeerContent {
    <#
        Fetches a file or folder of the share to a disk of this PC. Returns its local path, or '' when the share must be used
        as without peer caching: no list of pieces, too little space, or a problem on the way.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][string]$Drive, [long]$FreeAfter, [scriptblock]$OnProgress)
    if (-not (Test-RdtPeerCache $Context)) { return '' }
    $leaf = Split-Path -Leaf $Path
    try {
        $content = Read-RdtPeerContent $Path
        if (-not $content) { Write-RdtLog -Message "peer cache: the server has no list of pieces for $leaf (job 'Hashes for peer caching'), it comes from the share" -Path $Context.LogPath; return '' }
        $isFile = Test-Path -LiteralPath $Path -PathType Leaf
        $folder = if ($isFile) { Split-Path -Parent $Path } else { $Path }
        # An old list would leave out what was added since, such as the driver of the disk.
        $changed = $content.Changed($folder, -not $isFile, -not (Get-RdtSiteAgent (Get-RdtVariable $Context.Variables 'DEPLOYROOT')))
        if ($changed) { Write-RdtLog -Message "peer cache: $leaf comes from the share: $changed changed after the server listed it (job 'Hashes for peer caching')" -Level WARN -Path $Context.LogPath; return '' }
        $free = [IO.DriveInfo]::new($Drive).AvailableFreeSpace
        if ($free -lt $content.Size + $FreeAfter) { Write-RdtLog -Message "peer cache: not enough space on $Drive for a copy of $leaf, it comes from the share" -Path $Context.LogPath; return '' }
        $node = Get-RdtPeerNode $Context
        if (-not $node) { return '' }
        $target = Join-Path (Get-RdtPeerStore $Drive) $content.Id
        $progress = [Action[long, long]] { param($done, $total) if ($OnProgress) { & $OnProgress ([int](100 * $done / $total)) } }
        $stop = [Func[bool]] { [bool]($script:RdtStepWatch -and $script:RdtStepWatch.Expired) }
        $result = $node.Fetch($content, $folder, $target, 2, $progress, $stop)
        if ($result.Error) {
            Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction SilentlyContinue
            Assert-RdtStepTime
            throw $result.Error
        }
        Write-RdtLog -Message "peer cache: ${leaf}: $(Format-RdtPeerResult $result)" -Path $Context.LogPath
        # After a restart this PC goes on offering it.
        @{ Path = $Path } | ConvertTo-Json | Set-Content -LiteralPath "$target.json" -Encoding utf8
        if ($isFile) { Join-Path $target $leaf } else { $target }
    } catch [TimeoutException] { throw }
    catch { Write-RdtLog -Message "peer cache: ${leaf}: $($_.Exception.Message). It comes from the share." -Level WARN -Path $Context.LogPath; '' }
}

function Get-RdtPeerImage {
    <# The Windows image as a file on the new Windows drive, or '' to apply it from the share. DISM needs room for Windows beside it. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$ImageFile, [Parameter(Mandatory)][string]$Drive)
    if (-not (Test-RdtPeerCache $Context) -or -not (Test-Path -LiteralPath $ImageFile -PathType Leaf)) { return '' }
    $room = 4 * (Get-Item -LiteralPath $ImageFile).Length + 10GB
    $show = { param($percent) Write-RdtProgress -Context $Context -StepPercent $percent }
    $copy = Receive-RdtPeerContent -Context $Context -Path $ImageFile -Drive $Drive -FreeAfter $room -OnProgress $show
    if ($copy -or (Get-RdtVariable $Context.Variables 'RdtImageInPieces') -ne $ImageFile) { return $copy }
    # It comes from the share after all, and the check before the disk was erased relied on the pieces: do it now.
    $record = Get-RdtRecordedHash $ImageFile
    if ($record -and (Get-RdtVariable $Context.Variables 'VerifyImage') -ine 'NO' -and (Get-RdtFileHash -Path $ImageFile -OnProgress $show) -ne $record.Hash) {
        $Context.StepError = [ordered]@{ Source = 'rdt'; Code = '10951' }
        throw "The image file $ImageFile is not the one whose hash was recorded, or it is damaged. Copy or import it again."
    }
    ''
}

function Test-RdtPeerImage {
    <# Whether the image will be fetched in checked pieces, so that it need not be read as a whole before: the list must be
       of this version of the image, and of the one whose hash was recorded. The job renews the list of a replaced image, but not its record. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Path)
    if (-not (Test-RdtPeerCache $Context) -or (Get-RdtVariable $Context.Variables 'VerifyImage') -ieq 'YES') { return $false }
    $content = Read-RdtPeerContent $Path
    if (-not $content -or $content.Changed((Split-Path -Parent $Path), $false, $true)) { return $false }
    $record = Get-RdtRecordedHash $Path
    -not $record -or ($content.Size -eq $record.Size -and $content.Has($record.Hash))
}

function Resume-RdtPeerCache {
    <# After a restart: offer the copies of the earlier phase again. #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Drive = $env:SystemDrive)
    if (-not (Test-RdtPeerCache $Context)) { return }
    try {
        $offers = @(foreach ($note in @(Get-ChildItem -LiteralPath (Get-RdtPeerStore $Drive) -Filter '*.json' -File -ErrorAction Ignore)) {
                $content = Read-RdtPeerContent ([string](Get-Content -LiteralPath $note.FullName -Raw | ConvertFrom-Json).Path)
                # The server may have recorded a new version since.
                if ($content -and $content.Id -eq $note.BaseName -and $content.Reuse((Join-Path $note.DirectoryName $note.BaseName))) { $content }
            })
        if (-not $offers.Count) { return }
        $node = Get-RdtPeerNode $Context
        if ($node) { foreach ($content in $offers) { $node.Offer($content) } }
    } catch { Write-RdtLog -Message "peer cache: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
}

function Stop-RdtPeerCache {
    <# Before a restart and at the end, also of a failed deployment. -Keep leaves the copies for the next phase. #>
    param([Parameter(Mandatory)][hashtable]$Context, [switch]$Keep)
    if (-not (Test-RdtPeerCache $Context)) { return }
    $node = $Context['PeerNode']
    if ($node) {
        $node.Dispose()
        Set-RdtPeerFirewall -Action Remove
        Write-RdtLog -Message "peer cache: closed, $(($node.Uploaded / 1GB).ToString('0.00', [cultureinfo]::InvariantCulture)) GB sent to other PCs" -Path $Context.LogPath
    }
    [void]$Context.Remove('PeerNode')
    if ($Keep) { return }
    foreach ($drive in @($env:SystemDrive, [string](Get-RdtVariable $Context.Variables 'OSDisk')) | Where-Object { $_ -match '^[A-Za-z]:\\?$' } | Select-Object -Unique) {
        Remove-Item -LiteralPath (Get-RdtPeerStore $drive) -Recurse -Force -ErrorAction SilentlyContinue
    }
}
