# Answer files, domain join, tattoo, NIC and policy settings. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Find-RdtFile {
    <#
        Resolve a file the way ZTIUtility.FindFile does: rooted paths are used
        directly, relative names are searched in SCRIPTROOT, the standard
        deployment-share folders (plus Architecture/x64 subfolders), and the
        ResourceRoot share when it differs from DeployRoot.
    #>
    param(
        [Parameter(Mandatory)][AllowEmptyString()][string]$FileName,
        $Variables,
        [string[]]$SearchRoots
    )

    if ([string]::IsNullOrWhiteSpace($FileName)) { return '' }
    if ([System.IO.Path]::IsPathRooted($FileName)) {
        if (Test-Path -LiteralPath $FileName -PathType Leaf) { return $FileName }
        return ''
    }

    $dirs = [System.Collections.Generic.List[string]]::new()
    foreach ($root in @($SearchRoots)) { if ($root) { $dirs.Add($root) } }
    $scriptRoot = Get-RdtVariable $Variables 'SCRIPTROOT'
    if ($scriptRoot) { $dirs.Add($scriptRoot) }
    $arch = Get-RdtVariable $Variables 'Architecture'

    $deployRoot = Get-RdtVariable $Variables 'DEPLOYROOT'
    if ($deployRoot) {
        foreach ($sub in @('', 'Tools', 'Servicing', 'Scripts', 'Control', 'Templates', 'x86', 'amd64')) {
            $base = if ($sub) { Join-Path $deployRoot $sub } else { $deployRoot }
            $dirs.Add($base)
            if ($arch) { $dirs.Add((Join-Path $base $arch)) }
            if ($env:PROCESSOR_ARCHITECTURE -ieq 'AMD64') { $dirs.Add((Join-Path $base 'x64')) }
        }
        $resourceRoot = Get-RdtVariable $Variables 'ResourceRoot'
        if ($resourceRoot -and $resourceRoot -ine $deployRoot) {
            foreach ($sub in @('', 'Tools', 'Servicing', 'Scripts', 'Templates', 'Control')) {
                $base = if ($sub) { Join-Path $resourceRoot $sub } else { $resourceRoot }
                $dirs.Add($base)
                if ($arch) { $dirs.Add((Join-Path $base $arch)) }
            }
        }
    }

    foreach ($dir in $dirs) {
        $candidate = Join-Path $dir $FileName
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return ''
}

function New-RdtXmlDocument {
    param([Parameter(Mandatory)][string]$Text)

    $doc = [System.Xml.XmlDocument]::new()
    $doc.PreserveWhitespace = $true
    $doc.LoadXml($Text)
    return $doc
}

function Get-RdtXmlNamespaceManager {
    param([Parameter(Mandatory)][System.Xml.XmlDocument]$Document)

    $ns = [System.Xml.XmlNamespaceManager]::new($Document.NameTable)
    $ns.AddNamespace('unattend', 'urn:schemas-microsoft-com:unattend')
    # Stock unattend templates qualify attributes (wcm:action, xsi:type).
    $ns.AddNamespace('wcm', 'http://schemas.microsoft.com/WMIConfig/2002/State')
    $ns.AddNamespace('xsi', 'http://www.w3.org/2001/XMLSchema-instance')
    $ns.AddNamespace('cpi', 'urn:schemas-microsoft-com:cpi')
    # XmlNamespaceManager is IEnumerable; prevent the pipeline from unrolling it
    return ,$ns
}

function ConvertTo-RdtXPathLiteral {
    param([string]$Value)
    if (-not $Value.Contains("'")) { return "'$Value'" }
    $parts = foreach ($part in $Value.Split("'")) { "'$part'" }
    $separator = ', "''", '
    return "concat($($parts -join $separator))"
}

function ConvertTo-RdtXPath {
    <#
        Build the mapping XPath. the mapping file omits the unattend
        prefix on Key/Value inside the predicate, so add it back.
    #>
    param([Parameter(Mandatory)][string]$Path, [string]$Key)

    $Path = $Path -replace '\[Key=', '[unattend:Key='
    $Path = $Path -replace '\]/Value$', ']/unattend:Value'
    if ($Key) { return "$Path[unattend:Key=$(ConvertTo-RdtXPathLiteral $Key)]/unattend:Value" }
    return $Path
}

function Get-RdtXmlNodeName {
    param([System.Xml.XmlElement]$Element)

    if ($Element.Prefix) { return $Element.Name }
    if ($Element.NamespaceURI -eq 'urn:schemas-microsoft-com:unattend') {
        return "unattend:$($Element.LocalName)"
    }
    return $Element.Name
}

function Merge-RdtXmlNode {
    <# ZTIConfigure.MergeXML: recursively merge source elements into destination by matching attributes. #>
    param(
        [Parameter(Mandatory)][System.Xml.XmlElement]$Destination,
        [Parameter(Mandatory)][System.Xml.XmlElement]$Source,
        [Parameter(Mandatory)][System.Xml.XmlNamespaceManager]$Namespaces,
        [string]$DeploymentMethod
    )

    foreach ($node in @($Source.ChildNodes)) {
        if ($node.NodeType -ne [System.Xml.XmlNodeType]::Element) { continue }
        $child = [System.Xml.XmlElement]$node
        $path = Get-RdtXmlNodeName -Element $child
        $attrs = @($child.Attributes | Where-Object { $_.Name -notmatch '^xmlns(:|$)' })
        if ($attrs.Count -gt 0) {
            $predicates = foreach ($attribute in $attrs) {
                "@$($attribute.Name)=$(ConvertTo-RdtXPathLiteral $attribute.Value)"
            }
            $path = "$path[$($predicates -join ' and ')]"
        }
        $found = $Destination.SelectSingleNode($path, $Namespaces)
        if ($null -eq $found) {
            $skip = $false
            if ($DeploymentMethod -ceq 'OSD' -or $DeploymentMethod -ceq 'SCCM') {
                if ($child.LocalName -in @('RunSynchronous', 'AutoLogon', 'FirstLogonCommands')) { $skip = $true }
            }
            if (-not $skip) {
                $imported = $Destination.OwnerDocument.ImportNode($child, $true)
                [void]$Destination.AppendChild($imported)
            }
        }
        elseif ($found.NodeType -eq [System.Xml.XmlNodeType]::Element) {
            Merge-RdtXmlNode -Destination $found -Source $child -Namespaces $Namespaces -DeploymentMethod $DeploymentMethod
        }
    }
}

