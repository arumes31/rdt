# TPM and Windows image checks shared by unattended deployments and the wizard.

function ConvertTo-RdtArchitecture {
    param([string]$Value)
    switch ($Value.Trim()) {
        { $_ -in @('0', 'x86', 'i386', 'i686') } { 'x86' }
        { $_ -in @('9', 'x64', 'amd64', 'x86_64') } { 'x64' }
        { $_ -in @('12', 'arm64', 'aarch64') } { 'arm64' }
        { $_ -in @('5', 'arm') } { 'arm' }
        default { '' }
    }
}

function Get-RdtTpmVersion {
    if (-not $IsWindows) { return '' }
    try {
        $tpm = Get-CimInstance -ClassName Win32_Tpm -Namespace 'root/CIMV2/Security/MicrosoftTpm' -ErrorAction Stop | Select-Object -First 1
        if ($tpm -and $tpm.IsEnabled_InitialValue -and $tpm.IsActivated_InitialValue) { return ([string]$tpm.SpecVersion -split ',')[0].Trim() }
    } catch { Write-Verbose "TPM hardware information unavailable: $_" }
    return ''
}

function Test-RdtTpmRequirement {
    param([string]$Minimum, [string]$Actual)
    if (-not $Minimum) { return '' }
    if ($Minimum -notin @('1.2', '2.0')) { return "Invalid MinimumTpmVersion '$Minimum'. Use 1.2 or 2.0." }
    $version = $null
    if (-not [version]::TryParse($Actual, [ref]$version)) { return "This task sequence requires TPM $Minimum. An enabled, active TPM could not be verified." }
    if ($version -lt [version]$Minimum) { return "This task sequence requires TPM $Minimum. This computer has TPM $version." }
    return ''
}

function Get-RdtWimImageArchitecture {
    param([string]$Path, [int]$Index)
    $output = @(& dism.exe /English /Get-ImageInfo "/ImageFile:$Path" "/Index:$Index" 2>&1)
    if ($LASTEXITCODE -ne 0) { throw "DISM could not read image index $Index (exit $LASTEXITCODE)." }
    foreach ($line in $output) {
        if ("$line" -match '^\s*Architecture\s*:\s*(.+?)\s*$') {
            $arch = ConvertTo-RdtArchitecture $Matches[1]
            if ($arch) { return $arch }
        }
    }
    throw "DISM did not report a supported architecture for image index $Index."
}

function Get-RdtInstallImageIssues {
    param($Variables, [hashtable]$ImageCache, [string]$TargetArchitecture, [scriptblock]$Probe, [switch]$Preflight)
    $issues = [System.Collections.Generic.List[string]]::new()
    $result = [pscustomobject]@{ ArchitectureMismatch = $false; Reasons = @() }
    try {
        if ($Preflight) {
            foreach ($name in 'DeployRoot', 'OSGUID', 'ImageFile', 'ImagePath', 'ImageIndex') {
                if ((Get-RdtVariable $Variables $name) -match '%[^%]+%') { return $result }
            }
        }
        $catalog = Get-RdtOperatingSystemCatalogEntry $Variables
        if ($catalog -and $catalog.GetAttribute('enable') -eq 'False') {
            throw "Operating system '$($catalog.SelectSingleNode('Name')?.InnerText)' is disabled in the share."
        }
        $source = Find-RdtOsImage -Variables $Variables
        if ($Preflight -and ($source.ImageFile -match '%[^%]+%' -or $source.ImageIndex -match '%[^%]+%')) { return $result }
        if (-not (Test-Path -LiteralPath $source.ImageFile -PathType Leaf -ErrorAction Stop)) {
            throw "Image file is missing or inaccessible: $($source.ImageFile)"
        }
        $index = 0
        if (-not [int]::TryParse($source.ImageIndex, [Globalization.NumberStyles]::None, [cultureinfo]::InvariantCulture, [ref]$index) -or $index -lt 1) {
            throw "Invalid image index '$($source.ImageIndex)' for $($source.ImageFile)."
        }
        $arch = ''
        if ($Probe -or $IsWindows) {
            if (-not $Probe) { $Probe = ${function:Get-RdtWimImageArchitecture} }
            $key = "$($source.ImageFile)|$index"
            if ($ImageCache -and $ImageCache.ContainsKey($key)) { $arch = $ImageCache[$key] }
            else {
                $arch = ConvertTo-RdtArchitecture (& $Probe $source.ImageFile $index)
                if (-not $arch) { throw "Could not determine the architecture of image index $index in $($source.ImageFile)." }
                if ($null -ne $ImageCache) { $ImageCache[$key] = $arch }
            }
        } else {
            # The catalog also supports building/testing the wizard on a non-Windows host.
            if ($catalog) { $arch = ConvertTo-RdtArchitecture $catalog.SelectSingleNode('Platform')?.InnerText }
        }
        if (-not $TargetArchitecture) { $TargetArchitecture = Get-RdtTargetArchitecture }
        if ($arch -and $TargetArchitecture -and $TargetArchitecture -ne $arch) {
            $result.ArchitectureMismatch = $true
            $issues.Add("Image index $index requires $arch, but this computer's processor is $TargetArchitecture.")
        }
    } catch { $issues.Add($_.Exception.Message) }
    $result.Reasons = $issues.ToArray()
    return $result
}

