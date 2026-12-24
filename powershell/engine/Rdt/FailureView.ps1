# The choice on the failure screen: what it shows and how the answer reaches the engine.
# Part of the Rdt module and dot-sourced by Show-RdtProgress.ps1.

function Get-RdtAnswerPath {
    <# The progress screen runs as the signed-in user, so its answer goes into a file beside the progress file. #>
    param([Parameter(Mandatory)][string]$ProgressPath)
    "$ProgressPath.answer"
}

function Write-RdtFailureAnswer {
    <# Called by the progress screen. Returns '' or why the answer could not be written. #>
    param([Parameter(Mandatory)][string]$ProgressPath, [Parameter(Mandatory)][string]$Id, [Parameter(Mandatory)][string]$Choice, [switch]$Confirmed)
    try {
        # Written into the file the engine made: the user may not create files in every folder.
        [IO.File]::WriteAllText((Get-RdtAnswerPath $ProgressPath), (@{ Id = $Id; Choice = $Choice; Confirmed = [bool]$Confirmed } | ConvertTo-Json -Compress))
        ''
    } catch { "The answer could not be sent: $($_.Exception.Message)" }
}

function Read-RdtFailureAnswer {
    <# Called by the engine: 'retry', 'skip', 'stop', or '' while nothing usable is there. Anybody at the PC can write the file, so only an allowed answer to this very question counts. #>
    param([Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][string]$Id, [Parameter(Mandatory)]$Choice)
    try {
        $file = [IO.FileInfo]::new($Path)
        if (-not $file.Exists -or $file.Length -eq 0 -or $file.Length -gt 1024) { return '' }
        $answer = [IO.File]::ReadAllText($Path) | ConvertFrom-Json -ErrorAction Stop
        if ([string]$answer.Id -cne $Id) { return '' }
        switch ([string]$answer.Choice) {
            'stop' { return 'stop' }
            'skip' { if ($Choice.CanSkip) { return 'skip' } }
            'retry' { if (-not $Choice.Erases -or $answer.Confirmed -eq $true) { return 'retry' } }
        }
    } catch { Write-Verbose "failure answer: $($_.Exception.Message)" }  # half written: read again in a moment
    ''
}

function Get-RdtFailureChoiceView {
    <# Buttons and texts of the failure screen from the progress JSON; Open is $false when nobody waits for an answer any more. #>
    param([AllowNull()]$Data, [bool]$EngineGone, [DateTimeOffset]$Now = [DateTimeOffset]::UtcNow)
    $choice = if ($Data) { $Data.PSObject.Properties['Choice']?.Value }
    $failure = if ($Data) { $Data.PSObject.Properties['Failure']?.Value }
    $why = ''
    if ($failure -and $failure.Cause) {
        $name = (@($failure.SourceName, $failure.Code) | Where-Object { $_ }) -join ' '
        $why = "$name`: $($failure.Cause)`r`nWhat to do: $($failure.Action)"
    }
    $left = if ($choice) { [Math]::Max(0, [long]$choice.Until - $Now.ToUnixTimeSeconds()) } else { 0 }
    $open = [bool]$choice -and -not $EngineGone -and $Data.State -eq 'failed'
    $later = [bool]$(if ($choice) { $choice.PSObject.Properties['Later']?.Value } elseif ($Data) { $Data.PSObject.Properties['Later']?.Value })
    if ($later) { $why = (@($why, (Get-RdtText 'Windows works. What is missing can be done later: "Finish RDT deployment" on the desktop.')) | Where-Object { $_ }) -join "`r`n" }
    [pscustomobject]@{
        Open     = $open
        Later    = $later
        CanClose = $later -and -not $open
        Id       = if ($choice) { [string]$choice.Id } else { '' }
        CanSkip  = $open -and [bool]$choice.CanSkip
        Erases   = $open -and [bool]$choice.Erases
        Why      = $why
        Title    = if ($open) { "`"$($choice.Step)`" failed" } else { '' }
        Hint     = if (-not $open) { '' }
            elseif ($left -ge 60) { "Without an answer the deployment stops in $([int][Math]::Ceiling($left / 60)) min." }
            else { "Without an answer the deployment stops in $left s." }
        Question = if ($open -and $choice.Erases) { "This step erases data on the disk again. Everything written since then is lost.`n`nRun `"$($choice.Step)`" again?" } else { '' }
    }
}