function Get-RdtConfigurePlan {
    <#
        Pure ZTIConfigure implementation: apply ZTIConfigure.xml mappings to
        the unattend XML and/or INI answer file texts. Null texts mean the
        answer file does not exist; non-null texts are edited line-preserving
        and returned. XML paths always run; blank values only drive
        removeIfBlank when both the new and current values are empty.
    #>
    param(
        $Variables,
        [Parameter(Mandatory)][AllowEmptyString()][string]$MappingsXml,
        [AllowNull()][AllowEmptyString()][string]$UnattendXml,
        [AllowNull()][AllowEmptyString()][string]$MergeXml,
        [AllowNull()][AllowEmptyString()][string]$UnattendText,
        [AllowNull()][AllowEmptyString()][string]$SysprepText
    )

    $deploymentMethod = Get-RdtVariable $Variables 'DeploymentMethod'
    $mappings = New-RdtXmlDocument -Text $MappingsXml
    $doc = $null
    $ns = $null
    $changed = $false

    if (-not [string]::IsNullOrEmpty($UnattendXml)) {
        $doc = New-RdtXmlDocument -Text $UnattendXml
        $ns = Get-RdtXmlNamespaceManager -Document $doc
        if (-not [string]::IsNullOrEmpty($MergeXml)) {
            $mergeDoc = New-RdtXmlDocument -Text $MergeXml
            Merge-RdtXmlNode -Destination $doc.DocumentElement -Source $mergeDoc.DocumentElement `
                -Namespaces $ns -DeploymentMethod $deploymentMethod
        }
    }

    foreach ($mapping in @($mappings.DocumentElement.ChildNodes)) {
        if ($mapping.NodeType -ne [System.Xml.XmlNodeType]::Element) { continue }
        $element = $mapping.GetAttribute('id')
        $type = $mapping.GetAttribute('type')
        $raw = Get-RdtVariable $Variables $element
        $value = Expand-RdtVariables -Text ([string]$raw) -Variables $Variables
        if ($null -eq $value) { $value = '' }

        if ($type -ieq 'ini') {
            if ([string]::IsNullOrEmpty($value)) { continue }
            if ($element -ieq 'DomainAdmin' -and $value -notmatch '[@\\]') {
                $domain = Expand-RdtVariables -Text ([string](Get-RdtVariable $Variables 'DomainAdminDomain')) -Variables $Variables
                if ($domain) { $value = "$domain\$value" }
            }
            $written = if ($element -ieq 'MachineObjectOU' -or $value.Contains(' ')) { '"' + $value + '"' } else { $value }
            $sectionNode = $mapping.SelectSingleNode('section')
            if ($null -eq $sectionNode) { continue }
            $section = $sectionNode.InnerText.Trim()
            if ($null -ne $SysprepText) {
                $SysprepText = Set-RdtIniValue -Text $SysprepText -Section $section -Item $element -Value $written
                if ($element -ieq 'JoinDomain') { $SysprepText = Set-RdtIniValue -Text $SysprepText -Section $section -Item 'JoinWorkgroup' -Value '' }
                if ($element -ieq 'AdminPassword') { $SysprepText = Set-RdtIniValue -Text $SysprepText -Section $section -Item 'EncryptedAdminPassword' -Value '' }
            }
            if ($null -ne $UnattendText) {
                $UnattendText = Set-RdtIniValue -Text $UnattendText -Section $section -Item $element -Value $written
                if ($element -ieq 'JoinDomain') { $UnattendText = Set-RdtIniValue -Text $UnattendText -Section $section -Item 'JoinWorkgroup' -Value '' }
                if ($element -ieq 'AdminPassword') { $UnattendText = Set-RdtIniValue -Text $UnattendText -Section $section -Item 'EncryptedAdminPassword' -Value '' }
            }
        }
        elseif ($type -ieq 'xml') {
            if ($null -eq $doc) { continue }
            foreach ($xpathNode in @($mapping.SelectNodes('xpath'))) {
                $key = $xpathNode.GetAttribute('key')
                $path = ConvertTo-RdtXPath -Path $xpathNode.InnerText.Trim() -Key $key
                $current = $doc.SelectSingleNode($path, $ns)
                if ($null -eq $current) { continue }
                $removeIfBlank = $xpathNode.GetAttribute('removeIfBlank')
                if (-not $removeIfBlank) { $removeIfBlank = 'FALSE' }
                $removeIfBlank = $removeIfBlank.ToUpperInvariant()
                $prev = $current.InnerText
                if ($value -eq '' -and $prev -eq '' -and $removeIfBlank -eq 'SELF') {
                    [void]$current.ParentNode.RemoveChild($current)
                    $changed = $true
                    continue
                }
                if ($value -eq '' -and $prev -eq '' -and $removeIfBlank -eq 'PARENT') {
                    $parent = $current.ParentNode
                    if ($null -ne $parent -and $null -ne $parent.ParentNode) {
                        [void]$parent.ParentNode.RemoveChild($parent)
                        $changed = $true
                    }
                    continue
                }
                if ($value -ne '') {
                    $current.InnerText = $value
                    $changed = $true
                    $plainText = $current.ParentNode.SelectSingleNode('unattend:PlainText', $ns)
                    if ($null -ne $plainText) { $plainText.InnerText = 'true' }
                    foreach ($removeNode in @($mapping.SelectNodes('remove'))) {
                        $removePath = $removeNode.InnerText.Trim()
                        if (-not $removePath) { continue }
                        $toRemove = $doc.SelectSingleNode($removePath, $ns)
                        if ($null -ne $toRemove) { [void]$toRemove.ParentNode.RemoveChild($toRemove) }
                    }
                }
            }
        }
    }

    if ($null -ne $doc) {
        $root = $doc.DocumentElement
        $servicing = $doc.SelectSingleNode('//unattend:unattend/unattend:servicing', $ns)
        if ($null -ne $servicing) {
            $changed = $true
            [void]$root.InsertBefore($servicing, $root.FirstChild)
        }
        if ((Get-RdtVariable $Variables 'Architecture') -ieq 'x86') {
            $selector = "//unattend:unattend/unattend:settings[@pass='windowsPE']/unattend:component[@processorArchitecture='amd64']"
            foreach ($component in @($doc.SelectNodes($selector, $ns))) {
                $component.SetAttribute('processorArchitecture', 'x86')
                $changed = $true
            }
        }
        # An Autopilot profile needs the real OOBE: no OOBE skips, autologon or local accounts.
        $autopilot = [bool](Get-RdtVariable $Variables 'AutopilotConfigurationFile')
        if ($deploymentMethod -ceq 'OSD' -or $deploymentMethod -ceq 'SCCM' -or $autopilot) {
            $removals = @(
                "//unattend:settings[@pass='oobeSystem']/unattend:component[@name='Microsoft-Windows-Shell-Setup']/unattend:AutoLogon",
                "//unattend:settings[@pass='oobeSystem']/unattend:component[@name='Microsoft-Windows-Shell-Setup']/unattend:FirstLogonCommands",
                "//unattend:settings[@pass='oobeSystem']/unattend:component[@name='Microsoft-Windows-Shell-Setup']/unattend:UserAccounts/unattend:LocalAccounts"
            )
            if ($autopilot) { $removals += "//unattend:settings[@pass='oobeSystem']/unattend:component[@name='Microsoft-Windows-Shell-Setup']/unattend:OOBE" }
            foreach ($selector in $removals) {
                $node = $doc.SelectSingleNode($selector, $ns)
                if ($null -ne $node) {
                    [void]$node.ParentNode.RemoveChild($node)
                    $changed = $true
                }
            }
        }
    }

    if ($deploymentMethod -ceq 'OSD' -or $deploymentMethod -ceq 'SCCM') {
        if ($null -ne $SysprepText) {
            $SysprepText = Set-RdtIniValue -Text $SysprepText -Section 'GuiRunOnce' -Item '' -Value ''
            $SysprepText = Set-RdtIniValue -Text $SysprepText -Section 'GuiUnattended' -Item 'AutoLogon' -Value 'No'
            $SysprepText = Set-RdtIniValue -Text $SysprepText -Section 'GuiUnattended' -Item 'AutoLogonCount' -Value '0'
        }
        if ($null -ne $UnattendText) {
            $UnattendText = Set-RdtIniValue -Text $UnattendText -Section 'GuiRunOnce' -Item '' -Value ''
            $UnattendText = Set-RdtIniValue -Text $UnattendText -Section 'GuiUnattended' -Item 'AutoLogon' -Value 'No'
            $UnattendText = Set-RdtIniValue -Text $UnattendText -Section 'GuiUnattended' -Item 'AutoLogonCount' -Value '0'
        }
    }

    $xmlText = $null
    if ($null -ne $doc) {
        # A StringWriter declares utf-16, but the file is written as UTF-8, and
        # Windows Setup rejects an answer file whose declaration lies.
        $stream = [System.IO.MemoryStream]::new()
        $doc.Save([System.IO.StreamWriter]::new($stream, [System.Text.UTF8Encoding]::new($false)))
        $xmlText = [System.Text.Encoding]::UTF8.GetString($stream.ToArray())
    }

    [pscustomobject]@{
        Xml          = $xmlText
        XmlChanged   = $changed
        UnattendText = $UnattendText
        SysprepText  = $SysprepText
    }
}

function Invoke-RdtConfigure {
    <#
        Resolve the answer files like ZTIConfigure.wsf / ZTIUtility, then run
        Get-RdtConfigurePlan and save changed files. Never touches the share.
    #>
    param([Parameter(Mandatory)][hashtable]$Context)

    $variables = $Context.Variables
    $mappingPath = Find-RdtFile -FileName 'ZTIConfigure.xml' -Variables $variables
    if (-not $mappingPath) {
        Write-RdtLog -Message 'configure: unable to locate ZTIConfigure.xml' -Level ERROR -Path $Context.LogPath
        return 1
    }

    $deployRoot = Get-RdtVariable $variables 'DEPLOYROOT'
    $taskSequenceId = Get-RdtVariable $variables 'TaskSequenceID'
    $buildPath = if ($deployRoot -and $taskSequenceId) {
        Join-Path (Join-Path $deployRoot 'Control') $taskSequenceId
    }
    if (-not $buildPath -or -not (Test-Path -LiteralPath $buildPath -PathType Container)) {
        $buildPath = $deployRoot
    }
    $localRoot = Get-RdtVariable $variables 'LocalRootPath'
    if (-not $localRoot) { $localRoot = Join-Path $env:SystemDrive 'MININT' }

    if ((Get-RdtVariable $variables 'ImageBuild') -match '^5' -and
        -not (Get-RdtVariable $variables 'ComputerName') -and
        (Get-RdtVariable $variables 'OSDComputerName')) {
        $variables['ComputerName'] = [string](Get-RdtVariable $variables 'OSDComputerName')
    }

    $answerPath = [string](Get-RdtVariable $variables 'OSDAnswerFilePath')
    if (-not $answerPath) {
        $unattendTxt = ''
        $unattendXml = ''
        if ($buildPath -and (Test-Path -LiteralPath (Join-Path $buildPath 'Unattend.txt') -PathType Leaf)) {
            $unattendTxt = if ($Context.Simulate) { Join-Path $buildPath 'Unattend.txt' } else { Join-Path $localRoot 'unattend.txt' }
            if (-not $Context.Simulate) {
                [void](New-Item -ItemType Directory -Path $localRoot -Force)
                Copy-Item -LiteralPath (Join-Path $buildPath 'Unattend.txt') -Destination $unattendTxt -Force
                (Get-Item -LiteralPath $unattendTxt -Force).IsReadOnly = $false
            }
        }
        $panther = (Join-Path ([System.IO.Path]::GetPathRoot($localRoot)) 'Windows\Panther\unattend\unattend.xml')
        if (Test-Path -LiteralPath $panther -PathType Leaf) {
            $unattendXml = $panther
        }
        elseif (Test-Path -LiteralPath (Join-Path $localRoot 'unattend.xml') -PathType Leaf) {
            $unattendXml = Join-Path $localRoot 'unattend.xml'
        }
        elseif ($buildPath -and (Test-Path -LiteralPath (Join-Path $buildPath 'Unattend.xml') -PathType Leaf)) {
            # Simulate leaves the share untouched and reads the source answer file.
            $unattendXml = if ($Context.Simulate) { Join-Path $buildPath 'Unattend.xml' } else { Join-Path $localRoot 'Unattend.xml' }
            if (-not $Context.Simulate) {
                [void](New-Item -ItemType Directory -Path $localRoot -Force)
                Copy-Item -LiteralPath (Join-Path $buildPath 'Unattend.xml') -Destination $unattendXml -Force
                # Media on a DVD copies read-only, and the local copy is edited next.
                (Get-Item -LiteralPath $unattendXml -Force).IsReadOnly = $false
                Restore-RdtAnswerFile -Source (Join-Path $buildPath 'Unattend.xml') -Path $unattendXml -Variables $variables -LogPath $Context.LogPath
            }
        }
        if ($unattendTxt -and $unattendXml) {
            Write-RdtLog -Message 'configure: found both unattend.txt and unattend.xml, invalid configuration' `
                -Level ERROR -Path $Context.LogPath
            return 1
        }
        if ($unattendTxt) {
            $answerPath = $unattendTxt
            $variables['OSDAnswerFilePath'] = $unattendTxt
        }
        elseif ($unattendXml) {
            $answerPath = $unattendXml
            $variables['OSDAnswerFilePath'] = $unattendXml
        }
    }

    $sysprepPath = [string](Get-RdtVariable $variables 'OSDAnswerFilePathSysprep')
    if (-not $sysprepPath) {
        $bootDrive = [string](Get-RdtVariable $variables 'OSDTargetSystemDrive')
        if (-not $bootDrive) { $bootDrive = [string](Get-RdtVariable $variables 'DestinationOSDriveLetter') }
        if (-not $bootDrive) { $bootDrive = [string](Get-RdtVariable $variables 'OSDisk') }
        if (-not $bootDrive) { $bootDrive = '#:' }
        $candidate = "$bootDrive\sysprep\Sysprep.inf"
        if ($bootDrive -ne '#:' -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            $sysprepPath = $candidate
        }
        elseif (Test-Path -LiteralPath 'x:\sysprep\Sysprep.inf' -PathType Leaf) {
            $sysprepPath = 'x:\sysprep\Sysprep.inf'
        }
        elseif ($buildPath -and (Test-Path -LiteralPath (Join-Path $buildPath 'Sysprep.inf') -PathType Leaf)) {
            $sysprepPath = $candidate
            if (-not $Context.Simulate) {
                [void](New-Item -ItemType Directory -Path (Split-Path -Parent $candidate) -Force -ErrorAction SilentlyContinue)
                Copy-Item -LiteralPath (Join-Path $buildPath 'Sysprep.inf') -Destination $candidate -Force -ErrorAction SilentlyContinue
            }
        }
        if ($sysprepPath) { $variables['OSDAnswerFilePathSysprep'] = $sysprepPath }
    }

    $xmlPath = ''
    $iniPath = ''
    $mergePath = ''
    if ($answerPath -match '\.txt' -and $answerPath -notmatch '\.xml') {
        $iniPath = $answerPath
    }
    elseif ($answerPath -match '\.xml') {
        $xmlPath = $answerPath
        $localUnattend = Join-Path $localRoot 'Unattend.xml'
        if ($xmlPath -ine $localUnattend -and $buildPath) {
            $mergeCandidate = Join-Path $buildPath 'Unattend.xml'
            if (Test-Path -LiteralPath $mergeCandidate -PathType Leaf) { $mergePath = $mergeCandidate }
        }
    }

    $unattendXml = $null
    if ($xmlPath) {
        if (Test-Path -LiteralPath $xmlPath -PathType Leaf) {
            $unattendXml = Get-Content -LiteralPath $xmlPath -Raw
        }
        else {
            Write-RdtLog -Message "configure: answer file not found: $xmlPath" -Level ERROR -Path $Context.LogPath
            return 1
        }
    }
    $mergeXml = $null
    if ($mergePath) {
        $mergeXml = Get-Content -LiteralPath $mergePath -Raw
        if (-not $Context.Simulate) { $mergeXml = Restore-RdtAnswerSecrets -Text $mergeXml -Secrets @(Get-RdtAnswerSecrets -Source $mergePath -Variables $variables -LogPath $Context.LogPath) }
    }
    $unattendText = $null
    if ($iniPath) {
        if (Test-Path -LiteralPath $iniPath -PathType Leaf) { $unattendText = Get-Content -LiteralPath $iniPath -Raw }
        else { $unattendText = '' }
    }
    $sysprepText = $null
    if ($sysprepPath -and (Test-Path -LiteralPath $sysprepPath -PathType Leaf)) {
        $sysprepText = Get-Content -LiteralPath $sysprepPath -Raw
    }

    $mappingsXml = Get-Content -LiteralPath $mappingPath -Raw
    $plan = Get-RdtConfigurePlan -Variables $variables -MappingsXml $mappingsXml `
        -UnattendXml $unattendXml -MergeXml $mergeXml -UnattendText $unattendText -SysprepText $sysprepText

    if (-not $Context.Simulate) {
        $utf8 = [System.Text.UTF8Encoding]::new($false)
        if ($xmlPath -and $null -ne $plan.Xml) {
            $answer = Set-RdtTemporaryAccountMarker -Xml $plan.Xml -Variables $variables
            if ($plan.XmlChanged -or $answer -cne $plan.Xml) {
                [System.IO.File]::WriteAllText($xmlPath, $answer, $utf8)
            }
            Write-RdtLog -Message "configure: updated $xmlPath" -Path $Context.LogPath
        }
        if ($iniPath -and $null -ne $plan.UnattendText) {
            if (-not ([string]::IsNullOrEmpty($plan.UnattendText) -and -not (Test-Path -LiteralPath $iniPath))) {
                [System.IO.File]::WriteAllText($iniPath, $plan.UnattendText, $utf8)
                Write-RdtLog -Message "configure: updated $iniPath" -Path $Context.LogPath
            }
        }
        if ($sysprepPath -and $null -ne $plan.SysprepText) {
            [System.IO.File]::WriteAllText($sysprepPath, $plan.SysprepText, $utf8)
            Write-RdtLog -Message "configure: updated $sysprepPath" -Path $Context.LogPath
        }
    }
    return 0
}

function Get-RdtDomainJoinPlan {
    <#
        Pure ZTIDomainJoin logic. Increments the non-numeric-safe attempt
        counter, skips on JoinWorkgroup, succeeds when already a member of
        JoinDomain (DomainRole 1/3/4/5 and Domain contains JoinDomain), gives
        up after 3 failed attempts, and selects the AUTO/MANUAL/FAIL recovery.
    #>
    param(
        $Variables,
        [AllowNull()]$ComputerSystem
    )

    $attempts = 0
    $rawAttempts = [string](Get-RdtVariable $Variables 'DomainJoinAttempts')
    $parsed = 0
    if ([int]::TryParse($rawAttempts.Trim(), [ref]$parsed)) { $attempts = $parsed }
    $attempts++

    $joinWorkgroup = [string](Get-RdtVariable $Variables 'JoinWorkgroup')
    $joinDomain = [string](Get-RdtVariable $Variables 'JoinDomain')
    $base = [ordered]@{
        Attempts = $attempts
        Action = 'None'
        SkipReason = ''
        Message = ''
        TimeSyncServer = ''
        RequiresSuspend = $false
    }

    if ($joinWorkgroup) {
        $base.SkipReason = "Not attempting to join a domain because JoinWorkgroup = $joinWorkgroup."
        return [pscustomobject]$base
    }
    if (-not $joinDomain) {
        $base.SkipReason = 'Neither JoinDomain or JoinWorkgroup is defined.'
        return [pscustomobject]$base
    }

    $isMember = $false
    if ($null -ne $ComputerSystem) {
        $role = $null
        $domain = ''
        if ($ComputerSystem -is [System.Collections.IDictionary]) {
            if ($ComputerSystem.Contains('DomainRole')) { $role = $ComputerSystem['DomainRole'] }
            if ($ComputerSystem.Contains('Domain')) { $domain = [string]$ComputerSystem['Domain'] }
        }
        else {
            if ($ComputerSystem.PSObject.Properties['DomainRole']) { $role = $ComputerSystem.DomainRole }
            if ($ComputerSystem.PSObject.Properties['Domain']) { $domain = [string]$ComputerSystem.Domain }
        }
        if ($null -ne $role -and @(0, 2) -notcontains [int]$role) {
            if (@(1, 3, 4, 5) -contains [int]$role -and $domain) {
                $isMember = ($domain -ieq $joinDomain) -or
                    ($domain.EndsWith(".$joinDomain", [StringComparison]::OrdinalIgnoreCase)) -or
                    (-not $joinDomain.Contains('.') -and $domain.Split('.')[0] -ieq $joinDomain)
            }
        }
    }

    if ($isMember) {
        $base.Action = 'AlreadyMember'
        $base.Message = 'The computer is already a member of a domain.'
        return [pscustomobject]$base
    }
    if ($attempts -gt 3) {
        $base.Action = 'TooManyAttempts'
        $base.Message = "ZTIDomainJoin has attempted to join to domain [$joinDomain] too many times. Count = $attempts"
        return [pscustomobject]$base
    }

    $recovery = ([string](Get-RdtVariable $Variables 'DomainErrorRecovery')).ToUpperInvariant()
    if (-not $recovery -or $recovery -eq 'AUTO') {
        $base.Action = 'Join'
        if (-not (Get-RdtVariable $Variables 'DomainJoinTimeSync')) {
            $deployRoot = [string](Get-RdtVariable $Variables 'DEPLOYROOT')
            if ($deployRoot.StartsWith('\\')) {
                $trimmed = $deployRoot.Substring(2)
                $slash = $trimmed.IndexOf('\')
                $server = if ($slash -gt 0) { '\\' + $trimmed.Substring(0, $slash) } elseif ($trimmed) { '\\' + $trimmed } else { '' }
                if ($server) { $base.TimeSyncServer = $server }
            }
        }
    }
    elseif ($recovery -eq 'MANUAL') {
        $base.Action = 'Manual'
        $base.RequiresSuspend = $true
        $base.Message = "The machine was not joined to the requested domain [$joinDomain]. Please manually join to this domain."
    }
    elseif ($recovery -eq 'FAIL') {
        $base.Action = 'Fail'
        $base.Message = "Unable to Join Domain $joinDomain Stop installation."
    }
    else {
        $base.Action = 'Unknown'
        $base.Message = "Unknown DomainErrorRecovery Action: $recovery"
    }
    return [pscustomobject]$base
}

function Invoke-RdtDomainJoin {
    param([Parameter(Mandatory)][hashtable]$Context)

    $variables = $Context.Variables
    $computer = $null
    if ($IsWindows -and -not $Context.Simulate) {
        try { $computer = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop }
        catch { Write-RdtLog -Message "domainjoin: cannot read Win32_ComputerSystem: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath }
    }
    $plan = Get-RdtDomainJoinPlan -Variables $variables -ComputerSystem $computer
    if (-not $Context.Simulate) {
        $variables['DomainJoinAttempts'] = [string]$plan.Attempts
    }

    switch ($plan.Action) {
        'None' {
            Write-RdtLog -Message "domainjoin: $($plan.SkipReason)" -Path $Context.LogPath
            return 0
        }
        'AlreadyMember' {
            Write-RdtLog -Message "domainjoin: $($plan.Message)" -Path $Context.LogPath
            return 0
        }
        'TooManyAttempts' {
            Write-RdtLog -Message "domainjoin: $($plan.Message) Consult c:\windows\debug\NetSetup.LOG" -Level WARN -Path $Context.LogPath
            return 0
        }
        'Fail' {
            Write-RdtLog -Message "domainjoin: $($plan.Message)" -Level ERROR -Path $Context.LogPath
            return 10201
        }
        'Unknown' {
            Write-RdtLog -Message "domainjoin: $($plan.Message)" -Level WARN -Path $Context.LogPath
            return 0
        }
        'Manual' {
            Write-RdtLog -Message "domainjoin: $($plan.Message)" -Path $Context.LogPath
            if (-not $Context.Simulate) {
                $variables['LTISuspend'] = $plan.Message
                $variables['SMSTSRebootRequested'] = 'true'
                $variables['SMSTSRetryRequested'] = 'true'
            }
            return 0
        }
        'Join' {
            Write-RdtLog -Message "domainjoin: verifying membership in '$([string](Get-RdtVariable $variables 'JoinDomain'))'" -Path $Context.LogPath
            if ($Context.Simulate) {
                Write-RdtLog -Message 'domainjoin: simulate JoinDomainOrWorkgroup (AUTO recovery)' -Path $Context.LogPath
                return 0
            }
            if (-not (Get-RdtVariable $variables 'DomainJoinTimeSync')) {
                $variables['DomainJoinTimeSync'] = 'OnlySyncOnce'
                if ($plan.TimeSyncServer) {
                    Write-RdtLog -Message "domainjoin: $($plan.TimeSyncServer)" -Path $Context.LogPath
                    try {
                        $output = & net.exe time $plan.TimeSyncServer /set /y 2>&1
                        foreach ($line in @($output)) {
                            if ("$line") { Write-RdtLog -Message "[domainjoin] $line" -Path $Context.LogPath }
                        }
                    }
                    catch {
                        Write-RdtLog -Message "domainjoin: time sync failed: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
                    }
                }
            }
            $joinDomain = [string](Get-RdtVariable $variables 'JoinDomain')
            $password = [string](Get-RdtVariable $variables 'DomainAdminPassword')
            $domain = [string](Get-RdtVariable $variables 'DomainAdminDomain')
            $admin = [string](Get-RdtVariable $variables 'DomainAdmin')
            $ou = [string](Get-RdtVariable $variables 'MachineObjectOU')
            $user = if ($admin -match '[@\\]' -or -not $domain) { $admin } else { "$domain\$admin" }
            try {
                if ($null -eq $computer) {
                    $computer = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop
                }
                $rc = 0
                $result = Invoke-CimMethod -InputObject $computer -MethodName JoinDomainOrWorkgroup -Arguments @{
                    Name = $joinDomain; Password = $password; UserName = $user
                    AccountOU = $(if ($ou) { $ou } else { '' }); FJoinOptions = 3
                } -ErrorAction Stop
                $rc = [int]$result.ReturnValue
                if ($rc -ne 0 -and $ou) {
                    $result = Invoke-CimMethod -InputObject $computer -MethodName JoinDomainOrWorkgroup -Arguments @{
                        Name = $joinDomain; Password = $password; UserName = $user
                        AccountOU = ''; FJoinOptions = 1
                    } -ErrorAction Stop
                    $rc = [int]$result.ReturnValue
                }
                if ($rc -eq 2691) {
                    Write-RdtLog -Message 'domainjoin: machine is already a member of the domain (2)' -Path $Context.LogPath
                    return 0
                }
                Write-RdtLog -Message "domainjoin: JoinDomainOrWorkgroup returned $rc" -Path $Context.LogPath
                Set-RdtStepError -Context $Context -Source domainjoin -Code $rc
            }
            catch {
                Write-RdtLog -Message "domainjoin: JoinDomainOrWorkgroup failed: $($_.Exception.Message)" `
                    -Level ERROR -Path $Context.LogPath
            }
            $variables['LTISuspend'] = ''
            $variables['SMSTSRetryRequested'] = 'true'
            $variables['SMSTSRebootRequested'] = 'true'
            return 0
        }
    }
    return 0
}

