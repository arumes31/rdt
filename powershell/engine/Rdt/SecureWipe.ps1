# Secure wipe of a PC that is being retired, with a certificate on the server. Part of the Rdt module: dot-sourced by Rdt.psm1.
#
# It is no part of a deployment. It runs only from a task sequence that holds nothing else, only in WinPE, and only after
# somebody at this PC typed its serial number or name. That approval is a variable of this process: no rule, machine record,
# sequence or saved state can set it.

$script:RdtWipeApproval = $null

$script:RdtWipeMethods = [ordered]@{
    'nvme-crypto' = @{ Text = 'NVMe sanitize, crypto erase'; Level = 'Purge' }
    'nvme-block'  = @{ Text = 'NVMe sanitize, block erase'; Level = 'Purge' }
    'nvme-format' = @{ Text = 'NVMe erase chosen by the drive'; Level = 'Clear' }
    'ata-erase'   = @{ Text = 'ATA secure erase'; Level = 'Clear' }
    'ata-enhanced' = @{ Text = 'ATA enhanced secure erase'; Level = 'Purge' }
    'overwrite'   = @{ Text = 'Overwritten with zeros'; Level = 'Clear' }
}

function Get-RdtSequenceWipeKind {
    <# 'none', 'wipe' for a sequence of secure wipe steps only, or 'mixed', which never runs. #>
    param([Parameter(Mandatory)][xml]$Sequence)
    $steps = @($Sequence.SelectNodes('//step'))
    $wipes = @($steps | Where-Object { $_.GetAttribute('type') -eq 'RDTSecureWipe' })
    if (-not $wipes.Count) { 'none' } elseif ($wipes.Count -eq $steps.Count) { 'wipe' } else { 'mixed' }
}

function Assert-RdtWipeSequence {
    <# Before any sequence runs: a wipe needs the approval of this session, and never shares a sequence with a deployment. #>
    param([Parameter(Mandatory)][xml]$Sequence, [switch]$Simulate)
    $kind = Get-RdtSequenceWipeKind $Sequence
    if ($kind -eq 'mixed') { throw 'This task sequence mixes a secure wipe with other steps. It does not run. Create a wipe sequence of its own on the page "Wipe certificates".' }
    if ($kind -eq 'wipe' -and -not $Simulate -and -not $script:RdtWipeApproval) { throw 'A secure wipe starts only from its own choice at the PC, never from rules or a machine record. Nothing was erased.' }
}

function Get-RdtWipeWords {
    <# What the technician may type to approve: the serial number or the name of this PC. A PC without either takes the serial number of its first disk. #>
    param([Parameter(Mandatory)]$Variables, [object[]]$Disks)
    $usable = { param($text) $text -and $text.Length -ge 3 -and $text -notmatch '(?i)%|^(default string|to be filled|system serial|none|n/?a|not specified|0+$|x+$)' }
    $words = @(foreach ($name in 'SerialNumber', 'OSDComputerName') { $text = (Get-RdtVariable $Variables $name).Trim(); if (& $usable $text) { $text } })
    if (-not $words.Count) { $words = @($Disks | ForEach-Object { ([string]$_.Serial).Trim() } | Where-Object { & $usable $_ } | Select-Object -First 1) }
    @($words | Select-Object -Unique)
}

