# Deployment wizard. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtWizardPanes {
    <#
        .SYNOPSIS
            The deployment wizard panes to show, with the Skip* conditions.
        .DESCRIPTION
            Console version of LiteTouch's Deployment Wizard. Each pane lists
            the variables it asks for; a pane or field whose Skip* property
            is YES (or whose deployment type does not use it) is left out, so
            a fully specified CustomSettings.ini shows nothing. shortcut: pane
            conditions use variables only, not FindTaskSequenceStep lookups
            into the selected sequence; add them if a pane shows needlessly.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [object[]]$TaskSequences = @(),
        [object[]]$Applications = @(),
        [object[]]$Profiles = @(),
        $DiskTargets,
        [object[]]$DisabledTaskSequences = @()
    )

    $v = $Variables
    $type = (Get-RdtVariable $v 'DeploymentType').ToUpperInvariant()
    $server = (Get-RdtVariable $v 'IsServerOS') -ieq 'TRUE'
    $field = { param($Name, $Prompt, [switch]$Secret, $Choices, [switch]$Multi, [string[]]$Notice)
        [pscustomobject]@{ Name = $Name; Prompt = Get-RdtText $Prompt; Secret = [bool]$Secret; Choices = $Choices; Multi = [bool]$Multi; Notice = $Notice } }
    $panes = [System.Collections.Generic.List[object]]::new()
    $add = { param($Id, $Title, $Fields) $f = @($Fields | Where-Object { $_ }); if ($f.Count) { $panes.Add([pscustomobject]@{ Id = $Id; Title = Get-RdtText $Title; Fields = $f }) } }

    if (-not (Test-RdtYes $v 'SkipTaskSequence')) {
        $tsField = & $field 'TaskSequenceID' 'Operating system and task sequence to install' -Choices $TaskSequences
        $tsField | Add-Member -NotePropertyName DisabledChoices -NotePropertyValue @($DisabledTaskSequences) -Force
        & $add 'SelectTaskSequence' 'Operating system' @($tsField)
    }
    if ($DiskTargets) {
        & $add 'DiskTarget' 'Disk to erase' @(& $field 'OSDTargetDiskIndex' 'Select the disk to erase' -Choices $DiskTargets.Choices -Notice $DiskTargets.Notice)
    }
    if ($type -notin 'REPLACE', 'CUSTOM', 'STATERESTORE', 'UPGRADE') {
        $fields = @()
        if (-not (Test-RdtYes $v 'SkipComputerName')) { $fields += & $field 'OSDComputerName' 'Computer name' }
        if (-not (Test-RdtYes $v 'SkipDomainMembership')) {
            $fields += & $field 'JoinDomain' 'Domain to join (empty for a workgroup)'
            $fields += & $field 'JoinWorkgroup' 'Workgroup (when not joining a domain)'
            $fields += & $field 'MachineObjectOU' 'Organizational unit'
            $fields += & $field 'DomainAdmin' 'Account allowed to join the domain'
            $fields += & $field 'DomainAdminDomain' 'Domain of that account'
            $fields += & $field 'DomainAdminPassword' 'Password of that account' -Secret
        }
        & $add 'ComputerName' 'Computer details' $fields
    }
    if ($type -in 'REFRESH', 'REPLACE' -and -not (Test-RdtYes $v 'SkipUserData') -and -not $server) {
        & $add 'UserData' 'Move data and settings' @(& $field 'UserDataLocation' 'Where to keep user data (AUTO, NETWORK path or NONE)')
    }
    if ($type -in 'NEWCOMPUTER', 'STATERESTORE' -and -not (Test-RdtYes $v 'SkipUserData') -and -not $server -and
        (Get-RdtVariable $v 'USMTOfflineMigration') -ne 'TRUE') {
        & $add 'UserDataRestore' 'Restore user data' @(& $field 'UserDataLocation' 'User data to restore (path or NONE)')
    }
    if ($type -in 'REFRESH', 'REPLACE' -and -not (Test-RdtYes $v 'SkipComputerBackup')) {
        & $add 'ComputerBackup' 'Computer backup' @(& $field 'ComputerBackupLocation' 'Back up the computer to (AUTO, path or NONE)')
    }
    if ($type -notin 'REPLACE', 'CUSTOM', 'STATERESTORE' -and -not (Test-RdtYes $v 'SkipProductKey')) {
        & $add 'ProductKey' 'Product key' @(& $field 'ProductKey' 'Product key (empty for none)')
    }
    if ($type -notin 'REPLACE', 'CUSTOM', 'STATERESTORE', 'UPGRADE') {
        $fields = @()
        if (-not (Test-RdtYes $v 'SkipLocaleSelection')) {
            # Formats and keyboard are German unless the rules or the technician choose another.
            $locales = @(Get-RdtWizardLocales)
            # The Windows language must be one the image has: without a choice the image keeps its own (the graphical
            # wizard preselects German only for an image that lists it, see Get-RdtWizardLanguageDefault).
            # Windows ships language packs per language, not per region: de-AT or fr-CH are formats and keyboards only.
            $fields += & $field 'UILanguage' 'Windows language' -Choices @(@([pscustomobject]@{ Value = ''; Label = Get-RdtText 'Image default' }) +
                @($locales | Where-Object Value -NotIn 'de-AT', 'de-CH', 'fr-CH', 'it-CH'))
            $fields += & $field 'UserLocale' 'Time and currency format' -Choices $locales
            $fields += & $field 'KeyboardLocale' 'Keyboard layout' -Choices $locales
        }
        if (-not (Test-RdtYes $v 'SkipTimeZone')) { $fields += & $field 'TimeZoneName' 'Time zone' }
        & $add 'SelectLanguageUI' 'Locale and time' $fields
    }
    $mandatory = @(Get-RdtMandatoryApplicationIds $v)
    if ($type -ne 'REPLACE' -and -not (Test-RdtYes $v 'SkipApplications') -and ($Applications.Count -or $Profiles.Count -or $mandatory.Count)) {
        # A customer profile is an application bundle; single applications come on top of it.
        $none = [pscustomobject]@{ Value = ''; Label = Get-RdtText '(no profile)' }
        $choices = @(foreach ($app in $Applications) {
                $choice = $app.PSObject.Copy()
                $choice | Add-Member -NotePropertyName Mandatory -NotePropertyValue ($choice.Value -in $mandatory) -Force
                $choice
            })
        foreach ($id in $mandatory | Where-Object { $_ -notin @($Applications | ForEach-Object Value) }) {
            $choices += [pscustomobject]@{ Value = $id; Label = $id; Mandatory = $true }
        }
        & $add 'ApplicationSelection' 'Applications' @(
            if ($Profiles.Count) { & $field 'ApplicationProfile' 'Customer profiles' -Choices (@($none) + @($Profiles)) }
            if ($choices.Count) { & $field 'Applications' $(if ($Profiles.Count) { 'Additional applications' } else { 'Applications to install' }) -Choices $choices -Multi })
    }
    if ($type -notin 'REPLACE', 'CUSTOM' -and -not (Test-RdtYes $v 'SkipWindowsUpdate')) {
        # The first choice is the default: updates are on unless the rules or the technician say NO.
        & $add 'WindowsUpdate' 'Updates' @(& $field 'WindowsUpdate' 'Windows updates' -Choices @(
                [pscustomobject]@{ Value = 'YES'; Label = Get-RdtText 'Install all Windows updates (restarts as often as needed)' }
                [pscustomobject]@{ Value = 'NO'; Label = Get-RdtText 'Do not install updates' }))
    }
    if ($type -notin 'REPLACE', 'CUSTOM' -and -not (Test-RdtYes $v 'SkipDriverSelection')) {
        $pack = Get-RdtDriverPackKey $v
        # Without a pack only the drivers the task sequence selects are matched, which can be none.
        $found = if (-not $pack) { 'model not detected, drivers of the task sequence by device ID' }
        elseif (Test-Path -LiteralPath (Join-Path ([string](Get-RdtVariable $v 'DEPLOYROOT')) "DriverPacks\$($pack.Make)\$($pack.Key)\DriverPack.txt")) { "$($pack.Make) $($pack.Key), driver pack found" }
        else { "$($pack.Make) $($pack.Key), no driver pack in the share, drivers of the task sequence by device ID" }
        # The model has no pack of its own: a pack of a similar model in the share can stand in.
        $packs = @(if ($found -notlike '*driver pack found') { Get-RdtWizardDriverPacks ([string](Get-RdtVariable $v 'DEPLOYROOT')) })
        & $add 'Drivers' 'Drivers' @(& $field 'InstallDrivers' 'Drivers for this PC' -Choices @(
                [pscustomobject]@{ Value = 'YES'; Label = Get-RdtText 'Automatic ({0})' (Get-RdtText $found) }
                [pscustomobject]@{ Value = 'NO'; Label = Get-RdtText 'Do not install drivers' })
            if ($packs.Count) { & $field 'DriverPack' 'Driver pack' -Choices (@([pscustomobject]@{ Value = ''; Label = Get-RdtText 'None: drivers of the task sequence by device ID' }) + $packs) })
    }
    if ($type -ne 'REPLACE' -and -not (Test-RdtYes $v 'SkipAdminPassword')) {
        & $add 'AdministratorPassword' 'Administrator password' @(& $field 'AdminPassword' 'Local Administrator password' -Secret)
    }
    $captureSequences = @($TaskSequences | Where-Object { $_.PSObject.Properties['Capture']?.Value })
    if (Test-RdtYes $v 'SkipTaskSequence') { $captureSequences = @($captureSequences | Where-Object Value -EQ $v['TaskSequenceID']) }
    if ($captureSequences.Count -and $type -notin 'REFRESH', 'REPLACE' -and -not (Test-RdtYes $v 'SkipCapture') -and -not (Get-RdtVariable $v 'JoinDomain')) {
        & $add 'CaptureImage' 'Capture image' @(
            & $field 'DoCapture' 'Capture an image afterwards' -Choices @(foreach ($mode in 'NO','PREPARE','SYSPREP','YES') {
                [pscustomobject]@{ Label = $mode; Value = $mode }
            })
            & $field 'BackupShare' 'Capture to share'
            & $field 'BackupDir' 'Folder on that share'
            & $field 'BackupFile' 'Image file name')
    }
    if ($type -notin 'REPLACE', 'CUSTOM' -and -not (Test-RdtYes $v 'SkipBitLocker') -and
        (Get-RdtVariable $v 'DoCapture') -notin 'YES', 'PREPARE' -and
        ((Get-RdtVariable $v 'IsBDE') -ine 'TRUE' -or $type -notin 'REFRESH', 'UPGRADE')) {
        & $add 'BitLocker' 'BitLocker' @(
            & $field 'BdeInstall' 'Enable BitLocker (TPM, TPMPIN, TPMKEY, KEY or empty for no)'
            & $field 'BdePin' 'BitLocker PIN (TPMPIN only)' -Secret)
    }
    # Updates and drivers work with their defaults: alone they do not stop a deployment that asks nothing else.
    if (-not ($panes | Where-Object { $_.Id -notin 'WindowsUpdate', 'Drivers' })) { return @() }
    return $panes.ToArray()
}