function Get-RdtTattooPlan {
    <# Pure planner for ZTITatoo.wsf: the deployment facts stamped into the OS. #>
    param([Parameter(Mandatory)]$Variables, [string]$Timestamp = (Get-Date -Format 'yyyyMMddHHmmss.000000+000'))

    $method = Get-RdtVariable $Variables 'DeploymentMethod'
    if ($method -eq 'SCCM') {
        $source = switch (Get-RdtVariable $Variables '_SMSTSMediaType') { 'OEMMedia' { 'OEM' } 'FullMedia' { 'MEDIA' } default { 'UNC' } }
        $method = if ((Get-RdtVariable $Variables 'SkipWizard') -eq 'NO') { 'UDI' } else { 'ZTI' }
    } else {
        $source = if ((Get-RdtVariable $Variables 'IsOEM') -ieq 'TRUE') { 'OEM' } else { $method }
        $method = 'LTI'
    }
    $pkg = Get-RdtVariable $Variables '_SMSTSPackageID'
    $props = [ordered]@{}
    $capture = (Get-RdtVariable $Variables 'DoCapture') -in 'YES', 'SYSPREP', 'PREPARE'
    $prefix = if ($capture) { 'Capture' } else { 'Deployment' }
    $props["${prefix}Method"] = $method
    $props["${prefix}Timestamp"] = $Timestamp
    $props["${prefix}ToolkitVersion"] = "RDT $script:RdtVersion"
    $tsPrefix = if ($capture) { 'CaptureTaskSequence' } else { 'TaskSequence' }
    foreach ($n in 'ID', 'Name', 'Version') { $props["$tsPrefix$n"] = Get-RdtVariable $Variables "TaskSequence$n" }
    if (-not $capture) {
        $props['DeploymentType'] = Get-RdtVariable $Variables 'DeploymentType'
        $props['DeploymentSource'] = $source
    }
    $dslid = ''
    if ($pkg) {
        $osd = if ($capture) { 'CaptureOSD' } else { 'OSD' }
        $props["${osd}PackageID"] = $pkg
        $props["${osd}ProgramName"] = '*'
        $props["${osd}AdvertisementID"] = Get-RdtVariable $Variables '_SMSTSAdvertID'
        if (-not $capture) { $dslid = "$(Get-RdtVariable $Variables '_SMSTSSiteCode'):$pkg" }
    }
    [pscustomobject]@{ Properties = $props; CMDslid = $dslid }
}

