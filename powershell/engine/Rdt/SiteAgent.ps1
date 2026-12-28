# Deployments from a site agent: its share holds rules and metadata, and the build data arrives on request.
# On the main share nothing here runs. Part of the Rdt module: dot-sourced by Rdt.psm1.

$script:RdtSites = @{}

# The passwords of the answer files, once the master gave them to this process. $null before.
$script:RdtAnswerSecrets = $null

$script:RdtPrepareStep = 'Preparing build data - downloading from master'

function Get-RdtSiteAgent {
    <# How to reach the rdt-anywhere agent that serves $DeployRoot, or $null on the main share. Kept in memory: the end of a deployment needs it without the share. #>
    param([string]$DeployRoot)
    if (-not $DeployRoot) { return $null }
    $key = $DeployRoot.TrimEnd('\', '/').ToUpperInvariant()
    if ($script:RdtSites.ContainsKey($key)) { return $script:RdtSites[$key] }
    $file = Join-Path $DeployRoot '.rdt-agent/client.json'
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { return $null }
    $data = Get-Content -LiteralPath $file -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
    if ([int]$data.api -ne 1) { throw "The rdt-anywhere agent '$($data.site)' needs another version of the RDT engine. Update rdt on the master and on the agent." }
    if ([string]$data.fingerprint -notmatch '^[0-9a-f]{64}$' -or [string]$data.address -notmatch '^[0-9.]+$') { throw "$file is damaged." }
    Add-RdtSecret ([string]$data.key)
    $site = [pscustomobject]@{ Name = [string]$data.site; Uri = "https://$($data.address):$([int]$data.port)"; Fingerprint = [string]$data.fingerprint; Key = [string]$data.key }
    $script:RdtSites[$key] = $site
    $site
}

function Get-RdtCatalogFile {
    <#
        Applications.xml or OperatingSystems.xml for a deployment that runs. At a site the agent keeps them as they were when
        the deployment began: the master can take an application back while this PC still needs it (site/running.rs).
    #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][ValidateSet('Applications.xml', 'OperatingSystems.xml')][string]$Name)
    $root = Get-RdtVariable $Variables 'DEPLOYROOT'
    if (-not $root) { return '' }
    $id = Get-RdtVariable $Variables 'LTIGUID'
    if ($id -and (Get-RdtSiteAgent $root)) {
        $folder = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($id))).ToLowerInvariant().Substring(0, 32)
        $kept = Join-Path $root ".rdt-agent/running/$folder/$Name"
        if (Test-Path -LiteralPath $kept -PathType Leaf) { return $kept }
    }
    Join-Path $root "Control\$Name"
}

function Get-RdtMissingReason {
    <# Why a sequence or application that the rules name is not there: at a site somebody has to release it. #>
    param([string]$DeployRoot, [string]$Otherwise)
    $site = if ($DeployRoot) { Get-RdtSiteAgent $DeployRoot } else { $script:RdtSites.Values | Select-Object -First 1 }
    if ($site) { "not released for the site '$($site.Name)'. Ask an administrator to add the site under Available at" } else { $Otherwise }
}

function Invoke-RdtSiteRequest {
    <# One request to the rdt-anywhere agent. Its certificate must be the one named on the encrypted share; dates do not matter, WinPE's clock is often wrong.
       Returns Status (0 without an answer) and Body, and never throws. #>
    param([Parameter(Mandatory)]$Site, [string]$Method = 'GET', [Parameter(Mandatory)][string]$Path, $Body, [int]$TimeoutSeconds = 20)
    if (-not ('RdtSiteHttp' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
public static class RdtSiteHttp {
    public static object[] Send(string method, string uri, string fingerprint, string key, string body, int seconds) {
        var handler = new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false };
        handler.ServerCertificateCustomValidationCallback = (message, cert, chain, errors) =>
            cert != null && string.Equals(Convert.ToHexString(SHA256.HashData(cert.RawData)), fingerprint, StringComparison.OrdinalIgnoreCase);
        using (var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(seconds) })
        using (var request = new HttpRequestMessage(new HttpMethod(method), uri)) {
            request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", key);
            if (body != null) request.Content = new StringContent(body, Encoding.UTF8, "application/json");
            using (var response = client.Send(request))
            using (var reader = new System.IO.StreamReader(response.Content.ReadAsStream(), Encoding.UTF8)) {
                return new object[] { (int)response.StatusCode, reader.ReadToEnd() };
            }
        }
    }
}
'@
    }
    try {
        $text = if ($null -ne $Body) { ConvertTo-Json -InputObject $Body -Depth 10 -Compress }
        $status, $answer = [RdtSiteHttp]::Send($Method, "$($Site.Uri)$Path", $Site.Fingerprint, $Site.Key, $text, $TimeoutSeconds)
        [pscustomobject]@{ Status = $status; Body = if ($answer) { $answer | ConvertFrom-Json -ErrorAction Stop }; Error = '' }
    } catch {
        $cause = $_.Exception
        while ($cause.InnerException) { $cause = $cause.InnerException }
        [pscustomobject]@{ Status = 0; Body = $null; Error = $cause.Message }
    }
}

