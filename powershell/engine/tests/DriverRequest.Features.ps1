# A missing driver pack: asked for at the start, waited for before the driver step.
# Dot-sourced by Rdt.Tests.ps1.
Write-Host "`n-- Driver pack on request --"
$drqModule = Get-Module Rdt
$drqTemp = New-TempDir
try {
    $drqShare = Join-Path $drqTemp 'share'
    New-Item -ItemType Directory -Force -Path (Join-Path $drqShare 'DriverPacks') | Out-Null
    $drqRun = { param($What, $Answers, $Extra = @{}, $Wait = @{})
        & $drqModule { param($what, $answers, $extra, $wait, $share, $log)
            $script:drqAnswers = [Collections.Generic.Queue[object]]::new([object[]]$answers); $script:drqPacks = "$share\DriverPacks"; $script:drqAsked = [Collections.Generic.List[object]]::new()
            $old = @{ Post = ${function:Send-RdtServerPost}; Event = ${function:Send-RdtMonitorEvent} }
            Set-Item function:script:Send-RdtMonitorEvent { }
            Set-Item function:script:Send-RdtServerPost { param($Uri, $Token, $Body, $TimeoutSeconds)
                $script:drqAsked.Add("$Uri $($Body.make) $($Body.key)")
                $next = if ($script:drqAnswers.Count -gt 1) { $script:drqAnswers.Dequeue() } else { $script:drqAnswers.Peek() }
                if ($next -is [int]) { return [pscustomobject]@{ Status = $next; Body = $null; Error = 'x' } }
                if ($next.state -eq 'ready') { [void](New-Item -ItemType Directory -Force "$script:drqPacks\Lenovo\21XY"); Set-Content "$script:drqPacks\Lenovo\21XY\DriverPack.txt" 'Model=21XY' }
                [pscustomobject]@{ Status = 200; Body = [pscustomobject]$next; Error = '' } }
            Set-Item function:script:Start-Sleep { param($Seconds) }
            Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
            $v = @{ DEPLOYROOT = $share; Make = 'LENOVO'; Model = '21XYCTO1WW'; EventService = 'https://rdt.example.com'; EventToken = 'shared'; LTIGUID = '{1}'; RdtReportToken = 'own' }
            foreach ($k in $extra.Keys) { $v[$k] = $extra[$k] }
            try { if ($what -eq 'start') { Start-RdtDriverPackLoad -Variables $v -LogPath $log } else { Wait-RdtDriverPack -Context @{ Variables = $v; LogPath = $log; Simulate = $false } @wait } }
            finally { Set-Item function:script:Send-RdtServerPost $old.Post; Set-Item function:script:Send-RdtMonitorEvent $old.Event; Remove-Item function:Start-Sleep }
            [pscustomobject]@{ Asked = @($script:drqAsked); Log = if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Raw } else { '' } }
        } $What $Answers $Extra $Wait $drqShare (Join-Path $drqTemp 'drq.log') }
    $loading = @{ state = 'loading'; text = 'x'; done = 5; total = 10 }

    $r = & $drqRun 'start' @($loading)
    Assert-Equal 'https://rdt.example.com/events/driver-pack Lenovo 21XY' ($r.Asked -join '|') 'a PC without its pack asks for it at the start'
    Assert-Contains $r.Log 'the server downloads it while Windows is installed' 'and the log says so'
    Assert-Equal 0 (& $drqRun 'start' @($loading) @{ DriverPackWaitMinutes = '0' }).Asked.Count '0 minutes turn it off'
    Assert-Equal 0 (& $drqRun 'start' @($loading) @{ Make = 'Microsoft Corporation' }).Asked.Count 'a PC without vendor packs asks for nothing'
    Assert-Equal 0 (& $drqRun 'start' @($loading) @{ EventService = '' }).Asked.Count 'without a server there is nobody to ask'
    $r = & $drqRun 'start' @(404)
    Assert-True ($r.Asked.Count -eq 1 -and $r.Log -notmatch '\[(WARN|ERROR)\]') 'an older server is no problem'

    # The sequence names the folder for one Windows only in the driver step.
    $drqScoped = Join-Path $drqShare 'DriverPacks\Windows 11 x64\Lenovo\21XY'
    Write-TestFile (Join-Path $drqScoped 'DriverPack.txt') 'x'
    Assert-Equal 0 (& $drqRun 'start' @($loading)).Asked.Count 'a pack in a folder for one Windows is not downloaded again'
    Remove-Item -LiteralPath (Split-Path (Split-Path $drqScoped)) -Recurse

    $r = & $drqRun 'wait' @($loading, @{ state = 'loading'; text = 'x'; done = 9; total = 10 }, @{ state = 'ready' })
    Assert-True ($r.Asked.Count -eq 3 -and $r.Log -match 'waiting for Lenovo 21XY.*50 %' -and $r.Log -match 'is there after' -and $r.Log -notmatch '\[WARN\]') 'the driver step waits until the pack is there'
    Assert-Equal 0 (& $drqRun 'wait' @($loading)).Asked.Count 'a pack that is there is not asked for'
    Remove-Item -LiteralPath (Join-Path $drqShare 'DriverPacks\Lenovo') -Recurse
    $r = & $drqRun 'wait' @(@{ state = 'failed'; text = 'the vendor does not answer' })
    Assert-True ($r.Asked.Count -eq 1 -and $r.Log -match '\[WARN\].*the vendor does not answer.*other drivers that match') 'a failed download is a warning, and it goes on'
    $r = & $drqRun 'wait' @($loading) @{} @{ StuckSeconds = 0 }
    Assert-True ($r.Log -match '\[WARN\].*no progress') 'a download that stands still is not waited for'
    $r = & $drqRun 'wait' @($loading, 0)
    Assert-True ($r.Asked.Count -eq 7 -and $r.Log -notmatch '\[ERROR\]') 'a server that is gone is asked again for a while only'
    Assert-Equal 1 (& $drqRun 'wait' @(404)).Asked.Count 'an older server is asked once'
} finally { Remove-Item -LiteralPath $drqTemp -Recurse -Force -ErrorAction SilentlyContinue }