function Invoke-RdtTattoo {
    param([Parameter(Mandatory)][hashtable]$Context)

    $plan = Get-RdtTattooPlan -Variables $Context.Variables
    Write-RdtLog -Message "tattoo: $(($plan.Properties.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join '; ')" -Path $Context.LogPath
    if ($Context.Simulate) { return 0 }
    $exit = 0
    $mof = Find-RdtFile -FileName 'ZTITatoo.mof' -Variables $Context.Variables
    if ($mof) {
        $dest = Join-Path $env:windir 'System32\wbem\ZTITatoo.mof'
        Copy-Item -LiteralPath $mof -Destination $dest -Force
        & (Join-Path $env:windir 'System32\wbem\mofcomp.exe') -autorecover $dest *> $null
        $exit = [int]$LASTEXITCODE
        try {
            $info = Get-CimInstance -Namespace root\cimv2 -ClassName Microsoft_BDD_Info -ErrorAction Stop | Select-Object -First 1
            if ($info) { Set-CimInstance -InputObject $info -Property (ConvertTo-RdtCimProperties $plan.Properties) -ErrorAction Stop }
        } catch {
            Write-RdtLog -Message "tattoo: WMI update failed: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
        }
    }
    # Without the MOF (not shipped by RDT) the facts go to the registry external tools also reads.
    $key = 'HKLM:\SOFTWARE\Microsoft\Deployment 4'
    Add-RdtRegistryKey $key
    foreach ($p in $plan.Properties.GetEnumerator()) { Set-ItemProperty -Path $key -Name $p.Key -Value ([string]$p.Value) }
    if ($plan.CMDslid) {
        Set-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -Name CM_DSLID -Value $plan.CMDslid
    }
    return $exit
}

