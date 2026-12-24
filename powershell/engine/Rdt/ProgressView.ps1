# Display model, estimates, log diagnostics, stall detection and close policy for Show-RdtProgress.ps1.
# Part of the Rdt module and dot-sourced by Show-RdtProgress.ps1.

function Get-RdtProgressStatusStyle {
    <# Glyph and colour for one step status. #>
    param([string]$Status)
    switch ($Status) {
        'done'    { @{ Glyph = [string][char]0x2713; Color = '#6CCB5F'; Bold = $false } }
        'running' { @{ Glyph = [string][char]0x25B6; Color = '#4CB8FF'; Bold = $true } }
        'failed'  { @{ Glyph = [string][char]0x2715; Color = '#FF6B6B'; Bold = $true } }
        'skipped' { @{ Glyph = [string][char]0x2013; Color = '#7A7A7A'; Bold = $false } }
        default   { @{ Glyph = [string][char]0x25CB; Color = '#9A9CA5'; Bold = $false } }
    }
}

function Format-RdtDuration {
    param([int]$Seconds)
    $s = [Math]::Max(0, $Seconds)
    if ($s -ge 3600) {
        return '{0}:{1:00}:{2:00}' -f [Math]::Floor($s / 3600), [Math]::Floor(($s % 3600) / 60), ($s % 60)
    }
    '{0}:{1:00}' -f [Math]::Floor($s / 60), ($s % 60)
}

function Get-RdtProgressEstimate {
    <#
        Overall share and time left of the visible steps. Uses substeps for
        applications, Percent for long single steps (apply, capture, updates),
        else elapsed time at the pace so far.
    #>
    param([object[]]$Steps, [double]$ActiveSeconds, [string]$State, [double]$StepSeconds = -1, [datetime]$Now = [datetime]::Now)
    $weight = { param($s)
        $items = @($s.PSObject.Properties['Items']?.Value | Where-Object { $_ })
        switch ([string]$s.PSObject.Properties['Kind']?.Value) {
            'apply' { 30 } 'windowsupdate' { 20 } 'capture' { 20 } 'drivers' { 6 } 'userstate-capture' { 6 } 'userstate-restore' { 6 } 'patches' { 4 }
            'application' { [Math]::Max(4, 2 * $items.Count) } default { 1 }
        } }
    $total = 0.0; $done = 0.0; $running = $null; $runWeight = 0.0; $seconds = $null
    foreach ($s in $Steps) {
        $w = & $weight $s
        $total += $w
        if ($s.Status -in 'done', 'failed') { $done += $w } elseif ($s.Status -eq 'running') { $running = $s; $runWeight = $w }
    }
    $finished = $done
    $stepLeft = $null; $closed = 0; $pctVal = $null
    if ($running) {
        $items = @($running.PSObject.Properties['Items']?.Value | Where-Object { $_ })
        $closed = @($items | Where-Object { $_.Status -in 'done', 'failed' }).Count
        $pctVal = $running.PSObject.Properties['Percent']?.Value
        if ($closed -and $StepSeconds -gt 0) { $stepLeft = $StepSeconds * ($items.Count - $closed) / $closed }
        elseif ($null -ne $pctVal -and [double]$pctVal -gt 0 -and $StepSeconds -gt 0) {
            $stepLeft = $StepSeconds * (100.0 - [Math]::Min(100.0, [double]$pctVal)) / [double]$pctVal
        }
        $part = if ($items.Count) { $closed / $items.Count }
        elseif ($null -ne $pctVal) { [Math]::Max(0.0, [Math]::Min(0.99, [double]$pctVal / 100.0)) }
        elseif ($StepSeconds -ge 0 -and $done -gt 0 -and $ActiveSeconds -gt $StepSeconds) {
            [Math]::Min(.95, $StepSeconds / ($runWeight * ($ActiveSeconds - $StepSeconds) / $done))
        } else { .1 }
        $finished += $runWeight * $part
    }
    $percent = if ($State -eq 'succeeded') { 100 } elseif ($total) { [Math]::Min(99, [int][Math]::Floor(100 * $finished / $total)) } else { 0 }
    $etaClock = ''
    $left = if ($State -eq 'succeeded') { '' }
    elseif ($State -eq 'failed') { Get-RdtText 'Stopped' }
    # From the first percent of a step the rest cannot be told.
    elseif ($ActiveSeconds -lt 90 -or $percent -lt 5 -or (-not $closed -and $pctVal -gt 0 -and $pctVal -lt 5)) { Get-RdtText 'Estimating time left' }
    else {
        $seconds = if ($null -ne $stepLeft) {
            $before = $ActiveSeconds - $StepSeconds
            $stepLeft + $(if ($done -gt 0 -and $before -gt 0) { ($total - $done - $runWeight) * $before / $done } else { 0 })
        } else { $ActiveSeconds * ($total - $finished) / $finished }
        $minutes = [Math]::Ceiling($seconds / 60)
        $etaClock = $Now.AddSeconds($seconds).ToString('HH:mm', [Globalization.CultureInfo]::InvariantCulture)
        if ($minutes -le 1) { Get-RdtText 'About a minute left' } else { Get-RdtText 'About {0} min left' $minutes }
    }
    [pscustomobject]@{ Percent = $percent; TimeLeft = $left; EtaClock = $etaClock; Seconds = $seconds }
}

