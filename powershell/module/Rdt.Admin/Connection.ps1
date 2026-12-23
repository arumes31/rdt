# The connection to a server: one call of the API, and what the answers become.

function Test-RdtAdminSecretName {
    # The same rule as on the server: names of values that are not shown.
    param([string]$Name)
    if ($Name -match '^\s*skip' -or $Name -eq 'OSDBitLockerCreateRecoveryPassword') { return $false }
    return $Name -match 'password|secret|token|productkey|userdatakey|api_key|private_key|pin\s*$'
}

function Get-RdtAdminTime {
    # The server counts seconds since 1970. 0 means never.
    param($Seconds)
    if (-not $Seconds) { return $null }
    return [DateTimeOffset]::FromUnixTimeSeconds([long]$Seconds).LocalDateTime
}

function ConvertTo-RdtAdminObject {
    # JSON names start with a small letter, PowerShell properties with a capital one.
    param($Value, [string]$TypeName)
    if ($null -eq $Value -or $Value -is [string] -or $Value -is [ValueType]) { return $Value }
    if ($Value -is [System.Collections.IEnumerable]) {
        $list = foreach ($item in $Value) { ConvertTo-RdtAdminObject $item }
        return , @($list)
    }
    $result = [ordered]@{}
    if ($TypeName) { $result['PSTypeName'] = $TypeName }
    foreach ($property in $Value.PSObject.Properties) {
        $name = $property.Name.Substring(0, 1).ToUpperInvariant() + $property.Name.Substring(1)
        $result[$name] = ConvertTo-RdtAdminObject $property.Value
    }
    return [pscustomobject]$result
}

function Send-RdtAdminRequest {
    # Returns the status, the undo ID and the text of the answer. HttpClient behaves the same in Windows PowerShell and PowerShell 7.
    param([Parameter(Mandatory)]$Connection, [string]$Method, [string]$Path, $Body)
    $request = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::new($Method), $Connection.Address + $Path)
    try {
        if ($Connection.Token) {
            $plain = [System.Net.NetworkCredential]::new('', $Connection.Token).Password
            $request.Headers.Authorization = [System.Net.Http.Headers.AuthenticationHeaderValue]::new('Bearer', $plain)
        }
        if ($null -ne $Body) {
            $json = if ($Body -is [string]) { $Body } else { ConvertTo-Json -InputObject $Body -Depth 12 -Compress }
            $request.Content = [System.Net.Http.StringContent]::new($json, [System.Text.Encoding]::UTF8, 'application/json')
        }
        try {
            $response = $Connection.Client.SendAsync($request).GetAwaiter().GetResult()
        } catch {
            throw "The RDT server $($Connection.Address) does not answer: $($_.Exception.GetBaseException().Message)"
        }
        try {
            $undo = $null
            $values = $null
            if ($response.Headers.TryGetValues('X-RDT-Undo', [ref]$values)) { $undo = @($values)[0] }
            # As bytes: Windows PowerShell would take text without a named character set for another one.
            $bytes = $response.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
            return [pscustomobject]@{
                Status = [int]$response.StatusCode
                Undo   = $undo
                Text   = [System.Text.Encoding]::UTF8.GetString($bytes)
            }
        } finally { $response.Dispose() }
    } finally { $request.Dispose() }
}

function Invoke-RdtAdminCall {
    # One API call of a command. Throws the message of the server.
    param([string]$Method, [string]$Path, $Body)
    if (-not $script:Connection) { throw 'Not connected. Run Connect-RdtServer first.' }
    $answer = Send-RdtAdminRequest -Connection $script:Connection -Method $Method -Path $Path -Body $Body
    if ($answer.Status -lt 200 -or $answer.Status -gt 299) {
        $message = "HTTP $($answer.Status)"
        try { $message = (ConvertFrom-Json $answer.Text).error } catch { Write-Verbose 'The answer is no JSON.' }
        if ($answer.Status -eq 401) { $message = 'The server refuses the token. Run Connect-RdtServer with -Token.' }
        throw "$message ($Method $Path)"
    }
    if ($answer.Undo) {
        $script:LastUndo = $answer.Undo
        Write-Verbose "Undo-RdtChange -Id $($answer.Undo) takes this back within ten minutes."
    }
    if (-not $answer.Text) { return }
    try { $data = ConvertFrom-Json $answer.Text } catch { return $answer.Text }
    # Windows PowerShell hands out a list as one object.
    foreach ($item in $data) { $item }
}

function Get-RdtAdminPathPart {
    param([string]$Text)
    return [Uri]::EscapeDataString($Text)
}

