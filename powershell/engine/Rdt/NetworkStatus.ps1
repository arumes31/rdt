function Get-RdtNetworkStatus {
    <#
        The connected network adapters for the wizard and the progress screen: IPv4 address, DHCP, link speed,
        gateway. .NET only, so it works in WinPE without WMI and costs no network traffic.
    #>
    foreach ($nic in [System.Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
        if ($nic.OperationalStatus -ne 'Up' -or $nic.NetworkInterfaceType -in 'Loopback', 'Tunnel') { continue }
        $ip = $nic.GetIPProperties()
        $v4 = @($ip.UnicastAddresses | Where-Object { $_.Address.AddressFamily -eq 'InterNetwork' }) | Select-Object -First 1
        if (-not $v4) { continue }
        $dhcp = try { $ip.GetIPv4Properties().IsDhcpEnabled } catch { $false }
        $gateway = @($ip.GatewayAddresses | Where-Object { $_.Address.AddressFamily -eq 'InterNetwork' }) | Select-Object -First 1
        [pscustomobject]@{
            Name    = $nic.Name
            Address = [string]$v4.Address
            Prefix  = $v4.PrefixLength
            Dhcp    = [bool]$dhcp
            Speed   = [long]$nic.Speed
            Gateway = if ($gateway) { [string]$gateway.Address } else { '' }
        }
    }
}

function Test-RdtNetworkDegraded {
    <# True when no adapter is up, DHCP failed (169.254.*), or no default gateway exists. #>
    param([object[]]$Status)
    $nic = @($Status | Sort-Object { -not $_.Gateway }) | Select-Object -First 1
    if (-not $nic) { return $true }
    ($nic.Address -like '169.254.*') -or (-not $nic.Gateway)
}

function Format-RdtNetworkStatus {
    <# Two short lines for a sidebar: address and how it came, then speed and gateway. An adapter with a gateway goes first. #>
    param([object[]]$Status)
    $nic = @($Status | Sort-Object { -not $_.Gateway }) | Select-Object -First 1
    if (-not $nic) { return @(Get-RdtText 'No network connection') }
    $how = Get-RdtText $(if ($nic.Address -like '169.254.*') { 'no DHCP answer' } elseif ($nic.Dhcp) { 'DHCP' } else { 'static' })
    $speed = if ($nic.Speed -ge 1e9) { '{0:0.#} Gbit/s' -f ($nic.Speed / 1e9) } elseif ($nic.Speed -gt 0) { '{0:0} Mbit/s' -f ($nic.Speed / 1e6) } else { Get-RdtText 'speed unknown' }
    $gateway = if ($nic.Gateway) { Get-RdtText 'gateway {0}' $nic.Gateway } else { Get-RdtText 'no gateway' }
    @("IP $($nic.Address)/$($nic.Prefix) $([char]0x00B7) $how", "$speed $([char]0x00B7) $gateway")
}
