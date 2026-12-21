# Windows roles and features (ZTIOSRole). Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtOSRolePlan {
    <#
        Pure ZTIOSRole logic. Parses ServerManager.xml and expands Parent
        attributes recursively for installs, skips ADDS on install, skips
        processed roles, selects PS/DISM/CORE/LHRoles/SERVER2003 from the
        running OS version, and builds per-item ArgumentLists. ErrorCode
        carries the 9001/9002/9003 failure codes.
    #>
    param(
        $Variables,
        [Parameter(Mandatory)][ValidateSet('Install', 'Uninstall')][string]$Mode,
        [AllowNull()][AllowEmptyString()][string]$ServerManagerXml,
        [AllowNull()][AllowEmptyString()][string]$Source
    )

    $isUninstall = $Mode -eq 'Uninstall'
    $emptyItems = @()
    if ((Get-RdtVariable $Variables 'OSVersion') -ieq 'WinPE') {
        return [pscustomobject]@{
            ErrorCode = 1; Message = 'This script should only run in the full OS.'
            Method = ''; Items = @(); Notes = @(); Source = ''
        }
    }
    if ([string]::IsNullOrEmpty($ServerManagerXml)) {
        return [pscustomobject]@{
            ErrorCode = 9001; Message = 'FindFile ServerManager.xml'
            Method = ''; Items = @(); Notes = @(); Source = ''
        }
    }
    $doc = New-RdtXmlDocument -Text $ServerManagerXml
    $index = [string](Get-RdtVariable $Variables 'OSRoleIndex')
    $roleSet = $doc.SelectSingleNode("//Roles[@ID=$(ConvertTo-RdtXPathLiteral $index)]")
    if ($null -eq $roleSet) {
        return [pscustomobject]@{
            ErrorCode = 9002
            Message = "Unable to locate the selected set of roles in ServerManager.xml (OSRoleIndex = $index)"
            Method = ''; Items = @(); Notes = @(); Source = ''
        }
    }

    $items = New-RdtOrderedMap
    $visiting = @{}
    $addItem = $null
    $addItem = {
        param([string]$id, [string]$type)
        if (-not $id) { return }
        if ($items.Contains($id)) { return }
        if ($visiting.ContainsKey($id)) { return }
        $visiting[$id] = $true
        if (-not $isUninstall -and $type -in @('Role', 'RoleService', 'Feature')) {
            $node = $roleSet.SelectSingleNode(".//$type[@Id=$(ConvertTo-RdtXPathLiteral $id)]")
            if ($null -ne $node) {
                $parentAttribute = $node.Attributes['Parent']
                if ($null -ne $parentAttribute -and $parentAttribute.Value) {
                    foreach ($parent in ($parentAttribute.Value -split ',')) {
                        $parentId = $parent.Trim()
                        if ($parentId -and -not $items.Contains($parentId)) {
                            & $addItem $parentId $type
                        }
                    }
                }
            }
        }
        $visiting.Remove($id)
        if (-not $items.Contains($id)) { $items[$id] = $type }
    }

    $variableSpecs = if ($isUninstall) {
        @(
            @('UninstallOSRoles', 'Role'), @('UninstallOSRoleServices', 'RoleService'), @('UninstallOSFeatures', 'Feature'),
            @('UninstallOptionalOSRoles', 'Role'), @('UninstallOptionalOSRoleServices', 'RoleService'), @('UninstallOptionalOSFeatures', 'Feature')
        )
    }
    else {
        @(
            @('OSRoles', 'Role'), @('OSRoleServices', 'RoleService'), @('OSFeatures', 'Feature'),
            @('OptionalOSRoles', 'Role'), @('OptionalOSRoleServices', 'RoleService'), @('OptionalOSFeatures', 'Feature')
        )
    }
    foreach ($spec in $variableSpecs) {
        $raw = [string](Get-RdtVariable $Variables $spec[0])
        if (-not $raw) { continue }
        foreach ($value in ($raw -split ',')) {
            $id = $value.Trim()
            if (-not $id) { continue }
            & $addItem $id $spec[1]
        }
    }

    $notes = [System.Collections.Generic.List[string]]::new()
    if ($items.Count -eq 0) {
        $notes.Add('No roles, role services, or features were specified, exiting.')
        return [pscustomobject]@{
            ErrorCode = 0; Message = ''; Method = ''; Items = @(); Notes = @($notes); Source = ''
        }
    }

    $osVersionRaw = [string](Get-RdtVariable $Variables 'OSCurrentVersion')
    $ver = ConvertTo-RdtOsVersion -Version $osVersionRaw
    $major = $ver.Major
    $minor = $ver.Minor
    $isServer = ([string](Get-RdtVariable $Variables 'IsServerOS')) -ieq 'TRUE'
    $isCore = ([string](Get-RdtVariable $Variables 'IsServerCoreOS')) -ieq 'TRUE'
    $method = ''
    if ($major -eq 10) {
        $method = if ($isServer) { 'PS' } else { 'DISM' }
    }
    else {
        $prefix = if ($osVersionRaw.Length -ge 3) { $osVersionRaw.Substring(0, 3) } else { $osVersionRaw }
        switch -CaseSensitive ($prefix) {
            '5.2' { $method = 'SERVER2003' }
            '6.0' {
                if ($isCore) { $method = 'CORE' }
                elseif ($isServer) { $method = 'LHRoles' }
                else { $method = 'UNSUPPORTED' }
            }
            '6.1' {
                if ($isCore) { $method = 'CORE' }
                elseif ($isServer) { $method = 'PS' }
                else { $method = 'DISM' }
            }
            '6.2' { $method = if ($isServer) { 'PS' } else { 'DISM' } }
            '6.3' { $method = if ($isServer) { 'PS' } else { 'DISM' } }
            default {
                return [pscustomobject]@{
                    ErrorCode = 9003
                    Message = "Unknown OS current version value, unable to install roles. (OSCurrentVersion = $osVersionRaw)"
                    Method = ''; Items = @(); Notes = @($notes); Source = ''
                }
            }
        }
    }

    $processedVariable = if ($isUninstall) { 'UninstalledRoles' } else { 'InstalledRoles' }
    $processed = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in @(Get-RdtListVariable -Variables $Variables -Name $processedVariable)) {
        $processed.Add(([string]$entry).Trim().ToUpperInvariant()) | Out-Null
    }

    $completelyRemove = ([string](Get-RdtVariable $Variables 'CompletelyRemove')) -ieq 'TRUE'
    $modernDism = (($major -eq 6 -and $minor -ge 2) -or $major -ge 10)
    $localRoot = [string](Get-RdtVariable $Variables 'LocalRootPath')
    if (-not $localRoot) { $localRoot = Join-Path $env:SystemDrive 'MININT' }
    $architecture = [string](Get-RdtVariable $Variables 'Architecture')
    $copyFrom = ''
    $copyTo = ''
    if (-not $Source) {
        $windowsSource = [string](Get-RdtVariable $Variables 'WindowsSource')
        $sourcePath = [string](Get-RdtVariable $Variables 'SourcePath')
        $localSource = Join-Path (Join-Path $localRoot 'sources') $architecture
        if ($windowsSource) {
            $Source = $localSource
            if (-not (Test-Path -LiteralPath $localSource -PathType Container)) {
                $copyFrom = $windowsSource
                $copyTo = $localSource
            }
        }
        elseif ($sourcePath) {
            if (Test-Path -LiteralPath $localSource -PathType Container) {
                $Source = $localSource
            }
            else {
                $sxs = Join-Path $sourcePath 'sources\sxs'
                if (Test-Path -LiteralPath $sxs -PathType Container) {
                    $Source = $localSource
                    $copyFrom = $sxs
                    $copyTo = $localSource
                }
                else { $Source = '' }
            }
        }
        else { $Source = '' }
    }

    $planItems = [System.Collections.Generic.List[object]]::new()
    foreach ($key in @($items.Keys)) {
        $id = [string]$key
        $type = [string]$items[$key]
        if (-not $isUninstall -and $id -ieq 'ADDS') {
            $notes.Add('ADDS role does not need to be installed since DCPROMO will install it.')
            continue
        }
        $normalized = $id.Trim().ToUpperInvariant()
        if ($processed.Contains($normalized)) { continue }
        $arguments = [System.Collections.Generic.List[string]]::new()
        switch ($method) {
            'DISM' {
                if ($isUninstall) {
                    $arguments.Add('/Online')
                    $arguments.Add('/Disable-Feature')
                    if ($completelyRemove -and $modernDism) { $arguments.Add('/Remove') }
                    $arguments.Add("/FeatureName:$id")
                }
                else {
                    $arguments.Add('/Online')
                    $arguments.Add('/Enable-Feature')
                    $arguments.Add("/FeatureName:$id")
                    if ($modernDism) {
                        if ($Source) {
                            $arguments.Add("/Source:$Source")
                            $arguments.Add('/LimitAccess')
                            $arguments.Add('/All')
                        }
                        else { $arguments.Add('/All') }
                    }
                }
            }
            'PS' {
                $arguments.Add('-FeatureName')
                $arguments.Add($id)
                if ($isUninstall) {
                    $arguments.Add('-Uninstall')
                    if ($completelyRemove -and $modernDism) { $arguments.Add('-CompletelyRemove') }
                }
                elseif ($modernDism -and $Source) {
                    $arguments.Add('-Source')
                    $arguments.Add($Source)
                }
            }
            'CORE' {
                $arguments.Add($id)
                $arguments.Add('/norestart')
                $arguments.Add('/quiet')
                if ($isUninstall) { $arguments.Add('/uninstall') }
            }
        }
        $planItems.Add([pscustomobject]@{
            Id = $id
            Type = $type
            Normalized = $normalized
            Method = $method
            ArgumentList = @($arguments)
            Action = if ($isUninstall) { 'Uninstall' } else { 'Install' }
        })
    }

    return [pscustomobject]@{
        ErrorCode = 0; Message = ''; Method = $method; Items = @($planItems)
        ProcessedVariable = $processedVariable; Notes = @($notes)
        Source = $Source; CopyFrom = $copyFrom; CopyTo = $copyTo
        ModernDism = $modernDism; CompletelyRemove = $completelyRemove
    }
}

