# Copies the next applications to the PC while one installs (ApplicationPreload=YES). Part of the Rdt module: dot-sourced by Rdt.psm1.
#
# The copies are in MININT, which the end of the deployment removes, and a complete one carries a mark: after a restart it
# is used as it is. An application that needs the path of the share is never copied.

$script:RdtPreloadMark = '.rdt-complete'

function Get-RdtShareNeed {
    <# Why an application must run from the share, or ''. Decided from its entry and the scripts in its folder it starts. #>
    param([Parameter(Mandatory)][Xml.XmlElement]$App, [Parameter(Mandatory)][string]$Root)
    $text = { param($name) ([string]$App.SelectSingleNode($name)?.InnerText).Trim() }
    if ((& $text 'RunFromShare') -in 'TRUE', 'YES', '1') { return 'the catalog says so' }
    $source = ((& $text 'Source') -replace '^\.\\').TrimEnd('\')
    if (-not $source -or [IO.Path]::IsPathRooted($source) -or $source -match '(^|\\)\.\.(\\|$)') { return 'it has no folder of its own on the share' }
    if ($App.SelectNodes('ContentPath').Count) { return 'it reads other folders of the share' }
    $work = & $text 'WorkingDirectory'
    if ($work -and "$(($work -replace '^\.\\').TrimEnd('\'))\" -notlike "$([WildcardPattern]::Escape($source))\*") { return "its working directory is $work" }
    $command = & $text 'CommandLine'
    if ($command -match '^winget(\.exe)?\s') {
        if (-not (& $text 'WingetCache')) { return 'winget downloads it' }
        return ''
    }
    $share = '%?DEPLOY(ROOT|SHARE)|%SCRIPTROOT|ZTIUtility|\.\.[\\/]'
    if ($command -match "(?i)$share" -or $command.Contains($Root)) { return 'its command line names the share' }
    # A script the command names in its own folder, and those that one starts.
    $folder = Join-Path $Root $source
    $next = @($command); $seen = @{}; $named = @{}
    for ($depth = 0; $depth -lt 3; $depth++) {
        $next = @(foreach ($line in $next) {
                foreach ($match in [regex]::Matches($line, '(?i)[^\s"''=;,()]*\.(?:ps1|cmd|bat|vbs|wsf)\b|"(?<q>[^"]+\.(?:ps1|cmd|bat|vbs|wsf))"')) {
                    $name = if ($match.Groups['q'].Success) { $match.Groups['q'].Value } else { $match.Value }
                    $file = Join-Path $folder (Split-Path -Leaf $name)
                    if ($seen[$file] -or -not (Test-Path -LiteralPath $file -PathType Leaf) -or (Get-Item -LiteralPath $file).Length -gt 1MB) { continue }
                    $seen[$file] = $true
                    $content = [string](Get-Content -LiteralPath $file -Raw)
                    if ($content -match "(?i)$share" -or $content.IndexOf($Root, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $named[(Split-Path -Leaf $file)] = $true }
                    $content
                }
            })
    }
    if ($named.Count) { "its script $(@($named.Keys | Sort-Object)[0]) names the share" } else { '' }
}

function Get-RdtPreloadParts {
    <# What of the folder is copied: everything (''), or for a kept winget application the installers this PC needs. #>
    param([Parameter(Mandatory)][Xml.XmlElement]$App, [Parameter(Mandatory)][string]$Folder)
    if (-not $App.SelectSingleNode('WingetCache') -or [string]$App.SelectSingleNode('CommandLine')?.InnerText -notmatch '^winget(\.exe)?\s') { return '' }
    $plan = Get-RdtWingetCachePlan -Folder $Folder
    if ($plan.Problem) { return }
    $plan.Entries | ForEach-Object { "winget\$(Split-Path -Parent $_.File)" } | Select-Object -Unique
}

function Get-RdtPreloadPlan {
    <# The applications from the running step on, in the order they will be installed, that a copy helps. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][xml]$Catalog, [Parameter(Mandatory)][string]$Store)
    $root = (Get-RdtVariable $Context.Variables 'DEPLOYROOT').TrimEnd('\')
    $nodes = @{}
    foreach ($node in $Catalog.SelectNodes('//application')) { $nodes[$node.GetAttribute('guid')] = $node }
    $installed = @(Get-RdtListVariable $Context.Variables 'InstalledApplications') + (Get-RdtVariable $Context.Variables 'RdtHeldApplications').Split(' ', [StringSplitOptions]::RemoveEmptyEntries)
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $steps = if ($Context['SequenceDoc']) { $Context.SequenceDoc.SelectNodes('//step') } else { @() }
    foreach ($step in $steps) {
        if ((Get-RdtNativeHandler -Type $step.GetAttribute('type') -Action ([string]$step.SelectSingleNode('action')?.InnerText)) -ne 'application') { continue }
        if ((Get-RdtStepPosition -Step $step) -lt $Context.StepNumber -or -not (Test-RdtStepCanRun -Step $step -Variables $Context.Variables)) { continue }
        $inputs = New-RdtVariableTable -Initial $Context.Variables
        Set-RdtPreflightDefaults $inputs $step.SelectNodes('defaultVarList/variable')
        foreach ($guid in (Get-RdtApplicationQueue -Variables $inputs -Catalog $Catalog).Queue) {
            if (-not $seen.Add($guid) -or $guid -in $installed) { continue }
            $app = $nodes[$guid]
            if (-not $app.SelectSingleNode('CommandLine')?.InnerText) { continue }
            $name = [string]$app.SelectSingleNode('Name')?.InnerText
            $need = Get-RdtShareNeed -App $app -Root $root
            if ($need) { Write-RdtLog -Message "preload: $name runs from the share: $need" -Path $Context.LogPath; continue }
            $source = Join-Path $root (([string]$app.SelectSingleNode('Source').InnerText).Trim() -replace '^\.\\').TrimEnd('\')
            $parts = @(Get-RdtPreloadParts -App $app -Folder $source)
            if (-not $parts.Count -or -not (Test-Path -LiteralPath $source -PathType Container)) { continue }
            [pscustomobject]@{ Guid = $guid; Name = $name; Source = $source; Target = Join-Path $Store $guid.Trim('{}'); Parts = $parts; State = 'waiting'; Bytes = 0L; Note = ''; Offers = [Collections.Generic.List[string]]::new() }
        }
    }
}

# Runs beside the installers, in a runspace of its own. States: waiting, copying, ready, used (its installer ended), failed, share (runs from the share).
$script:RdtPreloadWorker = {
    param($Shared)
    $measure = { param($folder)
        $files = @(Get-ChildItem -LiteralPath $folder -File -Recurse -Force -ErrorAction Stop | Where-Object Name -NE $Shared.Mark)
        [pscustomobject]@{ Count = $files.Count; Bytes = [long]($files | Measure-Object Length -Sum).Sum }
    }
    $claim = { param($item, $from, $to)
        [Threading.Monitor]::Enter($Shared.Gate)
        try { if ($item.State -ne $from) { return $false }; $item.State = $to; $true } finally { [Threading.Monitor]::Exit($Shared.Gate) }
    }
    foreach ($item in $Shared.Items) {
        if ($Shared.Stop) { return }
        if ($item.State -ne 'waiting') { continue }
        try {
            $join = { param($folder, $part) if ($part) { Join-Path $folder $part } else { $folder } }
            $bytes = 0L; $signs = @()
            foreach ($part in $item.Parts) { $size = & $measure (& $join $item.Source $part); $bytes += $size.Bytes; $signs += "$part|$($size.Count)|$($size.Bytes)" }
            if ($bytes -gt $Shared.Limit) { $item.Note = 'larger than ApplicationPreloadLimitGB'; [void](& $claim $item 'waiting' 'share'); continue }
            $item.Bytes = $bytes
            $mark = Join-Path $item.Target $Shared.Mark
            if ((Test-Path -LiteralPath $mark) -and (Get-Content -LiteralPath $mark -Raw).Trim() -eq ($signs -join "`n")) { [void](& $claim $item 'waiting' 'ready'); continue }
            # Wait for room. Copies whose installer has ended make some, but only then: a setup may go on in the background.
            while (-not $Shared.Stop -and $item.State -eq 'waiting') {
                $held = ($Shared.Items | Where-Object State -In 'copying', 'ready', 'used' | Measure-Object Bytes -Sum).Sum
                $free = [IO.DriveInfo]::new($item.Target.Substring(0, 2)).AvailableFreeSpace
                if ($held + $bytes -le $Shared.Limit -and $free -ge $bytes + $Shared.Reserve) { break }
                $old = $Shared.Items | Where-Object State -EQ 'used' | Select-Object -First 1
                if ($old) { Remove-RdtPreloadCopy $old $Shared; $old.State = 'gone' } else { [Threading.Thread]::Sleep(500) }
            }
            if ($Shared.Stop -or -not (& $claim $item 'waiting' 'copying')) { continue }
            Remove-Item -LiteralPath $item.Target -Recurse -Force -ErrorAction SilentlyContinue
            foreach ($part in $item.Parts) {
                if ($Shared.Stop) { throw 'stopped' }
                $from = & $join $item.Source $part; $to = & $join $item.Target $part
                [void][IO.Directory]::CreateDirectory($to)
                if ($Shared.Node) {
                    $result = Receive-RdtPreloadPart $from $to $Shared $item
                    if ($result) { $item.Note = (@($item.Note, $result) | Where-Object { $_ }) -join '; '; continue }
                }
                & robocopy.exe $from $to /E /MT:8 /R:2 /W:2 /NFL /NDL /NJH /NJS /NC /NS /NP *> $null
                if ($LASTEXITCODE -lt 0 -or $LASTEXITCODE -ge 8) { throw "robocopy exit $LASTEXITCODE" }
            }
            if ($item.Parts[0]) { Copy-Item -LiteralPath (Join-Path $item.Source 'winget\cache.json') -Destination (Join-Path $item.Target 'winget\cache.json') -ErrorAction Stop }
            for ($i = 0; $i -lt $item.Parts.Count; $i++) {
                $size = & $measure (& $join $item.Target $item.Parts[$i])
                if ("$($item.Parts[$i])|$($size.Count)|$($size.Bytes)" -ne $signs[$i]) { throw 'the copy is not complete' }
            }
            Set-Content -LiteralPath $mark -Value ($signs -join "`n") -Encoding utf8 -ErrorAction Stop
            $item.State = 'ready'
        } catch {
            $item.Note = $_.Exception.Message
            $item.State = 'failed'
            Remove-RdtPreloadCopy $item $Shared
        }
    }
}

function Remove-RdtPreloadCopy {
    <# A copy goes only after it is no longer offered: other PCs would take the closed connection for a fault of this one. #>
    param($Item, $Shared)
    if ($Shared.Node) { foreach ($id in $Item.Offers) { $Shared.Node.Withdraw($id) } }
    $Item.Offers.Clear()
    Remove-Item -LiteralPath $Item.Target -Recurse -Force -ErrorAction SilentlyContinue
}

function Receive-RdtPreloadPart {
    <# In the runspace of the worker: one part from other PCs. Returns text for the log, or nothing when robocopy shall do it. #>
    param([string]$From, [string]$To, $Shared, $Item)
    try {
        # The kept winget installers have a list each, a folder has one for everything in it.
        $files = @(Get-ChildItem -LiteralPath $From -Filter '*.pieces.json' -File)
        if ($files.Count) { $what = $files | ForEach-Object { $_.FullName.Substring(0, $_.FullName.Length - '.pieces.json'.Length) } } else { $what = @($From) }
        $contents = @()
        $texts = foreach ($path in $what) {
            $content = Read-RdtPeerContent $path
            if (-not $content -or ($Shared.Site -and $content.Changed($From, $false, $false))) { return }
            $contents += $content
            $Item.Offers.Add($content.Id)
            $result = $Shared.Node.Fetch($content, $(if ($files.Count) { $From } else { $path }), $To, 2, $null, [Func[bool]] { [bool]$Shared.Stop })
            if ($result.Error) { throw $result.Error }
            Format-RdtPeerResult $result
        }
        # The small files beside them, such as the list itself. /FFT: the times of the copies are not exact to the last digit.
        # At a site every time is that of the download, so only what is missing is copied there.
        $how = @(if ($Shared.Site) { '/XC', '/XN', '/XO' } else { '/FFT' })
        & robocopy.exe $From $To /E @how /R:2 /W:2 /NFL /NDL /NJH /NJS /NC /NS /NP *> $null
        if ($LASTEXITCODE -lt 0 -or $LASTEXITCODE -ge 8) { return }
        # A file that was newer on the share no longer fits the list.
        foreach ($content in $contents) { if ($content.Changed($To, $false, $true)) { $Shared.Node.Withdraw($content.Id) } }
        $texts -join ', '
    } catch { Write-Verbose "peers: $($_.Exception.Message)" }
}

function Start-RdtApplicationPreload {
    <# Begins with the first application step of this phase and goes on over all later ones. Peer caching turns it on too, unless ApplicationPreload=NO. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][xml]$Catalog, [string]$Drive = $env:SystemDrive)
    if ($Context['Simulate'] -or $Context.ContainsKey('Preload') -or $Context['Phase'] -eq 'WinPE') { return }
    $mode = Get-RdtVariable $Context.Variables 'ApplicationPreload'
    if ($mode -ine 'YES' -and ($mode -ieq 'NO' -or -not (Test-RdtPeerCache $Context))) { return }
    $Context.Preload = $null
    try {
        $store = "$($Drive.TrimEnd('\'))\MININT\RDTApps"
        $items = @(Get-RdtPreloadPlan -Context $Context -Catalog $Catalog -Store $store)
        # The first one installs now: a copy would only make it wait.
        if ($items.Count -and -not (Test-Path -LiteralPath (Join-Path $items[0].Target $script:RdtPreloadMark))) { $items[0].State = 'share' }
        if (-not @($items | Where-Object State -EQ 'waiting').Count) { return }
        $node = if (Test-RdtPeerCache $Context) { Get-RdtPeerNode $Context }
        $shared = [hashtable]::Synchronized(@{ Items = $items; Gate = [object]::new(); Stop = $false; Mark = $script:RdtPreloadMark; Store = $store
                Limit = [long](Get-RdtWholeNumber $Context 'ApplicationPreloadLimitGB' 10 1 1000) * 1GB; Reserve = 10GB
                Node = $node; Site = [bool](Get-RdtSiteAgent (Get-RdtVariable $Context.Variables 'DEPLOYROOT')) })
        $session = [initialsessionstate]::CreateDefault()
        foreach ($name in 'Receive-RdtPreloadPart', 'Remove-RdtPreloadCopy', 'Read-RdtPeerContent', 'Format-RdtPeerResult', 'Initialize-RdtPeerCache') {
            $session.Commands.Add([Management.Automation.Runspaces.SessionStateFunctionEntry]::new($name, (Get-Item -LiteralPath "function:$name").Definition))
        }
        $shell = [powershell]::Create($session)
        [void]$shell.AddScript($script:RdtPreloadWorker.ToString()).AddArgument($shared)
        $Context.Preload = @{ Shared = $shared; Shell = $shell; Handle = $shell.BeginInvoke() }
        Write-RdtLog -Message "preload: up to $($items.Count - 1) application(s) are copied while others install" -Path $Context.LogPath
    } catch { Write-RdtLog -Message "preload: off, applications run from the share: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
}

function Get-RdtPreloadedFolder {
    <# The copy of an application, or '' to run it from the share. Waits for a copy that is under way. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Guid)
    $preload = $Context['Preload']
    if (-not $preload) { return '' }
    $item = $preload.Shared.Items | Where-Object Guid -EQ $Guid | Select-Object -First 1
    if (-not $item) { return '' }
    $gate = $preload.Shared.Gate
    [Threading.Monitor]::Enter($gate)
    try { if ($item.State -eq 'waiting') { $item.State = 'share' } } finally { [Threading.Monitor]::Exit($gate) }
    while ($item.State -eq 'copying' -and -not $preload.Handle.IsCompleted) { Assert-RdtStepTime; Start-Sleep -Milliseconds 200 }
    if ($item.State -eq 'ready') {
        Write-RdtLog -Message "preload: $($item.Name) runs from the copy on this PC$(if ($item.Note) { " ($($item.Note))" })" -Path $Context.LogPath
        return $item.Target
    }
    if ($item.Note) { Write-RdtLog -Message "preload: $($item.Name) runs from the share: $($item.Note)" -Path $Context.LogPath }
    ''
}

function Remove-RdtPreloadedFolder {
    <# A damaged copy: neither this PC nor another one uses it again. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Guid, [Parameter(Mandatory)][string]$Folder)
    $item = if ($Context['Preload']) { $Context.Preload.Shared.Items | Where-Object Guid -EQ $Guid | Select-Object -First 1 }
    if ($item) { $item.State = 'failed'; Remove-RdtPreloadCopy $item $Context.Preload.Shared }
    else { Remove-Item -LiteralPath $Folder -Recurse -Force -ErrorAction SilentlyContinue }
}

function Complete-RdtPreloadedApplication {
    <# Its installer has ended: the copy may go when room is needed. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Guid)
    if (-not $Context['Preload']) { return }
    $item = $Context.Preload.Shared.Items | Where-Object Guid -EQ $Guid | Select-Object -First 1
    if ($item -and $item.State -eq 'ready') { $item.State = 'used' }
}

function Stop-RdtApplicationPreload {
    <# Before a restart and at the end. -Keep leaves complete copies for the next phase. #>
    param([Parameter(Mandatory)][hashtable]$Context, [switch]$Keep)
    $preload = $Context['Preload']
    [void]$Context.Remove('Preload')
    if (-not $preload) { return }
    $preload.Shared.Stop = $true
    # A copy under way ends with this process at the latest.
    if ($preload.Handle.AsyncWaitHandle.WaitOne(30000)) { $preload.Shell.Dispose() } else { [void]$preload.Shell.BeginStop($null, $null) }
    foreach ($item in $preload.Shared.Items) {
        if (-not $Keep -or $item.State -ne 'ready') { Remove-RdtPreloadCopy $item $preload.Shared }
    }
    if (-not $Keep) { Remove-Item -LiteralPath $preload.Shared.Store -Recurse -Force -ErrorAction SilentlyContinue }
}
