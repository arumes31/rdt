# The server itself: state, settings and the audit trail.

function Get-RdtServerStatus {
    <#
    .SYNOPSIS
    Shows the share, its checks, the write lock, and how many deployments run or failed.
    #>
    [CmdletBinding()]
    param()
    $state = Invoke-RdtAdminCall GET '/api/state'
    $now = Invoke-RdtAdminCall GET '/api/status'
    [pscustomobject]@{
        PSTypeName     = 'Rdt.ServerStatus'
        Share          = $state.share
        Version        = $state.version
        Role           = $state.role
        ReadOnly       = $state.readOnly
        Locked         = $now.locked
        JournalPending = $now.journalPending
        Running        = $now.running
        Failed         = $now.failed
        Counts         = ConvertTo-RdtAdminObject $state.counts
        Checks         = @(foreach ($check in $state.checks) { ConvertTo-RdtAdminObject $check })
    }
}

function Get-RdtServerSetting {
    <#
    .SYNOPSIS
    Shows the settings the server started with. Tokens never leave the server: IsSet tells whether there is one.
    #>
    [CmdletBinding()]
    param([Parameter(Position = 0)][SupportsWildcards()][string]$Name = '*')
    $server = Invoke-RdtAdminCall GET '/api/server'
    foreach ($setting in $server.settings) {
        if ($setting.key -notlike $Name) { continue }
        [pscustomobject]@{
            PSTypeName      = 'Rdt.ServerSetting'
            Name            = $setting.key
            Value           = $setting.value
            IsSet           = $setting.set
            Source          = $setting.source
            CanChange       = $setting.editable
            WaitsForRestart = $setting.pending
        }
    }
}

function Set-RdtServerSetting {
    <#
    .SYNOPSIS
    Changes a server setting in the file RDT_ENV_FILE. The server uses it after a restart.
    .PARAMETER SecureValue
    The value of a token or of the webhook address.
    .EXAMPLE
    Set-RdtServerSetting RDT_FINISH_RETENTION_DAYS 7
    .EXAMPLE
    Set-RdtServerSetting RDT_TECH_TOKEN -SecureValue (Read-Host 'New token' -AsSecureString)
    #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High', DefaultParameterSetName = 'Text')]
    param(
        [Parameter(Mandatory, Position = 0)][string]$Name,
        [Parameter(Mandatory, Position = 1, ParameterSetName = 'Text')][AllowEmptyString()][string]$Value,
        [Parameter(Mandatory, ParameterSetName = 'Secure')][securestring]$SecureValue
    )
    if ($SecureValue) {
        $Value = [System.Net.NetworkCredential]::new('', $SecureValue).Password
    } elseif ($Value -and (Test-RdtAdminSecretName $Name)) {
        throw "$Name is a secret. Use -SecureValue, so that it does not stay in the history of the console."
    }
    if ($PSCmdlet.ShouldProcess($Name, 'Change the server setting')) {
        $server = Invoke-RdtAdminCall GET '/api/server'
        $null = Invoke-RdtAdminCall PUT '/api/server' @{ $Name = $Value; revision = $server.revision }
    }
}

function Get-RdtAuditEntry {
    <#
    .SYNOPSIS
    Lists the last changes made to the share, newest first. Needs the admin token.
    #>
    [CmdletBinding()]
    param()
    foreach ($entry in Invoke-RdtAdminCall GET '/api/audit') {
        $result = ConvertTo-RdtAdminObject $entry 'Rdt.AuditEntry'
        $result.Time = Get-RdtAdminTime $entry.time
        $result
    }
}