function ConvertTo-RdtProgressView {
    <# Screen model from the progress JSON: rows, header texts, percent, durations, counts. #>
    param([Parameter(Mandatory)]$Data, [double]$StepSeconds = -1, [double]$SinceWrite = 0, [datetime]$Now = [datetime]::Now)
    $all = @($Data.Steps)
    $skippedCount = @($all | Where-Object { $_.Status -eq 'skipped' }).Count
    $runningStep = if ([int]$Data.Current -ge 0 -and [int]$Data.Current -lt $all.Count) { $all[[int]$Data.Current] } else { $null }
    $steps = @($all | Where-Object { $_.Status -ne 'skipped' })
    $rows = foreach ($s in $steps) {
        $style = Get-RdtProgressStatusStyle -Status $s.Status
        $rawSec = $s.PSObject.Properties['Seconds']?.Value
        $sec = if ($null -ne $rawSec -and "$rawSec" -match '^\d+$') { [int]$rawSec } else { $null }
        $rawPct = $s.PSObject.Properties['Percent']?.Value
        $pct = if ($null -ne $rawPct -and "$rawPct" -match '^\d+$') { [Math]::Clamp([int]$rawPct, 0, 100) } else { $null }
        [pscustomobject]@{
            Name    = Get-RdtText $s.Name
            Group   = Get-RdtText $s.Group
            Status  = $s.Status
            Glyph   = $style.Glyph
            Color   = $style.Color
            Bold    = $style.Bold
            Seconds = $sec
            Percent = $pct
            Note    = [string]$s.PSObject.Properties['Note']?.Value
            Items   = @($s.PSObject.Properties['Items']?.Value | Where-Object { $_ })
        }
    }
    $finished = @($steps | Where-Object { $_.Status -in 'done', 'failed' }).Count
    $current = if ($runningStep) { [array]::IndexOf($steps, $runningStep) } else { -1 }
    if ($runningStep -and $current -lt 0 -and $steps.Count) {
        $current = [Math]::Min($steps.Count - 1, @($all[0..[int]$Data.Current] | Where-Object { $_.Status -ne 'skipped' }).Count)
    }
    $position = if ($Data.State -eq 'succeeded') { $steps.Count } else { [Math]::Max(1, $current + 1) }
    $active = [double]$Data.PSObject.Properties['ActiveSeconds']?.Value + $(if ($Data.State -eq 'running') { $SinceWrite } else { 0 })
    $estimate = Get-RdtProgressEstimate -Steps $steps -ActiveSeconds $active -State $Data.State -StepSeconds $StepSeconds -Now $Now
    $floor = [int]($Data.PSObject.Properties['PercentFloor']?.Value ?? 0)
    $percent = if ($Data.State -eq 'failed') { $estimate.Percent } else { [Math]::Max($estimate.Percent, $floor) }
    $phase = switch ($Data.Phase) { 'WinPE' { 'WinPE' } 'FullOS' { Get-RdtText 'Windows setup / State Restore' } default { [string]$Data.Phase } }
    $title = switch ($Data.State) {
        'failed'    { Get-RdtText 'Deployment failed' }
        'succeeded' { Get-RdtText $(if ($Data.PSObject.Properties['OpenSteps']?.Value) { 'The chosen steps are done' } else { 'Deployment complete' }) }
        'rebooting' { Get-RdtText 'Restarting to continue' }
        default     { Get-RdtText 'Deploying Windows' }
    }
    $doneText = Get-RdtText '{0} of {1} done' $finished, $steps.Count
    if ($skippedCount -gt 0) { $doneText += " $([char]0x00B7) $(Get-RdtText '{0} skipped' $skippedCount)" }
    $startedRaw = [string]$Data.PSObject.Properties['Started']?.Value
    $startedText = ''
    $startedDt = [datetime]::MinValue
    $startedClock = [string]$Data.PSObject.Properties['StartedClock']?.Value
    if ($startedClock) { $startedText = Get-RdtText 'Started {0}' $startedClock }
    elseif ($startedRaw -and [datetime]::TryParse($startedRaw, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]'AssumeUniversal, AdjustToUniversal', [ref]$startedDt)) {
        $startedText = Get-RdtText 'Started {0}' $startedDt.ToLocalTime().ToString('HH:mm', [Globalization.CultureInfo]::InvariantCulture)
    }
    $rebootRaw = $Data.PSObject.Properties['RebootSeconds']?.Value
    $rebootSeconds = if ($Data.State -eq 'rebooting' -and $null -ne $rebootRaw -and "$rebootRaw" -match '^\d+$') { [int]$rebootRaw } else { $null }
    $warnings = [int]($Data.PSObject.Properties['Warnings']?.Value ?? 0)
    $errors = [int]($Data.PSObject.Properties['Errors']?.Value ?? 0)
    $timeLeftDisplay = if ($estimate.EtaClock) { Get-RdtText '{0} (done ~{1})' $estimate.TimeLeft, $estimate.EtaClock } else { $estimate.TimeLeft }

    [pscustomobject]@{
        Title           = $title
        State           = [string]$Data.State
        Subtitle        = (@($Data.TaskSequence, $Data.ComputerName, $phase
            if ($Data.PSObject.Properties['PhaseNumber']) { Get-RdtText 'Phase {0}' $Data.PhaseNumber }
            if ($Data.PSObject.Properties['ApplicationSeconds'] -and $Data.ApplicationSeconds) {
                Get-RdtText 'Apps ~ {0} min' ([math]::Ceiling([double]$Data.ApplicationSeconds / 60))
            }
        ) | Where-Object { $_ }) -join '   |   '
        Current         = Get-RdtText $(if ($current -ge 0 -and $current -lt $steps.Count) { $steps[$current].Name } else { [string]$Data.Message })
        Index           = $current
        Counter         = if (-not $steps.Count) { '' } else { Get-RdtText 'Step {0} of {1}' $position, $steps.Count }
        Percent         = $percent
        TimeLeft        = $estimate.TimeLeft
        EtaClock        = $estimate.EtaClock
        TimeLeftDisplay = $timeLeftDisplay
        StartedText     = $startedText
        RebootSeconds   = $rebootSeconds
        Done            = $finished
        Total           = $steps.Count
        Skipped         = $skippedCount
        DoneText        = $doneText
        Warnings        = $warnings
        Errors          = $errors
        ComputerName    = [string]$Data.ComputerName
        LogPath         = [string]$Data.PSObject.Properties['LogPath']?.Value
        Failed          = $Data.State -eq 'failed'
        Succeeded       = $Data.State -eq 'succeeded'
        Error           = if ($Data.State -eq 'failed') { @(Get-RdtText $Data.Message; if ($Data.LogPath) { Get-RdtText 'Log: {0}' $Data.LogPath }) -join "`r`n" } else { '' }
        Rows            = @($rows)
    }
}

