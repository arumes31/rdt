# Checks the Windows image against its recorded SHA-256 before the first step that erases data.
# The server records it beside the image (<image>.hash.json, crates/rdt-ui/src/filehash.rs). Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtRecordedHash {
    <# Hash (lower case hex) and Size recorded for a file, or $null without a usable record. #>
    param([Parameter(Mandatory)][string]$Path)
    $file = "$Path.hash.json"
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { return $null }
    try {
        $data = Get-Content -LiteralPath $file -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
        if ([string]$data.sha256 -match '\A[0-9a-fA-F]{64}\z' -and [long]$data.size -gt 0) {
            return [pscustomobject]@{ Hash = ([string]$data.sha256).ToLowerInvariant(); Size = [long]$data.size }
        }
    } catch { Write-Verbose "hash record ${file}: $($_.Exception.Message)" }
    $null
}

function Get-RdtFileHash {
    <# SHA-256 of a file as lower case hex. $OnProgress gets the whole percent; the next part is read while one is hashed. #>
    param([Parameter(Mandatory)][string]$Path, [scriptblock]$OnProgress, [int]$PartSize = 4MB)
    $stream = [IO.FileStream]::new($Path, 'Open', 'Read', 'Read', 1, [IO.FileOptions]'Asynchronous, SequentialScan')
    $hash = [Security.Cryptography.IncrementalHash]::CreateHash([Security.Cryptography.HashAlgorithmName]::SHA256)
    try {
        $length = $stream.Length
        $done = 0L; $shown = -1
        $parts = [byte[]]::new($PartSize), [byte[]]::new($PartSize)
        $turn = 0
        $read = $stream.ReadAsync($parts[0], 0, $PartSize)
        while (($count = $read.GetAwaiter().GetResult()) -gt 0) {
            Assert-RdtStepTime
            $part = $parts[$turn]
            $turn = 1 - $turn
            $read = $stream.ReadAsync($parts[$turn], 0, $PartSize)
            $hash.AppendData($part, 0, $count)
            $done += $count
            $percent = if ($length) { [int][Math]::Floor(100 * $done / $length) } else { 100 }
            if ($OnProgress -and $percent -ne $shown) { $shown = $percent; & $OnProgress $percent }
        }
        [Convert]::ToHexString($hash.GetHashAndReset()).ToLowerInvariant()
    } finally { $hash.Dispose(); $stream.Dispose() }
}

function Get-RdtNextImage {
    <# The image file the next step that applies Windows will use, or '' when the sequence applies none or its name only shows later. #>
    param([Parameter(Mandatory)][hashtable]$Context)
    if (-not $Context['SequenceDoc']) { return '' }
    foreach ($step in $Context.SequenceDoc.SelectNodes('//step')) {
        if ((Get-RdtNativeHandler -Type $step.GetAttribute('type') -Action ([string]$step.SelectSingleNode('action')?.InnerText)) -ne 'apply') { continue }
        if (-not (Test-RdtStepCanRun -Step $step -Variables $Context.Variables)) { continue }
        $inputs = New-RdtVariableTable -Initial $Context.Variables
        Set-RdtPreflightDefaults $inputs $step.SelectNodes('defaultVarList/variable')
        try { return [string](Find-RdtOsImage -Variables $inputs).ImageFile } catch { Write-Verbose "image check: $($_.Exception.Message)" }
    }
    ''
}

