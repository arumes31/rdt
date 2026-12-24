# The check at the end of a deployment: is the PC as the rules want it? Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtComplianceFacts {
    <# What this Windows is like. Reads only what the rules ask for. A fact that cannot be read is an error text under 'Problem'. #>
    param([Parameter(Mandatory)]$Variables)
    $facts = @{}
    $read = { param($Rule, $Name, $Script) if ((Get-RdtVariable $Variables $Rule) -notin '', 'NO') { $facts[$Name] = try { & $Script } catch { @{ Problem = $_.Exception.Message } } } }
    & $read 'ComplianceBitLocker' 'BitLocker' {
        $volume = Get-BitLockerVolume -MountPoint $env:SystemDrive -ErrorAction Stop
        @{ On = "$($volume.ProtectionStatus)" -eq 'On'; State = "$($volume.VolumeStatus)"; Percent = [int]$volume.EncryptionPercentage; Recovery = [bool](@($volume.KeyProtector) | Where-Object { "$($_.KeyProtectorType)" -eq 'RecoveryPassword' }) }
    }
    & $read 'ComplianceTpm' 'Tpm' { @{ Version = Get-RdtTpmVersion } }
    & $read 'ComplianceSecureBoot' 'SecureBoot' { @{ On = [bool](Confirm-SecureBootUEFI -ErrorAction Stop) } }
    & $read 'ComplianceDefender' 'Defender' {
        $status = Get-MpComputerStatus -ErrorAction Stop
        @{ On = [bool]$status.AntivirusEnabled; RealTime = [bool]$status.RealTimeProtectionEnabled; Age = [int]$status.AntivirusSignatureAge }
    }
    & $read 'ComplianceFirewall' 'Firewall' { @{ Off = @(Get-NetFirewallProfile -PolicyStore ActiveStore -ErrorAction Stop | Where-Object { "$($_.Enabled)" -ne 'True' } | ForEach-Object Name) } }
    & $read 'ComplianceUpdates' 'Updates' {
        $searcher = New-Object -ComObject Microsoft.Update.Searcher
        $found = Invoke-RdtWuaJob -Label 'search' -Timeout ([timespan]::FromMinutes(15)) `
            -Start { param($cb) $searcher.BeginSearch("IsInstalled=0 and IsHidden=0 and Type='Software' and BrowseOnly=0", $cb, 0) } `
            -Finish { param($j) $searcher.EndSearch($j) }
        @{ Missing = @($found.Updates | ForEach-Object { [string]$_.Title }) }
    }
    & $read 'ComplianceJoin' 'Join' {
        $computer = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop
        @{ Domain = if ($computer.PartOfDomain) { [string]$computer.Domain } else { '' }; Entra = Test-RdtEntraJoined }
    }
    & $read 'ComplianceApplications' 'Applications' {
        $keys = @('HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall' |
                Where-Object { Test-Path -LiteralPath $_ } | ForEach-Object { Get-ChildItem -LiteralPath $_ } | ForEach-Object PSChildName)
        $root = Get-RdtVariable $Variables 'DEPLOYROOT'
        $known = @{}
        $file = if ($root) { Join-Path $root 'Control/Applications.xml' }
        if ($file -and (Test-Path -LiteralPath $file -PathType Leaf)) {
            foreach ($app in ([xml](Get-Content -LiteralPath $file -Raw)).SelectNodes('//application')) { $known[[string]$app.SelectSingleNode('Name')?.InnerText] = ([string]$app.SelectSingleNode('UninstallKey')?.InnerText).Trim() }
        }
        @{ Installed = $keys; UninstallKeys = $known; Results = @(ConvertFrom-RdtApplicationResults (Get-RdtVariable $Variables 'RdtApplicationResults')) }
    }
    $facts
}