function Invoke-RdtWizard {
    <#
        .SYNOPSIS
            Ask for the deployment choices CustomSettings.ini left open.
        .DESCRIPTION
            Shows the panes from Get-RdtWizardPanes. An empty answer keeps the
            current value; choices are picked by number. Unless SkipSummary is
            YES a summary must be confirmed, else the deployment is cancelled
            (throws). -Reader replaces the console for tests:
            { param($Prompt, $Default, [bool]$Secret) <answer> }.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [object[]]$TaskSequences = @(),
        [object[]]$Applications = @(),
        [object[]]$Profiles = @(),
        $DiskTargets,
        [scriptblock]$Reader,
        [scriptblock]$Writer = { param($Text) Write-Host $Text }
    )

    if (-not $Reader) {
        $Reader = { param($Prompt, $Default, [bool]$Secret)
            $shown = if ($Secret -and $Default) { '********' } else { $Default }
            $answer = if ($Secret) { Read-Host -Prompt "$Prompt [$shown]" -MaskInput } else { Read-Host -Prompt "$Prompt [$shown]" }
            $answer }
    }
    $panes = Get-RdtWizardPanes -Variables $Variables -TaskSequences $TaskSequences -Applications $Applications -Profiles $Profiles -DiskTargets $DiskTargets
    foreach ($pane in $panes) {
        if ($pane.Id -eq 'CaptureImage' -and -not ($TaskSequences | Where-Object { $_.Value -eq $Variables['TaskSequenceID'] -and $_.PSObject.Properties['Capture']?.Value })) { continue }
        & $Writer "`n== $($pane.Title) =="
        foreach ($f in $pane.Fields) {
            $current = Get-RdtVariable $Variables $f.Name
            foreach ($line in $f.Notice) { & $Writer $line }
            if ($f.Choices) {
                $enabled = @($f.Choices | Where-Object { -not $_.PSObject.Properties['DisabledReason']?.Value })
                if (-not $enabled.Count) { throw (($f.Choices | ForEach-Object { Get-RdtWizardChoiceText $_ }) -join "`n") }
                $showChoices = { param([string]$Filter)
                    for ($i = 0; $i -lt $f.Choices.Count; $i++) {
                        $c = $f.Choices[$i]
                        if ($Filter -and $c.Label.IndexOf($Filter, [StringComparison]::CurrentCultureIgnoreCase) -lt 0) { continue }
                        & $Writer ("  {0,3}) {1}" -f ($i + 1), (Get-RdtWizardChoiceText $c))
                        foreach ($line in $c.PSObject.Properties['Details']?.Value) { & $Writer "       $line" }
                    }
                }
                & $showChoices ''
            }
            if ($f.Multi) { $current = (Get-RdtListVariable $Variables $f.Name) -join ',' }
            do {
                $prompt = if ($f.Name -eq 'ApplicationProfile') { Get-RdtText '{0} (numbers separated by commas, or /search)' $f.Prompt } else { $f.Prompt }
                $answer = ([string](& $Reader $prompt $current $f.Secret)).Trim()
                if ($f.Name -eq 'ApplicationProfile' -and $answer.StartsWith('/')) {
                    & $showChoices $answer.Substring(1).Trim()
                    $problem = Get-RdtText 'Choose profiles by number.'
                    continue
                }
                $picked = @(); $unknown = $false
                if ($f.Choices -and ($answer -or $f.Name -in @('TaskSequenceID', 'OSDTargetDiskIndex'))) {
                    $picked = @(if (-not $answer) {
                            if ($current) { $current }
                            elseif ($f.Name -eq 'OSDTargetDiskIndex' -and $enabled.Count -gt 1) {
                                $enabled | Where-Object { $_.PSObject.Properties['Default']?.Value } | ForEach-Object Value
                            } else { $enabled[0].Value }
                        } else {
                            foreach ($token in ($answer -split '[,\s]+' | Where-Object { $_ })) {
                                # A value may be typed too (de-DE), but a number that is not in the list is a slip. Several: 1-3.
                                $n = 0; $to = 0
                                if ($token -match '\A(\d+)(?:-(\d+))?\z' -and [int]::TryParse($Matches[1], [ref]$n) -and [int]::TryParse($Matches[2] ?? $Matches[1], [ref]$to) -and
                                    $n -ge 1 -and $n -le $to -and $to -le $f.Choices.Count -and ($n -eq $to -or $f.Multi -or $f.Name -eq 'ApplicationProfile')) { $f.Choices[($n - 1)..($to - 1)].Value }
                                else { $unknown = $unknown -or ($token -match '\A\d+(-\d+)?\z' -and $token -notin $f.Choices.Value); $token }
                            }
                        })
                    $problem = if ($unknown) { Get-RdtText 'Select an available option for {0}.' $f.Prompt }
                        elseif ($f.Name -eq 'ApplicationProfile') { Get-RdtWizardChoiceProblem -Field $f -Value ($picked -join ',') }
                        else { Get-RdtWizardChoiceProblem -Field $f -Value ([string]($picked | Select-Object -First 1)) }
                } else { $problem = if ($answer) { Test-RdtWizardValue $f.Name $answer } else { '' } }
                if ($problem) { & $Writer "  $problem" }
            } while ($problem)
            if (-not $answer -and -not $picked.Count) { continue }
            if ($f.Choices) {
                if ($f.Multi) { Set-RdtListVariable -Variables $Variables -Name $f.Name -Values $picked; continue }
                $answer = if ($f.Name -eq 'ApplicationProfile') { (Split-RdtApplicationProfiles ($picked -join ',')) -join ',' }
                    else { [string]$picked[0] }
                if ($f.Name -eq 'OSDTargetDiskIndex') {
                    $choice = $f.Choices | Where-Object Value -EQ $answer | Select-Object -First 1
                    foreach ($line in $choice.Details) { & $Writer $line }
                    $confirm = [string](& $Reader (Get-RdtText 'Erase disk {0} and all volumes shown? (Y/N)' $answer) 'N' $false)
                    if ($confirm.Trim() -notin @('Y', 'YES', (Get-RdtText 'Y'), (Get-RdtText 'YES'))) { throw 'disk erase cancelled in the wizard' }
                    $Variables['OSDTargetDiskIdentity'] = [string]$choice.PSObject.Properties['Identity']?.Value
                }
            }
            $Variables[$f.Name] = $answer
            if ($f.Name -eq 'TaskSequenceID') {
                $images = @(($f.Choices | Where-Object Value -EQ $answer | Select-Object -First 1).PSObject.Properties['Images']?.Value | Where-Object { $_ })
                if ($images.Count -gt 1) { Read-RdtImageChoice -Images $images -Variables $Variables -Reader $Reader -Writer $Writer }
            }
            if ($f.Name -eq 'BdeInstall' -and $answer) { $Variables['BdeInstallSuppress'] = 'NO' }
        }
    }
    if ((Get-RdtVariable $Variables 'JoinDomain') -and (Get-RdtVariable $Variables 'DoCapture') -in 'YES', 'PREPARE', 'SYSPREP') {
        throw 'Cannot join a domain and capture an image in the same deployment.'
    }
    if (-not (Test-RdtYes $Variables 'SkipSummary')) {
        & $Writer "`n== $(Get-RdtText 'Ready to begin') =="
        foreach ($f in @($panes | ForEach-Object Fields)) {
            $value = if ($f.Multi) { (Get-RdtListVariable $Variables $f.Name) -join ', ' } else { Get-RdtVariable $Variables $f.Name }
            if ($f.Secret -and $value) { $value = '********' }
            if ($value) { & $Writer "  $($f.Prompt): $value" }
        }
        $go = [string](& $Reader (Get-RdtText 'Begin the deployment? (Y/N)') (Get-RdtText 'Y') $false)
        if ($go.Trim() -and $go.Trim() -notmatch '^(?i)y' -and $go.Trim() -notin (Get-RdtText 'Y'), (Get-RdtText 'YES')) { throw 'deployment cancelled in the wizard' }
    }
    return $Variables
}