function Confirm-RdtImageFile {
    <#
        Before a step that erases data: is the image the file whose hash was recorded? A damaged one is found while the
        PC still has its old system. Each version of the file is read once per deployment. VerifyImage=NO turns it off.
        Without a record there is only a line in the log; a site agent has checked the file when it downloaded it.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, $Step)
    if ($Context.Simulate) { return }
    $safety = Get-RdtStepSafety $Step
    $v = $Context.Variables
    if (-not $safety.Erases -or ($safety.Handler -eq 'wipedisk' -and (Get-RdtVariable $v 'WipeDisk') -ine 'TRUE')) { return }
    $log = { param($m, $level = 'INFO') Write-RdtLog -Message "image check: $m" -Level $level -Path $Context.LogPath }
    $path = Get-RdtNextImage $Context
    if (-not $path -or $Context['ImageCheckSkipped'] -eq $path) { return }
    $record = $null; $pieces = $false
    $why = if ((Get-RdtVariable $v 'VerifyImage') -ieq 'NO') { 'turned off (VerifyImage=NO)' }
    elseif (-not (Test-Path -LiteralPath $path -PathType Leaf)) { "$path is not there" }
    elseif (Get-RdtSiteAgent (Get-RdtVariable $v 'DEPLOYROOT')) { 'the rdt-anywhere agent checked the image when it downloaded it' }
    elseif ($pieces = Test-RdtPeerImage -Context $Context -Path $path) { 'with PeerCache=YES every piece of the image is checked while it is fetched (VerifyImage=YES also reads all of it now)' }
    elseif (-not ($record = Get-RdtRecordedHash $path)) { "no hash is recorded for $path (record it in the console or with: rdt os hash <share>)" }
    # Should it come from the share after all, Get-RdtPeerImage checks it then.
    $v['RdtImageInPieces'] = if ($pieces) { $path } else { '' }
    if ($why) {
        & $log $why
        $Context.ImageCheckSkipped = $path
        return
    }
    $file = Get-Item -LiteralPath $path
    $version = "$path|$($file.Length)|$($file.LastWriteTimeUtc.Ticks)"
    if ((Get-RdtVariable $v 'RdtVerifiedImage') -eq $version) { return }

    $changed = "The image file $path is not the one whose hash was recorded, or it is damaged. Nothing was erased. " +
        'Copy or import it again. If it was replaced on purpose, record its hash in the console or with: rdt os hash <share>'
    $bad = { param($detail)
        & $log $detail 'ERROR'
        $Context.StepError = [ordered]@{ Source = 'rdt'; Code = '10951' }
        throw $changed
    }
    if ($file.Length -ne $record.Size) { & $bad "$path has $($file.Length) bytes instead of $($record.Size)" }

    if (-not $Context.ContainsKey('ProgressSteps')) { Write-RdtProgress -Context $Context }
    if ($Context.ContainsKey('ProgressSteps') -and -not ($Context.ProgressSteps | Where-Object { $_.Key -eq 'imagecheck' })) {
        $at = 0
        while ($at -lt $Context.ProgressSteps.Count -and $Context.ProgressSteps[$at].Status -in 'done', 'skipped') { $at++ }
        $Context.ProgressSteps.Insert($at, [ordered]@{ Key = 'imagecheck'; Name = 'Check the Windows image'; Group = ''; Kind = 'imagecheck'; Status = 'pending' })
    }
    Write-RdtProgress -Context $Context -Key 'imagecheck' -Status running
    Send-RdtMonitorEvent -Context $Context -MessageId 41001 -Message 'Checking the Windows image' -StepName 'Check the Windows image'
    & $log "reading $path, $(($file.Length / 1GB).ToString('0.0', [cultureinfo]::InvariantCulture)) GB"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try { $actual = Get-RdtFileHash -Path $path -OnProgress { param($percent) Write-RdtProgress -Context $Context -StepPercent $percent } }
    catch { Write-RdtProgress -Context $Context -Key 'imagecheck' -Status failed; throw }
    if ($actual -ne $record.Hash) {
        Write-RdtProgress -Context $Context -Key 'imagecheck' -Status failed
        & $bad "SHA-256 is $actual instead of $($record.Hash)"
    }
    $v['RdtVerifiedImage'] = $version
    Write-RdtProgress -Context $Context -Key 'imagecheck' -Status done
    & $log "the image is intact, checked in $([int]$clock.Elapsed.TotalSeconds) s"
}