function Get-RdtOperatingSystemCatalogEntry {
    param($Variables)
    $root = Get-RdtVariable $Variables 'DeployRoot'
    $guid = Get-RdtVariable $Variables 'OSGUID'
    if (-not $root -or -not $guid) { return }
    $path = Join-Path $root 'Control/OperatingSystems.xml'
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        $catalog = [xml](Get-Content -LiteralPath $path -Raw)
        return $catalog.SelectNodes('//os') | Where-Object { $_.GetAttribute('guid') -eq $guid } | Select-Object -First 1
    }
}

function Set-RdtPreflightDefaults {
    param($Variables, $Nodes)
    foreach ($node in $Nodes) {
        $name = $node.GetAttribute('name')
        if (-not $name) { $name = $node.GetAttribute('property') }
        if ($name) { $Variables[$name] = Expand-RdtVariables -Text $node.InnerText -Variables $Variables }
    }
}

function Get-RdtPrecedingVariableWrites {
    <# Variables the steps before $Node can change at run time; '*' when a step may change any, '' when gather fills empty ones. #>
    # shortcut: sees step defaults, SetVariable, next phase and gather only; add a handler here when it writes a variable conditions use.
    param($Node)
    $names = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    # A disabled step, or one in a disabled group, never runs and changes nothing.
    foreach ($step in $Node.SelectNodes("preceding::step[not(ancestor-or-self::*[@disable='true'])]")) {
        $setter = $step.GetAttribute('type') -match 'SetVariableAction'
        $target = '*'
        foreach ($variable in $step.SelectNodes('defaultVarList/variable')) {
            $name = $variable.GetAttribute('name')
            if (-not $name) { $name = $variable.GetAttribute('property') }
            # Each step's defaults stay in the deployment's variables after it runs.
            if ($name) { [void]$names.Add($name) }
            if ($name -eq 'VariableName' -and $variable.InnerText.Trim() -notmatch '^$|%') { $target = $variable.InnerText.Trim() }
        }
        if ($setter) { [void]$names.Add($target) }
        switch (Get-RdtNativeHandler -Type $step.GetAttribute('type') -Action ([string]$step.SelectSingleNode('action')?.InnerText)) {
            'nextphase' { [void]$names.Add('PHASE'); [void]$names.Add('RdtPhaseNumber') }
            'gather' { [void]$names.Add('OSVersion'); [void]$names.Add('') }
        }
    }
    return , $names
}

function Get-RdtPreflightStepInputs {
    <# The step's variables as preflight sees them; nothing when the check at run time must decide. #>
    param($Variables, $Step, [string[]]$Replaceable)
    if ($Replaceable) {
        # A preceding step can replace these inputs before the step runs, unless the step sets a fixed value itself.
        $own = @(foreach ($node in $Step.SelectNodes('defaultVarList/variable')) {
                $name = $node.GetAttribute('name')
                if (-not $name) { $name = $node.GetAttribute('property') }
                if ($name -and $node.InnerText -notmatch '%') { $name }
            })
        # An input that names another variable (ImageFile=%ChosenImage%) changes when that one does, through every link.
        $texts = [System.Collections.Generic.List[string]]::new()
        foreach ($node in $Step.SelectNodes('defaultVarList/variable')) {
            $name = $node.GetAttribute('name')
            if (-not $name) { $name = $node.GetAttribute('property') }
            if ($name -and @($Replaceable | Where-Object { $name -like $_ }).Count) { $texts.Add($node.InnerText) }
        }
        # A startup value the step replaces with a fixed one of its own never reaches the step.
        foreach ($key in @($Variables.Keys)) {
            if ($key -notin $own -and @($Replaceable | Where-Object { $key -like $_ }).Count) { $texts.Add([string]$Variables[$key]) }
        }
        $referenced = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        for ($i = 0; $i -lt $texts.Count; $i++) {
            foreach ($match in [regex]::Matches($texts[$i], '%([^%]+)%')) {
                $ref = $match.Groups[1].Value
                if ($referenced.Add($ref) -and $Variables.ContainsKey($ref)) { $texts.Add([string]$Variables[$ref]) }
            }
        }
        $written = Get-RdtPrecedingVariableWrites $Step
        $replaced = @($written | Where-Object { $name = $_; $referenced.Contains($name) -or ($name -notin $own -and @($Replaceable | Where-Object { $name -like $_ }).Count) })
        if ($written.Contains('*') -or $replaced.Count) { return }
    }
    foreach ($node in $Step.SelectNodes('ancestor-or-self::*[self::group or self::step]')) {
        if ($node.GetAttribute('disable') -eq 'true') { return }
        $condition = $node.SelectSingleNode('condition')
        if (-not $condition) { continue }
        # An earlier step can change a condition before the runner evaluates it, so the run time check decides.
        $written = Get-RdtPrecedingVariableWrites $node
        if ($written.Contains('*')) { return }
        foreach ($expression in $condition.SelectNodes('.//expression')) {
            if ($expression.GetAttribute('type') -eq 'SMS_TaskSequence_RegistryConditionExpression') { return }
            $fields = Get-RdtConditionFields $expression
            $name = $expression.GetAttribute('variable')
            if (-not $name) { $name = $fields['variable'] }
            if (-not $name -or -not $Variables.ContainsKey($name) -or $Variables[$name] -match '%[^%]+%' -or $written.Contains($name) -or ($written.Contains('') -and -not $Variables[$name])) { return }
        }
        if (-not (Test-RdtCondition -Condition $condition -Variables $Variables)) { return }
    }

    $inputs = New-RdtVariableTable -Initial $Variables
    Set-RdtPreflightDefaults $inputs $Step.SelectNodes('defaultVarList/variable')
    return $inputs
}