function Get-RdtWizardLocales {
    <# Language and keyboard choices, German first: the default when nothing is set. #>
    # .NET names a culture in the language of the thread, and an English WinPE would name them in English.
    $before = [cultureinfo]::CurrentUICulture
    try {
        if ($script:RdtLanguage -ne 'en') { [cultureinfo]::CurrentUICulture = [cultureinfo]::GetCultureInfo($script:RdtLanguage) }
        foreach ($name in 'de-DE', 'de-AT', 'de-CH', 'en-US', 'en-GB', 'fr-FR', 'fr-CH', 'it-IT', 'it-CH', 'nl-NL', 'es-ES', 'pl-PL', 'cs-CZ', 'hu-HU') {
            [pscustomobject]@{ Value = $name; Label = "$([cultureinfo]::GetCultureInfo($name).DisplayName) $([char]0x00B7) $name" }
        }
    } finally { [cultureinfo]::CurrentUICulture = $before }
}

function Get-RdtWizardLanguageDefault {
    <# Windows language to preselect for a task sequence choice: German when its image lists it, else the image's first language, '' (image default) when the share does not list them. #>
    param([object[]]$TaskSequences, [string]$Id)
    $choice = $TaskSequences | Where-Object { $_ -and $_.Value -eq $Id } | Select-Object -First 1
    $languages = @(if ($choice) { $choice.PSObject.Properties['Languages']?.Value | Where-Object { $_ } })
    if ($languages -contains 'de-DE') { 'de-DE' } elseif ($languages.Count) { [string]$languages[0] } else { '' }
}