function Get-RdtSiteSecrets {
    <# The passwords the master took out of the rules. Without the master, at most the kept administrator password. #>
    param([Parameter(Mandatory)]$Site, [Parameter(Mandatory)][string]$Deployment, [string]$LogPath)
    $answer = Invoke-RdtSiteRequest -Site $Site -Method POST -Path '/secrets' -Body @{ deployment = $Deployment } -TimeoutSeconds 60
    if ($answer.Status -ne 200) {
        $why = if ($answer.Error) { $answer.Error } else { [string]$answer.Body?.error }
        Write-RdtLog -Level WARN -Message "rdt-anywhere: no passwords for the rules: $why" -Path $LogPath
        return [pscustomobject]@{ Secrets = @(); Offline = $true }
    }
    foreach ($secret in $answer.Body.secrets) { Add-RdtSecret ([string]$secret.value) }
    # Kept for the answer files: asking again after the disk was erased could find no master.
    if (-not $answer.Body.offline) { $script:RdtAnswerSecrets = @($answer.Body.secrets | Where-Object { [string]$_.section -like 'answer:*' }) }
    if ($answer.Body.offline) { Write-RdtLog -Level WARN -Message "rdt-anywhere: the master does not answer, $(@($answer.Body.secrets).Count) kept password(s) are used" -Path $LogPath }
    [pscustomobject]@{ Secrets = @($answer.Body.secrets); Offline = [bool]$answer.Body.offline }
}

function Merge-RdtSiteSecrets {
    <# Put the passwords back where the master took them out, so that the priority of the sections decides as on the main share. #>
    param([Parameter(Mandatory)]$Ini, [object[]]$Secrets)
    foreach ($secret in $Secrets) {
        if (-not $secret -or -not $Ini.Sections.Contains([string]$secret.section)) { continue }
        $section = $Ini.Sections[[string]$secret.section]
        if (-not $section[[string]$secret.name]) { $section[[string]$secret.name] = [string]$secret.value }
    }
}

function Merge-RdtSiteMachineSecrets {
    param($Record, [object[]]$Secrets)
    if (-not $Record) { return }
    foreach ($secret in $Secrets) {
        if ($secret -and [string]$secret.section -ieq "machine:$($Record.Guid)" -and -not $Record.Variables[[string]$secret.name]) {
            $Record.Variables[[string]$secret.name] = [string]$secret.value
        }
    }
}

function Restore-RdtAnswerSecrets {
    <# Put the passwords back into an answer file. The master numbered every place for a password in the order of the document, empty ones included. #>
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Text, [object[]]$Secrets)
    if (-not $Secrets -or -not $Text) { return $Text }
    $doc = [Xml.XmlDocument]::new()
    $doc.PreserveWhitespace = $true
    $doc.LoadXml($Text.TrimStart([char]0xFEFF))
    $places = @(foreach ($node in $doc.SelectNodes('//*')) {
            $name = $node.LocalName
            if (($name -ceq 'Value' -and $node.ParentNode.LocalName -match '(?i)password$') -or ($name -match '(?i)password$' -and -not $node.SelectSingleNode('*'))) { $node }
        })
    foreach ($secret in $Secrets) {
        $number, $total = ([string]$secret.name).Split('/') | ForEach-Object { [int]$_ }
        # A password in the wrong field would be worse than a deployment that stops.
        if ($total -ne $places.Count) { throw 'The answer file was changed on the server a moment ago. Start this deployment again in a few minutes.' }
        if ($number -lt $places.Count -and -not $places[$number].InnerText) { $places[$number].InnerText = [string]$secret.value }
    }
    $doc.OuterXml
}

