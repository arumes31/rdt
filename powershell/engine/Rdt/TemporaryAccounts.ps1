# Tag only explicit account additions in the answer file on a fresh install.
# A matching name on a running machine is never evidence of ownership.
function Set-RdtTemporaryAccountMarker {
    param([string]$Xml, $Variables)
    if ((Get-RdtVariable $Variables 'DeploymentType') -ne 'NEWCOMPUTER') { return $Xml }
    [xml]$doc = $Xml
    $names = @('TempAccount') + @(Get-RdtListVariable $Variables 'RdtTemporaryAccount')
    $marked = @()
    # Configure can run again after the first copy has already reached Panther.
    $marker = Get-RdtVariable $Variables 'RdtAccountMarker'
    if ($marker -cnotmatch '^RDT-[a-f0-9]{32}$') { $marker = 'RDT-' + [guid]::NewGuid().ToString('N') }
    foreach ($node in $doc.SelectNodes("//*[local-name()='LocalAccounts']/*[local-name()='LocalAccount']")) {
        $name = $node.SelectSingleNode("*[local-name()='Name']")
        if (!$name -or $name.InnerText -notin $names -or $name.InnerText -eq 'Administrator') { continue }
        if (!$node.SelectSingleNode("@*[local-name()='action' and .='add']")) { continue }
        $description = $node.SelectSingleNode("*[local-name()='Description']")
        if (!$description) {
            $description = $doc.CreateElement('Description', $node.NamespaceURI)
            [void]$node.AppendChild($description)
        }
        $description.InnerText = $marker
        $marked += $name.InnerText
    }
    if (!$marked.Count) { return $Xml }
    $Variables['RdtAccountMarker'] = $marker
    $Variables['RdtAccountNames'] = ConvertTo-Json -InputObject $marked -Compress
    return $doc.OuterXml
}

function Test-RdtTemporaryAccountRemoval {
    param($Candidate, [string]$Marker, [string[]]$Names, $Accounts, [string[]]$Administrators)
    if ($Marker -notmatch '^RDT-[a-f0-9]{32}$' -or $Candidate.Description -cne $Marker -or
        $Candidate.Name -notin $Names -or $Candidate.Name -eq 'Administrator' -or
        [string]$Candidate.SID -notmatch '^S-1-5-21-\d+-\d+-\d+-\d+$' -or
        [string]$Candidate.SID -match '-(500|501|503|504)$') { return $false }
    # Keep an enabled, permanent local administrator, even when multiple accounts are staged.
    foreach ($account in $Accounts) {
        $expires = if ($account -is [Collections.IDictionary]) { $account['AccountExpires'] } else { $account.PSObject.Properties['AccountExpires']?.Value }
        if ($null -ne $expires -and $expires -le [datetime]::Now) { continue }
        if ($account.Enabled -and $account.Description -cne $Marker -and
            [string]$account.SID -in $Administrators -and [string]$account.SID -ne [string]$Candidate.SID) {
            return $true
        }
    }
    return $false
}

function Remove-RdtTemporaryAccounts {
    param($Variables, [string]$LogPath)
    $marker = Get-RdtVariable $Variables 'RdtAccountMarker'
    if (!$marker) { return }
    try {
        $names = @(ConvertFrom-Json -InputObject (Get-RdtVariable $Variables 'RdtAccountNames') -ErrorAction Stop)
        foreach ($candidate in @(Get-LocalUser -ErrorAction Stop | Where-Object { $_.Description -ceq $marker })) {
            $admins = @(Get-LocalGroupMember -SID 'S-1-5-32-544' -ErrorAction Stop | ForEach-Object { [string]$_.SID })
            $users = @(Get-LocalUser -ErrorAction Stop)
            $current = $users | Where-Object { $_.SID -eq $candidate.SID } | Select-Object -First 1
            if (!$current -or !(Test-RdtTemporaryAccountRemoval $current $marker $names $users $admins)) {
                Write-RdtLog -Message 'Keeping temporary account: ownership or another enabled local administrator not confirmed.' -Level WARN -Path $LogPath
                continue
            }
            Disable-LocalUser -SID $current.SID -ErrorAction Stop
            Remove-LocalUser -SID $current.SID -ErrorAction Stop
            Write-RdtLog -Message "Removed deployment account $($current.SID)" -Path $LogPath
        }
    } catch {
        Write-RdtLog -Message "Temporary account cleanup needs attention: $($_.Exception.Message)" -Level WARN -Path $LogPath
    }
}