function Get-RdtWipeDisks {
    <# Every disk of this PC with its serial number, and why a disk is left alone. #>
    param([Parameter(Mandatory)]$Variables)
    $facts = @(Get-RdtDiskFacts | Where-Object { $null -ne $_.Index })
    if (-not $facts.Count) { throw 'No disk was found. Check that the boot image has the storage driver of this PC.' }
    $owners = Get-RdtDeploymentMediaOwners -DeployRoot (Get-RdtVariable $Variables 'DEPLOYROOT') -ResourceRoot (Get-RdtVariable $Variables 'ResourceRoot') -Disks $facts
    $physical = @{}
    foreach ($disk in Get-CimInstance -Namespace 'root/Microsoft/Windows/Storage' -ClassName MSFT_PhysicalDisk -OperationTimeoutSec 60 -ErrorAction Stop) { $physical[[string]$disk.DeviceId] = $disk }
    foreach ($disk in $facts) {
        $detail = $physical[[string]$disk.Index]
        [pscustomobject]@{
            Index = $disk.Index; Model = $disk.Model.Trim(); Size = [int64]$disk.Size; Identity = [string]$disk.PSObject.Properties['Identity']?.Value
            Serial = ([string]${detail}?.SerialNumber).Trim(' ', '.')
            Bus = switch ([int]${detail}?.BusType) { 17 { 'NVMe' } 11 { 'SATA' } 3 { 'ATA' } 7 { 'USB' } 8 { 'RAID' } 10 { 'SAS' } default { $disk.Bus } }
            Media = switch ([int]${detail}?.MediaType) { 3 { 'HDD' } 4 { 'SSD' } default { '' } }
            Protected = Test-RdtPartitionTarget -DiskIndex $disk.Index -Disks $facts -MediaOwners $owners
        }
    }
}

function Get-RdtWipePlan {
    <# The ways to erase each disk, best first. Overwriting works everywhere and is the last. #>
    param([object[]]$Disks)
    foreach ($disk in $Disks) {
        $ways = @(switch ($disk.Bus) { 'NVMe' { 'nvme-crypto', 'nvme-block', 'nvme-format' } { $_ -in 'SATA', 'ATA' } { 'ata-erase' } }; 'overwrite')
        $size = [int64]$disk.Size
        if (-not $disk.Protected -and $size -lt 1MB) { $disk.Protected = 'its size is unknown' }
        [pscustomobject]@{ Disk = $disk; Ways = @(if (-not $disk.Protected) { $ways }); Skip = [string]$disk.Protected }
    }
}

function Get-RdtWipeOperations {
    <# The real disk. Tests put files in its place. #>
    param([Parameter(Mandatory)][hashtable]$Context)
    Initialize-RdtWipeApi
    # No closures: they would lose the functions of this module.
    @{
        Context = $Context
        Size  = { param($Disk) [RdtWipeApi]::Length($Disk.Index) }
        Empty = { param($Disk, $Context)
            $script = New-TemporaryFile
            try {
                Set-Content -LiteralPath $script -Encoding ascii -Value "SELECT DISK $($Disk.Index)", 'ATTRIBUTES DISK CLEAR READONLY', 'ONLINE DISK NOERR', 'CLEAN', 'EXIT'
                $exit = Invoke-RdtCommandPlan -Commands @(New-RdtCommand 'diskpart.exe' @('/s', $script.FullName) 'remove the partitions') -Context $Context -StepName 'Secure wipe'
                if ($exit) { throw "DiskPart could not remove the partitions (exit $exit)" }
            } finally { Remove-Item -LiteralPath $script -Force -ErrorAction SilentlyContinue }
        }
        Open  = { param($Disk)
            # After an erase the disk can take a while to answer again.
            for ($try = 1; ; $try++) { try { return [RdtWipeApi]::Open($Disk.Index) } catch { if ($try -ge 30) { throw }; Start-Sleep -Seconds 2 } }
        }
        Erase = { param($Disk, $Way)
            switch ($Way) {
                'nvme-crypto' { $Way; [RdtWipeApi]::Sanitize($Disk.Index, 2, 3600) }
                'nvme-block' { $Way; [RdtWipeApi]::Sanitize($Disk.Index, 1, 3600) }
                'nvme-format' { $Way; [RdtWipeApi]::Sanitize($Disk.Index, 0, 3600) }
                'ata-erase' { $strong = $false; $why = [RdtWipeApi]::AtaErase($Disk.Index, [ref]$strong); $(if ($strong) { 'ata-enhanced' } else { $Way }); $why }
            }
        }
    }
}

