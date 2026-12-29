# Passwords on request: the share keeps none, and the server hands them out for one deployment.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

# Passwords of answer files, fetched before the disk is erased and kept in memory only.
$script:RdtAnswerPasswords = @{}

function Get-RdtPasswordStore {
    <# The files whose passwords are on the server (Control\PasswordStore.json), or $null while they are in the files themselves. #>
    param([string]$DeployRoot)
    if (-not $DeployRoot) { return $null }
    $file = Join-Path $DeployRoot 'Control/PasswordStore.json'
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { return $null }
    $data = Get-Content -LiteralPath $file -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
    if ([int]$data.version -ne 1) { throw 'The passwords of this share need a newer RDT engine. Build new boot images and update the engine on the share.' }
    [pscustomobject]@{ Files = @($data.files | ForEach-Object { [string]$_ }) }
}

function Get-RdtDeploymentToken {
    <# Proves to the server that this deployment knows EventToken, for one purpose. Used until the PC has a token of its own. #>
    param([Parameter(Mandatory)][string]$Key, [Parameter(Mandatory)][string]$Purpose, [Parameter(Mandatory)][string]$Deployment)
    $utf8 = [Text.Encoding]::UTF8
    [Convert]::ToHexString([Security.Cryptography.HMACSHA256]::HashData($utf8.GetBytes($Key), $utf8.GetBytes("${Purpose}:$Deployment"))).ToLowerInvariant()
}

