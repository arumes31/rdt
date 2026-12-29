# Tests for PR 5 deployment-speed optimizations and phase-by-phase timing breakdown.
Write-Host "`n-- Performance optimizations and timing breakdown --"
$perfModule = Get-Module Rdt
$perfTemp = New-TempDir
try {
    # Native WIM XML reader and architecture extraction without invoking DISM.
    $wimPath = Join-Path $perfTemp 'arch.wim'
    $wimXml = [Text.Encoding]::Unicode.GetBytes('<WIM><IMAGE INDEX="1"><NAME>Win11 x64</NAME><WINDOWS><ARCH>9</ARCH></WINDOWS></IMAGE><IMAGE INDEX="2"><NAME>Win11 ARM64</NAME><WINDOWS><ARCH>12</ARCH></WINDOWS></IMAGE></WIM>')
    $wimBytes = [byte[]]::new(208 + $wimXml.Length)
    [Text.Encoding]::ASCII.GetBytes("MSWIM`0`0`0").CopyTo($wimBytes, 0)
    [BitConverter]::GetBytes([uint64]$wimXml.Length -bor ([uint64]2 -shl 56)).CopyTo($wimBytes, 72)
    [BitConverter]::GetBytes([uint64]208).CopyTo($wimBytes, 80)
    $wimXml.CopyTo($wimBytes, 208)
    [IO.File]::WriteAllBytes($wimPath, $wimBytes)

    $archRes = & $perfModule { param($p)
        function dism.exe { throw 'dism.exe must not be called when WIM XML has ARCH' }
        $doc = Get-RdtWimXmlDocument -Path $p
        "$([bool]$doc)|$(Get-RdtWimImageArchitecture -Path $p -Index 1)|$(Get-RdtWimImageArchitecture -Path $p -Index 2)"
    } $wimPath
    Assert-Equal 'True|x64|arm64' $archRes 'native WIM XML reader resolves x64 and arm64 without DISM'

    # Batched DISM driver injection (2 folders -> 1 DISM call with multiple /Driver: arguments).
    $drvShare = Join-Path $perfTemp 'drvshare'
    $drvOs = Join-Path $perfTemp 'drvos'
    New-Item -ItemType Directory -Force -Path (Join-Path $drvShare 'Out-of-Box Drivers\Net'), (Join-Path $drvShare 'Out-of-Box Drivers\Chipset'), (Join-Path $drvOs 'Windows\System32') | Out-Null
    Write-TestFile (Join-Path $drvShare 'Control\Drivers.xml') @'
<drivers>
  <driver guid="{d1}" enable="True"><Name>Net</Name><Source>.\Out-of-Box Drivers\Net</Source></driver>
  <driver guid="{d2}" enable="True"><Name>Chipset</Name><Source>.\Out-of-Box Drivers\Chipset</Source></driver>
</drivers>
'@
    $drvRun = & $perfModule { param($s, $o)
        $calls = [System.Collections.Generic.List[string]]::new()
        function dism.exe { $calls.Add((@($args | ForEach-Object { $_ }) -join ' ')); $global:LASTEXITCODE = 0 }
        $rc = Invoke-RdtInjectDrivers -Context @{ Variables = @{ DEPLOYROOT = $s; OSDisk = $o; OSVersion = 'WinPE'; DriverInjectionMode = 'ALL' }; LogPath = ''; Simulate = $false }
        [pscustomobject]@{ Exit = $rc; Calls = @($calls) }
    } $drvShare $drvOs
    Assert-Equal '0|1' "$($drvRun.Exit)|$($drvRun.Calls.Count)" 'offline driver injection batches multiple folders into one DISM call'
    Assert-Contains ($drvRun.Calls[0]) 'Net' 'batched driver command includes first folder'
    Assert-Contains ($drvRun.Calls[0]) 'Chipset' 'batched driver command includes second folder'

    $drvFallback = & $perfModule { param($s, $o)
        $calls = [System.Collections.Generic.List[string]]::new()
        function dism.exe {
            $calls.Add((@($args | ForEach-Object { $_ }) -join ' '))
            $global:LASTEXITCODE = if ($calls.Count -eq 1) { 2 } else { 0 }
        }
        $rc = Invoke-RdtInjectDrivers -Context @{ Variables = @{ DEPLOYROOT = $s; OSDisk = $o; OSVersion = 'WinPE'; DriverInjectionMode = 'ALL' }; LogPath = ''; Simulate = $false }
        [pscustomobject]@{ Exit = $rc; Calls = @($calls) }
    } $drvShare $drvOs
    Assert-Equal '0|3' "$($drvFallback.Exit)|$($drvFallback.Calls.Count)" 'failed offline driver batch retries each source individually'

    # DISM refuses /Recurse together with an INF file (error 87): files and folders get calls of their own.
    Write-TestFile (Join-Path $drvShare 'Out-of-Box Drivers\Wifi\wifi.inf') '[Version]'
    Write-TestFile (Join-Path $drvShare 'Out-of-Box Drivers\Audio\audio.INF') '[Version]'
    $drvMixed = Join-Path $perfTemp 'drvmixed'
    Write-TestFile (Join-Path $drvMixed 'Control\Drivers.xml') @'
<drivers>
  <driver guid="{d1}" enable="True"><Name>Net</Name><Source>.\Out-of-Box Drivers\Net</Source></driver>
  <driver guid="{d2}" enable="True"><Name>Wifi</Name><Source>.\Out-of-Box Drivers\Wifi\wifi.inf</Source></driver>
  <driver guid="{d3}" enable="True"><Name>Audio</Name><Source>.\Out-of-Box Drivers\Audio\audio.INF</Source></driver>
</drivers>
'@
    Copy-Item -LiteralPath (Join-Path $drvShare 'Out-of-Box Drivers') -Destination $drvMixed -Recurse
    $drvKinds = { param($broken, $os) & $perfModule { param($s, $o, $broken, $os)
            $calls = [System.Collections.Generic.List[string]]::new()
            $tool = { $flat = @($args | ForEach-Object { $_ }); $calls.Add(($flat -join '|')); $global:LASTEXITCODE = if ($broken -and $calls.Count -eq 1) { 2 } elseif (($flat -match '\.inf$' -notmatch '\*') -and ($flat -contains '/Recurse' -or $flat -contains '/subdirs')) { 87 } else { 0 } }
            Set-Item function:dism.exe $tool; Set-Item function:pnputil.exe $tool
            $log = Join-Path $o 'kinds.log'; Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
            [void](Invoke-RdtInjectDrivers -Context @{ Variables = @{ DEPLOYROOT = $s; OSDisk = $o; OSVersion = $os; DriverInjectionMode = 'ALL' }; LogPath = $log; Simulate = $false })
            [pscustomobject]@{ Calls = @($calls); Warnings = @(Get-Content -LiteralPath $log | Where-Object { $_ -match '\[WARN\]' }) }
        } $drvMixed $drvOs $broken $os }
    $kinds = & $drvKinds $false 'WinPE'
    Assert-Equal '2|0' "$($kinds.Calls.Count)|$($kinds.Warnings.Count)" 'INF files and folders are added without an error'
    Assert-True ($kinds.Calls[0] -match 'wifi\.inf.*audio\.INF' -and $kinds.Calls[0] -notmatch '/Recurse' -and $kinds.Calls[1] -match '\\Net\|/Recurse') 'only the call with folders searches them'
    Assert-True (-not ($kinds.Calls -match '\|\|')) 'no empty argument reaches DISM'
    $kinds = & $drvKinds $true 'WinPE'
    Assert-Equal '4|1' "$($kinds.Calls.Count)|$($kinds.Warnings.Count)" 'the retry of a failed batch adds each file the same way'
    $kinds = & $drvKinds $false '10.0'
    Assert-Equal '3|0' "$($kinds.Calls.Count)|$($kinds.Warnings.Count)" 'a running Windows takes INF files and folders as well'

    # The console shows when a PC last needed each driver and pack.
    Write-TestFile (Join-Path $drvMixed 'Out-of-Box Drivers\Wifi\wifi.inf') "[Version]`n[Manufacturer]`n%M%=M,NTamd64`n[M.NTamd64]`n%D%=I,PCI\VEN_1&DEV_2"
    $drvUsed = & $perfModule { param($s, $o)
        Set-Item function:dism.exe { $global:LASTEXITCODE = 0 }
        $old = ${function:Get-RdtHardwareIds}; Set-Item function:script:Get-RdtHardwareIds { 'PCI\VEN_1&DEV_2' }
        try {
            $v = @{ DEPLOYROOT = $s; OSDisk = $o; OSVersion = 'WinPE'; Make = 'LENOVO'; Model = '21XYCTO1WW'; RdtDriversUsed = '{d0}' }
            foreach ($round in 1, 2) {
                [void](Invoke-RdtInjectDrivers -Context @{ Variables = $v; LogPath = ''; Simulate = $false })
                $summary = New-RdtFinishSummary -Variables $v -Succeeded
                "$($summary.DriversUsed -join ',')|$($summary.DriverPackUsed)"
                $marker = Join-Path $s 'DriverPacks\Lenovo\21XY\DriverPack.txt'
                [void](New-Item -ItemType Directory -Force -Path (Split-Path $marker)); Set-Content -LiteralPath $marker 'Model=21XY'
            }
        } finally { Set-Item function:script:Get-RdtHardwareIds $old }
    } $drvMixed $drvOs
    Assert-Equal '{d0},{d2}|' $drvUsed[0] 'the summary names the drivers that matched, once, with those of an earlier step'
    Assert-Equal '{d0},{d2}|Lenovo\21XY' $drvUsed[1] 'and the driver pack'
    Assert-Equal 0 @((& $perfModule { New-RdtFinishSummary -Variables @{} -Succeeded }).DriversUsed).Count 'no driver, no entry'

    # Batched offline updates split at 16 files and preserve 3010 across chunks.
    $updShare = Join-Path $perfTemp 'updshare'
    $updDir = Join-Path $updShare 'Packages\Bulk'
    $updOs = Join-Path $perfTemp 'updos'
    New-Item -ItemType Directory -Force -Path $updDir, (Join-Path $updOs 'Windows\System32') | Out-Null
    for ($k = 1; $k -le 17; $k++) {
        Write-TestFile (Join-Path $updDir ('kb{0:d2}.cab' -f $k)) 'x'
    }
    Write-TestFile (Join-Path $updShare 'Control\Packages.xml') '<packages><package guid="{b1}" enable="True"><Name>Bulk</Name><Source>Packages\Bulk</Source></package></packages>'
    $updRun = & $perfModule { param($s, $o)
        $calls = [System.Collections.Generic.List[string]]::new()
        function dism.exe {
            $calls.Add((@($args | ForEach-Object { $_ }) -join ' '))
            $global:LASTEXITCODE = if ($calls.Count -eq 1) { 3010 } else { 0 }
        }
        $rc = Invoke-RdtInstallUpdatesOffline -Context @{ Variables = @{ DEPLOYROOT = $s; OSDisk = $o; OSVersion = 'WinPE' }; LogPath = ''; Simulate = $false } 6>$null
        [pscustomobject]@{ Exit = $rc; Calls = @($calls) }
    } $updShare $updOs
    Assert-Equal '3010|2' "$($updRun.Exit)|$($updRun.Calls.Count)" '17 offline updates split into 2 DISM batches and 3010 on batch 1 still runs batch 2'

    # Defender staging paths, opt-outs, and cleanup script restoration lines.
    $paths = @(& $perfModule { Get-RdtDefenderStagingPaths -SystemDrive 'C:\' -TempPath 'C:\Users\Admin\AppData\Local\Temp\' })
    Assert-Contains ($paths -join '|') 'C:\RDT' 'Defender staging paths include RDT'
    Assert-Contains ($paths -join '|') 'C:\MININT' 'Defender staging paths include MININT'
    Assert-Contains ($paths -join '|') 'C:\Users\Admin\AppData\Local\Temp' 'Defender staging paths include system-drive TEMP'
    $optVars = @{ HighPerformancePowerPlan = 'NO'; DefenderStagingExclusions = 'NO' }
    & $perfModule { param($v)
        Set-RdtHighPerformancePowerPlan -Variables $v
        Set-RdtDefenderStagingExclusions -Variables $v
    } $optVars
    Assert-True (-not $optVars.ContainsKey('RdtHighPerformanceApplied')) 'HighPerformancePowerPlan=NO skips power change'
    Assert-True (-not $optVars.ContainsKey('RdtDefenderAddedExclusions')) 'DefenderStagingExclusions=NO skips Defender exclusions'

    # Each Windows gets back its own power plan. powercfg is the stand-in of Rdt.Tests.ps1, reg one of its own.
    $plans = & $perfModule {
        $vars = @{ RdtPreviousPowerScheme = '11111111-2222-3333-4444-555555555555' }
        $phase = 'FullOS'
        function Get-RdtCurrentPhase { $phase }
        Set-RdtHighPerformancePowerPlan -Variables $vars; $vars['RdtPreviousPowerScheme']
        $phase = 'WinPE'
        Set-RdtHighPerformancePowerPlan -Variables $vars; "[$($vars['RdtPreviousPowerScheme'])]"
        $phase = 'FullOS'
        Set-RdtHighPerformancePowerPlan -Variables $vars; $vars['RdtPreviousPowerScheme']
    }
    Assert-Equal '11111111-2222-3333-4444-555555555555|[]|381b4222-f694-41f0-9685-ff5bb260df2e' ($plans -join '|') 'the power plan noted for the end is that of the new Windows, not of Windows PE or the old one'
    $hiveRoot = Join-Path $perfTemp 'hive'
    Write-TestFile (Join-Path $hiveRoot 'Windows\System32\config\SOFTWARE') 'x'
    $animation = & $perfModule { param($root)
        $reg = @{ Value = $null }
        function reg.exe {
            $global:LASTEXITCODE = 0
            switch ($args[0]) {
                'query' { if ($null -eq $reg.Value) { $global:LASTEXITCODE = 1 } else { "    EnableFirstLogonAnimation    REG_DWORD    0x$('{0:x}' -f $reg.Value)" } }
                'add' { $reg.Value = [int]$args[[array]::IndexOf($args, '/d') + 1] }
                'delete' { $reg.Value = $null }
            }
        }
        foreach ($case in @($null, $null), @(1, $null), @(0, $null), @($null, 1)) {
            $reg.Value = $case[0]; $vars = @{}
            Set-RdtOfflineFirstLogonOptimization -TargetRoot $root -Variables $vars
            $during = $reg.Value
            if ($null -ne $case[1]) { $reg.Value = $case[1] }  # somebody else's policy meanwhile
            Restore-RdtFirstLogonAnimation -Variables $vars
            "$during>$($reg.Value)"
        }
    } $hiveRoot
    Assert-Equal '0>|0>1|0>0|0>1' ($animation -join '|') 'the first-logon animation policy is as before at the end, and one that RDT did not set stays'

    $cleanup = & $perfModule {
        Get-RdtCleanupScript -TargetRoot 'C:' -DefenderExclusions @('C:\RDT', 'C:\MININT') -PowerScheme '381b4222-f694-41f0-9685-ff5bb260df2e'
    }
    Assert-Contains $cleanup "Remove-MpPreference -ExclusionPath @('C:\RDT', 'C:\MININT')" 'cleanup script removes tracked Defender exclusions'
    Assert-Contains $cleanup 'powercfg.exe /setactive 381b4222-f694-41f0-9685-ff5bb260df2e' 'cleanup script restores saved power scheme'
    Assert-True ($cleanup.IndexOf('exit 0') -lt $cleanup.IndexOf('Remove-MpPreference')) 'cleanup script checks ownership before restoring settings'

    # RdtStepSeconds accumulates across retries/reboots and Format-RdtTimingBreakdown summarizes buckets.
    $retryRes = & $perfModule {
        $ctx = @{ Variables = @{}; StepStarted = @{} }
        Update-RdtFinishRecord -Context $ctx -Key '1' -Status 'running'
        $ctx.StepStarted['1'] = [Environment]::TickCount64 - 5000
        Update-RdtFinishRecord -Context $ctx -Key '1' -Status 'rebooting'
        $ctx.StepStarted['1'] = [Environment]::TickCount64 - 3000
        Update-RdtFinishRecord -Context $ctx -Key '1' -Status 'done'
        # Second call without running again must not double-count.
        Update-RdtFinishRecord -Context $ctx -Key '1' -Status 'done'
        [string]$ctx.Variables['RdtStepSeconds']
    }
    $retrySec = [int](($retryRes -split '=', 2)[1])
    Assert-True ($retrySec -ge 7 -and $retrySec -le 12) "RdtStepSeconds accumulates across reboot retry (got $retryRes)"

    $breakdown = & $perfModule {
        $steps = @(
            [ordered]@{ Key = '1'; Name = 'Format and Partition Disk'; Group = 'Preinstall' }
            [ordered]@{ Key = '2'; Name = 'Install Operating System'; Group = 'Install' }
            [ordered]@{ Key = '3'; Name = 'Apply Drivers'; Group = 'Postinstall' }
            [ordered]@{ Key = '4'; Name = 'Apply Windows Updates'; Group = 'State Restore' }
            [ordered]@{ Key = '5'; Name = 'Install Applications'; Group = 'State Restore' }
        )
        Format-RdtTimingBreakdown -Steps $steps -StepSeconds '1=3 2=62 3=14 4=20 5=45'
    }
    Assert-Equal 'Partition: 3s | Image Apply: 1m 2s | Drivers: 14s | Updates: 20s | Post-OS / Apps: 45s (Total: 2m 24s)' $breakdown 'timing breakdown classifies Apply Drivers and Apply Windows Updates accurately'

    $byKind = & $perfModule { Format-RdtTimingBreakdown -StepSeconds '1=5 2=300' -Steps @(
            [ordered]@{ Key = '1'; Name = 'Apply Network Settings'; Group = ''; Kind = 'nicconfig' }, [ordered]@{ Key = '2'; Name = 'Windows aufspielen'; Group = ''; Kind = 'apply' }) }
    Assert-Equal 'Image Apply: 5m 0s | Post-OS / Apps: 5s (Total: 5m 5s)' $byKind 'the timing breakdown goes by the kind of a step, whatever its name'

    # Apply skips redundant Clear-RdtTargetDrive only when freshly partitioned NEWCOMPUTER destination is empty.
    $freshLog = Join-Path $perfTemp 'fresh.log'
    $emptyDest = Join-Path $perfTemp 'empty-dest'
    $dirtyDest = Join-Path $perfTemp 'dirty-dest'
    New-Item -ItemType Directory -Force -Path $emptyDest, $dirtyDest | Out-Null
    Write-TestFile (Join-Path $dirtyDest 'sentinel.dll') 'x'
    $freshRes = & $perfModule { param($w, $l, $empty, $dirty)
        $runCase = { param([string]$dest)
            $v = @{ DeploymentType = 'NEWCOMPUTER'; OSDisk = $dest; OSVersion = 'WinPE'; ImageFile = $w; ImageIndex = '1'; RdtFreshlyPartitionedDrive = $dest }
            $counts = @{ Cleared = 0; Asserted = 0 }
            function Get-RdtInstallImageIssues { [pscustomobject]@{ ArchitectureMismatch = $false; Reasons = @() } }
            function Get-RdtApplyImagePlan { [pscustomobject]@{ ImageFile = $w; ImageIndex = '1'; Destination = $dest; BootDrive = ''; Commands = @(); AnswerFile = ''; Unattend = ''; BootManagerCheck = '' } }
            function Assert-RdtImageTarget { $counts.Asserted++ }
            function Clear-RdtTargetDrive { $counts.Cleared++ }
            function Invoke-RdtCommandPlan { 0 }
            function Set-RdtOfflineFirstLogonOptimization { Write-Verbose 'skip offline hive in test' }
            function Get-RdtOemCommands { @() }
            function Invoke-RdtAutopilotProvision { 0 }
            function Invoke-RdtHook { $true }
            $ctx = @{ Variables = $v; LogPath = $l; Phase = 'WinPE'; Simulate = $false }
            $rc = Invoke-RdtNativeStep -Handler 'apply' -Context $ctx
            "$rc|$($counts.Asserted)|$($counts.Cleared)|$($v['RdtFreshlyPartitionedDrive'])"
        }
        "{0};{1}" -f (& $runCase $empty), (& $runCase $dirty)
    } $wimPath $freshLog $emptyDest $dirtyDest
    Assert-Equal '0|1|0|;0|2|1|' $freshRes 'freshly partitioned NEWCOMPUTER skips Clear-RdtTargetDrive when empty and clears when dirty'
} finally {
    Remove-Item -LiteralPath $perfTemp -Recurse -Force -ErrorAction SilentlyContinue
}