function Add-RdtProcessedRole {
    param($Variables, [string]$VariableName, [string]$Normalized)

    $existing = [System.Collections.Generic.List[string]]::new()
    foreach ($entry in @(Get-RdtListVariable -Variables $Variables -Name $VariableName)) {
        $value = ([string]$entry).Trim().ToUpperInvariant()
        if ($value -and -not $existing.Contains($value)) { $existing.Add($value) }
    }
    if (-not $existing.Contains($Normalized)) { $existing.Add($Normalized) }
    Set-RdtListVariable -Variables $Variables -Name $VariableName -Values @($existing)
}

function Invoke-RdtOSRole {
    param(
        [Parameter(Mandatory)][hashtable]$Context,
        [Parameter(Mandatory)][ValidateSet('Install', 'Uninstall')][string]$Mode
    )

    $variables = $Context.Variables
    $serverManagerPath = Find-RdtFile -FileName 'ServerManager.xml' -Variables $variables
    $serverManagerXml = ''
    if ($serverManagerPath) { $serverManagerXml = Get-Content -LiteralPath $serverManagerPath -Raw }

    $plan = Get-RdtOSRolePlan -Variables $variables -Mode $Mode -ServerManagerXml $serverManagerXml
    foreach ($note in $plan.Notes) { Write-RdtLog -Message "osrole: $note" -Path $Context.LogPath }
    if ($plan.ErrorCode -ne 0) {
        Write-RdtLog -Message "osrole: $($plan.Message)" -Level ERROR -Path $Context.LogPath
        return [int]$plan.ErrorCode
    }
    if ($plan.Items.Count -eq 0) {
        Write-RdtLog -Message 'osrole: nothing to process' -Path $Context.LogPath
        return 0
    }
    if ($plan.Method -eq 'UNSUPPORTED') {
        Write-RdtLog -Message 'osrole: Windows Vista is not presently supported.' -Path $Context.LogPath
        return 0
    }

    if ($Context.Simulate) {
        foreach ($item in $plan.Items) {
            Write-RdtLog -Message "osrole: simulate $Mode $($item.Type) '$($item.Id)' via $($item.Method) $($item.ArgumentList -join ' ')" `
                -Path $Context.LogPath
        }
        return 0
    }

    if ($plan.CopyFrom -and $plan.CopyTo -and -not (Test-Path -LiteralPath $plan.CopyTo -PathType Container)) {
        try {
            [void](New-Item -ItemType Directory -Path (Split-Path -Parent $plan.CopyTo) -Force)
            Copy-Item -LiteralPath $plan.CopyFrom -Destination $plan.CopyTo -Recurse -Force
            Write-RdtLog -Message "osrole: copied source $($plan.CopyFrom) to $($plan.CopyTo)" -Path $Context.LogPath
        }
        catch {
            Write-RdtLog -Message "osrole: cannot copy source: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
        }
    }

    $systemRoot = if ($env:SystemRoot) { $env:SystemRoot } else { 'C:\Windows' }
    $logDir = if ($Context.LogPath) { Split-Path -Parent $Context.LogPath } else { $systemRoot }
    $dism = Join-Path $systemRoot 'sysnative\DISM.exe'
    if (-not (Test-Path -LiteralPath $dism -PathType Leaf)) { $dism = Join-Path $systemRoot 'system32\DISM.exe' }
    if (-not (Test-Path -LiteralPath $dism -PathType Leaf)) { $dism = 'dism.exe' }

    if ($plan.Method -eq 'LHRoles') {
        $answerPath = Join-Path ([System.IO.Path]::GetTempPath()) ('rdt-roles-' + [guid]::NewGuid().ToString('N') + '.xml')
        $action = if ($Mode -eq 'Uninstall') { 'Remove' } else { 'Install' }
        $entries = foreach ($item in $plan.Items) {
            "<$($item.Type) Id=""$([System.Security.SecurityElement]::Escape($item.Id))"" />"
        }
        $xml = "<?xml version=""1.0"" encoding=""utf-8"" ?><ServerManagerConfiguration Action=""$action"" xmlns=""http://schemas.microsoft.com/sdm/Windows/ServerManager/Configuration/2007/1"">$($entries -join '')</ServerManagerConfiguration>"
        Set-Content -LiteralPath $answerPath -Value $xml -Encoding utf8
        $tool = Join-Path $systemRoot 'sysnative\ServerManagerCmd.exe'
        if (-not (Test-Path -LiteralPath $tool -PathType Leaf)) { $tool = Join-Path $systemRoot 'system32\ServerManagerCmd.exe' }
        if (-not (Test-Path -LiteralPath $tool -PathType Leaf)) { $tool = 'ServerManagerCmd.exe' }
        $logPath = if ($logDir) { Join-Path $logDir 'ServerMgr.log' } else { 'ServerMgr.log' }
        try {
            $output = & $tool -inputpath $answerPath -LogPath $logPath 2>&1
            $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
        }
        catch {
            Write-RdtLog -Message "osrole: ServerManagerCmd failed: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
            return 1
        }
        finally { Remove-Item -LiteralPath $answerPath -Force -ErrorAction SilentlyContinue }
        foreach ($line in @($output)) { if ("$line") { Write-RdtLog -Message "[osrole] $line" -Path $Context.LogPath } }
        if ($exit -eq 1003) { Write-RdtLog -Message 'osrole: ServerManagerCmd returned 1003 (no change)' -Path $Context.LogPath; return 0 }
        if ($exit -eq 0 -or $exit -eq 3010) {
            if ($exit -eq 3010) { $variables['SMSTSRebootRequested'] = 'true' }
            return 0
        }
        if ($exit -eq 1001) {
            $variables['SMSTSRebootRequested'] = 'true'
            return 3010
        }
        Write-RdtLog -Message "osrole: ServerManagerCmd failed with $exit" -Level ERROR -Path $Context.LogPath
        return $exit
    }

    if ($plan.Method -eq 'SERVER2003') {
        if ($Mode -eq 'Uninstall') {
            Write-RdtLog -Message 'osrole: Uninstalling roles for Windows Server 2003 is not supported.' -Level WARN -Path $Context.LogPath
            return 0
        }
        $sourceKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Setup'
        $source = ''
        try { $source = [string](Get-ItemProperty -LiteralPath $sourceKey -ErrorAction Stop).SourcePath } catch {
        Write-RdtLog -Level WARN -Path $Context.LogPath -Message "cannot read setup source: $($_.Exception.Message)"
    }
        $inf = Join-Path $systemRoot 'Inf\Sysoc.inf'
        if (-not $source -or -not (Test-Path -LiteralPath $inf -PathType Leaf)) {
            Write-RdtLog -Message 'osrole: unable to prepare SYSOCMGR (missing SourcePath or Sysoc.inf)' -Level ERROR -Path $Context.LogPath
            return 1
        }
        $ids = @($plan.Items | ForEach-Object { $_.Id })
        $lines = [System.Collections.Generic.List[string]]::new()
        $lines.Add('[Components]')
        $network = ($ids -contains 'DNS') -or ($ids -contains 'DHCP') -or ($ids -contains 'WINS-Server')
        if ($network) { $lines.Add('netoc = On') }
        if ($ids -contains 'Web-Server') {
            $lines.Add('iis_asp = on'); $lines.Add('iis_common = on'); $lines.Add('iis_inetmgr = on')
            $lines.Add('iis_www = on'); $lines.Add('complusnetwork = on'); $lines.Add('aspnet = on')
        }
        if ($ids -contains 'Terminal-Services') { $lines.Add('TerminalServer = on'); $lines.Add('LicenseServer = on') }
        if ($ids -contains 'WDS') { $lines.Add('reminst = on') }
        if ($network) { $lines.Add('[NetOptionalComponents]') }
        if ($ids -contains 'DNS') { $lines.Add('DNS = 1') }
        if ($ids -contains 'DHCP') { $lines.Add('DHCPServer = 1') }
        if ($ids -contains 'WINS-Server') { $lines.Add('WINS = 1') }
        $answerPath = Join-Path ([System.IO.Path]::GetTempPath()) 'OCAns.txt'
        Set-Content -LiteralPath $answerPath -Value ($lines -join "`r`n") -Encoding ascii
        try {
            $output = & Sysocmgr.exe "/i:$inf" "/u:$answerPath" /r 2>&1
            $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
        }
        catch {
            Write-RdtLog -Message "osrole: sysocmgr failed: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
            return 1
        }
        foreach ($line in @($output)) { if ("$line") { Write-RdtLog -Message "[osrole] $line" -Path $Context.LogPath } }
        if ($exit -eq 0) { return 0 }
        if ($exit -eq 3010) { $variables['SMSTSRebootRequested'] = 'true'; return 0 }
        Write-RdtLog -Message "osrole: sysocmgr failed with $exit" -Level ERROR -Path $Context.LogPath
        return $exit
    }

    $coreSetup = Join-Path $systemRoot 'sysnative\OCSetup.exe'
    if (-not (Test-Path -LiteralPath $coreSetup -PathType Leaf)) { $coreSetup = Join-Path $systemRoot 'system32\OCSetup.exe' }
    if (-not (Test-Path -LiteralPath $coreSetup -PathType Leaf)) { $coreSetup = 'OCSetup.exe' }
    $powerShellExe = try { (Get-Process -Id $PID).Path } catch { 'pwsh' }

    foreach ($item in $plan.Items) {
        $label = "$($item.Action) $($item.Type) '$($item.Id)' via $($item.Method)"
        Write-RdtLog -Message "osrole: $label" -Path $Context.LogPath
        $exit = 0
        try {
            switch ($item.Method) {
                'DISM' {
                    $arguments = @($item.ArgumentList) + @('/NoRestart')
                    if ($logDir) { $arguments += "/LogPath:$logDir\ZTIOSRole_Dism.log" }
                    $output = & $dism @arguments 2>&1
                    $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
                }
                'PS' {
                    $scriptPath = Find-RdtFile -FileName 'ZTIOSRolePS.ps1' -Variables $variables
                    if ($scriptPath) {
                        $arguments = @('-NoProfile', '-File', $scriptPath) + @($item.ArgumentList)
                        $output = & $powerShellExe @arguments 2>&1
                        $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
                    }
                    else {
                        $escapedId = $item.Id.Replace("'", "''")
                        $call = if ($item.Action -eq 'Uninstall') {
                            $removeFlag = if ($plan.CompletelyRemove) { ' -Remove' } else { '' }
                            "Uninstall-WindowsFeature -Name '$escapedId'$removeFlag -WarningAction SilentlyContinue"
                        }
                        else {
                            $sourceArg = ''
                            if ($plan.ModernDism -and $plan.Source) {
                                $sourceArg = " -Source '$($plan.Source.Replace("'", "''"))'"
                            }
                            "Install-WindowsFeature -Name '$escapedId'$sourceArg -WarningAction SilentlyContinue"
                        }
                        $command = @"
Import-Module ServerManager -UseWindowsPowerShell -WarningAction SilentlyContinue
`$r = $call
if (`$null -eq `$r) { exit 1000 }
if (`$r.Success -eq `$false) { if (`$r.RestartNeeded -eq 'Yes') { exit 1001 } else { exit 1000 } }
if (`$r.RestartNeeded -eq 'Yes') { exit 3010 }
exit 0
"@
                        $output = & $powerShellExe -NoProfile -Command $command 2>&1
                        $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
                    }
                }
                'CORE' {
                    $output = & $coreSetup @($item.ArgumentList) 2>&1
                    $exit = if ($null -ne $LASTEXITCODE) { [int]$LASTEXITCODE } else { 0 }
                }
                default {
                    Write-RdtLog -Message "osrole: unsupported method '$($item.Method)'" -Level ERROR -Path $Context.LogPath
                    return 1
                }
            }
        }
        catch {
            Write-RdtLog -Message "osrole: $label failed to launch: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
            return 1
        }
        foreach ($line in @($output)) { if ("$line") { Write-RdtLog -Message "[osrole] $line" -Path $Context.LogPath } }

        if ($item.Method -eq 'PS' -and $exit -eq 1001) {
            $variables['SMSTSRebootRequested'] = 'true'
            $variables['SMSTSRetryRequested'] = 'true'
            Write-RdtLog -Message 'osrole: reboot required (1001), will retry after reboot' -Path $Context.LogPath
            return 0
        }
        if ($exit -eq 0 -or $exit -eq 3010) {
            Add-RdtProcessedRole -Variables $variables -VariableName $plan.ProcessedVariable -Normalized $item.Normalized
            if ($exit -eq 3010) {
                $variables['SMSTSRebootRequested'] = 'true'
                $variables['SMSTSRetryRequested'] = 'true'
                Write-RdtLog -Message 'osrole: reboot required (3010), will retry after reboot' -Path $Context.LogPath
                return 0
            }
            continue
        }
        if ($exit -eq 50) {
            Write-RdtLog -Message "osrole: $($item.Id) failed (rc 50) - parent feature needs to be installed first" `
                -Level ERROR -Path $Context.LogPath
        }
        else {
            Write-RdtLog -Message "osrole: $($item.Id) failed with rc $exit" -Level ERROR -Path $Context.LogPath
        }
        return $exit
    }
    return 0
}