function Connect-RdtServer {
    <#
    .SYNOPSIS
    Connects this session to an RDT server.
    .DESCRIPTION
    All other commands of the module use this connection. The token stays in memory as a SecureString.
    A technician's token works too, within the limits of that role.
    .PARAMETER Uri
    Address of the server, such as https://rdt.example.com or http://127.0.0.1:8080. With a further share: https://rdt.example.com/s/lab
    .PARAMETER Token
    RDT_TOKEN or RDT_TECH_TOKEN of the server. Not needed for a server on this computer that has none.
    .PARAMETER AllowUnencrypted
    Send the token over http to another computer. Everybody on the way can read it.
    .PARAMETER PassThru
    Return what the server says about its share.
    .EXAMPLE
    Connect-RdtServer https://rdt.example.com -Token (Read-Host 'Token' -AsSecureString)
    .EXAMPLE
    $token = Get-Secret RdtToken
    Connect-RdtServer https://rdt.example.com -Token $token -PassThru
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory, Position = 0)][Uri]$Uri,
        [Parameter(Position = 1)][securestring]$Token,
        [switch]$AllowUnencrypted,
        [switch]$PassThru
    )
    if (-not $Uri.IsAbsoluteUri -or $Uri.Scheme -notin 'http', 'https' -or $Uri.Query -or $Uri.Fragment -or $Uri.UserInfo) {
        throw "'$Uri' is not the address of a server, such as https://rdt.example.com"
    }
    if ($Uri.Scheme -eq 'http' -and -not $Uri.IsLoopback -and -not $AllowUnencrypted) {
        throw "'$Uri' is not encrypted: the token could be read on the way. Use https, or -AllowUnencrypted on a network you trust."
    }
    Add-Type -AssemblyName System.Net.Http
    if ($PSVersionTable.PSVersion.Major -lt 6 -and [Net.ServicePointManager]::SecurityProtocol -ne 0) {
        # Windows PowerShell can start without TLS 1.2.
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    }
    $handler = [System.Net.Http.HttpClientHandler]::new()
    # The token must not follow to another address.
    $handler.AllowAutoRedirect = $false
    $client = [System.Net.Http.HttpClient]::new($handler)
    $client.Timeout = [TimeSpan]::FromMinutes(10)
    $new = [pscustomobject]@{ Address = $Uri.AbsoluteUri.TrimEnd('/'); Token = $Token; Client = $client }
    $before = $script:Connection
    $script:Connection = $new
    try {
        $state = Invoke-RdtAdminCall GET '/api/state'
    } catch {
        $script:Connection = $before
        $client.Dispose()
        throw
    }
    if ($before) { $before.Client.Dispose() }
    $script:LastUndo = $null
    Write-Verbose "Connected to $($new.Address) as $($state.role)."
    if ($PassThru) { ConvertTo-RdtAdminObject $state 'Rdt.Server' }
}

function Disconnect-RdtServer {
    <#
    .SYNOPSIS
    Ends the connection and forgets the token.
    #>
    [CmdletBinding()]
    param()
    if ($script:Connection) { $script:Connection.Client.Dispose() }
    $script:Connection = $null
    $script:LastUndo = $null
}

function Invoke-RdtApi {
    <#
    .SYNOPSIS
    Calls an API route that has no command of its own.
    .DESCRIPTION
    Returns the answer as the server sends it. It can contain passwords, for example the text of a rule file.
    .EXAMPLE
    Invoke-RdtApi GET /api/drivers
    .EXAMPLE
    Invoke-RdtApi POST /api/ops/models -Body @{ make = 'Lenovo'; key = '21AB' }
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)][ValidateSet('GET', 'POST', 'PUT', 'DELETE')][string]$Method,
        [Parameter(Mandatory, Position = 1)][ValidatePattern('^/api/')][string]$Path,
        [Parameter(Position = 2)]$Body
    )
    if ($Method -eq 'GET' -or $PSCmdlet.ShouldProcess($Path, $Method)) {
        Invoke-RdtAdminCall $Method.ToUpperInvariant() $Path $Body
    }
}

function Undo-RdtChange {
    <#
    .SYNOPSIS
    Takes back a change of the last ten minutes, as long as nobody changed the files since.
    .PARAMETER Id
    The undo ID that -Verbose shows with a change. Without it, the last change of this session.
    .EXAMPLE
    Remove-RdtMachine $guid; Undo-RdtChange
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param([Parameter(Position = 0)][string]$Id = $script:LastUndo)
    if (-not $Id) { throw 'There is no change to undo in this session.' }
    if ($PSCmdlet.ShouldProcess($Id, 'Undo the change')) {
        Invoke-RdtAdminCall POST "/api/undo/$(Get-RdtAdminPathPart $Id)"
        # The server can take back this as well. Called once more, the command would do that, which nobody expects.
        $script:LastUndo = $null
    }
}
