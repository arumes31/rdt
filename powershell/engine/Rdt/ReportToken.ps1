# A token for the reports of this deployment only. All PCs know the shared EventToken, so it cannot prove which of them
# reports: at its first report a PC exchanges it for a token of its own, which ends with the deployment.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtReportToken {
    <# The token for reports, the summary and the screen: the own one, or the shared one without it. #>
    param([Parameter(Mandatory)]$Variables)
    $own = Get-RdtVariable $Variables 'RdtReportToken'
    if ($own) { return $own }
    Get-RdtVariable $Variables 'EventToken'
}

function Request-RdtReportToken {
    <#
        Exchange EventToken for a token of this deployment, once. $false only when the server does not answer.
        A server that does not know the exchange, or refuses it, goes on with the shared token.
        Both variables end in Token: the saved state keeps them encrypted, and logs mask them.
    #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $v = $Context.Variables
    if ($Context.Simulate -or $Context['SharedReportToken'] -or (Get-RdtVariable $v 'RdtReportToken')) { return $true }
    $shared = Get-RdtVariable $v 'EventToken'
    if (-not $shared -or (Get-RdtSiteAgent (Get-RdtVariable $v 'DEPLOYROOT'))) { return $true }
    $service = Get-RdtEventService -Variables $v -LogPath $Context.LogPath
    if (-not $service) { return $true }
    if (-not (Get-RdtVariable $v 'LTIGUID')) { $v['LTIGUID'] = [guid]::NewGuid().ToString('B') }
    # With the same proof the PC may ask again: the first answer can get lost.
    if (-not (Get-RdtVariable $v 'RdtReportProofToken')) {
        $v['RdtReportProofToken'] = [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32)).ToLowerInvariant()
        Add-RdtSecret $v['RdtReportProofToken']
    }
    $body = @{ uniqueID = $v['LTIGUID']; proof = $v['RdtReportProofToken'] } | ConvertTo-Json -Compress
    try {
        $answer = Invoke-WebRequest -Method Post -Uri "$service/events/token" -Headers @{ Authorization = "Bearer $shared" } `
            -ContentType 'application/json; charset=utf-8' -Body $body -MaximumRedirection 0 -TimeoutSec 5 -SkipHttpErrorCheck -ErrorAction Stop
    } catch { return $false }
    $token = ''
    if ($answer.StatusCode -eq 200) {
        try { $token = [string]($answer.Content | ConvertFrom-Json -ErrorAction Stop).token } catch { $token = '' }
    }
    if ($token -match '^[0-9a-f]{64}$') {
        $v['RdtReportToken'] = $token
        Add-RdtSecret $token
        # The screen opens with a token derived from it.
        [void]$Context.Remove('ScreenAccess')
        return $true
    }
    $Context.SharedReportToken = $true
    # 404 and 405 come from a server that is older than this engine.
    if ($answer.StatusCode -notin 404, 405) {
        Write-RdtLog -Message "monitoring: no token of its own for this PC (HTTP $([int]$answer.StatusCode)), reporting with EventToken" -Level WARN -Path $Context.LogPath
    }
    return $true
}

function Send-RdtAuthenticatedReport {
    <#
        One report with the token of this deployment. After a 401 the server has forgotten it: exchange EventToken again, once.
        A report that gets no answer is only a warning when it keeps happening: the network comes and goes with restarts and
        new network drivers, and the next report says it all again.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Service, [Parameter(Mandatory)][string]$Body)
    $problem = 'no answer'
    foreach ($try in 1, 2) {
        if (-not (Request-RdtReportToken -Context $Context)) { break }
        try {
            $answer = Invoke-WebRequest -Method Post -Uri "$Service/events" -Headers @{ Authorization = "Bearer $(Get-RdtReportToken $Context.Variables)" } `
                -ContentType 'application/json; charset=utf-8' -Body $Body -MaximumRedirection 0 -TimeoutSec 5 -SkipHttpErrorCheck -ErrorAction Stop
        } catch { break }
        if ($answer.StatusCode -ge 200 -and $answer.StatusCode -lt 300) { $Context['ReportsLost'] = 0; return }
        $problem = "HTTP $([int]$answer.StatusCode)"
        if ($try -gt 1 -or $answer.StatusCode -ne 401 -or -not (Get-RdtVariable $Context.Variables 'RdtReportToken')) { break }
        $Context.Variables['RdtReportToken'] = ''
    }
    $lost = if ($problem -eq 'no answer') { [int]$Context['ReportsLost'] + 1 } else { 3 }
    $Context['ReportsLost'] = if ($lost -ge 3) { 0 } else { $lost }
    Write-RdtLog -Message "monitoring: authenticated report failed ($problem)" -Level $(if ($lost -ge 3) { 'WARN' } else { 'INFO' }) -Path $Context.LogPath
}
