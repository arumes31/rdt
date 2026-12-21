# Windows Autopilot and Microsoft Entra ID. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtAutopilotDevice {
    <# The device hash as Get-WindowsAutopilotInfo reads it (MDM WMI bridge, full OS, admin or SYSTEM). #>
    param([scriptblock]$Cim = {
            param($Namespace, $Class, $Filter)
            $p = @{ Namespace = $Namespace; ClassName = $Class; ErrorAction = 'Stop' }
            if ($Filter) { $p['Filter'] = $Filter }
            Get-CimInstance @p
        })

    $detail = & $Cim 'root/cimv2/mdm/dmmap' 'MDM_DevDetail_Ext01' "InstanceID='Ext' AND ParentID='./DevDetail'" | Select-Object -First 1
    $hash = if ($detail) { [string]$detail.DeviceHardwareData } else { '' }
    if (-not $hash) { throw 'no hardware hash in MDM_DevDetail_Ext01 (full OS with admin rights required)' }
    $bios = & $Cim 'root/cimv2' 'Win32_BIOS' '' | Select-Object -First 1
    $serial = if ($bios) { [string]$bios.SerialNumber } else { '' }
    $license = try { & $Cim 'root/cimv2' 'SoftwareLicensingService' '' | Select-Object -First 1 } catch { $null }
    $key = if ($license) { [string]$license.OA3xOriginalProductKey } else { '' }
    [pscustomobject]@{ SerialNumber = $serial.Trim(); ProductKey = $key; HardwareHash = $hash }
}

function ConvertTo-RdtAutopilotCsv {
    <# Intune import CSV, as Get-WindowsAutopilotInfo writes it: unquoted, Product ID left empty. #>
    param([Parameter(Mandatory)]$Device, [string]$GroupTag, [string]$AssignedUser)

    $head = @('Device Serial Number', 'Windows Product ID', 'Hardware Hash')
    $row = @($Device.SerialNumber, '', $Device.HardwareHash)
    if ($GroupTag -or $AssignedUser) { $head += 'Group Tag'; $row += $GroupTag }
    if ($AssignedUser) { $head += 'Assigned User'; $row += $AssignedUser }
    if (@($row | Where-Object { "$_" -match '[,"\r\n]' })) { throw 'Autopilot CSV values must not contain commas, quotes or line breaks' }
    ($head -join ',') + "`r`n" + ($row -join ',') + "`r`n"
}