function Get-RdtWizardDriverPacks {
    <# The driver packs in the share (DriverPacks\<Make>\<Key>) as choices for DriverPack. #>
    param([string]$DeployRoot)
    if (-not $DeployRoot) { return }
    $root = Join-Path $DeployRoot 'DriverPacks'
    if (-not (Test-Path -LiteralPath $root -PathType Container)) { return }
    foreach ($make in Get-ChildItem -LiteralPath $root -Directory | Sort-Object Name) {
        foreach ($pack in Get-ChildItem -LiteralPath $make.FullName -Directory | Sort-Object Name) {
            if ($pack.Name.StartsWith('.') -or -not (Test-Path -LiteralPath (Join-Path $pack.FullName 'DriverPack.txt') -PathType Leaf)) { continue }
            [pscustomobject]@{ Value = "$($make.Name)\$($pack.Name)"; Label = "$($make.Name) $($pack.Name)" }
        }
    }
}

function Get-RdtWizardChoices {
    <# Enabled task sequences (named after their operating system), disabled/hidden sequences, applications and customer profiles (bundles) of a share as wizard choices. #>
    param([Parameter(Mandatory)][string]$DeployRoot, $Variables = @{})

    $read = { param($file) $p = Join-Path $DeployRoot "Control\$file"; if (Test-Path -LiteralPath $p) { [xml](Get-Content -LiteralPath $p -Raw) } }
    $ts = [System.Collections.Generic.List[object]]::new()
    $disabledTs = [System.Collections.Generic.List[object]]::new()
    $apps = @(); $profiles = @()
    $tsDoc = & $read 'TaskSequences.xml'
    $osDoc = & $read 'OperatingSystems.xml'
    if ($tsDoc) {
        $imageCache = @{}
        $editionCache = @{}
        foreach ($node in @($tsDoc.SelectNodes('//ts'))) {
            $id = [string]$node.SelectSingleNode('ID')?.InnerText
            $tsName = [string]$node.SelectSingleNode('Name')?.InnerText
            $isDisabled = $node.GetAttribute('enable') -eq 'False'
            $isHidden = $node.GetAttribute('hide') -eq 'True'
            try {
                $tsFile = Resolve-RdtSequenceFile -DeployRoot $DeployRoot -Id $id
                $sequence = Import-RdtTaskSequence -Path $tsFile
                $os = Get-RdtTaskSequenceOs -DeployRoot $DeployRoot -Id $id -Sequence $sequence -OsCatalog $osDoc
                $images = @(Get-RdtImageChoices -DeployRoot $DeployRoot -Sequence $sequence -OsCatalog $osDoc -Cache $editionCache)
                # With several images its own one is only where the choice starts.
                $about = if ($images.Count) { Get-RdtText '{0} Windows images' $images.Count } else { $os.Name }
                $label = if ($images.Count) { "$tsName ($id)" } elseif ($os.Name) { "$($os.Name)  -  $tsName ($id)" } else { "$id  $tsName" }
                $comment = [string]$node.SelectSingleNode('Comments')?.InnerText
                $row = @{ Title = if ($tsName) { $tsName } else { $id }; Note = @($about, ($comment -replace '\s+', ' ').Trim() | Where-Object { $_ -and $_ -ne $tsName }) -join "  $([char]0x00B7)  "; Tag = $id }
                $capture = $false
                foreach ($step in $sequence.SelectNodes("//step$script:RdtEnabledStep")) {
                    if ((Get-RdtNativeHandler $step.GetAttribute('type') ([string]$step.SelectSingleNode('action')?.InnerText)) -eq 'capture') {
                        $capture = $true
                        break
                    }
                }
                $status = Get-RdtTaskSequenceTargetStatus -Variables $Variables -TaskSequencePath $tsFile -DeployRoot $DeployRoot -ImageCache $imageCache -Wizard
                $details = @(Format-RdtRequirementChecks -Checks $status.Checks -Reasons $status.Reasons)
                $editions = if (Test-RdtImageFile $os.ImageFile) {
                    @(Get-RdtWimImageEditions -Path $os.ImageFile -Cache $editionCache)
                } else { @() }
                if ($isDisabled -or $isHidden) {
                    $why = if ($isDisabled) { 'Disabled in TaskSequences.xml' } else { 'Hidden in TaskSequences.xml' }
                    $disabledTs.Add([pscustomobject]@{ Value = $id; Label = $label; Title = $row.Title; Note = $row.Note; Tag = $id; Capture = $capture; DisabledReason = $why
                            Languages = $os.Languages; Checks = $status.Checks; Details = $details
                            ImageFile = $os.ImageFile; ImageIndex = $os.ImageIndex; Editions = $editions; Images = $images })
                } elseif ($status.ArchitectureMismatch) {
                    $disabledTs.Add([pscustomobject]@{ Value = $id; Label = $label; Title = $row.Title; Note = $row.Note; Tag = $id; Capture = $capture; DisabledReason = ($status.Reasons -join ' ')
                            Languages = $os.Languages; Checks = $status.Checks; Details = $details
                            ImageFile = $os.ImageFile; ImageIndex = $os.ImageIndex; Editions = $editions; Images = $images })
                } else {
                    $ts.Add([pscustomobject]@{ Value = $id; Label = $label; Title = $row.Title; Note = $row.Note; Tag = $id; Capture = $capture; DisabledReason = ($status.Reasons -join ' ')
                            Languages = $os.Languages; Checks = $status.Checks; Details = $details
                            ImageFile = $os.ImageFile; ImageIndex = $os.ImageIndex; Editions = $editions; Images = $images })
                }
            } catch {
                $label = "$id  $tsName"
                $entry = [pscustomobject]@{ Value = $id; Label = $label; Capture = $false; DisabledReason = $_.Exception.Message
                    Languages = @(); Checks = @(); Details = @($_.Exception.Message); ImageFile = ''; ImageIndex = '1'; Editions = @(); Images = @() }
                if ($isDisabled -or $isHidden) { $disabledTs.Add($entry) } else { $ts.Add($entry) }
            }
        }
    }
    if (-not $ts.Count) { $ts.Add([pscustomobject]@{ Value = ''; Label = Get-RdtText 'No task sequences available'; DisabledReason = 'No enabled task sequence matches this computer.'; Details = @('No enabled task sequence matches this computer.') }) }
    $appDoc = & $read 'Applications.xml'
    if ($appDoc) {
        $times = Get-RdtInstallTimes -DeployRoot $DeployRoot
        # Hidden and disabled applications are listed too, marked, so technicians see their state.
        $all = @($appDoc.SelectNodes('//application') |
            ForEach-Object {
                $comments = [string]$_.SelectSingleNode('Comments')?.InnerText
                $cmdLine = [string]$_.SelectSingleNode('CommandLine')?.InnerText
                $source = [string]$_.SelectSingleNode('Source')?.InnerText
                if (-not $source) { $source = [string]$_.SelectSingleNode('WorkingDirectory')?.InnerText }
                $wingetId = if ($comments -match '^winget:(.+)$') { $Matches[1].Trim() }
                    elseif ($cmdLine -match '(?:--id|-i)\s+([^\s"]+)') { $Matches[1].Trim() } else { '' }
                $estimated = Get-RdtInstallSeconds -App $_ -Times $times
                if (-not $estimated -and -not [string]::IsNullOrWhiteSpace($cmdLine)) { $estimated = 120 }
                $deps = @($_.SelectNodes('Dependency') | ForEach-Object { $_.InnerText.Trim() } | Where-Object { $_ })
                [pscustomobject]@{
                    Value            = $_.GetAttribute('guid')
                    Label            = $_.SelectSingleNode('Name').InnerText
                    Winget           = [bool]($comments -like 'winget:*')
                    WingetId         = $wingetId
                    Hidden           = $_.GetAttribute('hide') -eq 'True'
                    ReplacedBy       = ([string]$_.SelectSingleNode('ReplacedBy')?.InnerText).Trim()
                    Enabled          = $_.GetAttribute('enable') -ne 'False'
                    Bundle           = $deps.Count -gt 0 -and -not $cmdLine.Trim()
                    Dependencies     = $deps
                    DependencyNames  = @()
                    CommandLine      = $cmdLine
                    Source           = $source
                    Comments         = $comments
                    EstimatedSeconds = $estimated
                }
            })
        $byId = @{}
        foreach ($app in $all) { $byId[$app.Value] = $app }
        foreach ($app in $all) {
            if (-not $app.ReplacedBy -or -not $byId.ContainsKey($app.ReplacedBy)) { continue }
            $app.Hidden = $true
            $app.Label = "$($app.Label), replaced by $($byId[$app.ReplacedBy].Label)"
        }
        foreach ($app in $all) {
            if ($app.Dependencies.Count) {
                $app.DependencyNames = @(foreach ($dep in $app.Dependencies) {
                        if ($byId.ContainsKey($dep)) { $byId[$dep].Label } else { $dep }
                    })
            }
        }
        $apps = @($all | Where-Object { -not $_.Bundle })
        $profiles = @($all | Where-Object { $_.Bundle -and $_.Enabled } | ForEach-Object {
                $_ | Add-Member -NotePropertyName Details -NotePropertyValue @(Get-RdtProfileApplicationNames -Bundle $_ -Catalog $byId)
                $_ | Add-Member -NotePropertyName Members -NotePropertyValue @(Get-RdtProfileApplicationNames -Bundle $_ -Catalog $byId -Ids)
                $_
            })
    }
    [pscustomobject]@{
        TaskSequences         = $ts.ToArray()
        DisabledTaskSequences = $disabledTs.ToArray()
        Applications          = $apps
        Profiles              = $profiles
    }
}