function Get-RdtNicConfigPlan {
    <#
        Pure planner for ZTINicConfig.wsf: Capture (refresh state capture),
        Restore (state restore), Defer (in WinPE during capture/restore: reboot
        into the full OS first) or Skip.
    #>
    param([Parameter(Mandatory)]$Variables, [bool]$InWinPE, [string]$Arguments = '')

    $phase = Get-RdtVariable $Variables 'PHASE'
    $type = Get-RdtVariable $Variables 'DeploymentType'
    $inPeRestore = $Arguments -match '/RestoreWithinWinPE'
    if ($InWinPE -and $phase -in 'STATERESTORE', 'STATECAPTURE' -and -not $inPeRestore) { return 'Defer' }
    if ((($type -eq 'REFRESH' -and $phase -eq 'STATECAPTURE') -or $Arguments -match '/ForceCapture') -and
        (Get-RdtVariable $Variables 'OSDMigrateAdapterSettings') -notin 'NO', 'FALSE') { return 'Capture' }
    if ((($type -in 'REFRESH', 'NEWCOMPUTER' -or -not (Get-RdtVariable $Variables 'OSGUID')) -and $phase -eq 'STATERESTORE') -or $inPeRestore) {
        return 'Restore'
    }
    return 'Skip'
}

function ConvertTo-RdtAdapterSettings {
    <# Static (non-DHCP) Win32_NetworkAdapterConfiguration objects -> OSDAdapter<N><Name> variables. #>
    param([object[]]$Adapters)

    $out = [ordered]@{}
    $i = 0
    foreach ($nic in @($Adapters | Where-Object { $_ -and -not $_.DHCPEnabled })) {
        # Missing properties read as $null under strict mode.
        $a = @{}
        foreach ($prop in $nic.PSObject.Properties) { $a[$prop.Name] = $prop.Value }
        $p = "OSDAdapter$i"
        $ipv4 = { param($list) (@($list) | Where-Object { $_ -and $_ -notmatch ':' }) -join ',' }
        $out["${p}EnableDHCP"] = 'False'
        $out["${p}Name"] = [string]$a['Name']
        $out["${p}MacAddress"] = [string]$a['MACAddress']
        $out["${p}IPAddressList"] = & $ipv4 $a['IPAddress']
        $out["${p}SubnetMask"] = (@($a['IPSubnet']) | Where-Object { $_ -and $_ -match '^\d+\.' }) -join ','
        $out["${p}Gateways"] = @($a['DefaultIPGateway']) -join ','
        $out["${p}DNSServerList"] = @($a['DNSServerSearchOrder']) -join ','
        $out["${p}DNSSuffix"] = [string]$a['DNSDomain']
        $out["${p}EnableDNSRegistration"] = [string]$a['DomainDNSRegistrationEnabled']
        $out["${p}EnableFullDNSRegistration"] = [string]$a['FullDNSRegistrationEnabled']
        $out["${p}EnableLMHOSTS"] = [string]$a['WINSEnableLMHostsLookup']
        $out["${p}TCPIPNetBiosOptions"] = [string]$a['TcpipNetbiosOptions']
        $wins = @($a['WINSPrimaryServer'], $a['WINSSecondaryServer'] | Where-Object { $_ })
        $out["${p}EnableWINS"] = if ($wins.Count) { 'True' } else { 'False' }
        if ($wins.Count) { $out["${p}WINSServerList"] = $wins -join ',' }
        $i++
    }
    $out['OSDAdapterCount'] = [string]$i
    return $out
}