function New-RdtClientAssertion {
    <# Signed JWT for the certificate client-credentials flow (RS256, x5t header). #>
    param([Parameter(Mandatory)][System.Security.Cryptography.X509Certificates.X509Certificate2]$Certificate,
        [Parameter(Mandatory)][string]$ClientId, [Parameter(Mandatory)][string]$Audience)

    $b64 = { param([byte[]]$b) [Convert]::ToBase64String($b).TrimEnd('=').Replace('+', '-').Replace('/', '_') }
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $header = @{ alg = 'RS256'; typ = 'JWT'; x5t = (& $b64 $Certificate.GetCertHash()) } | ConvertTo-Json -Compress
    $claims = @{ aud = $Audience; iss = $ClientId; sub = $ClientId; jti = [guid]::NewGuid().ToString(); nbf = $now; exp = $now + 600 } | ConvertTo-Json -Compress
    $unsigned = (& $b64 ([Text.Encoding]::UTF8.GetBytes($header))) + '.' + (& $b64 ([Text.Encoding]::UTF8.GetBytes($claims)))
    $rsa = [System.Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPrivateKey($Certificate)
    if (-not $rsa) { throw "certificate $($Certificate.Thumbprint) has no RSA private key" }
    $sig = $rsa.SignData([Text.Encoding]::UTF8.GetBytes($unsigned), [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    "$unsigned.$(& $b64 $sig)"
}

function Get-RdtAutopilotGraphPlan {
    <# Pure: token and import requests for Microsoft Graph, or $null when the tenant is not configured. #>
    param($Variables, $Device, $Certificate)

    $v = { param($n) [string](Get-RdtVariable $Variables $n) }
    $tenant = & $v 'AutopilotTenantId'; $client = & $v 'AutopilotClientId'
    $secret = & $v 'AutopilotClientSecret'; $thumb = & $v 'AutopilotCertificateThumbprint'
    if (-not $tenant -or -not $client -or -not ($secret -or $thumb)) { return $null }
    $tokenUri = "https://login.microsoftonline.com/$tenant/oauth2/v2.0/token"
    $form = @{ client_id = $client; scope = 'https://graph.microsoft.com/.default'; grant_type = 'client_credentials' }
    if ($secret) { $form['client_secret'] = $secret }
    else {
        $form['client_assertion_type'] = 'urn:ietf:params:oauth:client-assertion-type:jwt-bearer'
        $form['client_assertion'] = New-RdtClientAssertion -Certificate $Certificate -ClientId $client -Audience $tokenUri
    }
    $body = [ordered]@{
        '@odata.type'             = '#microsoft.graph.importedWindowsAutopilotDeviceIdentity'
        groupTag                  = & $v 'AutopilotGroupTag'
        serialNumber              = $Device.SerialNumber
        productKey                = ''
        hardwareIdentifier        = $Device.HardwareHash  # already base64, the Edm.Binary wire form
        assignedUserPrincipalName = & $v 'AutopilotAssignedUser'
        state                     = [ordered]@{
            '@odata.type' = 'microsoft.graph.importedWindowsAutopilotDeviceIdentityState'
            deviceImportStatus = 'unknown'; deviceRegistrationId = ''; deviceErrorCode = 0; deviceErrorName = ''
        }
    }
    [pscustomobject]@{
        Token  = @{ Method = 'Post'; Uri = $tokenUri; Body = $form; ContentType = 'application/x-www-form-urlencoded' }
        Import = @{ Method = 'Post'; Uri = 'https://graph.microsoft.com/v1.0/deviceManagement/importedWindowsAutopilotDeviceIdentities'
            Body = ($body | ConvertTo-Json -Depth 4); ContentType = 'application/json' }
    }
}

function Invoke-RdtAutopilotUpload {
    <# Imports the device with app-only auth and polls the import; returns the final state. #>
    param([Parameter(Mandatory)]$Plan, [scriptblock]$Rest = { param($p) Invoke-RestMethod @p -TimeoutSec 30 -ErrorAction Stop },
        [int]$Attempts = 20, [int]$IntervalSeconds = 15, [string]$LogPath)

    $token = (& $Rest $Plan.Token).access_token
    Add-RdtSecret $token
    $headers = @{ Authorization = "Bearer $token" }
    $import = $Plan.Import.Clone(); $import['Headers'] = $headers
    $created = & $Rest $import
    Write-RdtLog -Message "autopilot: import $($created.id) submitted" -Path $LogPath
    $state = $created.state
    for ($i = 0; $i -lt $Attempts -and $state -and $state.deviceImportStatus -notin 'complete', 'error'; $i++) {
        if ($i) { Start-Sleep -Seconds $IntervalSeconds }
        $state = (& $Rest @{ Method = 'Get'; Uri = "$($Plan.Import.Uri)/$($created.id)"; Headers = $headers; TimeoutSec = 30 }).state
    }
    $state
}

function Get-RdtAutopilotPlan {
    <# Pure: what the Autopilot/Entra steps do on this machine and phase. #>
    param($Variables)

    $v = { param($n) [string](Get-RdtVariable $Variables $n) }
    $root = & $v 'DEPLOYROOT'
    $offline = (& $v 'OSVersion') -eq 'WinPE'
    $target = if ($offline) { (& $v 'OSDisk').TrimEnd('\') } else { $env:SystemDrive }
    $resolve = { param($p) if (-not $p -or [IO.Path]::IsPathRooted($p)) { $p } else { Join-Path $root $p } }
    $ppkg = & $resolve (& $v 'ProvisioningPackage')
    [pscustomobject]@{
        Offline            = $offline
        Hash               = (& $v 'AutopilotHash') -ieq 'YES' -and -not $offline
        CsvDir             = if ($root) { Join-Path $root 'Autopilot' } else { '' }
        ProfileSource      = & $resolve (& $v 'AutopilotConfigurationFile')
        ProfileDestination = if ($target) { "$target\Windows\Provisioning\Autopilot\AutopilotConfigurationFile.json" } else { '' }
        Package            = $ppkg
        PackageCommand     = if (-not $ppkg) { @() } elseif ($offline -and $target) { @('dism.exe', "/Image:$target\", '/Add-ProvisioningPackage', "/PackagePath:$ppkg") } elseif ($offline) { @() } else { @('dism.exe', '/Online', '/Add-ProvisioningPackage', "/PackagePath:$ppkg") }
    }
}

function Invoke-RdtAutopilotProvision {
    <# Postinstall: Autopilot profile JSON and provisioning package. Warns, never fails the deployment. #>
    param([Parameter(Mandatory)][hashtable]$Context)

    $plan = Get-RdtAutopilotPlan $Context.Variables
    if ($plan.ProfileSource -and -not $plan.ProfileDestination) {
        Write-RdtLog -Message 'autopilot: no target OS disk for profile' -Level WARN -Path $Context.LogPath
    } elseif ($plan.ProfileSource -and (Get-RdtVariable $Context.Variables 'AutopilotProfileDone') -ne 'YES') {
        Write-RdtLog -Message "autopilot: profile $($plan.ProfileSource) -> $($plan.ProfileDestination)" -Path $Context.LogPath
        if (-not $Context.Simulate) {
            try {
                $json = Get-Content -LiteralPath $plan.ProfileSource -Raw -ErrorAction Stop
                $null = $json | ConvertFrom-Json -ErrorAction Stop
                New-Item -ItemType Directory -Force -Path (Split-Path $plan.ProfileDestination) -ErrorAction Stop | Out-Null
                # OOBE ignores the file unless it is ASCII/ANSI.
                [IO.File]::WriteAllText($plan.ProfileDestination, $json, [Text.Encoding]::ASCII)
                $Context.Variables['AutopilotProfileDone'] = 'YES'
            } catch {
                Write-RdtLog -Message "autopilot: cannot place the profile: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
            }
        }
    }
    if ($plan.Package -and -not $plan.PackageCommand.Count) {
        Write-RdtLog -Message 'provisioning package: no target OS disk' -Level WARN -Path $Context.LogPath
    } elseif ($plan.Package -and (Get-RdtVariable $Context.Variables 'ProvisioningPackageDone') -ne 'YES') {
        $cmd = $plan.PackageCommand
        Write-RdtLog -Message "provisioning package: $($cmd -join ' ')" -Path $Context.LogPath
        if (-not $Context.Simulate) {
            try {
                $output = & $cmd[0] @($cmd[1..($cmd.Count - 1)]) 2>&1
                foreach ($line in @($output)) { if ("$line".Trim()) { Write-RdtLog -Message "[ppkg] $line" -Path $Context.LogPath } }
                if ($LASTEXITCODE -in 0, 3010) { $Context.Variables['ProvisioningPackageDone'] = 'YES' }
                else { Write-RdtLog -Message "provisioning package: dism exited $LASTEXITCODE" -Level WARN -Path $Context.LogPath }
            } catch {
                Write-RdtLog -Message "provisioning package: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
            }
        }
    }
    return 0
}

function Invoke-RdtAutopilotHash {
    <# RDTAutopilotHash: capture the hash to CSV and, with a tenant configured, import it. Never fails the deployment. #>
    param([Parameter(Mandatory)][hashtable]$Context, [scriptblock]$Cim, [scriptblock]$Rest, [int]$IntervalSeconds = 15)

    $vars = $Context.Variables
    $plan = Get-RdtAutopilotPlan $vars
    if (-not $plan.Hash -or (Get-RdtVariable $vars 'AutopilotHashDone') -eq 'YES') { return 0 }
    Add-RdtSecret ([string](Get-RdtVariable $vars 'AutopilotClientSecret'))
    if ($Context.Simulate) { Write-RdtLog -Message 'autopilot: would capture the hardware hash' -Path $Context.LogPath; return 0 }
    try {
        $device = if ($Cim) { Get-RdtAutopilotDevice -Cim $Cim } else { Get-RdtAutopilotDevice }
        $csv = ConvertTo-RdtAutopilotCsv -Device $device -GroupTag ([string](Get-RdtVariable $vars 'AutopilotGroupTag')) `
            -AssignedUser ([string](Get-RdtVariable $vars 'AutopilotAssignedUser'))
    } catch {
        Write-RdtLog -Message "autopilot: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
        return 0
    }
    $stem = ($device.SerialNumber -replace '[^\w.-]', '_')
    if (-not $stem) { $stem = "unknown-$(Get-Date -Format 'yyyyMMddHHmmss')" }
    $name = "$stem.csv"
    $logDir = if ($Context.LogPath) { Split-Path -Parent $Context.LogPath } else { '' }
    $written = ''
    foreach ($dir in @($plan.CsvDir, $logDir) | Where-Object { $_ }) {
        try {
            New-Item -ItemType Directory -Force -Path $dir -ErrorAction Stop | Out-Null
            [IO.File]::WriteAllText((Join-Path $dir $name), $csv, [Text.Encoding]::ASCII)
            $written = Join-Path $dir $name; break
        } catch { Write-RdtLog -Message "autopilot: cannot write ${dir}: $($_.Exception.Message)" -Path $Context.LogPath }
    }
    Write-RdtLog -Message "autopilot: serial $($device.SerialNumber), OA3 key $(if ($device.ProductKey) { 'present' } else { 'none' }), hash -> $written" -Path $Context.LogPath
    $vars['AutopilotHashDone'] = 'YES'

    try {
        $cert = $null
        $thumb = [string](Get-RdtVariable $vars 'AutopilotCertificateThumbprint')
        if ($thumb -and -not (Get-RdtVariable $vars 'AutopilotClientSecret')) {
            $cert = "Cert:\LocalMachine\My\$thumb", "Cert:\CurrentUser\My\$thumb" | Where-Object { Test-Path $_ } | ForEach-Object { Get-Item $_ } | Select-Object -First 1
            if (-not $cert) { throw "certificate $thumb not found in LocalMachine\My or CurrentUser\My" }
        }
        $graph = Get-RdtAutopilotGraphPlan -Variables $vars -Device $device -Certificate $cert
        if (-not $graph) { Write-RdtLog -Message 'autopilot: no tenant configured, import the CSV in Intune' -Path $Context.LogPath; return 0 }
        $upload = @{ Plan = $graph; LogPath = $Context.LogPath; IntervalSeconds = $IntervalSeconds }
        if ($Rest) { $upload['Rest'] = $Rest }
        $state = Invoke-RdtAutopilotUpload @upload
        $level = if ($state.deviceImportStatus -eq 'complete') { 'INFO' } else { 'WARN' }
        # 806 (ZtdDeviceAlreadyAssigned) is the normal result of a redeploy.
        Write-RdtLog -Message "autopilot: import $($state.deviceImportStatus) $($state.deviceErrorCode) $($state.deviceErrorName)" -Level $level -Path $Context.LogPath
    } catch {
        Write-RdtLog -Message "autopilot: upload failed: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    } finally {
        # The secret is not needed again; keep it out of the saved state from here on.
        $vars['AutopilotClientSecret'] = ''
    }
    return 0
}