function Get-RdtTaskSequenceOs {
    <#
        Name, languages, image file path and default index of the operating system a task sequence installs
        (its OSGUID in OperatingSystems.xml); empty when unknown. Languages come from Language elements.
    #>
    param([Parameter(Mandatory)][string]$DeployRoot, [Parameter(Mandatory)][string]$Id, [xml]$Sequence, [xml]$OsCatalog)
    $none = [pscustomobject]@{ Name = ''; Languages = @(); ImageFile = ''; ImageIndex = '1' }
    if (-not $OsCatalog) {
        $osPath = Join-Path $DeployRoot 'Control\OperatingSystems.xml'
        if (-not (Test-Path -LiteralPath $osPath)) { return $none }
        $OsCatalog = [xml](Get-Content -LiteralPath $osPath -Raw)
    }
    try {
        if (-not $Sequence) {
            $tsPath = Resolve-RdtSequenceFile -DeployRoot $DeployRoot -Id $Id
            if (-not $tsPath) { return $none }
            $Sequence = [xml](Get-Content -LiteralPath $tsPath -Raw)
        }
        $guid = $Sequence.SelectSingleNode("//*[@name='OSGUID']")?.InnerText
        if (-not $guid) { return $none }
        $os = $OsCatalog.SelectNodes('//os') | Where-Object { $_.GetAttribute('guid') -ieq $guid.Trim() } | Select-Object -First 1
        if (-not $os) { return $none }
        $imageFile = Resolve-RdtCatalogImage -DeployRoot $DeployRoot -Entry $os
        $idx = [string]$os.SelectSingleNode('ImageIndex')?.InnerText
        if (-not $idx) { $idx = '1' }
        [pscustomobject]@{
            Name       = [string]$os.SelectSingleNode('Name')?.InnerText
            Languages  = @($os.SelectNodes('Language') | ForEach-Object { $_.InnerText -split '[,;\s]+' } | Where-Object { $_ })
            ImageFile  = $imageFile
            ImageIndex = $idx
        }
    } catch { Write-Verbose "operating system of ${Id}: $_"; return $none }
}