function Test-RdtProgressClose {
    <# Closes on Close flag, ended non-failed engine, or cleanup removal — holding briefly on success so watchers see it. #>
    param($Data, [bool]$EngineGone, [bool]$FileGone, [double]$HoldElapsedSeconds = 999, [double]$SuccessHoldSeconds = 5)
    $cleanupRunning = $Data -and [bool]@($Data.Steps | Where-Object { $_ -and $_.Key -eq 'cleanup' -and $_.Status -eq 'running' }).Count
    if ($FileGone) {
        if (-not $EngineGone -and -not $cleanupRunning) { return $false }
        if ($Data -and $Data.State -eq 'succeeded' -and $HoldElapsedSeconds -lt $SuccessHoldSeconds) { return $false }
        return $true
    }
    if (-not $Data) { return $false }
    if ($Data.Close) { return $true }
    if ($EngineGone -and $Data.State -ne 'failed') {
        if ($Data.State -eq 'succeeded' -and $HoldElapsedSeconds -lt $SuccessHoldSeconds) { return $false }
        return $true
    }
    return $false
}

function Test-RdtProgressStall {
    param([string]$State, [double]$SinceWriteSeconds, [int]$ThresholdSeconds = 300)
    if ($State -ne 'running' -or $SinceWriteSeconds -lt $ThresholdSeconds) { return '' }
    $mins = [Math]::Max(1, [int][Math]::Floor($SinceWriteSeconds / 60))
    Get-RdtText 'No news for {0} min, the step is still running' $mins
}

