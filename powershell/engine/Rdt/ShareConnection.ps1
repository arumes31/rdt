# Network and SMB connection to the deployment share. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtNetUsePlan {
    <#
        net.exe arguments for connecting DeployRoot with Bootstrap.ini's
        UserID/UserDomain/UserPassword (legacy semantics), plus a display form
        with the password masked. Returns $null for a non-UNC root.
    #>
    param([string]$Root, $Settings)

    if (-not $Root -or -not $Root.StartsWith('\\')) { return $null }
    if (-not $Settings) { $Settings = @{} }
    # net use takes \\server\share, not a path below it.
    $parts = $Root.TrimStart('\').Split('\', [StringSplitOptions]::RemoveEmptyEntries)
    $unc = if ($parts.Count -ge 2) { "\\$($parts[0])\$($parts[1])" } else { $Root.TrimEnd('\') }
    $user = if ($Settings.ContainsKey('UserID')) { [string]$Settings['UserID'] } else { '' }
    if ($user -and -not $user.Contains('\') -and -not $user.Contains('@') -and $Settings.ContainsKey('UserDomain') -and $Settings['UserDomain']) {
        $user = "$($Settings['UserDomain'])\$user"
    }
    $display = @('use', $unc)
    if ($user) {
        if ($Settings.ContainsKey('UserPassword') -and $Settings['UserPassword']) { $display += '********' }
        $display += "/user:$user"
    }
    $display += '/persistent:no'
    [pscustomobject]@{
        Server = $unc.TrimStart('\').Split('\')[0]
        Share = $unc
        User = $user
        Display = "net $($display -join ' ')"
        # Retry while WinPE's network and the server come up: 12 tries, ~2 minutes.
        Attempts = 12
        DelaySeconds = 10
    }
}

function Wait-RdtNetwork {
    <#
        WinPE's winpeshl starts pwsh directly, so nothing has started the
        network: wpeutil loads the NIC drivers and starts DHCP (not wpeinit,
        which would also run X:\Unattend.xml's legacy LiteTouch.wsf), then
        wait for a routable IPv4 address.
    #>
    param([int]$TimeoutSeconds = 120, [switch]$Reinitialize, [string]$LogPath)

    if ((Get-RdtCurrentPhase) -ne 'WinPE') { return $true }
    if ($Reinitialize -or -not $script:RdtNetworkStarted) {
        $wpeutil = Join-Path $env:SystemRoot 'System32\wpeutil.exe'
        if (Test-Path -LiteralPath $wpeutil) {
            Write-RdtLog -Message 'network: wpeutil InitializeNetwork' -Path $LogPath
            Write-RdtStatus 'Starting the network' -LogPath $LogPath
            & $wpeutil InitializeNetwork | Out-Null
        }
        $script:RdtNetworkStarted = $true
    }
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        $ips = @(foreach ($nic in [Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
                if ($nic.OperationalStatus -ne 'Up' -or $nic.NetworkInterfaceType -eq 'Loopback') { continue }
                foreach ($ua in $nic.GetIPProperties().UnicastAddresses) {
                    if ($ua.Address.AddressFamily -ne [Net.Sockets.AddressFamily]::InterNetwork) { continue }
                    $ip = $ua.Address.ToString()
                    if ($ip -notmatch '^(169\.254|127)\.') { $ip }
                }
            })
        if ($ips.Count) {
            Write-RdtLog -Message "network: up ($($ips -join ', '))" -Path $LogPath
            return $true
        }
        Start-Sleep -Milliseconds 500
    } while ((Get-Date) -lt $deadline)
    Write-RdtLog -Message "network: no IPv4 address after $TimeoutSeconds s (missing NIC driver in the boot image?)" -Level WARN -Path $LogPath
    return $false
}

function Import-RdtWinPENetworkDriver {
    param([string]$Path, [string]$LogPath)

    if (-not $Path -or $Path.StartsWith('\\')) { throw 'WinPENetworkDriverPath must point to a local INF or folder' }
    $item = Get-Item -LiteralPath $Path -ErrorAction Stop
    $drivers = if ($item.PSIsContainer) { Get-ChildItem -LiteralPath $item.FullName -Recurse -File -Filter '*.inf' }
        elseif ($item.Extension -ieq '.inf') { $item }
    if (-not $drivers) { throw "no network driver INF found at $Path" }
    $loaded = $false
    foreach ($driver in $drivers) {
        Write-RdtLog -Message "network: loading $($driver.FullName)" -Path $LogPath
        & drvload.exe $driver.FullName | Out-Null
        if ($LASTEXITCODE -eq 0) { $loaded = $true }
        else { Write-RdtLog -Message "network: drvload exited $LASTEXITCODE for $($driver.Name)" -Level WARN -Path $LogPath }
    }
    if (-not $loaded) { throw "no network driver loaded from $Path" }
}

function Test-RdtDeployControlRead {
    param([string]$Path)

    try {
        $stream = [IO.File]::OpenRead($Path)
        try { [void]$stream.ReadByte() }
        finally { $stream.Dispose() }
        return $true
    } catch { return $false }
}

function Invoke-RdtSmbConnection {
    param([string]$Share, [string]$User, $Settings)

    # WNet returns the Win32 error number directly, independent of OS language.
    if (-not ('RdtSmb' -as [type])) {
        Add-Type -Name RdtSmb -Namespace '' -MemberDefinition @'
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
private struct NetResource {
    public int Scope, Type, DisplayType, Usage;
    public string LocalName, RemoteName, Comment, Provider;
}

[DllImport("mpr.dll", CharSet = CharSet.Unicode)]
private static extern int WNetAddConnection2(ref NetResource resource, string password, string user, int flags);

public static int Connect(string share, string user, string password) {
    var resource = new NetResource { Type = 1, RemoteName = share };
    return WNetAddConnection2(ref resource, password, user, 0);
}
'@
    }
    $password = if ($User) { Get-RdtVariable $Settings 'UserPassword' }
    return [RdtSmb]::Connect($Share, $(if ($User) { $User }), $(if ($Password) { $Password }))
}

function Connect-RdtDeployRoot {
    param([string]$Root, $Settings = @{}, [string]$LogPath)

    $plan = Get-RdtNetUsePlan -Root $Root -Settings $Settings
    if (-not $plan) { return }
    $driver = Get-RdtVariable $Settings 'WinPENetworkDriverPath'
    $online = Wait-RdtNetwork -TimeoutSeconds $(if ($driver) { 12 } else { 120 }) -LogPath $LogPath
    if (-not $online -and $driver) {
        Import-RdtWinPENetworkDriver -Path $driver -LogPath $LogPath
        $online = Wait-RdtNetwork -Reinitialize -LogPath $LogPath
    }
    if (-not $online) { throw 'network initialization: no IPv4 address. Check the WinPE network driver and DHCP.' }

    $controlFile = "$($Root.TrimEnd('\'))\Control\CustomSettings.ini"
    $resolved = $false
    $code = 0
    for ($i = 1; $i -le $plan.Attempts; $i++) {
        if (-not $resolved) {
            Write-RdtStatus "Resolving $($plan.Server)" -LogPath $LogPath
            Write-RdtLog -Message "DNS: resolving $($plan.Server)" -Path $LogPath
            try {
                $addresses = [Net.Dns]::GetHostAddresses($plan.Server)
                $resolved = $addresses.Count -gt 0
            } catch { Write-RdtLog -Message "DNS: $($_.Exception.Message)" -Level WARN -Path $LogPath }
        }
        if ($resolved) {
            Write-RdtStatus "Connecting to $($plan.Share) over SMB" -LogPath $LogPath
            Write-RdtLog -Message "SMB: connecting to $($plan.Share) (attempt $i/$($plan.Attempts))" -Path $LogPath
            if (-not $plan.User -and (Test-RdtDeployControlRead -Path $controlFile)) { return }
            $code = Invoke-RdtSmbConnection -Share $plan.Share -User $plan.User -Settings $Settings
            if ($code -eq 0) { return }
            if ($code -eq 1219) {
                if (Test-RdtDeployControlRead -Path $controlFile) { return }
                throw "SMB error 1219: the existing session cannot read $controlFile. Reconnect with an account that can read the deployment share."
            }
            if ($code -in 5, 65, 86, 1244, 1317, 1326, 1327, 1328, 1329, 1330, 1331, 1385, 1793, 1907, 1909) {
                throw "SMB authentication or access denied for $($plan.Share) (Windows error $code). Check the Bootstrap.ini account, password and share permissions.$(if ($why = Resolve-RdtErrorCode -Source smb -Code $code) { " $($why.Cause) $($why.Action)" })"
            }
            Write-RdtLog -Message "SMB: connection to $($plan.Share) unavailable (Windows error $code)" -Level WARN -Path $LogPath
        }
        if ($i -lt $plan.Attempts) { Start-Sleep -Seconds $plan.DelaySeconds }
    }
    if (-not $resolved) { throw "DNS: cannot resolve $($plan.Server) after $($plan.Attempts) attempts" }
    throw "SMB: $($plan.Share) unavailable after $($plan.Attempts) attempts (Windows error $code). Check the share and connectivity on TCP 445.$(if ($why = Resolve-RdtErrorCode -Source smb -Code $code) { " $($why.Cause) $($why.Action)" })"
}