function Test-RdtWizardValue {
    <# Why a wizard answer is invalid, or '' when it is fine. Shared by both wizards. #>
    param([string]$Name, [string]$Value)
    if ($Name -eq 'OSDComputerName' -and $Value -notmatch '%') {
        if ($Value.Length -gt 15) { return Get-RdtText 'Computer name: at most 15 characters' }
        if ($Value -notmatch '^[A-Za-z0-9-]+$') { return Get-RdtText 'Computer name: only letters, digits and hyphens' }
        if ($Value -match '^\d+$') { return Get-RdtText 'Computer name: cannot be only digits' }
    }
    if ($Value -and $Value -notmatch '%') {
        switch ($Name) {
            'BackupShare' {
                if ($Value -match '^[Xx]:') { return Get-RdtText 'Capture share: cannot point to WinPE RAM drive (X:)' }
                if ($Value -notmatch '^\\\\[^\\/:*?"<>|\s]+\\[^\\/:*?"<>|]+' -and $Value -notmatch '^[A-Za-z]:\\.+') {
                    return Get-RdtText 'Capture share: enter a UNC path (\\server\share) or drive path (D:\Captures)'
                }
            }
            'BackupDir' {
                if ($Value -match '^[/\\]' -or $Value -match '[<>:"|?*]' -or ($Value -split '[/\\]') -contains '..') {
                    return Get-RdtText 'Capture folder: must be a relative folder name without .. or invalid characters'
                }
            }
            'BackupFile' {
                if ($Value -match '^[Xx]:') { return Get-RdtText 'Capture file: cannot point to WinPE RAM drive (X:)' }
                if ([IO.Path]::IsPathRooted($Value)) {
                    if ($Value -match '[<>"|?*]') { return Get-RdtText 'Capture file: contains invalid path characters' }
                } elseif ($Value -match '[/\\<>:"|?*]') {
                    return Get-RdtText 'Capture file: file name must not contain slashes or invalid characters'
                }
                if ($Value -notmatch '\.wim$') { return Get-RdtText 'Capture file: must end with .wim' }
            }
        }
    }
    return ''
}

