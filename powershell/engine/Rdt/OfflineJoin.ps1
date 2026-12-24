# Offline domain join: the server hands out the prepared computer account once, WinPE writes it into the new Windows.
# Part of the Rdt module: dot-sourced by Rdt.psm1.

function Invoke-RdtOfflineJoinRequest {
    <# Take the prepared join of $Computer ('take'), or say that it is used ('done'). By way of the site agent where there is one. #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][string]$Computer, [ValidateSet('take', 'done')][string]$Step = 'take', [string]$LogPath)
    $what = "The offline domain join of $Computer"
    # Bound to this PC, not to the deployment: a second try after an error gets it again, another PC does not.
    $about = @{ computer = $Computer; step = $Step; pc = "$(Get-RdtVariable $Variables 'UUID')|$(Get-RdtVariable $Variables 'SerialNumber')".Trim('|') }
    $site = Get-RdtSiteAgent (Get-RdtVariable $Variables 'DEPLOYROOT')
    if (-not $site) {
        return Invoke-RdtServerRequest -Variables $Variables -Purpose 'offline-join' -Path '/events/offline-join' -What $what -LogPath $LogPath -Body $about
    }
    $about.uniqueID = Get-RdtVariable $Variables 'LTIGUID'
    $answer = Send-RdtSiteReport -Site $site -Kind 'offline-join' -TimeoutSeconds 60 -Body $about
    if ($answer.Status -eq 200) { return $answer.Body }
    if ($answer.Status -eq 202) { throw "$what cannot be read: update the rdt-anywhere agent of this site." }
    throw "$what cannot be read: $(if ($answer.Error) { $answer.Error } else { [string]$answer.Body?.error })"
}

function Initialize-RdtOfflineJoin {
    <# With OfflineDomainJoin=YES: fetch the join before the disk is erased. It stays in memory and, encrypted, in the deployment state until it is applied. #>
    param([Parameter(Mandatory)]$Variables, [string]$LogPath)
    if (-not (Test-RdtYes $Variables 'OfflineDomainJoin') -or (Get-RdtVariable $Variables 'RdtOfflineJoinSecret')) { return }
    $computer = Get-RdtVariable $Variables 'OSDComputerName'
    if (-not $computer -or $computer -match '%') { throw 'OfflineDomainJoin=YES needs the computer name (OSDComputerName) before the deployment starts. The disk of this computer was not changed.' }
    if ((Get-RdtVariable $Variables 'DoCapture') -in 'YES', 'PREPARE', 'SYSPREP') { throw 'Cannot join a domain and capture an image in the same deployment.' }
    try { $answer = Invoke-RdtOfflineJoinRequest -Variables $Variables -Computer $computer -LogPath $LogPath }
    catch { throw "$($_.Exception.Message) The disk of this computer was not changed." }
    $data = [string]$answer.data
    if ($data -notmatch '\A[A-Za-z0-9+/=]{40,}\z') { throw "The offline domain join of $computer is damaged on the server. Prepare it again. The disk of this computer was not changed." }
    Add-RdtSecret $data
    $Variables['RdtOfflineJoinSecret'] = $data
    if ($answer.domain -and -not (Get-RdtVariable $Variables 'JoinDomain')) { $Variables['JoinDomain'] = [string]$answer.domain }
    Write-RdtLog -Path $LogPath -Message "offline domain join: received for $computer$(if ($answer.domain) { ", domain $($answer.domain)" })"
}

function Test-RdtWindowsInstall {
    <# Whether the sequence can still apply a Windows image. #>
    param([Parameter(Mandatory)][xml]$Sequence, [Parameter(Mandatory)]$Variables)
    foreach ($step in $Sequence.SelectNodes('//step')) {
        $action = [string]$step.SelectSingleNode('action')?.InnerText
        if ((Get-RdtNativeHandler -Type $step.GetAttribute('type') -Action $action) -eq 'apply' -and (Test-RdtStepCanRun -Step $step -Variables $Variables)) { return $true }
    }
    $false
}