function Get-RdtTaskSequenceTargetStatus {
    param($Variables, [string]$TaskSequencePath, [string]$DeployRoot, [hashtable]$ImageCache, [switch]$Wizard, [switch]$GlobalsApplied, [string]$TpmVersion)
    $doc = Import-RdtTaskSequence -Path $TaskSequencePath
    $base = New-RdtVariableTable -Initial $Variables
    if ($DeployRoot) { $base['DeployRoot'] = $DeployRoot }
    if (-not $GlobalsApplied) { Set-RdtPreflightDefaults $base $doc.SelectNodes('/sequence/globalVarList/variable') }
    $minimum = $doc.DocumentElement.GetAttribute('minimumTpmVersion')
    $declared = Get-RdtVariable $base 'MinimumTpmVersion'
    if (-not $minimum) { $minimum = $declared }
    $reasons = @(if ($minimum) {
            # The runner publishes MinimumTpmVersion as validated, so it must be the minimum checked here.
            if ($declared -and $declared -ne $minimum) { "The task sequence requires TPM $minimum, but MinimumTpmVersion is $declared. Use one TPM requirement." }
            if (-not $PSBoundParameters.ContainsKey('TpmVersion')) { $TpmVersion = Get-RdtTpmVersion }
            $reason = Test-RdtTpmRequirement -Minimum $minimum -Actual $TpmVersion
            if ($reason) { $reason }
        })
    $applySteps = @(foreach ($step in $doc.SelectNodes('//step')) {
            $action = [string]$step.SelectSingleNode('action')?.InnerText
            if ((Get-RdtNativeHandler -Type $step.GetAttribute('type') -Action $action) -eq 'apply') { $step }
        })
    $imageInputs = @(foreach ($step in $applySteps) {
            Get-RdtPreflightStepInputs $base $step -Replaceable 'OSGUID', 'ImageFile', 'ImagePath', 'ImageIndex'
        })
    if ($Wizard -and -not $applySteps.Count -and (Get-RdtVariable $base 'OSGUID')) { $imageInputs = @(,$base) }
    $arch = if ($imageInputs.Count) {
        if ($Wizard) { ConvertTo-RdtArchitecture (Get-RdtVariable $base 'Architecture') }
        else { Get-RdtTargetArchitecture }
    }
    $mismatch = $false
    foreach ($inputVars in $imageInputs) {
        $guid = Get-RdtVariable $inputVars 'OSGUID'
        $image = Get-RdtVariable $inputVars 'ImageFile' (Get-RdtVariable $inputVars 'ImagePath')
        if (-not $guid -and -not $image) { continue } # Runtime input is checked at apply.
        $status = Get-RdtInstallImageIssues -Variables $inputVars -ImageCache $ImageCache -TargetArchitecture $arch -Preflight
        $reasons += $status.Reasons
        $mismatch = $mismatch -or $status.ArchitectureMismatch
    }
    [pscustomobject]@{ ArchitectureMismatch = $mismatch; Reasons = @($reasons | Select-Object -Unique) }
}

function Get-RdtTargetRequirements {
    param($Variables, [string]$TaskSequencePath, [string]$DeployRoot)
    (Get-RdtTaskSequenceTargetStatus -Variables $Variables -TaskSequencePath $TaskSequencePath -DeployRoot $DeployRoot -GlobalsApplied -ImageCache @{}).Reasons
}
