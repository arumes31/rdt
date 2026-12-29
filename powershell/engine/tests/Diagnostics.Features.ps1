# Own reporting token, hardware inventory and the QR code of the failure screen. No network, no window.
$diagModule = Get-Module Rdt
$diagDir = New-TempDir
try {
    # ----- the token of this deployment -----
    $diagLog = Join-Path $diagDir 'rdt.log'
    & $diagModule {
        $script:diagCalls = [System.Collections.Generic.List[object]]::new()
        $script:diagAnswers = [System.Collections.Generic.Queue[object]]::new()
        function script:Invoke-WebRequest { [CmdletBinding()] param($Method, $Uri, $Headers, $ContentType, $Body, $MaximumRedirection, $TimeoutSec, [switch]$SkipHttpErrorCheck, [switch]$UseBasicParsing)
            $script:diagCalls.Add([pscustomobject]@{ Uri = $Uri; Auth = [string]$Headers.Authorization; Body = $Body })
            $answer = $script:diagAnswers.Dequeue()
            if ($answer -is [string]) { throw $answer }
            $answer }
    }
    $ownToken = 'ab' * 32
    $status = { param([int]$Code, [string]$Content = '') [pscustomobject]@{ StatusCode = $Code; Content = $Content } }
    $issued = & $status 200 (@{ token = $ownToken; expires = 1 } | ConvertTo-Json)
    $newContext = { @{ Variables = @{ EventService = 'https://rdt.example.com/'; EventToken = 'shared-token'; LTIGUID = '{1}' }; LogPath = $diagLog; Simulate = $false; StepNumber = 1; TotalSteps = 2 } }
    $report = { param($Context, $Answers)
        & $diagModule { param($c, $a)
            $script:diagCalls.Clear(); $script:diagAnswers.Clear()
            foreach ($x in $a) { $script:diagAnswers.Enqueue($x) }
            Send-RdtMonitorEvent -Context $c -MessageId 41001 -Message 'x' -StepName 's'
            , $script:diagCalls.ToArray() } $Context $Answers }
    try {
        $context = & $newContext
        $context.ScreenAccess = 'old'
        $calls = & $report $context @($issued, (& $status 204))
        Assert-Equal 'https://rdt.example.com/events/token|https://rdt.example.com/events' ($calls.Uri -join '|') 'the first report exchanges the shared token before it is sent'
        Assert-Equal "Bearer shared-token|Bearer $ownToken" ($calls.Auth -join '|') 'the report carries the token of this deployment'
        $asked = $calls[0].Body | ConvertFrom-Json
        Assert-True ($asked.uniqueID -eq '{1}' -and $asked.proof -match '^[0-9a-f]{64}$') 'the exchange names the deployment and a proof'
        Assert-True (-not $context.ContainsKey('ScreenAccess')) 'the screen view gets a token derived from the new one'
        Assert-Equal 1 @(& $report $context @(, (& $status 204))).Count 'the next report needs no exchange'
        Assert-Equal $ownToken (& $diagModule { param($v) Get-RdtReportToken $v } $context.Variables) 'the summary uses the own token too'
        Assert-True ((& $diagModule { Test-RdtSecretName 'RdtReportToken' }) -and (& $diagModule { Test-RdtSecretName 'RdtReportProofToken' })) 'the saved state keeps token and proof encrypted'
        Assert-Equal 'x ********' (& $diagModule { param($t) Hide-RdtSecrets "x $t" } $ownToken) 'logs mask the token'
        $access = & $diagModule { param($v) Get-RdtScreenAccess -Variables (New-RdtVariableTable -Initial $v) } $context.Variables
        Assert-Equal (& $diagModule { param($t) Get-RdtScreenToken -Key $t -Deployment '{1}' } $ownToken) $access.Token 'the screen opens with what is derived from the own token'

        # The server forgot the token: exchange again with the same proof, once.
        $calls = & $report $context @((& $status 401), $issued, (& $status 204))
        Assert-Equal 'events|token|events' (($calls.Uri | ForEach-Object { $_.Split('/')[-1] }) -join '|') 'a forgotten token is exchanged again'
        Assert-Equal $asked.proof ($calls[1].Body | ConvertFrom-Json).proof 'the proof stays the same'
        Assert-Equal 3 (& $report $context @((& $status 401), $issued, (& $status 401))).Count 'a refusal does not repeat for ever'

        # A server from before the exchange, a refusal, and no answer.
        $context = & $newContext
        $calls = & $report $context @((& $status 404), (& $status 204))
        Assert-Equal 'Bearer shared-token' $calls[1].Auth 'an older server gets the shared token'
        Assert-Equal 1 @(& $report $context @(, (& $status 204))).Count 'and is not asked again'
        Remove-Item -LiteralPath $diagLog -ErrorAction SilentlyContinue
        $null = & $report (& $newContext) @((& $status 409), (& $status 403))
        Assert-Contains (Get-Content -LiteralPath $diagLog -Raw) 'no token of its own for this PC (HTTP 409)' 'a refused exchange is a warning'
        Assert-Contains (Get-Content -LiteralPath $diagLog -Raw) 'authenticated report failed (HTTP 403)' 'a refused report is a warning'
        Assert-Equal 1 @(& $report (& $newContext) @(, 'no route')).Count 'without an answer the report is not tried as well'
        Remove-Item -LiteralPath $diagLog -ErrorAction SilentlyContinue
        $context = & $newContext
        1..2 | ForEach-Object { $null = & $report $context @(, 'no route') }
        Assert-True (-not (Select-String -LiteralPath $diagLog -SimpleMatch '[WARN]')) 'two lost reports are only noted'
        $null = & $report $context @(, 'no route')
        Assert-Equal 1 @(Select-String -LiteralPath $diagLog -SimpleMatch '[WARN]').Count 'the third in a row is a warning'
        $context = & $newContext; $context.Simulate = $true
        Assert-True (& $diagModule { param($c) $script:diagCalls.Clear(); (Request-RdtReportToken -Context $c) -and $script:diagCalls.Count -eq 0 } $context) 'a simulation asks nobody'
    } finally { & $diagModule { Remove-Item function:Invoke-WebRequest; Remove-Variable -Scope Script diagCalls, diagAnswers } }

    # ----- hardware -----
    $facts = @{
        System = @([pscustomobject]@{ Manufacturer = 'Example '; Model = 'Model 14'; SystemSKUNumber = 'SKU1'; TotalPhysicalMemory = 17179869184 })
        Firmware = @([pscustomobject]@{ SerialNumber = ' SN1 '; SMBIOSBIOSVersion = '1.23'; ReleaseDate = [datetime]::new(2026, 5, 4, 0, 0, 0, [DateTimeKind]::Utc) })
        Processor = @([pscustomobject]@{ Name = 'CPU   X  1'; NumberOfCores = 8; NumberOfLogicalProcessors = 16 })
        Memory = @([pscustomobject]@{ DeviceLocator = 'DIMM 1'; Capacity = 17179869184; Speed = 5600 })
        Disks = @([pscustomobject]@{ FriendlyName = 'Disk A'; Size = 512110190592; BusType = 17; MediaType = 4; HealthStatus = 0; FirmwareVersion = 'F1' })
        Network = @([pscustomobject]@{ Name = 'Ethernet'; MACAddress = '00:15:5D:00:01:02' })
        Tpm = @([pscustomobject]@{ SpecVersion = '2.0, 0, 1.59'; IsEnabled_InitialValue = $true; IsActivated_InitialValue = $true })
        Battery = @([pscustomobject]@{ DesignedCapacity = 50000 }); Charge = @([pscustomobject]@{ FullChargedCapacity = 45000 })
        Uefi = 'True'; SecureBoot = 'On'
    }
    $inventory = & $diagModule { param($f) ConvertTo-RdtHardwareInventory -Facts $f } $facts
    Assert-Equal 'Example|Model 14|SN1|1.23|2026-05-04|UEFI|On|2.0' ("$($inventory.Manufacturer)|$($inventory.Model)|$($inventory.SerialNumber)|$($inventory.FirmwareVersion)|$($inventory.FirmwareDate)|$($inventory.FirmwareType)|$($inventory.SecureBoot)|$($inventory.Tpm)") 'the inventory names model, serial number, firmware, Secure Boot and TPM'
    Assert-Equal 'CPU X 1|8|16|16384' ("$($inventory.Processor)|$($inventory.Cores)|$($inventory.Threads)|$($inventory.MemoryMB)") 'processor and memory'
    Assert-Equal 'Disk A|512|NVMe|SSD|Healthy' ("$($inventory.Disks[0].Model)|$($inventory.Disks[0].SizeGB)|$($inventory.Disks[0].Bus)|$($inventory.Disks[0].Media)|$($inventory.Disks[0].Health)") 'disks'
    Assert-Equal '00155D000102|90' ("$($inventory.Network[0].Mac)|$($inventory.Battery.HealthPercent)") 'network adapters and the wear of the battery'
    $bare = & $diagModule { ConvertTo-RdtHardwareInventory -Facts @{ Drives = @([pscustomobject]@{ Model = 'Disk B'; Size = 1e12; InterfaceType = 'SCSI' }) } }
    Assert-Equal 'None found|Disk B|1000|True|0' ("$($bare.Tpm)|$($bare.Disks[0].Model)|$($bare.Disks[0].SizeGB)|$($null -eq $bare.Battery)|$($bare.Network.Count)") 'what WinPE cannot tell stays empty'
    Assert-True ($null -eq (& $diagModule { Get-RdtHardwareInventory -Variables @{ HardwareInventory = 'NO' } })) 'HardwareInventory=NO turns it off'
    if ($IsWindows) {
        $here = & $diagModule { Get-RdtHardwareInventory -Variables @{} }
        Assert-True ($here.MemoryMB -gt 0 -and $here.Cores -gt 0 -and ($here | ConvertTo-Json -Depth 5).Length -lt 20000) 'this PC has an inventory that fits into the summary'
    }

    # ----- QR code -----
    $recordUrl = { param($v) & $diagModule { param($x) Get-RdtRecordUrl -Variables $x } $v }
    Assert-Equal 'https://rdt.example.com/s/lab/#/run/0f8fad5b-d9cb-469f-a165-70867728950e' (& $recordUrl @{ EventService = 'https://user:pass@rdt.example.com/s/lab/?k=secret'; LTIGUID = '{0f8fad5b-d9cb-469f-a165-70867728950e}'; EventToken = 'x' }) 'the code holds the address and the ID, no secret'
    Assert-Equal '||' ("$(& $recordUrl @{ LTIGUID = '{1}' })|$(& $recordUrl @{ EventService = 'https://x' })|$(& $recordUrl @{ EventService = 'file:///x'; LTIGUID = '1' })") 'without a server or an ID there is no code'

    # Reads a code back on its own: format, mask, order of the codewords, error correction, text.
    $readCode = {
        param([bool[,]]$Grid)
        $size = $Grid.GetLength(0); $version = ($size - 17) / 4
        $format = 0; for ($i = 0; $i -lt 8; $i++) { if ($Grid[8, ($size - 1 - $i)]) { $format = $format -bor (1 -shl $i) } }
        for ($i = 8; $i -lt 15; $i++) { if ($Grid[($size - 15 + $i), 8]) { $format = $format -bor (1 -shl $i) } }
        $masks = 0x5412, 0x5125, 0x5E7C, 0x5B4B, 0x45F9, 0x40CE, 0x4F97, 0x4AA0   # Error correction M, from the standard.
        $mask = [array]::IndexOf($masks, $format)
        if ($mask -lt 0) { return "format $format" }
        $centers = @(@(), @(), @(6, 18), @(6, 22), @(6, 26), @(6, 30), @(6, 34), @(6, 22, 38), @(6, 24, 42), @(6, 26, 46), @(6, 28, 50))[$version]
        $free = {
            param($y, $x)
            if ($y -eq 6 -or $x -eq 6) { return $false }
            if (($y -lt 9 -and ($x -lt 9 -or $x -ge $size - 8)) -or ($y -ge $size - 8 -and $x -lt 9)) { return $false }
            if ($version -ge 7 -and (($y -lt 6 -and $x -ge $size - 11) -or ($x -lt 6 -and $y -ge $size - 11))) { return $false }
            foreach ($cy in $centers) { foreach ($cx in $centers) {
                    if (($cy -eq 6 -and $cx -in 6, ($size - 7)) -or ($cx -eq 6 -and $cy -eq $size - 7)) { continue }
                    if ([Math]::Abs($y - $cy) -le 2 -and [Math]::Abs($x - $cx) -le 2) { return $false } } }
            $true
        }
        $flip = switch ($mask) {
            0 { { param($y, $x) ($y + $x) % 2 -eq 0 } } 1 { { param($y, $x) $y % 2 -eq 0 } } 2 { { param($y, $x) $x % 3 -eq 0 } } 3 { { param($y, $x) ($y + $x) % 3 -eq 0 } }
            4 { { param($y, $x) ([Math]::Floor($y / 2) + [Math]::Floor($x / 3)) % 2 -eq 0 } } 5 { { param($y, $x) ($y * $x) % 2 + ($y * $x) % 3 -eq 0 } }
            6 { { param($y, $x) (($y * $x) % 2 + ($y * $x) % 3) % 2 -eq 0 } } 7 { { param($y, $x) (($y + $x) % 2 + ($y * $x) % 3) % 2 -eq 0 } } }
        $bits = [System.Text.StringBuilder]::new(); $up = $true
        for ($x = $size - 1; $x -gt 0; $x -= 2) {
            if ($x -eq 6) { $x-- }
            foreach ($n in 0..($size - 1)) { $y = if ($up) { $size - 1 - $n } else { $n }
                foreach ($c in $x, ($x - 1)) { if (& $free $y $c) { [void]$bits.Append($(if ($Grid[$y, $c] -ne [bool](& $flip $y $c)) { '1' } else { '0' })) } } }
            $up = -not $up
        }
        $words = for ($i = 0; $i + 8 -le $bits.Length; $i += 8) { [Convert]::ToInt32($bits.ToString($i, 8), 2) }
        $shape = @{ 1 = @(1, 16, 10); 5 = @(2, 43, 24); 7 = @(4, 31, 18); 10 = @(5, 43, 26) }[[int]$version]   # Blocks, data words of a short one, check words.
        $blocks = [object[]]::new($shape[0]); for ($b = 0; $b -lt $shape[0]; $b++) { $blocks[$b] = [System.Collections.Generic.List[int]]::new() }
        $long = $words.Count - $shape[0] * ($shape[1] + $shape[2]); $at = 0
        for ($i = 0; $i -le $shape[1]; $i++) { for ($b = 0; $b -lt $shape[0]; $b++) { if ($i -lt $shape[1] -or $b -ge $shape[0] - $long) { $blocks[$b].Add($words[$at++]) } } }
        $data = @($blocks | ForEach-Object { $_.ToArray() })
        for ($i = 0; $i -lt $shape[2]; $i++) { for ($b = 0; $b -lt $shape[0]; $b++) { $blocks[$b].Add($words[$at++]) } }
        # A block is right when every power of 2 is a root of it.
        $exp = [int[]]::new(512); $log = [int[]]::new(256); $v = 1
        for ($i = 0; $i -lt 255; $i++) { $exp[$i] = $exp[$i + 255] = $v; $log[$v] = $i; $v = $v -shl 1; if ($v -gt 255) { $v = $v -bxor 0x11D } }
        foreach ($block in $blocks) { for ($r = 0; $r -lt $shape[2]; $r++) {
                $value = 0; foreach ($w in $block) { $value = $(if ($value) { $exp[$log[$value] + $r] } else { 0 }) -bxor $w }
                if ($value) { return "block check $r failed" } } }
        $text = -join ($data | ForEach-Object { [Convert]::ToString($_, 2).PadLeft(8, '0') })
        $wide = if ($version -gt 9) { 16 } else { 8 }
        if ($text.Substring(0, 4) -ne '0100') { return 'not in byte mode' }
        $length = [Convert]::ToInt32($text.Substring(4, $wide), 2)
        [Text.Encoding]::UTF8.GetString([byte[]]@(for ($i = 0; $i -lt $length; $i++) { [Convert]::ToByte($text.Substring(4 + $wide + 8 * $i, 8), 2) }))
    }
    $encode = { param($t) , (& $diagModule { param($x) Initialize-RdtQrCode; , [RdtQrCode]::Encode($x) } $t) }
    foreach ($case in @(21, 'RDT'), @(37, 'https://rdt.example.com:8443/s/lab/#/run/0f8fad5b-d9cb-469f-a165-70867728950e'), @(45, ('x' * 120)), @(57, ('y' * 213))) {
        $grid = & $encode $case[1]
        Assert-Equal $case[0] $grid.GetLength(0) "a text of $($case[1].Length) characters gets the smallest code"
        Assert-Equal $case[1] (& $readCode $grid) "the code of $($case[1].Length) characters reads back"
    }
    $tooLong = try { $null = & $encode ('z' * 214); '' } catch { $_.Exception.GetBaseException().Message }
    Assert-Contains $tooLong 'too long' 'a longer text is refused'
    if ($IsWindows) {
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        $image = & $diagModule { New-RdtQrImage -Text 'https://rdt.example.com/#/run/0f8fad5b-d9cb-469f-a165-70867728950e' }
        try { Assert-True ($image.Width -le 190 -and $image.Width -ge 100 -and $image.GetPixel(0, 0).R -eq 255 -and $image.GetPixel(4 * $image.Width / 45, 4 * $image.Width / 45).R -eq 0) 'the picture fits the failure screen and has its quiet zone' }
        finally { $image.Dispose() }
        $box = & $diagModule { New-RdtRecordBox }
        & $diagModule { param($b) Show-RdtRecordBox -Box $b -Data ([pscustomobject]@{ RecordUrl = 'https://rdt.example.com/#/run/1' }) } $box
        $drawn = $null -ne $box.Image
        & $diagModule { param($b) Show-RdtRecordBox -Box $b -Data ([pscustomobject]@{ State = 'failed' }) } $box
        Assert-True ($drawn -and $null -eq $box.Image) 'the failure screen shows the code, and none without an address'
        $box.Dispose()
    }

    # The engine marks where a step begins, for the log viewer, and tells the progress screen the address.
    $savedProgress = $env:RDT_PROGRESS; $env:RDT_PROGRESS = Join-Path $diagDir 'progress.json'
    try {
        $sequence = Join-Path $diagDir 'ts.xml'
        Write-TestFile $sequence '<sequence name="T"><step type="SMS_TaskSequence_RunCommandLineAction" name="One"><action>cmd /c exit 0</action></step></sequence>'
        $run = Invoke-RdtTaskSequence -Path $sequence -LogPath (Join-Path $diagDir 'ts.log') -Simulate -Variables @{ EventService = 'https://rdt.example.com'; LTIGUID = '{1}' }
        Assert-True ($run.ExitCode -eq 0 -and (Get-Content -LiteralPath (Join-Path $diagDir 'ts.log') -Raw) -match '(?m) \[INFO\] step: One\r?$') 'the log names each step at its begin'
        Assert-Equal 'https://rdt.example.com/#/run/1' (Get-Content -LiteralPath $env:RDT_PROGRESS -Raw | ConvertFrom-Json).RecordUrl 'the progress screen knows the page of this deployment'
    } finally { $env:RDT_PROGRESS = $savedProgress }
} finally {
    Remove-Item -LiteralPath $diagDir -Recurse -Force -ErrorAction SilentlyContinue
}