function Get-RdtProgressLogTail {
    <# Newest INFO and WARN messages of the engine log, oldest first, as Text, Warn and Percent. A program such as
       DISM draws a bar of characters: that becomes its Percent, and only the newest bar counts. #>
    param([string]$Path, [int]$Count = 1)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return }
    $stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite, Delete')
    try {
        [void]$stream.Seek([Math]::Max(0, $stream.Length - 16384), 'Begin')
        $tail = [IO.StreamReader]::new($stream).ReadToEnd()
    } finally { $stream.Dispose() }
    $lines = @(foreach ($line in $tail -split '\r?\n') {
            if ($line -notmatch '^\S+ \S+ \[(INFO|WARN)\] (.*)$') { continue }
            $warn = $Matches[1] -eq 'WARN'; $message = $Matches[2]; $percent = $null
            if ($message -match '^(?:\[([^\]=]+)\]\s*)?\[[=\s]*(\d+(?:\.\d+)?)\s*%[=\s]*\]\s*$') {
                $message = [string]$Matches[1]
                $percent = [Math]::Min(100, [double]::Parse($Matches[2], [Globalization.CultureInfo]::InvariantCulture))
            }
            [pscustomobject]@{ Text = $message; Warn = $warn; Percent = $percent }
        })
    $last = $lines.Count - 1
    @(for ($i = 0; $i -le $last; $i++) { if ($i -eq $last -or $null -eq $lines[$i].Percent) { $lines[$i] } }) | Select-Object -Last $Count
}

function Format-RdtLivePercent {
    <# '97%', with the time that is left once the step has run long enough to tell. #>
    param([double]$Percent, [double]$StepSeconds)
    $text = "$([int][Math]::Floor($Percent))%"
    if ($Percent -lt 5 -or $Percent -ge 100 -or $StepSeconds -lt 20) { return $text }
    "$text $([char]0x00B7) $(Get-RdtText 'about {0} left' (Format-RdtDuration ([int]($StepSeconds * (100 - $Percent) / $Percent))))"
}

function Get-RdtProgressLogErrors {
    <# Last ERROR/WARN lines of the engine log for the failure panel (reads tail up to 32 KB). #>
    param([string]$Path, [int]$MaxLines = 25)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return @() }
    $stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite, Delete')
    try {
        [void]$stream.Seek([Math]::Max(0, $stream.Length - 32768), 'Begin')
        $tail = [IO.StreamReader]::new($stream).ReadToEnd()
    } finally { $stream.Dispose() }
    @($tail -split '\r?\n' | Where-Object { $_ -match '^\S+ \S+ \[(ERROR|WARN)\] ' } | Select-Object -Last $MaxLines)
}

function Get-RdtProgressLogCounts {
    <# Incremental WARN/ERROR count across the log file, cached by file length. #>
    param([string]$Path, [hashtable]$Cache = $null)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return [pscustomobject]@{ Warnings = 0; Errors = 0 }
    }
    try {
        $stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite, Delete')
        try {
            $len = [long]$stream.Length
            $offset = 0L; $warns = 0; $errs = 0
            if ($Cache -and $Cache.ContainsKey('Path') -and $Cache['Path'] -eq $Path -and $len -ge [long]$Cache['Length']) {
                $offset = [long]$Cache['Length']; $warns = [int]$Cache['Warnings']; $errs = [int]$Cache['Errors']
            }
            if ($len -gt $offset) {
                [void]$stream.Seek($offset, 'Begin')
                $chunk = [IO.StreamReader]::new($stream, [Text.Encoding]::UTF8, $true).ReadToEnd()
                $warns += [regex]::Matches($chunk, '(?m)^\S+ \S+ \[WARN\]').Count
                $errs += [regex]::Matches($chunk, '(?m)^\S+ \S+ \[ERROR\]').Count
            }
            if ($Cache) { $Cache.Path = $Path; $Cache.Length = $len; $Cache.Warnings = $warns; $Cache.Errors = $errs }
            return [pscustomobject]@{ Warnings = $warns; Errors = $errs }
        } finally { $stream.Dispose() }
    } catch {
        return [pscustomobject]@{ Warnings = 0; Errors = 0 }
    }
}