function Invoke-RdtDiskWipe {
    <# Erase one disk with the first way that works and is proven by samples. Returns its line of the certificate. #>
    param([Parameter(Mandatory)]$Plan, [Parameter(Mandatory)][hashtable]$Operations, [string]$LogPath, [scriptblock]$OnPercent = {}, [int]$Samples = 256)
    $disk = $Plan.Disk
    $line = [ordered]@{ Index = $disk.Index; Model = $disk.Model; Serial = $disk.Serial; Size = $disk.Size; Bus = $disk.Bus; Media = $disk.Media
        Method = ''; Level = ''; Samples = 0; Result = 'failed'; Note = ''; Started = [datetime]::UtcNow.ToString('u'); Finished = '' }
    $tried = [Collections.Generic.List[string]]::new()
    if ($Plan.Skip) { $line.Result = 'not erased'; $line.Note = $Plan.Skip; return $line }
    try {
        & $Operations.Empty $disk $Operations['Context']
        $size = if ($Operations['Size']) { [int64](& $Operations.Size $disk) } else { $disk.Size }
        if ($size -lt 1MB) { throw 'The disk does not tell its size' }
        $line.Size = $size
        $places = [RdtWipeApi]::Places($size, $Samples)
        foreach ($way in $Plan.Ways) {
            $about = $script:RdtWipeMethods[$way].Text
            Write-RdtLog -Message "secure wipe: disk $($disk.Index): $about" -Path $LogPath
            $stream = & $Operations.Open $disk
            try { $mark = [RdtWipeApi]::Mark($stream, $places) } finally { $stream.Dispose() }
            $done = $way; $why = ''
            if ($way -eq 'overwrite') {
                $stream = & $Operations.Open $disk
                try { [RdtWipeApi]::Overwrite($stream, $size, [Action[int]]$OnPercent) } finally { $stream.Dispose() }
            } else { $done, $why = & $Operations.Erase $disk $way }
            if (-not $why) {
                $stream = & $Operations.Open $disk
                try { $left = [RdtWipeApi]::Left($stream, $places, $mark, ($way -eq 'overwrite')) } finally { $stream.Dispose() }
                if ($left) { $why = "$left of $($places.Count) samples still show old data" }
            }
            if (-not $why) {
                $line.Method = $script:RdtWipeMethods[$done].Text; $line.Level = $script:RdtWipeMethods[$done].Level
                $line.Samples = $places.Count; $line.Result = 'erased'
                break
            }
            $tried.Add("$($script:RdtWipeMethods[$done].Text): $why")
            Write-RdtLog -Level WARN -Message "secure wipe: disk $($disk.Index): $about did not work: $why" -Path $LogPath
        }
        if ($line.Result -eq 'erased' -and $line.Method -eq $script:RdtWipeMethods['overwrite'].Text -and $disk.Media -ne 'HDD') { $tried.Add('Overwriting does not reach the spare areas of flash memory') }
    } catch {
        $tried.Add($_.Exception.Message)
        Write-RdtLog -Level ERROR -Message "secure wipe: disk $($disk.Index): $($_.Exception.Message)" -Path $LogPath
    }
    $line.Note = $tried -join '. '
    $line.Finished = [datetime]::UtcNow.ToString('u')
    $line
}

function Send-RdtWipeRecord {
    <# The certificate, first as 'started' and then with its result. By way of the site agent where there is one, which keeps it while the master is silent. #>
    param([Parameter(Mandatory)]$Variables, [Parameter(Mandatory)]$Record, [string]$LogPath, [int]$Attempts = 6)
    $site = Get-RdtSiteAgent (Get-RdtVariable $Variables 'DEPLOYROOT')
    if (-not $site) { $null = Invoke-RdtServerRequest -Variables $Variables -Purpose 'wipe' -Path '/events/wipe' -What 'Wipe certificates' -LogPath $LogPath -Attempts $Attempts -Body @{ record = $Record }; return }
    $answer = Send-RdtSiteReport -Site $site -Kind 'wipe' -TimeoutSeconds 60 -Body @{ uniqueID = Get-RdtVariable $Variables 'LTIGUID'; record = $Record }
    if ($answer.Status -notin 200, 202) { throw "The rdt-anywhere agent did not take the certificate: $(if ($answer.Error) { $answer.Error } else { [string]$answer.Body?.error })" }
}