function Get-RdtWizardFormModel {
    <# The controls the graphical wizard draws for each pane field, with current values. #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Panes)
    foreach ($pane in $Panes) {
        [pscustomobject]@{ Id = $pane.Id; Title = $pane.Title; Fields = @(foreach ($f in $pane.Fields) {
                    $disabled = @($f.Choices | Where-Object { $_ -and $_.PSObject.Properties['DisabledReason']?.Value })
                    $disabledExtra = @($f.PSObject.Properties['DisabledChoices']?.Value | Where-Object { $_ })
                    $rich = @($f.Choices | Where-Object { $_ -and (
                            ($_.PSObject.Properties['Checks']?.Value | Where-Object { $_ }) -or
                            ($_.PSObject.Properties['Details']?.Value | Where-Object { $_ }) -or
                            ($_.PSObject.Properties['Editions']?.Value | Where-Object { $_ })) })
                    $kind = if ($f.Multi) { 'CheckList' }
                    elseif ($f.Choices -and ($f.Name -in @('ApplicationProfile', 'OSDTargetDiskIndex') -or $disabled.Count -or $disabledExtra.Count -or $rich.Count)) { 'ChoiceList' }
                    elseif ($f.Choices) { 'Combo' } elseif ($f.Secret) { 'Password' } else { 'Text' }
                    $current = if ($f.Multi) { @(Get-RdtListVariable $Variables $f.Name) } else { [string](Get-RdtVariable $Variables $f.Name) }
                    [pscustomobject]@{ Name = $f.Name; Prompt = $f.Prompt; Kind = $kind; Choices = @($f.Choices); DisabledChoices = $disabledExtra; Current = $current; Notice = $f.Notice }
                }) }
    }
}

function Get-RdtWizardChoiceText {
    <# Checklist text of an application or task sequence: name plus winget / hidden / disabled markers. #>
    param($Choice)
    $tags = @(if ($Choice.PSObject.Properties['Winget'] -and $Choice.Winget) { 'winget' }
        if ($Choice.PSObject.Properties['Hidden'] -and $Choice.Hidden) { 'hidden' }
        if ($Choice.PSObject.Properties['Enabled'] -and -not $Choice.Enabled) { 'disabled' }
        if ($Choice.PSObject.Properties['Mandatory']?.Value) { 'required' }
        if ($Choice.PSObject.Properties['DisabledReason']?.Value) { $Choice.DisabledReason }) | ForEach-Object { Get-RdtText $_ }
    if ($tags) { "$($Choice.Label)  [$($tags -join ', ')]" } else { [string]$Choice.Label }
}

function Get-RdtWizardChoiceProblem {
    param($Field, [string]$Value)
    if (-not $Field.Choices -or $Field.Name -notin @('TaskSequenceID', 'OSDTargetDiskIndex', 'ApplicationProfile')) { return '' }
    if ($Field.Name -eq 'ApplicationProfile') {
        foreach ($id in (Split-RdtApplicationProfiles $Value)) {
            $choice = $Field.Choices | Where-Object Value -EQ $id | Select-Object -First 1
            if (!$choice) { return Get-RdtText 'Select an available option for {0}.' $Field.Prompt }
            if ($choice.PSObject.Properties['DisabledReason']?.Value) { return Get-RdtText ([string]$choice.DisabledReason) }
        }
        return ''
    }
    $match = $Field.Choices | Where-Object Value -EQ $Value | Select-Object -First 1
    if (-not $match -and $Field.PSObject.Properties['DisabledChoices']) {
        $match = @($Field.DisabledChoices) | Where-Object Value -EQ $Value | Select-Object -First 1
    }
    if (-not $match) { return Get-RdtText 'Select an available option for {0}.' $Field.Prompt }
    return Get-RdtText ([string]$match.PSObject.Properties['DisabledReason']?.Value)
}