function Copy-RdtLogToRemovableMedia {
    param([string]$LogPath)
    if (-not $LogPath -or -not (Test-Path -LiteralPath $LogPath -PathType Leaf)) {
        return [pscustomobject]@{ Ok = $false; Message = Get-RdtText 'Log file not found.' }
    }
    $drive = @([IO.DriveInfo]::GetDrives() | Where-Object { $_.DriveType -eq 'Removable' -and $_.IsReady }) | Select-Object -First 1
    if (-not $drive) {
        return [pscustomobject]@{ Ok = $false; Message = Get-RdtText 'No removable USB drive detected.' }
    }
    try {
        $dest = Join-Path $drive.RootDirectory.FullName ("RDT-Failure-{0}.log" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
        Copy-Item -LiteralPath $LogPath -Destination $dest -Force -ErrorAction Stop
        return [pscustomobject]@{ Ok = $true; Path = $dest; Message = Get-RdtText 'Copied to {0}' $dest }
    } catch {
        return [pscustomobject]@{ Ok = $false; Message = Get-RdtText 'Copy failed: {0}' $_.Exception.Message }
    }
}

function Get-RdtProgressOffset {
    <# How far the checklist is scrolled: the running step, or after a failure the one that failed, stands in the upper third. #>
    param([object[]]$Rows, [int]$RowHeight, [int]$SubHeight, [int]$ViewHeight, [switch]$Failed)
    $at = @{ running = $null; failed = $null }; $total = 0
    foreach ($row in $Rows) {
        if (-not $row.Sub -and $row.Status -in 'running', 'failed') { $at[[string]$row.Status] = $total }
        $total += $(if ($row.Sub) { $SubHeight } else { $RowHeight })
    }
    # A step that was passed over can have failed before: the last one is where the deployment stopped.
    $focus = $(if ($Failed) { $at.failed ?? $at.running } else { $at.running }) ?? 0
    [Math]::Max(0, [Math]::Min($focus - $ViewHeight / 3, $total - $ViewHeight))
}

function Get-RdtProgressDisplayRows {
    <# Checklist rows: every step (with duration or percent note), plus applications around the running one and any failed app pinned in view. #>
    param([object[]]$Rows, [int]$Visible = 6, [switch]$IncludeMore)
    foreach ($r in $Rows) {
        $items = @($r.Items | Where-Object { $_ })
        $finished = @($items | Where-Object { $_.Status -in 'done', 'failed' }).Count
        $sec = $r.PSObject.Properties['Seconds']?.Value
        $pct = $r.PSObject.Properties['Percent']?.Value
        $dur = if ($null -ne $sec -and $r.Status -in 'done', 'failed') { " $([char]0x00B7) $(Format-RdtDuration ([int]$sec))" } else { '' }
        $note = if ($items.Count -and $r.Status -eq 'running') { Get-RdtText '{0} of {1} done' $finished, $items.Count }
        elseif ($items.Count -and $r.Status -eq 'done') { "$(Get-RdtText '{0} apps' $items.Count)$dur" }
        elseif ($null -ne $pct -and $r.Status -eq 'running') {
            $about = [string]$r.PSObject.Properties['Note']?.Value
            if (-not $about) { $about = [string]$r.Group }
            if ($about) { "$about $([char]0x00B7) $pct%" } else { "$pct%" }
        } else { "$([string]$r.Group)$dur" }
        [pscustomobject]@{ Name = $r.Name; Status = $r.Status; Note = $note; Sub = $false; Percent = $pct }
        if (-not $items.Count -or $r.Status -notin 'running', 'done', 'failed') { continue }
        $now = $items.Count - 1
        for ($i = 0; $i -lt $items.Count; $i++) { if ($items[$i].Status -in 'running', 'pending') { $now = $i; break } }
        $first = [Math]::Max(0, [Math]::Min($now - 1, $items.Count - $Visible))
        $end = [Math]::Min($items.Count, $first + $Visible)
        $indices = [Collections.Generic.List[int]]::new()
        for ($i = 0; $i -lt $items.Count; $i++) {
            if ($items[$i].Status -eq 'failed' -and ($i -lt $first -or $i -ge $end)) { $indices.Add($i) }
        }
        for ($i = $first; $i -lt $end; $i++) { $indices.Add($i) }
        foreach ($i in $indices) {
            $status = [string]$items[$i].Status
            [pscustomobject]@{ Name = "$($i + 1). $($items[$i].Name)"; Status = $status; Sub = $true; Percent = $null
                Note = Get-RdtText $(switch ($status) { 'done' { 'Installed' } 'running' { 'Installing' } 'failed' { 'Failed' } default { 'Waiting' } }) }
        }
        if ($IncludeMore -and $indices.Count -lt $items.Count) {
            $more = $items.Count - $indices.Count
            [pscustomobject]@{ Name = Get-RdtText 'and {0} more' $more; Status = 'skipped'; Sub = $true; Note = ''; Percent = $null }
        }
    }
}