function Invoke-RdtSecureWipe {
    <# The step RDTSecureWipe: erase the approved disks and write the certificate to the server. #>
    param([Parameter(Mandatory)][hashtable]$Context, [hashtable]$Operations)
    $v = $Context.Variables
    if ($Context.Simulate) { Write-RdtLog -Message 'secure wipe: would erase every internal disk. A simulation touches none.' -Path $Context.LogPath; return 0 }
    $approval = $script:RdtWipeApproval
    # One approval, one run.
    $script:RdtWipeApproval = $null
    Assert-RdtWipeSequence -Sequence $Context.SequenceDoc -Simulate
    if (-not $approval) { throw 'A secure wipe needs the approval of somebody at this PC. Nothing was erased.' }
    if ((Get-RdtCurrentPhase) -ne 'WinPE') { throw 'A secure wipe runs only in WinPE. Nothing was erased.' }
    $plan = @(Get-RdtWipePlan -Disks @(Get-RdtWipeDisks -Variables $v))
    $now = @($plan | Where-Object { -not $_.Skip } | ForEach-Object { $_.Disk.Identity }) -join "`n"
    if ($now -cne $approval.Disks -or -not $now) { throw 'The disks of this PC changed since the approval. Start the wipe again. Nothing was erased.' }
    if (-not $Operations) { $Operations = Get-RdtWipeOperations -Context $Context }
    $record = [ordered]@{
        id = $approval.Id; result = 'started'; started = [datetime]::UtcNow.ToString('u'); finished = ''
        technician = $approval.Technician; confirmed = $approval.Typed; engine = $script:RdtVersion
        computer = [ordered]@{ Name = Get-RdtVariable $v 'OSDComputerName'; SerialNumber = Get-RdtVariable $v 'SerialNumber'; UUID = Get-RdtVariable $v 'UUID'
            Make = Get-RdtVariable $v 'Make'; Model = Get-RdtVariable $v 'Model'; AssetTag = Get-RdtVariable $v 'AssetTag' }
        disks = @()
    }
    # Before anything is lost: without a server there would be no certificate.
    try { Send-RdtWipeRecord -Variables $v -Record $record -LogPath $Context.LogPath } catch { throw "$($_.Exception.Message) Nothing was erased." }
    for ($i = 0; $i -lt $plan.Count; $i++) {
        $from = [int](100 * $i / $plan.Count); $share = 100 / $plan.Count
        Write-RdtProgress -Context $Context -StepPercent $from
        $line = Invoke-RdtDiskWipe -Plan $plan[$i] -Operations $Operations -LogPath $Context.LogPath -OnPercent { param($percent) Write-RdtProgress -Context $Context -StepPercent ([int]($from + $share * $percent / 100)) }
        $record.disks += $line
        Write-RdtLog -Level $(if ($line.Result -eq 'erased') { 'INFO' } else { 'WARN' }) -Path $Context.LogPath -Message "secure wipe: disk $($line.Index) $($line.Model), serial number $($line.Serial): $($line.Result)$(if ($line.Method) { ", $($line.Method), $($line.Samples) samples read" })$(if ($line.Note) { ". $($line.Note)" })"
    }
    $failed = @($record.disks | Where-Object Result -EQ 'failed')
    $record.result = if ($failed.Count) { 'failed' } else { 'erased' }
    $record.finished = [datetime]::UtcNow.ToString('u')
    try { Send-RdtWipeRecord -Variables $v -Record $record -LogPath $Context.LogPath -Attempts 60 }
    catch {
        $file = Join-Path (Split-Path -Parent $Context.LogPath) "RDT-wipe-$($record.id).json"
        Set-Content -LiteralPath $file -Encoding utf8 -Value (ConvertTo-Json -InputObject $record -Depth 5)
        Write-RdtLog -Level ERROR -Path $Context.LogPath -Message "secure wipe: the disks are done, but the certificate did not reach the server: $($_.Exception.Message) Copy $file to a USB stick before this PC restarts."
        return 1
    }
    if ($failed.Count) { Write-RdtLog -Level ERROR -Path $Context.LogPath -Message "secure wipe: $($failed.Count) disk(s) could not be erased. Destroy them physically."; return 1 }
    Write-RdtLog -Path $Context.LogPath -Message "secure wipe: done, certificate $($record.id) is on the server"
    0
}
