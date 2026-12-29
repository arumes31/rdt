# A missing driver pack: the server downloads it while Windows is installed, and the driver step waits for it, but not for ever.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtDriverWaitMinutes {
    <# DriverPackWaitMinutes: how long the driver step waits, 20 by default. 0 asks the server for nothing. #>
    param($Variables)
    $minutes = 0
    $rule = Get-RdtVariable $Variables 'DriverPackWaitMinutes'
    if ($rule -and [int]::TryParse($rule, [ref]$minutes) -and $minutes -ge 0 -and $minutes -le 240) { return $minutes }
    20
}

function Find-RdtMissingPack {
    <# Make and Key of the vendor pack this PC lacks, or nothing. -Anywhere also takes the packs below a folder for one Windows. #>
    param($Variables, [switch]$Anywhere)
    if ((Get-RdtVariable $Variables 'InstallDrivers') -ieq 'NO' -or (Get-RdtDriverWaitMinutes $Variables) -le 0) { return }
    $pack = Get-RdtDriverPackKey $Variables
    if (-not $pack -or $pack.Make -notin 'Lenovo', 'Dell', 'HP') { return }
    # A site agent brings the packs of the master itself.
    $root = [string](Get-RdtVariable $Variables 'DEPLOYROOT')
    if (-not (Get-RdtVariable $Variables 'EventService') -or -not (Get-RdtVariable $Variables 'EventToken') -or (Get-RdtSiteAgent $root)) { return }
    if ((Find-RdtDriverPack $Variables).HasPack) { return }
    if ($Anywhere) {
        foreach ($folder in Get-ChildItem -LiteralPath (Join-Path $root 'DriverPacks') -Directory -ErrorAction SilentlyContinue) {
            if (Test-Path -LiteralPath (Join-Path $folder.FullName "$($pack.Make)\$($pack.Key)\DriverPack.txt") -PathType Leaf) { return }
        }
    }
    $pack
}

function Request-RdtDriverPack {
    <# Ask for the pack. Starts the download when there is none. Returns the answer, or nothing when the server has none to give. #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)]$Pack, [string]$LogPath)
    try {
        Invoke-RdtServerRequest -Variables $Variables -Purpose 'driver-pack' -Path '/events/driver-pack' -What "The driver pack $($Pack.Make) $($Pack.Key)" `
            -Body @{ make = $Pack.Make; key = $Pack.Key } -LogPath $LogPath -Attempts 1 -Quiet
    } catch { Write-RdtLog -Message "driver pack: $($_.Exception.Message)" -Path $LogPath }
}

function Start-RdtDriverPackLoad {
    <# At the start of a deployment that installs Windows. It never stops the deployment. #>
    param([Parameter(Mandatory)]$Variables, [string]$LogPath)
    $pack = Find-RdtMissingPack $Variables -Anywhere
    if (-not $pack) { return }
    $answer = Request-RdtDriverPack -Variables $Variables -Pack $pack -LogPath $LogPath
    if (-not $answer) { return }
    $text = switch ([string]$answer.state) {
        'loading' { 'is missing, the server downloads it while Windows is installed' }
        'failed' { "is missing, and the server could not download it: $($answer.text)" }
        default { return }
    }
    Write-RdtLog -Message "driver pack: $($pack.Make) $($pack.Key) $text" -Path $LogPath
}

function Wait-RdtDriverPack {
    <# Before the driver step: until the pack is there, but no longer than DriverPackWaitMinutes, or 5 minutes without any progress. #>
    param([Parameter(Mandatory)][hashtable]$Context, [int]$PollSeconds = 10, [int]$StuckSeconds = 300)
    if ($Context['Simulate']) { return }
    $pack = Find-RdtMissingPack $Context.Variables
    if (-not $pack) { return }
    $name = "$($pack.Make) $($pack.Key)"
    $minutes = Get-RdtDriverWaitMinutes $Context.Variables
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $moved = [Diagnostics.Stopwatch]::StartNew()
    $told = -300.0; $last = ''; $silent = 0
    $goOn = { param($why) Write-RdtLog -Message "driver pack: $name $why. Windows gets the other drivers that match" -Level WARN -Path $Context.LogPath }
    while ($true) {
        Assert-RdtStepTime
        $answer = Request-RdtDriverPack -Variables $Context.Variables -Pack $pack -LogPath $Context.LogPath
        if (-not $answer) {
            # The first answer decides whether this server can do it at all. Later a restart of it can come in between.
            if (-not $last -or ++$silent -ge 6) { return }
        } else {
            $silent = 0
            switch ([string]$answer.state) {
                'ready' { if ($last) { Write-RdtLog -Message "driver pack: $name is there after $([int]$clock.Elapsed.TotalSeconds) s" -Path $Context.LogPath }; return }
                'loading' {}
                'failed' { & $goOn "could not be downloaded: $($answer.text)"; return }
                default { return }
            }
            $now = "$($answer.state)|$($answer.text)|$($answer.done)"
            if ($now -ne $last) { $moved.Restart(); $last = $now }
        }
        if ($clock.Elapsed.TotalMinutes -ge $minutes) { & $goOn "is not there after $minutes min (DriverPackWaitMinutes)"; return }
        if ($moved.Elapsed.TotalSeconds -ge $StuckSeconds) { & $goOn "makes no progress any more"; return }
        if ($clock.Elapsed.TotalSeconds - $told -ge 300) {
            # Monitoring would report a silent PC otherwise.
            $told = $clock.Elapsed.TotalSeconds
            Send-RdtMonitorEvent -Context $Context -MessageId 41001 -Message "Waiting for the driver pack $name" -StepName 'Inject Drivers'
        }
        $share = if ($answer -and $answer.total) { ", $([int](100 * $answer.done / $answer.total)) %" } else { '' }
        Write-RdtLog -Message "driver pack: waiting for $name, $([int]$clock.Elapsed.TotalMinutes) of $minutes min at most$share" -Path $Context.LogPath
        Start-Sleep -Seconds $PollSeconds
    }
}
