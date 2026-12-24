# Progress reports to the server. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtMonitorFields {
    <# legacy monitoring PostEvent URL for EventService; LTIGUID identifies the deployment across reboots. #>
    param([Parameter(Mandatory)]$Variables, [int]$MessageId, [int]$Severity = 1, [string]$Message,
        [string]$StepName, [int]$CurrentStep, [int]$TotalSteps, [switch]$Site)

    $service = Get-RdtVariable $Variables 'EventService'
    if (-not $service -and -not $Site) { return '' }
    if (-not (Get-RdtVariable $Variables 'LTIGUID')) { $Variables['LTIGUID'] = [guid]::NewGuid().ToString('B') }
    $query = [ordered]@{
        uniqueID     = Get-RdtVariable $Variables 'LTIGUID'
        computerName = Get-RdtVariable $Variables 'OSDComputerName' (Get-RdtVariable $Variables 'HostName' $env:COMPUTERNAME)
        messageID    = $MessageId
        severity     = $Severity
        stepName     = $StepName
        currentStep  = $CurrentStep
        totalSteps   = $TotalSteps
        message      = $Message
        macAddress   = Get-RdtVariable $Variables 'MacAddress001' (Get-RdtVariable $Variables 'MacAddress')
        taskSequence = Get-RdtVariable $Variables 'TaskSequenceID' (Get-RdtVariable $Variables 'TaskSequenceName')
        model        = Get-RdtVariable $Variables 'Model'
    }
    # The end of a run that a technician can finish later in the installed Windows. Its token stays valid for that.
    if ($MessageId -in 41014, 41015 -and (Test-RdtYes $Variables 'RdtCanFinish')) { $query.canFinish = 'YES' }
    return $query
}

function Get-RdtMonitorUri {
    param([Parameter(Mandatory)]$Variables, [int]$MessageId, [int]$Severity = 1, [string]$Message,
        [string]$StepName, [int]$CurrentStep, [int]$TotalSteps)
    $query = Get-RdtMonitorFields @PSBoundParameters
    if (-not $query) { return '' }
    $service = Get-RdtVariable $Variables 'EventService'
    $pairs = foreach ($k in $query.Keys) { "$k=$([uri]::EscapeDataString([string]$query[$k]))" }
    return "$($service.TrimEnd('/'))/MDTMonitorEvent/PostEvent?$($pairs -join '&')"
}

function Get-RdtEventService {
    <# EventService for authenticated reports, or '': the token never travels over HTTP outside loopback. #>
    param([Parameter(Mandatory)]$Variables, [string]$LogPath)
    $service = Get-RdtVariable $Variables 'EventService'
    if (-not $service) { return '' }
    $endpoint = $null
    if (-not [uri]::TryCreate($service, [UriKind]::Absolute, [ref]$endpoint) -or
        ($endpoint.Scheme -ne 'https' -and -not ($endpoint.Scheme -eq 'http' -and $endpoint.IsLoopback))) {
        Write-RdtLog -Message 'monitoring: EventToken requires HTTPS outside loopback' -Level WARN -Path $LogPath
        return ''
    }
    return $service.TrimEnd('/')
}

function Send-RdtMonitorEvent {
    <# Best effort: monitoring never fails or slows a deployment by more than the timeout. #>
    param([Parameter(Mandatory)][hashtable]$Context, [int]$MessageId, [int]$Severity = 1, [string]$Message, [string]$StepName)

    if ($Context.Simulate) { return }
    # 41014 failed, 41019 waits for a decision: the server explains the code beside it.
    $failure = if ($MessageId -in 41014, 41019) { $Context['Failure'] }
    $site = Get-RdtSiteAgent (Get-RdtVariable $Context.Variables 'DEPLOYROOT')
    if ($site) {
        # By way of the agent: it also learns that this deployment is alive, and needs no EventService.
        $fields = Get-RdtMonitorFields -Site -Variables $Context.Variables -MessageId $MessageId -Severity $Severity -Message $Message -StepName $StepName -CurrentStep $Context.StepNumber -TotalSteps $Context.TotalSteps
        if ($failure) { $fields.errorSource = $failure.Source; $fields.errorCode = $failure.Code }
        foreach ($key in @($fields.Keys)) { $fields[$key] = [string]$fields[$key] }
        $answer = Send-RdtSiteReport -Site $site -Kind event -Body $fields
        if ($answer.Status -notin 200, 202) { Write-RdtLog -Message "monitoring: the rdt-anywhere agent did not take the report $($answer.Error)" -Level WARN -Path $Context.LogPath }
        return
    }
    $token = Get-RdtVariable $Context.Variables 'EventToken'
    if ($token) {
        $service = Get-RdtEventService -Variables $Context.Variables -LogPath $Context.LogPath
        if (-not $service) { return }
        $fields = Get-RdtMonitorFields -Variables $Context.Variables -MessageId $MessageId -Severity $Severity -Message $Message -StepName $StepName -CurrentStep $Context.StepNumber -TotalSteps $Context.TotalSteps
        if ($failure) { $fields.errorSource = $failure.Source; $fields.errorCode = $failure.Code }
        foreach ($key in @($fields.Keys)) { $fields[$key] = [string]$fields[$key] }
        Send-RdtAuthenticatedReport -Context $Context -Service $service -Body ($fields | ConvertTo-Json -Compress)
        return
    }
    $uri = Get-RdtMonitorUri -Variables $Context.Variables -MessageId $MessageId -Severity $Severity -Message $Message `
        -StepName $StepName -CurrentStep $Context.StepNumber -TotalSteps $Context.TotalSteps
    if (-not $uri) { return }
    if ($failure) { $uri += "&errorSource=$([uri]::EscapeDataString($failure.Source))&errorCode=$([uri]::EscapeDataString($failure.Code))" }
    try { Invoke-WebRequest -Uri $uri -MaximumRedirection 0 -UseBasicParsing -TimeoutSec 5 -ErrorAction Stop | Out-Null }
    catch { Write-RdtLog -Message "monitoring: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
}
