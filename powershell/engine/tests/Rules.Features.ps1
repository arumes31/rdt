# Rules files, conditions and facts: what the engine reads must be what the administrator wrote, and what is true for the running Windows.
$rulesModule = Get-Module Rdt
$rulesDir = New-TempDir
try {
    # Old MDT rules are in the ANSI code page.
    $ansi = Join-Path $rulesDir 'ansi.ini'
    $text = "[Settings]`r`nPriority=Default`r`n[Default]`r`nDomainAdminPassword=Gr$([char]0xFC)n$([char]0x20AC)1`r`n"
    $want = "Gr$([char]0xFC)n$([char]0x20AC)1"
    foreach ($encoding in [Text.Encoding]::GetEncoding(1252), [Text.UTF8Encoding]::new($false), [Text.UTF8Encoding]::new($true), [Text.Encoding]::Unicode) {
        [IO.File]::WriteAllText($ansi, $text, $encoding)
        Assert-True ((Read-RdtIni $ansi).Sections['Default']['DomainAdminPassword'] -ceq $want) "rules in $($encoding.WebName) keep an umlaut"
    }
    [IO.File]::WriteAllText($ansi, '')
    Assert-Equal 0 (Read-RdtIni $ansi).Sections.Count 'an empty rules file is no error'

    # A gateway chooses the section of its address, then the one [DefaultGateway] lists for it.
    $gateway = { param($ini, $address) (Resolve-RdtSettings -Ini (ConvertFrom-RdtIniText -Text "[Settings]`nPriority=DefaultGateway,Default`n$ini") -Variables @{ DefaultGateway = $address })['Place'] }
    $mapped = "[DefaultGateway]`n10.1.1.1=Berlin`n10.2.1.1=Nowhere`n10.3.1.1=Berlin`n[Berlin]`nPlace=B`n[10.3.1.1]`nPlace=own`n[Default]`nPlace=D"
    Assert-Equal 'B,D,own,D' ((@('10.1.1.1', '10.2.1.1', '10.3.1.1', '10.9.1.1') | ForEach-Object { & $gateway $mapped $_ }) -join ',') 'the section of the address wins over the listed one; a missing one is no error'

    # What a condition cannot decide is said before the first step, and changes nothing.
    $sequence = Join-Path $rulesDir 'ts.xml'
    Write-TestFile $sequence @'
<sequence version="3.00">
  <group name="Latitude"><condition><operator type="or"><expression type="SMS_TaskSequence_WMIConditionExpression"><variable name="Query">SELECT * FROM Win32_ComputerSystem</variable></expression><expression type="SMS_TaskSequence_FileConditionExpression"/></operator></condition>
    <step name="Inner" type="SMS_TaskSequence_SetVariableAction"><defaultVarList><variable name="VariableName">INNER</variable><variable name="VariableValue">1</variable></defaultVarList><action/></step></group>
  <step name="Exists" type="SMS_TaskSequence_SetVariableAction"><condition><expression type="SMS_TaskSequence_VariableConditionExpression"><variable name="Variable">A</variable><variable name="Operator">exists</variable></expression></condition><action/></step>
  <step name="None of" type="SMS_TaskSequence_SetVariableAction"><condition><operator type="not"/></condition><action/></step>
  <step name="Off" disable="true" type="SMS_TaskSequence_SetVariableAction"><condition><expression type="Other"/></condition><action/></step>
  <step name="Known" type="SMS_TaskSequence_SetVariableAction"><condition><operator type="and"><expression type="SMS_TaskSequence_VariableConditionExpression"><variable name="Variable">A</variable><variable name="Operator">notEquals</variable><variable name="Value">x</variable></expression></operator></condition><defaultVarList><variable name="VariableName">KNOWN</variable><variable name="VariableValue">1</variable></defaultVarList><action/></step>
</sequence>
'@
    $log = Join-Path $rulesDir 'ts.log'
    $run = Invoke-RdtTaskSequence -Path $sequence -LogPath $log -Phase FullOS -Simulate
    Assert-Equal "0|1|$(if ($IsWindows) { 1 })" "$($run.ExitCode)|$($run.Variables['KNOWN'])|$($run.Variables['INNER'])" 'the sequence runs, with the group whose WMI query finds something'
    $warned = @(Get-Content -LiteralPath $log | Where-Object { $_ -match '\[WARN\] the condition of' } | ForEach-Object { $_ -replace '^.*the condition of ' -replace ', which.*$' })
    Assert-Equal "`"Latitude`" uses SMS_TaskSequence_FileConditionExpression|`"Exists`" uses the operator 'exists'|`"None of`" uses the group 'not'" ($warned -join '|') 'one warning for each step or group names what RDT does not know'

    # The condition that MDT writes for the maker of a PC.
    $maker = { param($query) & $rulesModule { param($q) $x = [xml]'<expression type="SMS_TaskSequence_WMIConditionExpression"><variable name="Namespace">root\cimv2</variable><variable name="Query"/></expression>'; $x.DocumentElement.LastChild.InnerText = $q; Test-RdtExpression -Expression $x.DocumentElement -Variables @{} } $query 6>$null }
    $found = 'SELECT * FROM Win32_ComputerSystem WHERE Manufacturer LIKE "%"', 'SELECT * FROM Win32_ComputerSystem WHERE Manufacturer LIKE "%no such maker%"', 'SELECT * FROM No_Such_Class', '' | ForEach-Object { & $maker $_ }
    Assert-Equal "$IsWindows,False,False,False" ($found -join ',') 'a WMI query is met when it finds something; one that fails or is empty is not'

    # The server hides names that contain these parts; the engine encrypts the same ones in its saved state.
    $server = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../../../crates/rdt-share/src/passwords.rs'))
    $list = [regex]::Match($server, '(?s)fn is_secret_name.*?\[(.*?)\]').Groups[1].Value
    $parts = @([regex]::Matches($list, '"(\w+)"') | ForEach-Object { $_.Groups[1].Value })
    Assert-True ($parts.Count -ge 7) 'the list of the server is found'
    $names = @($parts | ForEach-Object { "My${_}Value" }) + 'BdePin', 'SkipAdminPassword', 'OSDBitLockerCreateRecoveryPassword', 'Pinned', 'ComputerName'
    Assert-Equal ((@('True') * ($parts.Count + 1) + @('False') * 4) -join ',') (($names | ForEach-Object { & $rulesModule { param($n) Test-RdtSecretName $n } $_ }) -join ',') 'engine and server agree on secret names'

    # Facts of WinPE must not outlive it. What somebody set stays.
    $facts = & $rulesModule {
        function Get-RdtWindowsFacts { @{ OSCurrentVersion = '10.0.26100'; IsServerOS = 'True'; IsServerCoreOS = 'True' } }
        $v = New-RdtVariableTable @{ OSCurrentVersion = '10.0.22000'; RdtGatheredOSCurrentVersion = '10.0.22000'; IsServerOS = 'False'; RdtGatheredIsServerOS = 'False'; IsServerCoreOS = 'manual'; RdtGatheredIsServerCoreOS = 'False' }
        Update-RdtWindowsFacts $v
        "$($v['OSCurrentVersion'])|$($v['IsServerOS'])|$($v['IsServerCoreOS'])"
        $xml = '<ServerManager><Roles ID="1"><Role Id="Web-Server"/></Roles></ServerManager>'
        $v['OSRoleIndex'] = '1'; $v['OSRoles'] = 'Web-Server'
        (Get-RdtOSRolePlan -Variables $v -Mode Install -ServerManagerXml $xml).Method
    }
    Assert-Equal '10.0.26100|True|manual,PS' ($facts -join ',') 'a server installed from WinPE is a server for the roles step'

    # New-Item -Force empties a registry key that exists. Fakes only: never the registry of this PC.
    $keys = & $rulesModule {
        $made = [Collections.Generic.List[string]]::new()
        Set-Item function:Test-Path { param($LiteralPath) $LiteralPath -like '*SQMClient*' }
        Set-Item function:New-Item { param($Path, [switch]$Force) $null = $Force; $made.Add($Path) }
        Set-Item function:Set-ItemProperty { }
        if (Get-Command Test-Path, New-Item, Set-ItemProperty | Where-Object CommandType -NE Function) { throw 'the registry is not faked' }
        $null = Invoke-RdtOptIn -Context @{ Variables = @{}; Simulate = $false; LogPath = '' } -Arguments '/CEIP:YES /WER:YES'
        $made -join ','
    }
    Assert-Equal 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\Consent' $keys 'a key that exists keeps its values, a missing one is made'
    $forced = @(Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot '../Rdt') -Filter *.ps1 | Select-String -Pattern 'New-Item -Path .*-Force' | Where-Object Line -NotMatch 'Test-Path')
    Assert-Equal 0 $forced.Count 'no other step forces a registry key'
} finally { Remove-Item -LiteralPath $rulesDir -Recurse -Force -ErrorAction SilentlyContinue }
