# WinPE clock: set from the deployment server before HTTPS is used. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtServerDate {
    <# The Date header of $Uri, over a connection whose certificate must be valid in everything but its dates:
       the clock this corrects is what makes valid certificates look expired. $null when there is no answer. #>
    param([Parameter(Mandatory)][string]$Uri)
    if (-not ('RdtClockProbe' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Net.Http;
using System.Net.Security;
using System.Security.Cryptography.X509Certificates;
public static class RdtClockProbe {
    public static DateTimeOffset? ServerDate(string uri) {
        var handler = new HttpClientHandler { AllowAutoRedirect = false };
        handler.ServerCertificateCustomValidationCallback = (message, cert, chain, errors) => {
            if (errors == SslPolicyErrors.None) return true;
            if (errors != SslPolicyErrors.RemoteCertificateChainErrors || chain == null) return false;
            foreach (var status in chain.ChainStatus) {
                if (status.Status != X509ChainStatusFlags.NotTimeValid && status.Status != X509ChainStatusFlags.NotTimeNested) return false;
            }
            return true;
        };
        using (var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(10) })
        using (var response = client.Send(new HttpRequestMessage(HttpMethod.Head, uri))) {
            return response.Headers.Date;
        }
    }
}
'@
    }
    [RdtClockProbe]::ServerDate($Uri)
}

function Sync-RdtClock {
    <#
        WinPE reads the hardware clock as Pacific time, so its clock can be hours off and the monitoring
        server's certificate fails as expired or not yet valid. With an HTTPS EventService, set the time zone
        the new Windows gets (so the hardware clock is written as it will read it) and take the time from the
        server when it differs by more than two minutes. Best effort: a failure is logged, never fatal.
    #>
    param([Parameter(Mandatory)]$Variables, [string]$LogPath,
        [scriptblock]$ServerDate = { param($Uri) Get-RdtServerDate -Uri $Uri },
        [scriptblock]$SetZone = { param($Id) Set-TimeZone -Id $Id -ErrorAction Stop },
        [scriptblock]$SetClock = { param($Time) Set-Date -Date $Time -ErrorAction Stop | Out-Null })

    $service = ([string](Get-RdtVariable $Variables 'EventService')).TrimEnd('/')
    if (-not $service.StartsWith('https://', [StringComparison]::OrdinalIgnoreCase)) { return }
    $zone = Get-RdtVariable $Variables 'TimeZoneName'
    if ($zone) {
        try { & $SetZone $zone }
        catch { Write-RdtLog -Level WARN -Path $LogPath -Message "clock: cannot set time zone '$zone': $($_.Exception.Message)" }
    }
    try {
        $server = & $ServerDate $service
        if (-not $server) { throw 'no Date header' }
        $offset = ([DateTimeOffset]$server - [DateTimeOffset]::UtcNow).TotalSeconds
        if ([Math]::Abs($offset) -le 120) { return }
        [TimeZoneInfo]::ClearCachedData()  # local time in the zone just set
        & $SetClock ([DateTimeOffset]$server).LocalDateTime
        Write-RdtLog -Path $LogPath -Message "clock: set from $service, it was $([Math]::Round([Math]::Abs($offset) / 60)) min off"
    } catch {
        Write-RdtLog -Level WARN -Path $LogPath -Message "clock: cannot read the time from ${service}: $($_.Exception.Message)"
    }
}
