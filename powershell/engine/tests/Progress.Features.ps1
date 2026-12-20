# Tests for the progress file and screen: Windows Update turned off, hidden current step, masked log line, paint. No window is shown.
Write-Host "`n-- Progress screen --"
$progressModule = Get-Module Rdt
$progressTemp = New-TempDir
$savedProgress = $env:RDT_PROGRESS
try {
    $env:RDT_PROGRESS = $null
    . (Join-Path (Split-Path -Parent $PSScriptRoot) 'Show-RdtProgress.ps1')
    $sequence = Join-Path $progressTemp 'ts.xml'
    Write-TestFile $sequence '<sequence version="3.00" name="W"><step type="SMS_TaskSequence_RunCommandLineAction" name="Prepare"><action>cmd.exe /c echo a</action></step><step type="SMS_TaskSequence_RunCommandLineAction" name="Windows Update"><action>cscript.exe "%SCRIPTROOT%\ZTIWindowsUpdate.wsf"</action></step><step type="SMS_TaskSequence_RunCommandLineAction" name="Finish"><action>cmd.exe /c echo b</action></step></sequence>'
    $context = @{ Completed = [System.Collections.Generic.HashSet[string]]::new(); Variables = @{ WindowsUpdate = 'NO' }; TaskSequence = $sequence
        LogPath = (Join-Path $progressTemp 'rdt.log'); Phase = 'FullOS' }
    $write = { param($key, $status)
        & $progressModule { param($c, $k, $s) Write-RdtProgress -Context $c -Key $k -Status $s } $context $key $status
        $data = Get-Content -LiteralPath (Join-Path $progressTemp 'RDTProgress.json') -Raw | ConvertFrom-Json
        [pscustomobject]@{ Data = $data; View = ConvertTo-RdtProgressView -Data $data } }
    $first = & $write '1' running
    Assert-Equal 'running,skipped,pending' (@($first.Data.Steps.Status) -join ',') 'progress: Windows Update turned off is skipped from the first write'
    Assert-Equal 'Step 1 of 2' $first.View.Counter 'progress: the step count leaves out updates turned off from the start'
    $null = & $write '1' done
    $update = & $write '2' running
    Assert-Equal 'done,skipped,pending' (@($update.Data.Steps.Status) -join ',') 'progress: the update step stays skipped while it runs'
    Assert-Equal 50 $update.View.Percent 'progress: updates turned off weigh nothing in the share done'
    Assert-Equal 'Step 2 of 2' $update.View.Counter 'progress: a hidden running step counts as the next visible step'
    Assert-Equal 'Finish' $update.View.Current 'progress: a hidden running step names the next visible step'
    $null = & $write '2' skipped
    $last = & $write '3' running
    Assert-Equal 'Step 2 of 2' $last.View.Counter 'progress: the next step keeps its number'
    $hiddenLast = $last.Data | ConvertTo-Json -Depth 6 | ConvertFrom-Json; $hiddenLast.Steps[2].Status = 'skipped'; $hiddenLast.Current = 2
    Assert-Equal 'Step 1 of 1' (ConvertTo-RdtProgressView -Data $hiddenLast).Counter 'progress: a hidden last step points at the last visible one'

    # The screen closes when told, when the deployment ended (not failed), and once the cleanup removed its file.
    $cleaning = [pscustomobject]@{ State = 'succeeded'; Close = $false; Steps = @([pscustomobject]@{ Key = 'cleanup'; Status = 'running' }) }
    $working = [pscustomobject]@{ State = 'running'; Close = $false; Steps = @([pscustomobject]@{ Key = '1'; Status = 'running' }) }
    $failedRun = [pscustomobject]@{ State = 'failed'; Close = $false; Steps = @() }
    Assert-True (Test-RdtProgressClose -Data $cleaning -EngineGone $false -FileGone $true) 'progress: the screen steps aside once the cleanup removed its file, before the finish page opens'
    Assert-True (-not (Test-RdtProgressClose -Data $working -EngineGone $false -FileGone $true)) 'progress: a missing file during the deployment keeps the screen'
    Assert-True (-not (Test-RdtProgressClose -Data $failedRun -EngineGone $true -FileGone $false)) 'progress: a failed deployment keeps its screen'
    Assert-True (Test-RdtProgressClose -Data $working -EngineGone $true -FileGone $false) 'progress: the screen closes when the engine ends without a failure'
    Assert-True (-not (Test-RdtProgressClose -Data $null -EngineGone $false -FileGone $true)) 'progress: no file read yet keeps the screen'

    # The newest log line on screen never shows a password typed as a command-line switch.
    $log = Join-Path $progressTemp 'secrets.log'
    foreach ($line in 'run setup.exe -p s3cret /quiet', 'run tool -pw s3cret', 'run tool --password s3cret', 'run tool /password:s3cret', 'run tool /p:s3cret') {
        & $progressModule { param($m, $p) Write-RdtLog -Message $m -Path $p 6>$null } $line $log
        $shown = Get-RdtProgressLogTail -Path $log
        Assert-True (-not $shown.Contains('s3cret') -and $shown.Contains('********')) "progress: the log line hides the password of '$line'"
    }
    foreach ($line in 'mkdir -path C:\Temp', 'msiexec /passive /qn', 'Install-Thing -PassThru') {
        Assert-Equal $line (& $progressModule { param($m) Hide-RdtSecrets $m } $line) "secrets: '$line' is left as it is"
    }
    # Registered shortest first: the HashSet's order must not leave the tail of the longer secret visible.
    $nested = & $progressModule { Add-RdtSecret 'Kx9q'; Add-RdtSecret 'Kx9qZ7mw'; Hide-RdtSecrets 'join with Kx9qZ7mw' }
    Assert-Equal 'join with ********' $nested 'secrets: a secret containing a shorter one is masked whole'

    # The screen's paint handlers, run on a bitmap: the script without its window.
    $screen = (Get-Content -LiteralPath (Join-Path (Split-Path -Parent $PSScriptRoot) 'Show-RdtProgress.ps1') -Raw).Replace('$PSScriptRoot', "'$(Split-Path -Parent $PSScriptRoot)'")
    $screen = $screen -replace '(?m)^\[void\]\$form\.ShowDialog\(\)\s*$', ''
    $painted = & {
        . ([scriptblock]::Create($screen)) -ProgressPath (Join-Path $progressTemp 'RDTProgress.json') -EnginePid 0
        $script:view = $update.View; $script:network = @('Ethernet 10.0.0.5/24')
        $onPaint = [Windows.Forms.Control].GetMethod('OnPaint', [Reflection.BindingFlags]'NonPublic, Instance')
        $bitmap = [Drawing.Bitmap]::new(1400, 1080); $g = [Drawing.Graphics]::FromImage($bitmap)
        try {
            foreach ($box in $left, $right, $left) { [void]$onPaint.Invoke($box, @([Windows.Forms.PaintEventArgs]::new($g, [Drawing.Rectangle]::new(0, 0, 1400, 1080)))) }
            # An animation frame: the bar alone.
            [void]$onPaint.Invoke($left, @([Windows.Forms.PaintEventArgs]::new($g, $script:barRect)))
            if ($script:barRect -and $script:dotRect) { 'painted' } else { 'no bar or live dot' }
        } catch { "failed: $($_.Exception.InnerException.Message)" } finally { $g.Dispose(); $bitmap.Dispose(); $form.Dispose() }
    }
    Assert-Equal 'painted' $painted 'progress screen: both panels and an animation frame paint without errors'
} finally {
    $env:RDT_PROGRESS = $savedProgress
    Remove-Item -LiteralPath $progressTemp -Recurse -Force -ErrorAction SilentlyContinue
}