function Set-RdtWizardAnswers {
    <#
        Validate and apply graphical wizard answers (field name -> string, or
        string[] for checklists). Returns the problems; nothing is written
        unless there are none. Empty text keeps the current value, as in the
        console wizard.
    #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Panes, [Parameter(Mandatory)][hashtable]$Answers)
    $fields = @($Panes | ForEach-Object Fields)
    $problems = @(foreach ($f in $fields) {
            if (-not $f.Multi -and $Answers.ContainsKey($f.Name)) {
                $value = ([string]$Answers[$f.Name]).Trim()
                $p = Test-RdtWizardValue $f.Name $value
                if (-not $p) { $p = Get-RdtWizardChoiceProblem -Field $f -Value $value }
                if ($p) { $p }
            }
        })
    $joinDomain = if ($Answers.ContainsKey('JoinDomain')) { ([string]$Answers['JoinDomain']).Trim() } else { Get-RdtVariable $Variables 'JoinDomain' }
    $doCapture = if ($Answers.ContainsKey('DoCapture')) { ([string]$Answers['DoCapture']).Trim() } else { Get-RdtVariable $Variables 'DoCapture' }
    if ($joinDomain -and $doCapture -in 'YES', 'PREPARE', 'SYSPREP') {
        $problems += Get-RdtText 'Cannot join a domain and capture an image in the same deployment.'
    }
    if ($doCapture -ieq 'YES') {
        $shareAns = if ($Answers.ContainsKey('BackupShare')) { ([string]$Answers['BackupShare']).Trim() } else { '' }
        $share = if ($shareAns) { $shareAns } else { Get-RdtVariable $Variables 'BackupShare' }
        $fileAns = if ($Answers.ContainsKey('BackupFile')) { ([string]$Answers['BackupFile']).Trim() } else { '' }
        $file = if ($fileAns) { $fileAns } else { Get-RdtVariable $Variables 'BackupFile' }
        if (-not $share -and -not ($file -and [IO.Path]::IsPathRooted($file))) {
            $problems += Get-RdtText 'Capture requires a BackupShare or a rooted BackupFile.'
        }
    }
    if ($Answers.ContainsKey('ImageIndex') -and ([string]$Answers['ImageIndex']).Trim()) {
        $idxNum = 0
        if (-not [int]::TryParse(([string]$Answers['ImageIndex']).Trim(), [ref]$idxNum) -or $idxNum -lt 1) {
            $problems += Get-RdtText 'Image edition index must be a positive integer.'
        }
    }
    if ($problems) { return $problems }
    foreach ($f in $fields) {
        if (-not $Answers.ContainsKey($f.Name)) { continue }
        # A checklist with nothing checked reads as $null: that clears the list.
        if ($f.Multi) { Set-RdtListVariable -Variables $Variables -Name $f.Name -Values @($Answers[$f.Name] | Where-Object { $_ }); continue }
        if ($null -eq $Answers[$f.Name]) { continue }
        $a = ([string]$Answers[$f.Name]).Trim()
        if ($f.Name -eq 'ApplicationProfile') { $a = (Split-RdtApplicationProfiles $a) -join ',' }
        if ($f.Name -eq 'OSDTargetDiskIndex' -and $a) {
            $choice = $f.Choices | Where-Object Value -EQ $a | Select-Object -First 1
            $Variables['OSDTargetDiskIdentity'] = [string]$choice.PSObject.Properties['Identity']?.Value
        }
        # A choice can be cleared (no profile); free text left empty keeps the current value.
        if ($a -or $f.Choices) { $Variables[$f.Name] = $a }
        if ($f.Name -eq 'BdeInstall' -and $a) { $Variables['BdeInstallSuppress'] = 'NO' }
    }
    if ($Answers.ContainsKey('ImageIndex') -and ([string]$Answers['ImageIndex']).Trim()) {
        $imgIdx = ([string]$Answers['ImageIndex']).Trim()
        $Variables['ImageIndex'] = $imgIdx
        $Variables['RdtWizardImageIndex'] = $imgIdx
    }
    if ([string]$Answers['OSGUID']) { Set-RdtImageChoice -Variables $Variables -Guid $Answers['OSGUID'] -ImageIndex $Answers['ImageIndex'] -Language $Answers['WindowsLanguage'] }
    return @()
}

function Invoke-RdtDeploymentWizard {
    <#
        Graphical wizard when Windows Forms loads and WizardMode is not
        Console, else the console wizard. Returns which one ran.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [object[]]$TaskSequences = @(),
        [object[]]$Applications = @(),
        [object[]]$Profiles = @(),
        [object[]]$DisabledTaskSequences = @()
    )
    $targets = if ($IsWindows -and ($env:SystemDrive -eq 'X:' -or (Get-RdtVariable $Variables 'OSVersion') -eq 'WinPE') -and
        (Get-RdtVariable $Variables 'DeploymentType') -eq 'NEWCOMPUTER') {
        Get-RdtWizardDiskTargets -Variables $Variables -Disks @(Get-RdtDiskFacts)
    }
    if ((Get-RdtVariable $Variables 'WizardMode') -ine 'Console') {
        $gui = $false
        try { Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop; $gui = [Windows.Forms.SystemInformation]::UserInteractive } catch { Write-Verbose "Windows Forms unavailable: $_" }
        if ($gui) {
            $panes = Get-RdtWizardPanes -Variables $Variables -TaskSequences $TaskSequences -Applications $Applications -Profiles $Profiles -DiskTargets $targets -DisabledTaskSequences $DisabledTaskSequences
            if ($panes) { [void](Show-RdtWizardForm -Variables $Variables -Panes $panes) }
            return 'graphical'
        }
    }
    [void](Invoke-RdtWizard -Variables $Variables -TaskSequences $TaskSequences -Applications $Applications -Profiles $Profiles -DiskTargets $targets)
    return 'console'
}