function Get-RdtAnswerSecrets {
    <# The passwords the master took out of an answer file of the share. Nothing on the main share, or for a file that is not on the share. #>
    param([Parameter(Mandatory)][string]$Source, [Parameter(Mandatory)]$Variables, [string]$LogPath)
    $root = ([string](Get-RdtVariable $Variables 'DEPLOYROOT')).TrimEnd('\', '/')
    $site = Get-RdtSiteAgent $root
    if (-not $site) { return Get-RdtStoredAnswerPasswords -Source $Source -Variables $Variables -LogPath $LogPath }
    if (-not $Source.StartsWith("$root\", [StringComparison]::OrdinalIgnoreCase)) { return }
    $answer = if ($null -ne $script:RdtAnswerSecrets) { [pscustomobject]@{ Secrets = $script:RdtAnswerSecrets; Offline = $false } }
        else { Get-RdtSiteSecrets -Site $site -Deployment (Get-RdtVariable $Variables 'LTIGUID') -LogPath $LogPath }
    $section = "answer:$($Source.Substring($root.Length + 1).Replace('\', '/'))"
    $found = @($answer.Secrets | Where-Object { [string]$_.section -ieq $section })
    if ($answer.Offline -and -not $found.Count) { Write-RdtLog -Level WARN -Message "site agent: without the master, passwords written into $Source itself are missing" -Path $LogPath }
    $found
}

function Restore-RdtAnswerFile {
    <# Complete the PC's own copy of an answer file. #>
    param([Parameter(Mandatory)][string]$Source, [Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)]$Variables, [string]$LogPath)
    $secrets = @(Get-RdtAnswerSecrets -Source $Source -Variables $Variables -LogPath $LogPath)
    if ($secrets.Count) { [IO.File]::WriteAllText($Path, (Restore-RdtAnswerSecrets -Text ([IO.File]::ReadAllText($Path)) -Secrets $secrets), [Text.UTF8Encoding]::new($false)) }
}

function Get-RdtSiteBootstrap {
    <# Bootstrap.ini with the passwords the master holds back, resolved as at the start. Its account for the share stays the agent's. #>
    param([Parameter(Mandatory)][string]$Path, [object[]]$Secrets, [string]$ScriptRoot)
    $own = @($Secrets | Where-Object { $_ -and [string]$_.section -like 'bootstrap:*' } |
        ForEach-Object { [pscustomobject]@{ section = ([string]$_.section).Substring(10); name = $_.name; value = $_.value } })
    if (-not $own.Count) { return @{} }
    $ini = Read-RdtIni $Path
    # The boot image has the file without the names of what was taken out, or with empty values.
    Merge-RdtSiteSecrets -Ini $ini -Secrets $own
    Resolve-RdtSettings -Ini $ini -ScriptRoot $ScriptRoot
}

function Test-RdtImageFile {
    <# Whether the image is in the share, or at a site its metadata: the image itself comes when a deployment needs it. #>
    param([string]$Path)
    $Path -and ((Test-Path -LiteralPath $Path -PathType Leaf -ErrorAction Stop) -or (Test-Path -LiteralPath "$Path.rdt-image.xml" -PathType Leaf))
}

function Test-RdtStepCanRun {
    <# Whether a step may still run in this deployment. $true when only the run itself can tell. #>
    param([Parameter(Mandatory)]$Step, $Variables)
    foreach ($node in $Step.SelectNodes('ancestor-or-self::*[self::group or self::step]')) {
        if ($node.GetAttribute('disable') -ieq 'true') { return $false }
        $condition = $node.SelectSingleNode('condition')
        if (-not $condition) { continue }
        $written = Get-RdtPrecedingVariableWrites $node
        $unknown = $written.Contains('*')
        foreach ($expression in $condition.SelectNodes('.//expression')) {
            $name = $expression.GetAttribute('variable')
            if (-not $name) { $name = (Get-RdtConditionFields $expression)['variable'] }
            # The phase changes on the way, and registry and WMI answers belong to a later Windows.
            if (-not $name -or $name -in 'PHASE', 'OSVersion' -or $written.Contains($name) -or ($written.Contains('') -and -not (Get-RdtVariable $Variables $name))) { $unknown = $true }
        }
        if (-not $unknown -and -not (Test-RdtCondition -Condition $condition -Variables $Variables)) { return $false }
    }
    $true
}

function Get-RdtTextContentPaths {
    <#
        Folders of the share that a command line or script names: %DEPLOYROOT%\..., the share's own address, or a
        content folder behind a variable of the script ("$share\Applications\Tool\x.msi", with either slash).
        A name that comes from a variable cannot be known. ContentPath of the application covers those.
    #>
    param([string]$Text, [string]$Root)
    if (-not $Text) { return }
    $lead = '%(?:DEPLOYROOT|DEPLOYSHARE)%'
    if ($Root) { $lead += "|$([regex]::Escape($Root.TrimEnd('\', '/')))" }
    $tops = 'Applications|Packages|Operating Systems|Out-of-Box Drivers|DriverPacks'
    $name = '[^\\/"''`%$<>|*?:;,()\r\n\t]+'
    $pattern = "(?i)(?<quote>[`"'])?(?:(?:$lead)[\\/]+(?<path>$name(?:[\\/]+$name)*)|(?<=[\\/`"'])(?<path>(?:$tops)[\\/]+$name(?:[\\/]+$name)*))"
    foreach ($match in [regex]::Matches($Text, $pattern)) {
        $path = $match.Groups['path'].Value -replace '[\\/]+', '\'
        $quoted = $match.Groups['quote'].Success -or $Text.LastIndexOf('"', $match.Index) -gt $Text.LastIndexOf("`n", $match.Index)
        # Unquoted, the path ends at the first space behind the folder names that contain one themselves.
        if (-not $quoted) { $path = [regex]::Match($path, '(?i)^(?:Operating Systems|Out-of-Box Drivers)?[^\s]*').Value }
        $path = $path.TrimEnd(' ', '.', '\')
        $parts = $path.Split('\')
        # One application, image or pack at a time, never a whole kind of content. A pack is one level deeper.
        $depth = if ($parts[0] -ieq 'DriverPacks') { 3 } else { 2 }
        if ($parts.Count -ge $depth) { $parts[0..($depth - 1)] -join '\' }
        elseif ($parts.Count -eq 1 -and $parts[0] -notmatch "(?i)^(?:$tops|Control|Scripts|Tools|Boot|Logs)`$") { $parts[0] }
    }
}

function Get-RdtNamedScripts {
    <# The script files a command line starts that are in the share: named with their path, or by name in Scripts or $Folder. #>
    param([string]$Command, [string]$Root, [string]$Folder)
    foreach ($match in [regex]::Matches($Command, '(?i)(?:"(?<file>[^"]+\.(?:ps1|cmd|bat|vbs|wsf))"|(?<file>[^\s"'',;=]+\.(?:ps1|cmd|bat|vbs|wsf)))')) {
        $file = $match.Groups['file'].Value -replace '(?i)%DEPLOY(?:ROOT|SHARE)%', $Root.Replace('$', '$$') -replace '(?i)%SCRIPTROOT%', (Join-Path $Root 'Scripts').Replace('$', '$$')
        $places = if ([IO.Path]::IsPathRooted($file)) { $file } elseif ($file -notmatch '%') {
            (Join-Path $Root "Scripts/$file"); if ($Folder) { Join-Path $Root "$Folder/$file" }
        }
        foreach ($place in $places) {
            if ($place -and $place.StartsWith($Root, [StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath $place -PathType Leaf)) { $place }
        }
    }
}

function Get-RdtScriptContentPaths {
    <# What scripts read from the share, with the scripts they start in turn (three deep: a script can start itself). #>
    param([string[]]$Files, [string]$Root)
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $next = @($Files | Where-Object { $_ })
    for ($depth = 0; $depth -lt 3 -and $next.Count; $depth++) {
        $next = @(foreach ($file in $next) {
                if (-not $seen.Add($file) -or -not (Test-Path -LiteralPath $file -PathType Leaf) -or (Get-Item -LiteralPath $file -Force).Length -gt 1MB) { continue }
                $text = [string](Get-Content -LiteralPath $file -Raw)
                Get-RdtTextContentPaths -Text $text -Root $Root | ForEach-Object { [pscustomobject]@{ Path = $_ } }
                Get-RdtNamedScripts -Command $text -Root $Root -Folder ([IO.Path]::GetRelativePath($Root, (Split-Path -Parent $file)))
            })
        $next | Where-Object { $_ -isnot [string] } | ForEach-Object { $_.Path }
        $next = @($next | Where-Object { $_ -is [string] })
    }
}
function Get-RdtSiteStepPaths {
    <# What a step reads from the share, relative to it: Required must exist, Optional may (as on the main share, where the step deals with a missing folder). #>
    param([string]$Handler, [Parameter(Mandatory)]$Variables, [string]$Action, [string]$StartIn, $Catalog)
    $required = [Collections.Generic.List[string]]::new()
    $optional = [Collections.Generic.List[string]]::new()
    $root = ([string](Get-RdtVariable $Variables 'DEPLOYROOT')).TrimEnd('\', '/')
    $add = {
        param($List, [string]$Path)
        if ($Path -match '%[^%]+%') { return }
        if ($Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) { $Path = $Path.Substring($root.Length) }
        elseif ([IO.Path]::IsPathRooted($Path)) { return } # Another server or a local folder: not the agent's.
        $Path = ($Path -replace '^\.(?=[\\/])').Trim('\', '/')
        if ($Path) { $List.Add($Path) }
    }
    $addNamed = {
        param([string]$Command, [string]$Folder)
        $scripts = @(Get-RdtNamedScripts -Command $Command -Root $root -Folder $Folder)
        foreach ($path in @(Get-RdtTextContentPaths -Text $Command -Root $root) + @(Get-RdtScriptContentPaths -Files $scripts -Root $root)) { & $add $optional $path }
    }
    switch ($Handler) {
        'apply' {
            if (-not (Get-RdtVariable $Variables 'OSGUID') -and -not (Get-RdtVariable $Variables 'ImageFile' (Get-RdtVariable $Variables 'ImagePath'))) { break }
            # An image that only shows later is checked by its step, as on the main share.
            $image = try { (Find-RdtOsImage -Variables $Variables).ImageFile } catch { Write-Verbose "image not known yet: $($_.Exception.Message)"; '' }
            if (-not $image -or $image -match '%[^%]+%') { break }
            & $add $required $image
            # Its recorded hash, and the hashes for peer caching.
            & $add $optional "$image.hash.json"
            & $add $optional "$image.pieces.json"
            $folder = Split-Path -Parent $image
            & $add $optional (Join-Path $folder '$OEM$')
            # Split images, and the packages that Windows features come from.
            & $add $optional (Join-Path $folder 'sxs')
            if ($image -match '\.swm$') { & $add $required $folder }
            & $add $optional '$OEM$'
            & $add $optional "$(Get-RdtVariable $Variables 'Architecture')\`$OEM`$"
        }
        'drivers' {
            if ((Get-RdtVariable $Variables 'InstallDrivers') -ieq 'NO') { break }
            foreach ($source in (Get-RdtDriverPlan $Variables).Sources) { & $add $optional $source }
        }
        'application' {
            if (-not $Catalog) { break }
            $nodes = @{}
            foreach ($node in $Catalog.SelectNodes('//application')) { $nodes[$node.GetAttribute('guid')] = $node }
            $queue = (Get-RdtApplicationQueue -Variables $Variables -Catalog $Catalog).Queue
            foreach ($guid in $queue) {
                foreach ($part in $nodes[$guid].SelectNodes('Source | WorkingDirectory | ContentPath')) { & $add $optional $part.InnerText.Trim() }
                $source = ([string]$nodes[$guid].SelectSingleNode('Source')?.InnerText).Trim() -replace '^\.\\'
                & $addNamed ([string]$nodes[$guid].SelectSingleNode('CommandLine')?.InnerText) $source
            }
            # The uninstall command of a replaced version can start a file of its own folder.
            foreach ($old in Get-RdtReplacedNodes -Catalog $Catalog -Guids $queue -Architecture (Get-RdtApplicationArchitecture $Variables)) {
                $command = ([string]$old.SelectSingleNode('UninstallCommand')?.InnerText).Trim()
                $source = ([string]$old.SelectSingleNode('Source')?.InnerText).Trim() -replace '^\.\\'
                if ($source -and (Expand-RdtSourceCommand -Command $command -Folder $source) -ne $command) { & $add $optional $source }
                & $addNamed $command $source
            }
        }
        'patches' {
            $file = Join-Path $root 'Control\Packages.xml'
            if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { break }
            $packages = @(([xml](Get-Content -LiteralPath $file -Raw)).SelectNodes('//package') | Where-Object { $_.GetAttribute('enable') -ne 'False' })
            $selection = Get-RdtVariable $Variables 'PackageSelectionProfile'
            if ($selection) { $packages = @(Select-RdtProfileItems -Root $root -ProfileName $selection -Kind Packages -Items $packages) }
            foreach ($package in $packages) { & $add $optional ([string]$package.SelectSingleNode('Source')?.InnerText) }
        }
        'langpacks' { & $add $optional ([string](Get-RdtVariable $Variables 'LanguagePackPath' 'Packages\LanguagePacks')) }
        'osrole-install' {
            $source = [string](Get-RdtVariable $Variables 'SourcePath')
            foreach ($path in [string](Get-RdtVariable $Variables 'WindowsSource'), $(if ($source) { "$source\sources\sxs" })) { & $add $optional $path }
        }
    }
    if ($Handler -in 'apply', 'configure') {
        foreach ($name in 'ProvisioningPackage', 'AutopilotConfigurationFile') { & $add $optional ([string](Get-RdtVariable $Variables $name)) }
    }
    # What the engine knows is filled in, but the share itself stays recognizable.
    $known = New-RdtVariableTable -Initial $Variables
    foreach ($name in 'DEPLOYROOT', 'DEPLOYSHARE', 'SCRIPTROOT') { [void]$known.Remove($name) }
    $text = $Action
    if ($Handler -eq 'powershell') { $text = "$Action `"$(Get-RdtVariable $Variables 'ScriptName')`" $(Get-RdtVariable $Variables 'Parameters')" }
    & $addNamed (Expand-RdtVariables -Text $text -Variables $known) ''
    if ($StartIn) { & $add $optional (Expand-RdtVariables -Text $StartIn -Variables $Variables) }
    [pscustomobject]@{ Required = @($required | Select-Object -Unique); Optional = @($optional | Select-Object -Unique) }
}

function Get-RdtSiteContent {
    <# Everything the enabled steps of a sequence read from the share. A step whose condition only shows later is included: missing content after the disk was erased is worse than a download too many. #>
    param([Parameter(Mandatory)][xml]$Sequence, [Parameter(Mandatory)]$Variables)
    $file = Get-RdtCatalogFile $Variables 'Applications.xml'
    $catalog = if (Test-Path -LiteralPath $file -PathType Leaf) { [xml](Get-Content -LiteralPath $file -Raw) }
    $required = [Collections.Generic.List[string]]::new()
    $optional = [Collections.Generic.List[string]]::new()
    # Steps set variables that later steps read, as when they run.
    $inputs = New-RdtVariableTable -Initial $Variables
    foreach ($step in $Sequence.SelectNodes('//step')) {
        if (-not (Test-RdtStepCanRun -Step $step -Variables $Variables)) { continue }
        $action = [string]$step.SelectSingleNode('action')?.InnerText
        $handler = Get-RdtNativeHandler -Type $step.GetAttribute('type') -Action $action
        Set-RdtPreflightDefaults $inputs $step.SelectNodes('defaultVarList/variable')
        if ($step.GetAttribute('type') -match 'SetVariableAction') {
            $name = [string](Get-RdtVariable $inputs 'VariableName')
            if ($name) { $inputs[$name] = Expand-RdtVariables -Text ([string](Get-RdtVariable $inputs 'VariableValue')) -Variables $inputs }
            [void]$inputs.Remove('VariableName'); [void]$inputs.Remove('VariableValue')
            continue
        }
        if ($handler -in 'bootpe', 'bootpe-stage') {
            $wim = "Boot\LiteTouchPE_$(Get-RdtVariable $Variables 'Architecture' 'x64').wim"
            if (-not (Test-Path -LiteralPath (Join-Path (Get-RdtVariable $Variables 'DEPLOYROOT') $wim) -PathType Leaf)) {
                throw "The step '$($step.GetAttribute('name'))' needs $wim, which a site does not have. Run this sequence from the main share."
            }
        }
        # What the wizard chose wins over the default of the step, as when it runs.
        if (Get-RdtVariable $Variables 'RdtWizardImageIndex') { $inputs['ImageIndex'] = Get-RdtVariable $Variables 'ImageIndex' }
        if (Get-RdtVariable $Variables 'RdtWizardOsGuid') { $inputs['OSGUID'] = Get-RdtVariable $Variables 'OSGUID' }
        $paths = Get-RdtSiteStepPaths -Handler $handler -Variables $inputs -Action $action -StartIn $step.GetAttribute('startIn') -Catalog $catalog
        $required.AddRange([string[]]$paths.Required)
        $optional.AddRange([string[]]$paths.Optional)
    }
    [pscustomobject]@{ Required = @($required | Select-Object -Unique); Optional = @($optional | Where-Object { $_ -notin $required } | Select-Object -Unique) }
}

function Format-RdtSiteProgress {
    <# '3.2 of 10.4 GB, 80 MB/s, 2 min left' for the progress screen. #>
    param([Parameter(Mandatory)]$Status)
    if ($Status.state -eq 'waiting') { return 'Waiting for the master' }
    $gb = { param($bytes) ([double]$bytes / 1GB).ToString('0.0', [cultureinfo]::InvariantCulture) }
    $parts = @("$(& $gb $Status.done_bytes) of $(& $gb $Status.total_bytes) GB")
    if ($Status.bytes_per_second -gt 0) { $parts += "$([Math]::Max(1, [int]($Status.bytes_per_second / 1MB))) MB/s" }
    if ($Status.seconds_left -gt 0) {
        $parts += if ($Status.seconds_left -lt 90) { "$($Status.seconds_left) s left" } else { "$([int][Math]::Ceiling($Status.seconds_left / 60)) min left" }
    }
    $parts -join ', '
}

function Read-RdtSiteChoice {
    <# Try again or cancel. Without a person at the screen the deployment stops, and nothing on the disk changed.
       An unattended PC tries again by itself after five minutes. #>
    param([string]$Message, [switch]$Unattended)
    if (-not $IsWindows -or -not [Environment]::UserInteractive -or [Console]::IsInputRedirected) { return 'Cancel' }
    Add-Type -AssemblyName System.Windows.Forms
    if ($Unattended) {
        # 5: Retry and Cancel, 4096: above all windows. -1: nobody answered.
        $answer = (New-Object -ComObject WScript.Shell).Popup("$Message`n`nTrying again in five minutes. The disk of this computer was not changed.", 300, 'Preparing build data', 5 + 48 + 4096)
        return $(if ($answer -eq 2) { 'Cancel' } else { 'Retry' })
    }
    # The progress screen is always on top: its owner keeps this message above it.
    $owner = [Windows.Forms.Form]@{ TopMost = $true; ShowInTaskbar = $false }
    try {
        $answer = [Windows.Forms.MessageBox]::Show($owner, "$Message`n`nThe disk of this computer was not changed.", 'Preparing build data', 'RetryCancel', 'Warning')
        if ($answer -eq 'Retry') { 'Retry' } else { 'Cancel' }
    } finally { $owner.Dispose() }
}

function Wait-RdtSitePreparation {
    <# Ask the agent for the content and wait for it. Returns '' when everything is there, or else the reason. $OnStatus gets each state. #>
    param([Parameter(Mandatory)]$Site, [Parameter(Mandatory)][hashtable]$Request, [scriptblock]$OnStatus, [int]$PollMilliseconds = 1000, [int]$SilentSeconds = 120)
    $start = { Invoke-RdtSiteRequest -Site $Site -Method POST -Path '/prepare' -Body $Request -TimeoutSeconds 60 }
    $path = "/prepare?deployment=$([uri]::EscapeDataString($Request.deployment))"
    $answer = & $start
    $heard = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        if ($answer.Status -eq 200) {
            $heard.Restart()
            if ($OnStatus) { & $OnStatus $answer.Body }
            switch ($answer.Body.state) {
                'ready' { return '' }
                'failed' { return [string]$answer.Body.message }
                'cancelled' { return 'The preparation was cancelled.' }
            }
        } elseif ($answer.Status -notin 0, 404 -and $answer.Status -lt 500) {
            return "The rdt-anywhere agent refuses the preparation: $($answer.Body?.error)"
        } elseif ($heard.Elapsed.TotalSeconds -gt $SilentSeconds) {
            $why = if ($answer.Error) { $answer.Error } else { [string]$answer.Body?.error }
            return "The rdt-anywhere agent does not answer: $why"
        }
        [Threading.Thread]::Sleep($PollMilliseconds)
        # 404: the agent restarted and forgot the request. What it downloaded is still there.
        $answer = if ($answer.Status -eq 404) { & $start } else { Invoke-RdtSiteRequest -Site $Site -Path $path }
    }
}

function Invoke-RdtSitePreparation {
    <#
        On a site agent's share: fetch everything the sequence reads before its first step erases the disk.
        Throws when the technician gives up, or nobody is there to decide.
    #>
    param([Parameter(Mandatory)][hashtable]$Context, [scriptblock]$Choose = { param($message, $unattended) Read-RdtSiteChoice $message -Unattended:$unattended })
    if ($Context.Simulate) { return }
    $v = $Context.Variables
    $site = Get-RdtSiteAgent (Get-RdtVariable $v 'DEPLOYROOT')
    if (-not $site) { return }
    $installs = @($Context.SequenceDoc.SelectNodes('//step') | Where-Object { (Test-RdtStepCanRun -Step $_ -Variables $v) -and
            (Get-RdtNativeHandler -Type $_.GetAttribute('type') -Action ([string]$_.SelectSingleNode('action')?.InnerText)) -eq 'apply' }).Count -gt 0
    if ($installs -and (Test-RdtYes $v 'RdtSitePasswordMissing') -and -not (Get-RdtVariable $v 'AdminPassword')) {
        throw 'The master does not answer, and this site does not keep the administrator password. Windows would be installed without one. The disk of this computer was not changed.'
    }
    $content = Get-RdtSiteContent -Sequence $Context.SequenceDoc -Variables $v
    # The folder of the sequence too: the agent then keeps its answer file until this deployment ends.
    $request = @{ deployment = Get-RdtVariable $v 'LTIGUID'; computer = Get-RdtVariable $v 'OSDComputerName' $env:COMPUTERNAME
        paths = @($content.Required); optional = @($content.Optional) + @(if (Get-RdtVariable $v 'TaskSequenceID') { "Control\$(Get-RdtVariable $v 'TaskSequenceID')" }) }
    Write-RdtLog -Message "rdt-anywhere $($site.Name): build data: $(@($content.Required + $content.Optional) -join '; ')" -Path $Context.LogPath
    $rounds = 1
    $tries = 0
    $unattended = Test-RdtYes $v 'SkipWizard'
    if (-not $Context.ContainsKey('ProgressSteps')) { Write-RdtProgress -Context $Context }
    $step = [ordered]@{ Key = 'prepare'; Name = $script:RdtPrepareStep; Group = ''; Kind = 'prepare'; Status = 'pending' }
    if ($Context.ContainsKey('ProgressSteps')) { $Context.ProgressSteps.Insert(0, $step) }
    Write-RdtProgress -Context $Context -Key 'prepare' -Status running
    Send-RdtMonitorEvent -Context $Context -MessageId 41001 -Message $script:RdtPrepareStep -StepName $script:RdtPrepareStep
    $seen = @{ Text = ''; State = ''; Downloaded = 0L; Round = 0L }
    $show = { param($status)
        $seen.Round = [long]$status.download_bytes
        if ($status.message -and $status.message -ne $seen.State) {
            $seen.State = $status.message
            if ($status.state -eq 'waiting') { Write-RdtLog -Message "rdt-anywhere: $($status.message)" -Path $Context.LogPath }
        }
        $text = Format-RdtSiteProgress $status
        if ($text -eq $seen.Text) { return }
        $seen.Text = $text
        $step.Note = $text
        $percent = if ($status.total_bytes -gt 0) { [int][Math]::Floor(100 * $status.done_bytes / $status.total_bytes) } else { 0 }
        Write-RdtProgress -Context $Context -StepPercent $percent
    }
    while ($true) {
        $problem = Wait-RdtSitePreparation -Site $site -Request $request -OnStatus $show
        if (-not $problem) {
            $seen.Downloaded += $seen.Round
            # The scripts of an application are here only now, and can name more content.
            $content = Get-RdtSiteContent -Sequence $Context.SequenceDoc -Variables $v
            $more = @($content.Optional | Where-Object { $_ -notin $request.optional })
            if (-not $more.Count -or $rounds -ge 4) { break }
            $rounds++
            Write-RdtLog -Message "rdt-anywhere: the scripts also read: $($more -join '; ')" -Path $Context.LogPath
            $request.optional = @($request.optional) + $more
            continue
        }
        Write-RdtLog -Level ERROR -Message "rdt-anywhere: $problem" -Path $Context.LogPath
        Send-RdtMonitorEvent -Context $Context -MessageId 41002 -Severity 2 -Message "Preparing build data: $problem" -StepName $script:RdtPrepareStep
        $tries++
        # Three times by itself, then an unattended deployment is reported as failed.
        if (($unattended -and $tries -gt 3) -or (& $Choose $problem $unattended) -ne 'Retry') {
            [void](Invoke-RdtSiteRequest -Site $site -Method DELETE -Path "/prepare?deployment=$([uri]::EscapeDataString($request.deployment))" -TimeoutSeconds 5)
            Write-RdtProgress -Context $Context -Key 'prepare' -Status failed -State failed -Message $problem
            throw "Preparing the build data failed: $problem The disk of this computer was not changed."
        }
        $seen.Text = ''
    }
    [void]$step.Remove('Note')
    Write-RdtProgress -Context $Context -Key 'prepare' -Status done
    $status = (Invoke-RdtSiteRequest -Site $site -Path "/prepare?deployment=$([uri]::EscapeDataString($request.deployment))").Body
    if ($status) {
        $age = if ($status.age_seconds -gt 0) { ", as of $([int]($status.age_seconds / 3600)) hours ago: the master does not answer" }
        Write-RdtLog -Level $(if ($age) { 'WARN' } else { 'INFO' }) -Message ('rdt-anywhere: build data ready, {0:n1} GB, {1:n1} GB of it downloaded{2}' -f ($status.total_bytes / 1GB), ($seen.Downloaded / 1GB), $age) -Path $Context.LogPath
    }
}

function Confirm-RdtSiteContent {
    <# Before a step runs: fetch what only shows now, such as an application that a script added. Best effort: a missing file fails in the step, with its own message. #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Handler, [string]$Action, [string]$StartIn)
    if ($Context.Simulate) { return }
    $v = $Context.Variables
    $root = Get-RdtVariable $v 'DEPLOYROOT'
    try {
        $site = Get-RdtSiteAgent $root
        if (-not $site) { return }
        $catalog = if ($Handler -eq 'application') {
            $file = Get-RdtCatalogFile $v 'Applications.xml'
            if (Test-Path -LiteralPath $file -PathType Leaf) { [xml](Get-Content -LiteralPath $file -Raw) }
        }
        $paths = Get-RdtSiteStepPaths -Handler $Handler -Variables $v -Action $Action -StartIn $StartIn -Catalog $catalog
        $wanted = @($paths.Required) + @($paths.Optional)
        if (-not $wanted.Count) { return }
        $problem = Wait-RdtSitePreparation -Site $site -Request @{ deployment = Get-RdtVariable $v 'LTIGUID'; computer = ''; paths = @(); optional = $wanted }
        if ($problem) { Write-RdtLog -Level WARN -Message "rdt-anywhere: $problem" -Path $Context.LogPath }
    } catch { Write-RdtLog -Level WARN -Message "rdt-anywhere: $($_.Exception.Message)" -Path $Context.LogPath }
}

function Send-RdtSiteReport {
    <# A progress report ('event') or finish summary ('summary') by way of the agent, which keeps it while the master does not answer. #>
    param([Parameter(Mandatory)]$Site, [Parameter(Mandatory)][string]$Kind, [Parameter(Mandatory)]$Body, [int]$TimeoutSeconds = 5)
    Invoke-RdtSiteRequest -Site $Site -Method POST -Path '/reports' -Body @{ kind = $Kind; body = $Body } -TimeoutSeconds $TimeoutSeconds
}

function Complete-RdtSiteDeployment {
    <# Tell the agent that a deployment ended: its files are no longer in use. #>
    param([Parameter(Mandatory)]$Variables)
    $site = Get-RdtSiteAgent (Get-RdtVariable $Variables 'DEPLOYROOT')
    if ($site) { [void](Invoke-RdtSiteRequest -Site $site -Method POST -Path '/alive' -Body @{ deployment = Get-RdtVariable $Variables 'LTIGUID'; finished = $true } -TimeoutSeconds 5) }
}