function Get-RdtComplianceResults {
    <# One line per check: Check, Result (passed, failed or not applicable), Wanted and Found. A rule that is not set makes its check not applicable. #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)][hashtable]$Facts)
    $check = { param($Name, $Rule, $Fact, $Script)
        $wanted = Get-RdtVariable $Variables $Rule
        $line = [ordered]@{ Check = $Name; Result = 'not applicable'; Wanted = ''; Found = "$Rule is not set" }
        if ($wanted -and $wanted -ine 'NO') {
            $data = $Facts[$Fact]
            if (-not $data) { $data = @{ Problem = 'not read' } }
            $line.Wanted = $wanted
            if ($data['Problem']) { $line.Result = 'failed'; $line.Found = "Cannot be read: $($data['Problem'])" }
            else {
                $ok, $line.Wanted, $line.Found = & $Script $wanted $data
                $line.Result = if ($null -eq $ok) { 'not applicable' } elseif ($ok) { 'passed' } else { 'failed' }
            }
        }
        [pscustomobject]$line
    }
    & $check 'BitLocker' 'ComplianceBitLocker' 'BitLocker' { param($w, $f) $null = $w
        $f.On; 'Protection on'; $(if ($f.On) { "On$(if (-not $f.Recovery) { ', without a recovery key' })" } elseif ($f.State -eq 'EncryptionInProgress') { "Still encrypting, $($f.Percent)%" } else { "Off ($($f.State))" }) }
    & $check 'TPM' 'ComplianceTpm' 'Tpm' { param($w, $f)
        $minimum = if ($w -ieq 'YES') { '2.0' } else { $w }
        (-not (Test-RdtTpmRequirement -Minimum $minimum -Actual $f.Version)); "$minimum or newer"; $(if ($f.Version) { "TPM $($f.Version)" } else { 'No active TPM' }) }
    & $check 'Secure Boot' 'ComplianceSecureBoot' 'SecureBoot' { param($w, $f) $null = $w
        $f.On; 'On'; $(if ($f.On) { 'On' } else { 'Off' }) }
    & $check 'Defender' 'ComplianceDefender' 'Defender' { param($w, $f) $null = $w
        $days = 0
        if (-not [int]::TryParse((Get-RdtVariable $Variables 'ComplianceDefenderDays' '7'), [ref]$days)) { $days = 7 }
        ($f.On -and $f.RealTime -and $f.Age -le $days); "On, real-time protection, definitions at most $days days old"
        $(if (-not $f.On) { 'Off' } elseif (-not $f.RealTime) { 'Real-time protection is off' } else { "On, definitions $($f.Age) days old" }) }
    & $check 'Firewall' 'ComplianceFirewall' 'Firewall' { param($w, $f) $null = $w
        (-not @($f.Off).Count); 'On for every network type'; $(if (@($f.Off).Count) { "Off for $($f.Off -join ', ')" } else { 'On' }) }
    & $check 'Windows updates' 'ComplianceUpdates' 'Updates' { param($w, $f) $null = $w
        $count = @($f.Missing).Count
        (-not $count); 'None missing'; $(if ($count) { "$count missing: $((@($f.Missing) | Select-Object -First 3) -join '; ')" } else { 'None missing' }) }
    & $check 'Domain or Entra ID' 'ComplianceJoin' 'Join' { param($w, $f)
        $missing = @(foreach ($place in $w -split '[,;\s]+' | Where-Object { $_ }) {
                $in = switch ($place) {
                    { $_ -in 'ENTRA', 'AAD' } { $f.Entra }
                    'WORKGROUP' { -not $f.Domain }
                    default { $f.Domain -ieq $place }
                }
                if (-not $in) { $place }
            })
        $found = @(if ($f.Domain) { $f.Domain } else { 'Workgroup' }; if ($f.Entra) { 'Entra ID' })
        (-not $missing.Count); ($w -split '[,;\s]+' -join ' and '); ($found -join ' and ') }
    & $check 'Applications' 'ComplianceApplications' 'Applications' { param($w, $f) $null = $w
        $results = @($f.Results)
        if (-not $results.Count) { $null; 'All chosen applications'; 'None were chosen'; return }
        $bad = @(foreach ($app in $results) {
                $key = $f.UninstallKeys[[string]$app.Name]
                if ($app.Status -ne 'done') { "$($app.Name) ($(if ($app.Status -eq 'failed') { 'failed' } else { 'not installed' }))" }
                elseif ($key -and $key -notin $f.Installed) { "$($app.Name) (no longer registered)" }
            })
        (-not $bad.Count); "All $($results.Count) chosen applications"; $(if ($bad.Count) { "Missing: $($bad -join ', ')" } else { 'All installed' }) }
}

function Invoke-RdtCompliance {
    <# The step RDTCompliance, last in the running Windows. ComplianceFail=YES makes a failed check fail the deployment. #>
    param([Parameter(Mandatory)][hashtable]$Context)
    $v = $Context.Variables
    if ($Context['Phase'] -eq 'WinPE' -or $Context.Simulate) {
        Write-RdtLog -Message 'compliance: checked in the installed Windows only' -Path $Context.LogPath
        $Context.StepSkipped = $true
        return 0
    }
    # An application that the retry at the end would still install must not fail the check before it.
    if ((Get-RdtListVariable $v 'RdtOptionalApplicationFailures') -and -not (Test-RdtYes $v 'RdtOptionalApplicationsOffered')) {
        Complete-RdtOptionalApplications -Context $Context
        if (Test-RdtYes $v 'RdtApplicationRebootPending') {
            Write-RdtLog -Message 'compliance: checked after the restart the applications asked for' -Path $Context.LogPath
            $v['SMSTSRebootRequested'] = 'true'; $v['SMSTSRetryRequested'] = 'true'
            return 0
        }
    }
    $results = @(Get-RdtComplianceResults -Variables $v -Facts (Get-RdtComplianceFacts -Variables $v))
    foreach ($line in $results) {
        $level = if ($line.Result -eq 'failed') { 'WARN' } else { 'INFO' }
        Write-RdtLog -Level $level -Path $Context.LogPath -Message "compliance: $($line.Check): $($line.Result)$(if ($line.Wanted) { ". Wanted: $($line.Wanted). Found: $($line.Found)" })"
    }
    $v['RdtComplianceResults'] = ConvertTo-Json -Compress -InputObject @($results)
    $failed = @($results | Where-Object Result -EQ 'failed')
    if (-not $failed.Count -or -not (Test-RdtYes $v 'ComplianceFail')) { return 0 }
    Write-RdtLog -Level ERROR -Path $Context.LogPath -Message "compliance: $($failed.Count) check(s) failed, and ComplianceFail=YES: $($failed.Check -join ', ')"
    1
}

function ConvertFrom-RdtComplianceResults {
    <# The results for the finish summary. #>
    param([string]$Text)
    if (-not $Text) { return @() }
    try { @($Text | ConvertFrom-Json -ErrorAction Stop | ForEach-Object { [ordered]@{ Check = [string]$_.Check; Result = [string]$_.Result; Wanted = [string]$_.Wanted; Found = [string]$_.Found } }) }
    catch { @() }
}