function Invoke-RdtNicConfig {
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Arguments = '')

    $vars = $Context.Variables
    $mode = Get-RdtNicConfigPlan -Variables $vars -InWinPE ((Get-RdtVariable $vars 'OSVersion') -eq 'WinPE') -Arguments $Arguments
    Write-RdtLog -Message "nic config: $mode" -Path $Context.LogPath
    if ($mode -eq 'Defer') {
        $vars['LTISuspend'] = 'Network adapter settings cannot be applied in Windows PE; continuing after reboot.'
        $vars['SMSTSRebootRequested'] = 'true'; $vars['SMSTSRetryRequested'] = 'true'
        return 0
    }
    if ($mode -eq 'Skip' -or $Context.Simulate) { return 0 }
    $adapters = @(Get-CimInstance Win32_NetworkAdapterConfiguration -Filter 'IPEnabled = 1')
    if ($mode -eq 'Capture') {
        foreach ($p in (ConvertTo-RdtAdapterSettings $adapters).GetEnumerator()) {
            if (-not (Get-RdtVariable $vars $p.Key)) { $vars[$p.Key] = $p.Value }
        }
        return 0
    }
    $count = [int](Get-RdtVariable $vars 'OSDAdapterCount' '0')
    for ($i = 0; $i -lt $count; $i++) {
        $g = { param($n) Get-RdtVariable $vars "OSDAdapter$i$n" }
        $mac = & $g 'MacAddress'
        $normMac = if ($mac) { ConvertTo-RdtMacAddress $mac } else { '' }
        $nic = if ($normMac) { $adapters | Where-Object { (ConvertTo-RdtMacAddress $_.MACAddress) -eq $normMac } | Select-Object -First 1 }
            elseif ($i -lt $adapters.Count) { $adapters[$i] } else { $null }
        if (-not $nic) { Write-RdtLog -Message "nic config: adapter $i ($mac) not found" -Level WARN -Path $Context.LogPath; continue }
        $call = { param($m, $a) $r = Invoke-CimMethod -InputObject $nic -MethodName $m -Arguments $a
            Write-RdtLog -Message "nic config: adapter $i $m -> $($r.ReturnValue)" -Path $Context.LogPath }
        $split = { param($s) @("$s" -split ',' | Where-Object { $_ -and $_ -notmatch ':' }) }
        if ((& $g 'IPAddressList') -and (& $g 'SubnetMask')) {
            & $call EnableStatic @{ IPAddress = [string[]](& $split (& $g 'IPAddressList')); SubnetMask = [string[]](& $split (& $g 'SubnetMask')) }
        }
        if (& $g 'Gateways') {
            $gw = @{ DefaultIPGateway = [string[]](& $split (& $g 'Gateways')) }
            $metric = & $g 'GatewayCostMetric'
            if ($metric -and $metric -ne 'automatic') { $gw['GatewayCostMetric'] = [uint16[]]("$metric" -split ',') }
            & $call SetGateways $gw
        }
        if (& $g 'TCPIPNetBiosOptions') { & $call SetTcpipNetbios @{ TcpipNetbiosOptions = [uint32](& $g 'TCPIPNetBiosOptions') } }
        if ((& $g 'EnableWINS') -ieq 'True') {
            $w = @("$(& $g 'WINSServerList')" -split ',') + @('', '')
            & $call SetWINSServer @{ WINSPrimaryServer = $w[0]; WINSSecondaryServer = $w[1] }
        }
        if (& $g 'DNSServerList') { & $call SetDNSServerSearchOrder @{ DNSServerSearchOrder = [string[]]("$(& $g 'DNSServerList')" -split ',') } }
        if (& $g 'DNSSuffix') { & $call SetDNSDomain @{ DNSDomain = (& $g 'DNSSuffix') } }
        if ((& $g 'EnableDNSRegistration') -or (& $g 'EnableFullDNSRegistration')) {
            & $call SetDynamicDNSRegistration @{
                FullDNSRegistrationEnabled   = (& $g 'EnableFullDNSRegistration') -ieq 'True'
                DomainDNSRegistrationEnabled = (& $g 'EnableDNSRegistration') -ieq 'True'
            }
        }
    }
    return 0
}