function Set-RdtOfflineJoinAnswer {
    <#
        The answer file for a PC that is joined offline: no domain, account and password in it, or Windows Setup would look for a
        domain controller. With $AccountData, Setup itself joins with that data (specialize pass), for a WinPE without djoin.
    #>
    param([Parameter(Mandatory)][string]$Xml, [string]$AccountData)
    $doc = New-RdtXmlDocument -Text $Xml
    $ns = Get-RdtXmlNamespaceManager -Document $doc
    $uri = 'urn:schemas-microsoft-com:unattend'
    foreach ($node in @($doc.SelectNodes("//unattend:component[@name='Microsoft-Windows-UnattendedJoin']/unattend:Identification", $ns))) { [void]$node.ParentNode.RemoveChild($node) }
    if ($AccountData) {
        $settings = $doc.SelectSingleNode("//unattend:settings[@pass='specialize']", $ns)
        if (-not $settings) {
            $settings = $doc.DocumentElement.AppendChild($doc.CreateElement('settings', $uri))
            $settings.SetAttribute('pass', 'specialize')
        }
        $component = $settings.SelectSingleNode("unattend:component[@name='Microsoft-Windows-UnattendedJoin']", $ns)
        if (-not $component) {
            $component = $settings.AppendChild($doc.CreateElement('component', $uri))
            $model = $settings.SelectSingleNode('unattend:component[@processorArchitecture]', $ns)
            $about = [ordered]@{ name = 'Microsoft-Windows-UnattendedJoin'; processorArchitecture = if ($model) { $model.GetAttribute('processorArchitecture') } else { 'amd64' }
                publicKeyToken = '31bf3856ad364e35'; language = 'neutral'; versionScope = 'nonSxS' }
            foreach ($name in $about.Keys) { $component.SetAttribute($name, $about[$name]) }
        }
        $at = $component
        foreach ($name in 'Identification', 'Provisioning', 'AccountData') { $at = $at.AppendChild($doc.CreateElement($name, $uri)) }
        $at.InnerText = $AccountData
    }
    $doc.OuterXml
}

function Get-RdtOfflineJoinCommand {
    <# djoin of WinPE, or else of the Windows that was just applied. $null when neither has it. #>
    param([Parameter(Mandatory)][string]$Target, [Parameter(Mandatory)][string]$DataFile, [string]$SystemRoot = $env:SystemRoot)
    $windows = "$($Target.TrimEnd('\'))\Windows"
    $tool = @("$SystemRoot\System32\djoin.exe", "$windows\System32\djoin.exe") | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if ($tool) { New-RdtCommand $tool @('/requestODJ', '/loadfile', $DataFile, '/windowspath', $windows) 'offline domain join' }
}

function Invoke-RdtOfflineJoin {
    <#
        Join the Windows on $Target, right after its image was applied. Returns '' for nothing to do, 'joined', or 'setup' when
        Windows Setup must do it with the answer file (Set-RdtOfflineJoinAnswer).
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Target)
    if (-not (Test-RdtYes $Context.Variables 'OfflineDomainJoin')) { return '' }
    if ($Context.Simulate) { Write-RdtLog -Message "offline domain join: djoin /requestODJ into $Target" -Path $Context.LogPath; return '' }
    $data = Get-RdtVariable $Context.Variables 'RdtOfflineJoinSecret'
    if (-not $data) { throw 'OfflineDomainJoin=YES, but no prepared join was received.' }
    # WinPE's RAM disk. djoin reads the format it writes: UTF-16.
    $file = Join-Path ([IO.Path]::GetTempPath()) "rdt-$([guid]::NewGuid().ToString('N')).tmp"
    try {
        [IO.File]::WriteAllText($file, $data, [Text.UnicodeEncoding]::new($false, $true))
        $command = Get-RdtOfflineJoinCommand -Target $Target -DataFile $file
        if ($command -and (Invoke-RdtCommandPlan -Commands @($command) -Context $Context -StepName 'Offline domain join') -eq 0) { return 'joined' }
    } finally { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
    Write-RdtLog -Level WARN -Path $Context.LogPath -Message 'offline domain join: djoin did not do it here. Windows Setup joins with the answer file instead.'
    'setup'
}

function Complete-RdtOfflineJoin {
    <# Put the join into the PC's own answer file at $Path where that is needed, which Close-RdtOfflineJoin forgets once the whole step is done. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][string]$Mode)
    $v = $Context.Variables
    $data = if ($Mode -eq 'setup') { Get-RdtVariable $v 'RdtOfflineJoinSecret' }
    [IO.File]::WriteAllText($Path, (Set-RdtOfflineJoinAnswer -Xml ([IO.File]::ReadAllText($Path)) -AccountData $data), [Text.UTF8Encoding]::new($false))
    Write-RdtLog -Message "offline domain join: $(if ($data) { 'handed to Windows Setup' } else { 'written into the new Windows' })" -Path $Context.LogPath
}

function Close-RdtOfflineJoin {
    <# Forget the join here and on the server. Not earlier: a repeat of the image step needs it again. #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $v = $Context.Variables
    $v['RdtOfflineJoinSecret'] = ''
    try { $null = Invoke-RdtOfflineJoinRequest -Variables $v -Computer (Get-RdtVariable $v 'OSDComputerName') -Step done -LogPath $Context.LogPath }
    catch { Write-RdtLog -Level WARN -Path $Context.LogPath -Message "offline domain join: the server keeps its copy for another day: $($_.Exception.Message)" }
}