function Send-RdtServerPost {
    <# One POST to the server. Returns Status (0 without an answer), Body and Error, and never throws. #>
    param([Parameter(Mandatory)][string]$Uri, [Parameter(Mandatory)][string]$Token, [Parameter(Mandatory)]$Body, [int]$TimeoutSeconds = 30)
    try {
        $answer = Invoke-WebRequest -Method Post -Uri $Uri -Headers @{ Authorization = "Bearer $Token" } -ContentType 'application/json; charset=utf-8' `
            -Body ([Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $Body -Depth 10 -Compress))) -MaximumRedirection 0 -TimeoutSec $TimeoutSeconds -SkipHttpErrorCheck -ErrorAction Stop
        $text = if ($answer.Content -is [byte[]]) { [Text.Encoding]::UTF8.GetString($answer.Content) } else { [string]$answer.Content }
        $data = if ($text) { try { $text | ConvertFrom-Json -ErrorAction Stop } catch { $null } }
        [pscustomobject]@{ Status = [int]$answer.StatusCode; Body = $data; Error = [string]$(if ($data) { $data.PSObject.Properties['error']?.Value }) }
    } catch {
        $cause = $_.Exception
        while ($cause.InnerException) { $cause = $cause.InnerException }
        [pscustomobject]@{ Status = 0; Body = $null; Error = $cause.Message }
    }
}

function Invoke-RdtServerRequest {
    <#
        Ask the server for something this deployment cannot go on without. A server that does not answer is asked again for
        about half a minute. Throws with what happened and what to do; $What names the thing, such as 'The passwords of this deployment'.
    #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][string]$Purpose, [Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][hashtable]$Body,
        [Parameter(Mandatory)][string]$What, [string]$LogPath, [int]$Attempts = 6, [int]$DelaySeconds = 5, [switch]$Quiet)
    $key = Get-RdtVariable $Variables 'EventToken'
    $service = Get-RdtVariable $Variables 'EventService'
    if (-not $key -or -not $service) { throw "$What are on the server, but the rules have no EventService and EventToken to ask it with. Set both in CustomSettings.ini." }
    $service = Get-RdtEventService -Variables $Variables -LogPath $LogPath
    if (-not $service) { throw "$What are on the server and only travel over HTTPS. Set EventService to the https address of the server." }
    $Body.deployment = Get-RdtVariable $Variables 'LTIGUID'
    $shared = Get-RdtDeploymentToken -Key $key -Purpose $Purpose -Deployment $Body.deployment
    $own = Get-RdtVariable $Variables 'RdtReportToken'
    $token = if ($own) { $own } else { $shared }
    $renewed = $false
    for ($try = 1; $try -le $Attempts; $try++) {
        $answer = Send-RdtServerPost -Uri "$service$Path" -Token $token -Body $Body
        if ($answer.Status -ge 200 -and $answer.Status -lt 300) { return $answer.Body }
        if ($answer.Status -eq 401 -and -not $renewed -and ($own -or (Get-RdtVariable $Variables 'RdtReportProofToken'))) {
            # The server has forgotten the own token, or its answer with that token got lost.
            $renewed = $true
            if ($own) { $Variables['RdtReportToken'] = '' }
            $null = Request-RdtReportToken -Context @{ Variables = $Variables; LogPath = $LogPath; Simulate = $false }
            $own = Get-RdtVariable $Variables 'RdtReportToken'
            $token = if ($own) { $own } else { $shared }
            continue
        }
        if ($answer.Status -ne 0 -and $answer.Status -lt 500) { break }
        Write-RdtLog -Level $(if ($Quiet) { 'INFO' } else { 'WARN' }) -Path $LogPath -Message "server: $service does not answer ($try of $Attempts): $(if ($answer.Error) { $answer.Error } else { "HTTP $($answer.Status)" })"
        if ($try -lt $Attempts) { Start-Sleep -Seconds $DelaySeconds }
    }
    $why = switch ($answer.Status) {
        0 { "$service does not answer: $($answer.Error) Check the network, the certificate of the server and its clock." }
        401 { 'the server does not accept EventToken. It must be the value of RDT_EVENT_TOKEN.' }
        404 { if ($answer.Error) { "$($answer.Error)." } else { "$service does not know this request. Check EventService, RDT_EVENT_TOKEN and the version of the server." } }
        410 { 'the server says that this deployment is over. Start it again.' }
        default { "the server answered $($answer.Status). $($answer.Error)" }
    }
    throw "$What cannot be read: $why"
}

function Get-RdtStoredPasswords {
    <# The passwords of the rules and of the own machine record, at the start of a deployment. EventService and EventToken come from the same rules, read without their scripts. #>
    param([Parameter(Mandatory)]$Variables, [string]$RulesPath, [string]$LogPath, [switch]$SyncClock)
    $known = New-RdtVariableTable -Initial $Variables
    if ($RulesPath -and (Test-Path -LiteralPath $RulesPath)) { $known = Resolve-RdtSettings -Simulate -Ini (Read-RdtIni $RulesPath) -Variables $known -WarningAction SilentlyContinue }
    # WinPE's clock can be hours off, and the certificate of the server then looks invalid.
    if ($SyncClock) { Sync-RdtClock -Variables $known -LogPath $LogPath }
    $macs = @(@(Get-RdtVariable $Variables 'MacAddress') + @(Get-RdtListVariable -Variables $Variables -Name 'MacAddress') | Where-Object { $_ } | Select-Object -Unique)
    try {
        $answer = Invoke-RdtServerRequest -Variables $known -Purpose 'passwords' -Path '/events/passwords' -What 'The passwords of this deployment' -LogPath $LogPath -Body @{
            computer = Get-RdtVariable $known 'OSDComputerName' $env:COMPUTERNAME; serialNumber = Get-RdtVariable $Variables 'SerialNumber'
            uuid = Get-RdtVariable $Variables 'UUID'; macAddresses = $macs }
    } catch { throw "$($_.Exception.Message) The disk of this computer was not changed." }
    foreach ($secret in $answer.secrets) { Add-RdtSecret ([string]$secret.value) }
    Write-RdtLog -Message "passwords: $(@($answer.secrets).Count) received from the server for this deployment" -Path $LogPath
    [pscustomobject]@{ Secrets = @($answer.secrets); Offline = $false }
}

function Get-RdtStoredAnswerPasswords {
    <# The passwords the server keeps for an answer file of the share. Nothing for a file without any. #>
    param([Parameter(Mandatory)][string]$Source, [Parameter(Mandatory)]$Variables, [string]$LogPath)
    $root = ([string](Get-RdtVariable $Variables 'DEPLOYROOT')).TrimEnd('\', '/')
    if (-not $root -or -not $Source.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) { return }
    $store = Get-RdtPasswordStore $root
    $name = $Source.Substring($root.Length).Trim('\', '/').Replace('\', '/')
    if (-not $store -or $name -notin $store.Files) { return }
    if (-not $script:RdtAnswerPasswords.ContainsKey($name)) {
        $answer = Invoke-RdtServerRequest -Variables $Variables -Purpose 'passwords' -Path '/events/passwords' -What "The passwords of the answer file $name" -LogPath $LogPath -Body @{
            computer = Get-RdtVariable $Variables 'OSDComputerName' $env:COMPUTERNAME; answer = $name }
        foreach ($secret in $answer.secrets) { Add-RdtSecret ([string]$secret.value) }
        $script:RdtAnswerPasswords[$name] = @($answer.secrets)
    }
    $script:RdtAnswerPasswords[$name]
}

function Initialize-RdtAnswerPasswords {
    <# Fetch the passwords of the sequence's answer files before its first step erases the disk: the server can be gone later. #>
    param([Parameter(Mandatory)][string]$Folder, [Parameter(Mandatory)]$Variables, [string]$LogPath)
    if (-not (Test-Path -LiteralPath $Folder -PathType Container)) { return }
    try {
        foreach ($file in Get-ChildItem -LiteralPath $Folder -Filter 'Unattend*.xml' -File) { $null = Get-RdtStoredAnswerPasswords -Source $file.FullName -Variables $Variables -LogPath $LogPath }
    } catch { throw "$($_.Exception.Message) The disk of this computer was not changed." }
}