function Add-RdtRegistryKey {
    <# New-Item -Force on a key that exists replaces it with an empty one, and its values are gone. #>
    param([Parameter(Mandatory)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { New-Item -Path $Path -Force | Out-Null }
}

function Get-RdtOptInPlan {
    <# Pure planner for ZTIOptIn.wsf: /CEIP:YES and /WER:YES switches (or variables). #>
    param($Variables, [string]$Arguments = '')

    $flag = { param($n) if ($Arguments -match "/${n}:(\w+)") { $Matches[1] } else { Get-RdtVariable $Variables $n } }
    $values = @()
    if ((& $flag 'CEIP') -eq 'YES') { $values += [pscustomobject]@{ Key = 'HKLM:\SOFTWARE\Microsoft\SQMClient\Windows'; Name = 'CEIPEnable'; Value = 1 } }
    if ((& $flag 'WER') -eq 'YES') { $values += [pscustomobject]@{ Key = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\Consent'; Name = 'DefaultConsent'; Value = 3 } }
    return $values
}

function Invoke-RdtOptIn {
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Arguments = '')

    foreach ($v in (Get-RdtOptInPlan -Variables $Context.Variables -Arguments $Arguments)) {
        Write-RdtLog -Message "opt-in: $($v.Key)\$($v.Name)=$($v.Value)" -Path $Context.LogPath
        if ($Context.Simulate) { continue }
        Add-RdtRegistryKey $v.Key
        Set-ItemProperty -Path $v.Key -Name $v.Name -Value $v.Value -Type DWord
    }
    return 0
}

function Get-RdtGpoPackPlan {
    <# Pure planner for ZTIApplyGPOPack.wsf: which pack under Templates\GPOPacks applies. #>
    param([Parameter(Mandatory)]$Variables)

    if ((Get-RdtVariable $Variables 'ApplyGPOPack') -eq 'NO') { return $null }
    $custom = Get-RdtVariable $Variables 'GPOPackPath'
    if ($custom) { $pack = $custom }
    else {
        $server = (Get-RdtVariable $Variables 'IsServerOS') -ieq 'TRUE'
        $ver = [string](Get-RdtVariable $Variables 'OSCurrentVersion')
        $os = switch -Regex ($ver) {
            '^10\.0' { if ($server) { $null } else { 'Win10RTM' } }
            '^6\.3' { if ($server) { 'WS2012R2' } else { 'Win81RTM' } }
            '^6\.2' { if ($server) { 'WS2012RTM' } else { 'Win8RTM' } }
            '^6\.1' { if ($server) { 'WS2008R2SP1' } else { 'Win7SP1' } }
            default { $null }
        }
        if (-not $os) { return $null }
        $pack = "$os-MDTGPOPack"
    }
    [pscustomobject]@{
        Pack   = $pack
        Custom = [bool]$custom
        Source = Join-Path (Get-RdtVariable $Variables 'DEPLOYROOT') "Templates\GPOPacks\$pack"
    }
}

function Invoke-RdtGpoPack {
    param([Parameter(Mandatory)][hashtable]$Context)

    $plan = Get-RdtGpoPackPlan -Variables $Context.Variables
    if (-not $plan) { Write-RdtLog -Message 'GPO pack: none applies' -Path $Context.LogPath; return 0 }
    if (-not $Context.Simulate -and -not (Test-Path -LiteralPath $plan.Source)) {
        Write-RdtLog -Message "GPO pack: $($plan.Source) not found" -Level $(if ($plan.Custom) { 'ERROR' } else { 'INFO' }) -Path $Context.LogPath
        return $(if ($plan.Custom) { 10701 } else { 0 })
    }
    $local = Join-Path (Get-RdtVariable $Context.Variables 'LocalRootPath' "$env:SystemDrive\MININT") $plan.Pack
    if (-not $Context.Simulate) { Copy-Item -LiteralPath $plan.Source -Destination $local -Recurse -Force }
    # GPOPack.wsf ships inside the pack (Security Compliance Toolkit content), not with RDT.
    $cmd = New-RdtCommand 'cscript.exe' @('//nologo', "$local\GPOPack.wsf", "/Path:$local", '/silent') 'apply GPO pack'
    return Invoke-RdtCommandPlan -Commands @($cmd) -Context $Context -StepName 'GPO pack'
}
