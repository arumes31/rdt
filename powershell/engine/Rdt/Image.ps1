# OS image apply/capture, WinPE staging, sysprep and OEM copy. Part of the Rdt module: dot-sourced by Rdt.psm1.

function Find-RdtOsImage {
    param($Variables)

    $deployRoot = Get-RdtVariable $Variables 'DEPLOYROOT'
    $image = ''
    $index = Get-RdtVariable $Variables 'ImageIndex'
    $guid = Get-RdtVariable $Variables 'OSGUID'

    if ($guid -and $deployRoot) {
        $catalog = Join-Path $deployRoot 'Control\OperatingSystems.xml'
        if (-not (Test-Path -LiteralPath $catalog)) {
            throw "OSGUID is set but $catalog does not exist"
        }
        $doc = [System.Xml.XmlDocument]::new()
        $doc.Load($catalog)
        $node = $null
        foreach ($element in @($doc.SelectNodes('//*[@guid]'))) {
            if ($element.GetAttribute('guid') -ieq $guid) {
                $node = $element
                break
            }
        }
        if ($null -eq $node) {
            throw "OSGUID $guid not found in $catalog"
        }
        $image = [string]$node.SelectSingleNode('ImageFile').InnerText
        if (-not $index) {
            $catalogIndex = $node.SelectSingleNode('ImageIndex')
            if ($null -ne $catalogIndex -and $catalogIndex.InnerText) {
                $index = [string]$catalogIndex.InnerText
            }
        }
    }

    if (-not $image) { $image = Get-RdtVariable $Variables 'ImageFile' }
    if (-not $image) { $image = Get-RdtVariable $Variables 'ImagePath' }
    if (-not $image) {
        throw 'no OS image: set OSGUID (with Control\OperatingSystems.xml) or ImageFile/ImagePath'
    }
    if (-not $index) { $index = '1' }

    if ($image.StartsWith('.\')) {
        $relative = $image.Substring(2)
        if (-not $deployRoot) { throw "relative ImageFile '$image' needs DEPLOYROOT" }
        $image = Join-Path $deployRoot $relative
    } elseif (-not [System.IO.Path]::IsPathRooted($image) -and $deployRoot) {
        $image = Join-Path $deployRoot $image
    }

    [pscustomobject]@{ ImageFile = $image; ImageIndex = $index }
}

function ConvertFrom-RdtDismImageInfo {
    <# Parse `dism.exe /English /Get-ImageInfo` output into edition entries (Index, Name, Description). #>
    param([string[]]$Lines)
    $editions = [System.Collections.Generic.List[object]]::new()
    $cur = $null
    foreach ($line in @($Lines)) {
        if ($line -match '^\s*Index\s*:\s*(\d+)\s*$') {
            if ($cur) { $editions.Add([pscustomobject]$cur) }
            $cur = [ordered]@{ Index = $Matches[1]; Name = ''; Description = '' }
        } elseif ($cur -and $line -match '^\s*Name\s*:\s*(.+?)\s*$') {
            $cur.Name = $Matches[1]
        } elseif ($cur -and $line -match '^\s*Description\s*:\s*(.+?)\s*$') {
            $cur.Description = $Matches[1]
        }
    }
    if ($cur) { $editions.Add([pscustomobject]$cur) }
    return @($editions)
}

function Get-RdtWimXmlDocument {
    <# Read the embedded UTF-16 XML metadata straight from a WIM/ESD header without invoking DISM.
       A site agent has it as a file of its own until the image itself is there. #>
    param([string]$Path)
    if (-not $Path) { return $null }
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        $side = "$Path.rdt-image.xml"
        if (-not (Test-Path -LiteralPath $side -PathType Leaf)) { return $null }
        try { return [xml](Get-Content -LiteralPath $side -Raw -Encoding utf8 -ErrorAction Stop) }
        catch { Write-Verbose "image metadata ${side}: $($_.Exception.Message)"; return $null }
    }
    try {
        $fs = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
        try {
            $hdr = [byte[]]::new(96)
            if ($fs.Read($hdr, 0, 96) -ne 96 -or [Text.Encoding]::ASCII.GetString($hdr, 0, 8) -ne "MSWIM`0`0`0") {
                return $null
            }
            $xmlSize = [BitConverter]::ToUInt64($hdr, 72) -band 0x00FFFFFFFFFFFFFFul
            $xmlOff = [BitConverter]::ToUInt64($hdr, 80)
            if ($xmlSize -lt 2 -or $xmlSize -gt 16MB) { return $null }
            $null = $fs.Seek([int64]$xmlOff, [IO.SeekOrigin]::Begin)
            $raw = [byte[]]::new([int]$xmlSize)
            $read = 0
            while ($read -lt $raw.Length) {
                $n = $fs.Read($raw, $read, $raw.Length - $read)
                if ($n -le 0) { break }
                $read += $n
            }
            if ($read -ne $raw.Length) { return $null }
            return [xml]([Text.Encoding]::Unicode.GetString($raw).TrimStart([char]0xFEFF))
        } finally { $fs.Dispose() }
    } catch {
        Write-Verbose "WIM header read failed for ${Path}: $($_.Exception.Message)"
        return $null
    }
}

function Get-RdtWimImageEditions {
    <# List editions in a WIM/ESD image (cached per path): reads WIM header XML directly, falling back to DISM. #>
    param([string]$Path, [hashtable]$Cache)
    if (-not $Path) { return @() }
    if ($Cache -and $Cache.ContainsKey($Path)) { return @($Cache[$Path]) }
    $editions = [System.Collections.Generic.List[object]]::new()
    if (Test-RdtImageFile $Path) {
        $doc = Get-RdtWimXmlDocument -Path $Path
        if ($doc) {
            foreach ($node in @($doc.SelectNodes('/WIM/IMAGE'))) {
                $idx = $node.GetAttribute('INDEX')
                if (-not $idx) { continue }
                $display = [string]$node.SelectSingleNode('DISPLAYNAME')?.InnerText
                $name = if ($display) { $display } else { [string]$node.SelectSingleNode('NAME')?.InnerText }
                $desc = [string]$node.SelectSingleNode('DESCRIPTION')?.InnerText
                $editions.Add([pscustomobject]@{ Index = $idx; Name = $name; Description = $desc })
            }
        }
        if (-not $editions.Count -and $IsWindows -and (Get-Command dism.exe -ErrorAction SilentlyContinue)) {
            try {
                $output = @(& dism.exe /English /Get-ImageInfo "/ImageFile:$Path" 2>&1)
                if ($LASTEXITCODE -eq 0) {
                    foreach ($ed in @(ConvertFrom-RdtDismImageInfo -Lines $output)) { $editions.Add($ed) }
                }
            } catch { Write-Verbose "DISM Get-ImageInfo failed for ${Path}: $($_.Exception.Message)" }
        }
    }
    $result = @($editions)
    if ($null -ne $Cache) { $Cache[$Path] = $result }
    return $result
}

function Get-RdtApplyImagePlan {
    <#
        DISM /Apply-Image plan plus the boot-sector/BCD commands the legacy format's
        LTIApply performs after applying a full OS image.
    #>
    param($Variables, [switch]$WinPE, [switch]$ResolveRefreshBoot)

    $source = Find-RdtOsImage -Variables $Variables
    $destination = Get-RdtVariable $Variables 'OSDisk'
    if (-not $destination) { $destination = Get-RdtVariable $Variables 'DestinationOSDriveLetter' }
    if (-not $destination) { $destination = Get-RdtVariable $Variables 'DestinationDrive' }
    if (-not $destination) { $destination = 'C:' }
    if ($destination -notmatch '^[A-Za-z]:' -or ($WinPE -and $destination -notmatch '\A[A-Za-z]:\\?\z')) {
        throw "invalid destination drive '$destination' (expected a drive letter)"
    }
    $drive = $destination.Substring(0, 2).ToUpperInvariant()
    $applyDir = "$drive\"

    $commands = [System.Collections.Generic.List[object]]::new()
    [void]$commands.Add([pscustomobject]@{
        Program     = 'dism.exe'
        Arguments   = @('/Apply-Image', "/ImageFile:$($source.ImageFile)",
            "/Index:$($source.ImageIndex)", "/ApplyDir:$drive")
        Description = 'apply OS image'
    })

    $isUefi = (Get-RdtVariable $Variables 'IsUEFI') -ieq 'TRUE'
    # A refresh reuses the EFI partition without running the partition step.
    $boot = Get-RdtVariable $Variables 'BootPartitionDrive'
    if ($WinPE) {
        if (-not $boot -and $isUefi) {
            if ((Get-RdtVariable $Variables 'DeploymentType') -ine 'REFRESH') {
                throw 'WinPE requires an explicitly assigned EFI system partition drive.'
            }
            if ($ResolveRefreshBoot) { $boot = Resolve-RdtRefreshBootDrive -Variables $Variables -WindowsDrive $drive }
        }
        if (-not $boot -and -not $isUefi) {
            # A refresh keeps its BIOS system partition, which can be System Reserved rather than Windows.
            $boot = if ($ResolveRefreshBoot -and (Get-RdtVariable $Variables 'DeploymentType') -ieq 'REFRESH') {
                Resolve-RdtBiosSystemDrive -WindowsDrive $drive
            } else { $drive }
        }
        if ($boot -and $boot -notmatch '\A[A-Za-z]:\\?\z') { throw "Invalid boot partition drive '$boot'." }
    }
    $system = if ($boot) { $boot.Substring(0, 2).ToUpperInvariant() } else { '' }

    if (-not $isUefi) {
        [void]$commands.Add([pscustomobject]@{
            Program     = 'bootsect.exe'
            Arguments   = @('/nt60', $(if ($system) { $system } else { $drive }))
            Description = 'update BIOS boot sector'
        })
    }
    $bcdboot = @("$drive\Windows", '/f', $(if ($isUefi) { 'UEFI' } else { 'BIOS' }))
    if ($system) { $bcdboot += @('/s', $system) }
    # SecureBootCA=2023: firmware that trusts only Windows UEFI CA 2023 needs the EFI_EX boot manager.
    $bootManagerCheck = ''
    if ($isUefi -and (Get-RdtVariable $Variables 'SecureBootCA') -eq '2023') {
        $bcdboot += '/bootex'
        if ($system) { $bootManagerCheck = "$system\EFI\Microsoft\Boot\bootmgfw.efi" }
    }
    [void]$commands.Add([pscustomobject]@{
        Program     = 'bcdboot.exe'
        Arguments   = $bcdboot
        Description = 'create boot entries'
    })
    if ($system) {
        $bcd = if ($isUefi) { "$system\EFI\Microsoft\Boot\bcd" } else { "$system\boot\bcd" }
        [void]$commands.Add([pscustomobject]@{
            Program     = 'bcdedit.exe'
            Arguments   = @('/store', $bcd, '/timeout', '0')
            Description = 'set boot menu timeout'
        })
    }

    # LTIApply ApplyUnattend: the answer file ZTIConfigure prepared goes to
    # Panther so Windows Setup runs specialize/oobeSystem unattended.
    # shortcut: no `dism /Apply-Unattend` (offlineServicing pass); add it when
    # answer files carry offline drivers or packages.
    $answer = [string](Get-RdtVariable $Variables 'OSDAnswerFilePath')
    [pscustomobject]@{
        ImageFile   = $source.ImageFile
        ImageIndex  = $source.ImageIndex
        Destination = $applyDir
        BootDrive   = $system
        Commands    = @($commands)
        AnswerFile  = $(if ($answer -match '\.xml$') { $answer } else { '' })
        Unattend    = "$drive\Windows\Panther\Unattend.xml"
        BootManagerCheck = $bootManagerCheck
    }
}

function Copy-RdtPrivateAnswerFile {
    param([string]$Source, [string]$Destination)
    $stage = "$Destination.$([guid]::NewGuid()).tmp"
    try {
        [IO.File]::Open($stage, 'CreateNew', 'Write', 'None').Dispose()
        & icacls.exe $stage /inheritance:r /grant:r '*S-1-5-18:F' '*S-1-5-32-544:F' *> $null
        if ($LASTEXITCODE) { throw 'Cannot restrict access to the staged answer file.' }
        [IO.File]::WriteAllBytes($stage, [IO.File]::ReadAllBytes($Source))
        [IO.File]::Move($stage, $Destination, $true)
    } finally { [IO.File]::Delete($stage) }
}

function Set-RdtCaptureMode {
    # Recognize the guided six-step tail, including sequences saved by older editors.
    param([xml]$Sequence, $Variables)
    $steps = $Sequence.SelectNodes('/sequence/step')
    if ($steps.Count -lt 6 -or $steps[-6].GetAttribute('name') -ne 'Prepare to capture' -or
        $steps[-1].GetAttribute('name') -ne 'Capture image') { return }
    $mode = Get-RdtVariable $Variables 'DoCapture' 'YES'
    if ($mode -notin 'YES', 'PREPARE', 'SYSPREP', 'NO') { throw "Unknown DoCapture choice '$mode'" }
    if ($mode -eq 'YES') {
        # Reject an unusable capture destination before partitioning or generalizing Windows.
        $preview = Get-RdtPreflightStepInputs $Variables $steps[-1] -Replaceable 'Backup*', 'Capture*', 'ComputerName'
        if (-not $preview) { return }
        $preview['OSDisk'] = 'C:'
        $null = Get-RdtCaptureImagePlan -Variables $preview
        return
    }
    foreach ($index in -5..-1) { $steps[$index].SetAttribute('disable', 'true') }
    if ($mode -eq 'NO') { $steps[-6].SetAttribute('disable', 'true') }
}

function Get-RdtCaptureImagePlan {
    param($Variables)

    $destination = Get-RdtVariable $Variables 'OSDisk'
    if (-not $destination) { $destination = Get-RdtVariable $Variables 'DestinationOSDriveLetter' }
    if (-not $destination) { $destination = 'C:' }
    if ($destination -notmatch '^[A-Za-z]:') {
        throw "invalid capture drive '$destination'"
    }
    $drive = $destination.Substring(0, 2).ToUpperInvariant()

    $file = Get-RdtVariable $Variables 'BackupFile'
    if (-not $file) { $file = Get-RdtVariable $Variables 'CaptureFile' }
    if (-not $file) {
        $computer = Get-RdtVariable $Variables 'COMPUTERNAME' ([Environment]::MachineName)
        $file = "$computer.wim"
    }
    if (-not [System.IO.Path]::IsPathRooted($file)) {
        $store = Get-RdtVariable $Variables 'BackupShare'
        if (-not $store) { $store = Get-RdtVariable $Variables 'CaptureShare' }
        if (-not $store) { throw 'Capture needs BackupShare or an absolute BackupFile.' }
        # ZTIBackup: BackupShare\BackupDir\BackupFile (the wizard asks for the folder).
        $dir = Get-RdtVariable $Variables 'BackupDir'
        if ($dir) { $store = Join-Path $store $dir }
        $file = Join-Path $store $file
    }

    if (-not [IO.Path]::IsPathFullyQualified($file) -or $file -match '^X:') { throw 'Capture needs a durable destination outside WinPE.' }
    $name = Get-RdtVariable $Variables 'ImageName'
    if (-not $name) {
        $computer = Get-RdtVariable $Variables 'COMPUTERNAME' ([Environment]::MachineName)
        $name = "$computer $($drive.Substring(0, 1)) Drive"
    }

    $arguments = [System.Collections.Generic.List[string]]::new()
    foreach ($arg in @('/Capture-Image', "/CaptureDir:$drive\", "/ImageFile:$file",
            "/Name:$name", '/Compress:max')) {
        [void]$arguments.Add($arg)
    }

    $wimscript = Get-RdtVariable $Variables 'WimscriptPath'
    if (-not $wimscript) {
        $deployRoot = Get-RdtVariable $Variables 'DEPLOYROOT'
        $architecture = Get-RdtVariable $Variables 'Architecture'
        if ($deployRoot -and $architecture) {
            $wimscript = Join-Path $deployRoot "Tools\$architecture\wimscript.ini"
        }
    }
    if ($wimscript) { [void]$arguments.Add("/ConfigFile:$wimscript") }
    $scratch = Get-RdtVariable $Variables 'ScratchDir'
    if ($scratch) { [void]$arguments.Add("/ScratchDir:$scratch") }

    [pscustomobject]@{
        ImageFile = $file
        CaptureDir = "$drive\"
        Commands  = @([pscustomobject]@{
            Program     = 'dism.exe'
            Arguments   = @($arguments)
            Description = 'capture OS image'
        })
    }
}

function Get-RdtBootPEPlan {
    <#
        .SYNOPSIS
            Pure planner for LTIApply.wsf /PE [/STAGE] [/BCD].
        .DESCRIPTION
            Stages LiteTouchPE_<arch>.wim plus boot files onto the boot drive
            (skipped with -BcdOnly) and, unless -Stage, adds a ramdisk WinPE
            entry to the BCD store and makes it the one-time boot. A refresh
            uses this to reboot from the full OS into WinPE.
    #>
    param(
        [Parameter(Mandatory)]$Variables,
        [Parameter(Mandatory)][string]$BootDrive,
        [switch]$Stage,
        [switch]$BcdOnly,
        [bool]$HasRamdiskOptions = $false,
        # UEFI boot drives have no bootmgr; takeown would exit 1 there.
        [bool]$BootmgrExists = $false,
        # A UEFI full OS has no \boot on its system drive (the ESP has no letter).
        [bool]$BootDirExists = $true,
        [bool]$SourceBootmgrExists = $true
    )

    $arch = Get-RdtVariable $Variables 'ImageProcessor' (Get-RdtVariable $Variables 'Architecture' 'X64')
    $deployRoot = Get-RdtVariable $Variables 'DEPLOYROOT'
    $uefi = (Get-RdtVariable $Variables 'IsUEFI') -ieq 'TRUE'
    $bd = $BootDrive.TrimEnd('\')
    $bootSrc = Join-Path $deployRoot "Boot\$arch"
    $commands = [System.Collections.Generic.List[object]]::new()

    if (-not $BcdOnly) {
        $wim = Join-Path $deployRoot "Boot\LiteTouchPE_$arch.wim"
        if ($SourceBootmgrExists) {
            if ($BootmgrExists) {
                $commands.Add((New-RdtCommand 'takeown.exe' @('/F', "$bd\bootmgr") 'take ownership of bootmgr'))
                $commands.Add((New-RdtCommand 'cmd.exe' @('/c', 'attrib', "$bd\bootmgr", '-H', '-S', '-R') 'clear bootmgr attributes'))
            }
            $commands.Add((New-RdtCommand 'cmd.exe' @('/c', 'copy', '/y', "$bootSrc\bootmgr", "$bd\") 'copy bootmgr'))
        }
        $commands.Add((New-RdtCommand 'cmd.exe' @('/c', 'if not exist', "$bd\sources", 'mkdir', "$bd\sources") 'create sources'))
        # shortcut: no wdsmcast multicast copy, plain file copy only; add when multicast lands.
        $commands.Add((New-RdtCommand 'cmd.exe' @('/c', 'copy', '/y', $wim, "$bd\sources\boot.wim") 'copy boot.wim'))
        if ($uefi) {
            foreach ($d in 'efi', 'Boot') {
                $commands.Add((New-RdtCommand 'robocopy.exe' @('/mir', '/ndl', '/njs', '/njh', "$bootSrc\$d", "$bd\$d", '/xf', 'BCD*') "mirror $d"))
            }
            $commands.Add((New-RdtCommand 'robocopy.exe' @('/e', '/ndl', '/njs', '/njh', "$bd\efi\boot", "$bd\efi\Microsoft\boot", '/xf', 'BCD*') 'copy efi\boot'))
            $efi = switch ($arch.ToUpperInvariant()) { 'ARM64' { 'bootaa64.efi' } 'X64' { 'bootx64.efi' } default { 'bootia32.efi' } }
            $commands.Add((New-RdtCommand 'cmd.exe' @('/c', 'copy', '/y', "$bd\efi\boot\$efi", "$bd\EFI\Microsoft\Boot\BootMgFW.efi") 'copy boot manager'))
        } else {
            foreach ($d in 'boot', 'boot\fonts') {
                # /xc /xn /xo: copy only files not already on the target.
                $commands.Add((New-RdtCommand 'robocopy.exe' @("$bootSrc\$d", "$bd\$d", '/xc', '/xn', '/xo', '/ndl', '/njs', '/njh') "copy $d"))
            }
        }
    }

    if (-not $Stage) {
        $store = @()
        if ((Get-RdtVariable $Variables 'OSVersion') -eq 'WinPE' -and $uefi) {
            $store = @('/store', "$bd\efi\microsoft\boot\bcd")
        }
        $g = '{d22e7e91-9ee7-46eb-89d7-c5859e4302f0}'
        $bcd = { param([string[]]$a, [string]$why) New-RdtCommand 'bcdedit.exe' (@($store) + $a) $why }
        if (-not $BootDirExists) {
            $commands.Add((New-RdtCommand 'cmd.exe' @('/c', 'if not exist', "$bd\boot", 'mkdir', "$bd\boot") 'create boot folder for the BCD backup'))
        }
        $commands.Add((& $bcd @('/export', "$bd\boot\bcd.save") 'back up BCD'))
        # A previous attempt may have left the entry; delete it without failing the step.
        $commands.Add((New-RdtCommand 'cmd.exe' (@('/c', 'bcdedit') + $store + @('/delete', $g, '/cleanup', '>nul', '2>&1', '&', 'exit', '/b', '0')) 'remove stale WinPE entry'))
        $commands.Add((& $bcd @('/create', $g, '/d', 'Microsoft Deployment WinPE', '/application', 'OSLOADER') 'create WinPE entry'))
        # legacy checks {ramdiskoptions} in the system store even for a PE store; we check the target store.
        if (-not $HasRamdiskOptions) {
            $commands.Add((& $bcd @('/create', '{ramdiskoptions}', '/d', 'Ramdisk Device Options') 'create ramdisk options'))
            $commands.Add((& $bcd @('/set', '{ramdiskoptions}', 'ramdisksdidevice', "partition=$bd") 'ramdisk sdi device'))
            $commands.Add((& $bcd @('/set', '{ramdiskoptions}', 'ramdisksdipath', '\Boot\boot.sdi') 'ramdisk sdi path'))
        }
        $dev = "ramdisk=[$bd]\sources\boot.wim,{ramdiskoptions}"
        $loader = if ($uefi) { '\windows\system32\boot\winload.efi' } else { '\windows\system32\boot\winload.exe' }
        foreach ($pair in @(@('device', $dev), @('osdevice', $dev), @('path', $loader), @('systemroot', '\windows'),
                @('detecthal', 'yes'), @('winpe', 'yes'))) {
            $commands.Add((& $bcd @('/set', $g, $pair[0], $pair[1]) "set $($pair[0])"))
        }
        $commands.Add((& $bcd @('/timeout', '0') 'timeout'))
        $commands.Add((& $bcd @('/displayorder', $g, '/addfirst') 'display order'))
        $commands.Add((& $bcd @('/bootsequence', $g) 'one-time boot'))
        $commands.Add((& $bcd @('/default', $g) 'default'))
    }

    [pscustomobject]@{ BootDrive = $bd; Commands = $commands.ToArray() }
}

function Invoke-RdtBootPE {
    param([Parameter(Mandatory)][hashtable]$Context, [switch]$Stage, [switch]$BcdOnly)

    $vars = $Context.Variables
    $arch = Get-RdtVariable $vars 'ImageProcessor' (Get-RdtVariable $vars 'Architecture' 'X64')
    $deployRoot = Get-RdtVariable $vars 'DEPLOYROOT'
    $bootDrive = Get-RdtVariable $vars 'BootDrive'
    if (-not $bootDrive -and $IsWindows -and -not $Context.Simulate) {
        # shortcut: active/system partition with a letter, else SystemDrive; legacy also maps hidden partitions.
        $part = Get-Partition -ErrorAction SilentlyContinue |
            Where-Object { ($_.IsActive -or $_.IsSystem) -and $_.DriveLetter } | Select-Object -First 1
        if ($part) { $bootDrive = "$($part.DriveLetter):" }
    }
    if (-not $bootDrive) { $bootDrive = if ($env:SystemDrive) { $env:SystemDrive } else { 'C:' } }

    if (-not $BcdOnly -and -not $Context.Simulate -and
        -not (Test-Path -LiteralPath (Join-Path $deployRoot "Boot\LiteTouchPE_$arch.wim"))) {
        Write-RdtLog -Message "boot PE: LiteTouchPE_$arch.wim not found under $deployRoot\Boot" -Level ERROR -Path $Context.LogPath
        return 5610
    }
    $hasRamdisk = $false
    if (-not $Context.Simulate) {
        $storeArgs = @()
        $peStore = Join-Path $bootDrive 'efi\microsoft\boot\bcd'
        if ((Get-RdtVariable $vars 'OSVersion') -eq 'WinPE' -and (Get-RdtVariable $vars 'IsUEFI') -ieq 'TRUE') {
            if (-not (Test-Path -LiteralPath $peStore)) {
                New-Item -ItemType Directory -Path (Split-Path -Parent $peStore) -Force | Out-Null
                Copy-Item -LiteralPath (Join-Path $deployRoot "Boot\$arch\EFI\Microsoft\Boot\BCD") -Destination $peStore -Force
            }
            $storeArgs = @('/store', $peStore)
        }
        & bcdedit.exe @storeArgs /enum '{ramdiskoptions}' *> $null
        $hasRamdisk = $LASTEXITCODE -eq 0
    }
    $plan = Get-RdtBootPEPlan -Variables $vars -BootDrive $bootDrive -Stage:$Stage -BcdOnly:$BcdOnly -HasRamdiskOptions $hasRamdisk `
        -BootmgrExists $(if ($Context.Simulate) { $false } else { Test-Path -LiteralPath (Join-Path $bootDrive 'bootmgr') }) `
        -BootDirExists $(if ($Context.Simulate) { $true } else { Test-Path -LiteralPath (Join-Path $bootDrive 'boot') }) `
        -SourceBootmgrExists $(if ($Context.Simulate) { $true } else { Test-Path -LiteralPath (Join-Path $deployRoot "Boot\$arch\bootmgr") })
    $vars['BootDrive'] = $plan.BootDrive
    foreach ($command in $plan.Commands) {
        # robocopy exit codes below 8 mean success.
        $exit = Invoke-RdtCommandPlan -Commands @($command) -Context $Context -StepName 'Boot PE'
        if ($exit -ne 0 -and -not ($command.Program -eq 'robocopy.exe' -and $exit -lt 8)) { return $exit }
    }
    $vars['BootPE'] = 'True'
    return 0
}

function Invoke-RdtPostApplyCleanup {
    <# LTIApply.wsf /post: keep the OS source. Drivers are injected directly. Never fails. #>
    param([Parameter(Mandatory)][hashtable]$Context)

    $vars = $Context.Variables
    $sysDrive = if ($env:SystemDrive) { $env:SystemDrive } else { 'C:' }
    $windir = if ($env:windir) { $env:windir } else { "$sysDrive\Windows" }
    $localRoot = Get-RdtVariable $vars 'LocalRootPath' (Join-Path $sysDrive 'MININT')
    $source = Join-Path $localRoot 'source'
    Write-RdtLog -Message "post-apply cleanup: $source -> $windir\Source" -Path $Context.LogPath
    if ($Context.Simulate) { return 0 }
    try {
        if (Test-Path -LiteralPath $source) {
            Move-Item -LiteralPath $source -Destination (Join-Path $windir 'Source') -Force
            $setup = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Setup'
            Set-ItemProperty -Path $setup -Name SourcePath -Value (Join-Path $windir 'Source')
            Set-ItemProperty -Path $setup -Name ServicePackSourcePath -Value (Join-Path $windir 'Source')
        }
    } catch {
        Write-RdtLog -Message "post-apply cleanup: $($_.Exception.Message)" -Level WARN -Path $Context.LogPath
    }
    return 0
}

function Get-RdtSysprepPlan {
    <# Pure planner for LTISysprep.wsf: the decision and the sysprep command line. #>
    param(
        [Parameter(Mandatory)]$Variables,
        [int]$DomainRole = 0,
        [string[]]$PendingRenames = @(),
        [string]$SystemRoot = 'C:\Windows'
    )

    if ($DomainRole -in 1, 3, 4, 5) {
        return [pscustomobject]@{ Action = 'Fail'; Code = 7002; Reason = 'computer is domain joined; sysprep needs a workgroup machine' }
    }
    if (-not (Get-RdtVariable $Variables 'SysprepPendingFileRenameOperations') -and
        @($PendingRenames | Where-Object { "$_".Trim() }).Count -gt 0) {
        return [pscustomobject]@{ Action = 'Reboot'; Code = 0; Reason = 'pending file rename operations' }
    }
    $answer = Get-RdtVariable $Variables 'OSDAnswerFilePath'
    if (-not $answer) {
        return [pscustomobject]@{ Action = 'Fail'; Code = 7001; Reason = 'no unattend answer file (OSDAnswerFilePath)' }
    }
    $sysprepDir = Join-Path $SystemRoot 'system32\sysprep'
    $unattend = Join-Path $sysprepDir 'unattend.xml'
    [pscustomobject]@{
        Action       = if ((Get-RdtVariable $Variables 'DoCapture') -ieq 'PREPARE') { 'Prepare' } else { 'Sysprep' }
        Code         = 0
        Reason       = ''
        AnswerFile   = $answer
        Unattend     = $unattend
        Rearm        = (Get-RdtVariable $Variables 'SkipRearm') -ine 'YES'
        Command      = New-RdtCommand (Join-Path $sysprepDir 'sysprep.exe') @('/quiet', '/generalize', '/oobe', '/quit', "/unattend:$unattend") 'sysprep'
    }
}

function Invoke-RdtSysprep {
    param([Parameter(Mandatory)][hashtable]$Context)

    $vars = $Context.Variables
    $systemRoot = if ($env:SystemRoot) { $env:SystemRoot } else { 'C:\Windows' }
    $role = 0; $pending = @()
    if (-not $Context.Simulate -and $IsWindows) {
        $role = [int](Get-CimInstance Win32_ComputerSystem).DomainRole
        if (-not (Get-RdtVariable $vars 'SysprepPendingFileRenameOperations')) {
            $pending = @((Get-ItemProperty 'HKLM:\System\CurrentControlSet\Control\Session Manager' -ErrorAction SilentlyContinue).PendingFileRenameOperations)
        }
    }
    $plan = Get-RdtSysprepPlan -Variables $vars -DomainRole $role -PendingRenames $pending -SystemRoot $systemRoot
    if ($plan.Action -eq 'Fail') {
        Write-RdtLog -Message "sysprep: $($plan.Reason)" -Level ERROR -Path $Context.LogPath
        return $plan.Code
    }
    if (-not (Get-RdtVariable $vars 'SysprepPendingFileRenameOperations')) { $vars['SysprepPendingFileRenameOperations'] = 'OnlyRebootOnce' }
    if ($plan.Action -eq 'Reboot') {
        Write-RdtLog -Message 'sysprep: pending file renames, rebooting first and retrying' -Path $Context.LogPath
        $vars['SMSTSRebootRequested'] = 'true'; $vars['SMSTSRetryRequested'] = 'true'
        return 0
    }
    Write-RdtLog -Message "sysprep: $($plan.Action) with $($plan.AnswerFile)" -Path $Context.LogPath
    if ($Context.Simulate) {
        if ($plan.Action -eq 'Sysprep') { return Invoke-RdtCommandPlan -Commands @($plan.Command) -Context $Context -StepName 'Sysprep' }
        return 0
    }

    if ($vars['RdtAnswerHash'] -and (Get-FileHash -LiteralPath $plan.AnswerFile -ErrorAction Stop).Hash -ne $vars['RdtAnswerHash']) {
        throw 'Sysprep answer file changed since image apply'
    }
    if ($plan.AnswerFile -notmatch '\.xml$' -or -not (Test-Path -LiteralPath $plan.AnswerFile -PathType Leaf)) {
        throw "Sysprep answer file is missing: $($plan.AnswerFile)"
    }
    Copy-RdtPrivateAnswerFile $plan.AnswerFile $plan.Unattend
    Restore-RdtAnswerFile -Source $plan.AnswerFile -Path $plan.Unattend -Variables $vars -LogPath $Context.LogPath
    $winlogon = 'HKLM:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon'
    Set-ItemProperty $winlogon -Name AutoAdminLogon -Value '0' -ErrorAction SilentlyContinue
    Set-ItemProperty $winlogon -Name DefaultUserName -Value '' -ErrorAction SilentlyContinue
    Set-ItemProperty $winlogon -Name DefaultDomainName -Value '' -ErrorAction SilentlyContinue
    Remove-ItemProperty $winlogon -Name DefaultPassword -ErrorAction SilentlyContinue
    Set-ItemProperty $winlogon -Name AutoLogonCount -Value 0 -Type DWord -ErrorAction SilentlyContinue
    if ($plan.Rearm) {
        foreach ($pf in @($env:ProgramFiles, ${env:ProgramFiles(x86)}) | Where-Object { $_ } | Select-Object -Unique) {
            foreach ($sub in 'Common Files\microsoft shared\OfficeSoftwareProtectionPlatform', 'Microsoft Office\Office15', 'Microsoft Office\Office16') {
                $exe = Join-Path $pf "$sub\OSPPREARM.EXE"
                if (Test-Path -LiteralPath $exe) {
                    & $exe *> $null
                    Write-RdtLog -Message "sysprep: $exe exited $LASTEXITCODE" -Path $Context.LogPath
                }
            }
        }
    }
    Remove-ItemProperty 'HKLM:\Software\Microsoft\Windows\CurrentVersion\RunOnce' -Name LiteTouch -ErrorAction SilentlyContinue
    if ($plan.Action -eq 'Prepare') { return 0 }

    $exit = Invoke-RdtCommandPlan -Commands @($plan.Command) -Context $Context -StepName 'Sysprep'
    if ($exit -ne 0) { return 6111 }
    Remove-Item -LiteralPath $plan.Unattend -Force -ErrorAction SilentlyContinue
    $state = (Get-ItemProperty 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Setup\State' -ErrorAction SilentlyContinue).ImageState
    if ($state -ne 'IMAGE_STATE_GENERALIZE_RESEAL_TO_OOBE') {
        Write-RdtLog -Message "sysprep: unexpected ImageState '$state'" -Level ERROR -Path $Context.LogPath
        return 6192
    }
    return 0
}

function Invoke-RdtCopyScripts {
    <#
        LTICopyScripts.wsf copied the VBScript runtime to LocalRootPath\Scripts so
        the deployment survives losing the share; RDT copies its engine instead.
    #>
    param([Parameter(Mandatory)][hashtable]$Context)

    $vars = $Context.Variables
    $engine = Get-RdtVariable $vars 'ENGINEROOT' (Join-Path (Get-RdtVariable $vars 'DEPLOYROOT') 'Engine')
    # In WinPE the work folder lives on the applied OS volume, which survives the reboot.
    $base = if ((Get-RdtVariable $vars 'OSVersion') -eq 'WinPE') { Get-RdtVariable $vars 'OSDisk' 'C:' } else { if ($env:SystemDrive) { $env:SystemDrive } else { 'C:' } }
    $localRoot = Get-RdtVariable $vars 'LocalRootPath' "$($base.TrimEnd('\'))\MININT"
    $dest = "$localRoot\Engine"
    Write-RdtLog -Message "copy scripts: $engine -> $dest" -Path $Context.LogPath
    if ($Context.Simulate -or -not (Test-Path -LiteralPath $engine)) { return 0 }
    New-Item -ItemType Directory -Path $dest -Force | Out-Null
    foreach ($file in Get-ChildItem -LiteralPath $engine -Recurse -File) {
        $target = Join-Path $dest $file.FullName.Substring($engine.TrimEnd('\', '/').Length + 1)
        New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force | Out-Null
        Copy-Item -LiteralPath $file.FullName -Destination $target -Force
    }
    # Always succeeds, like LTICopyScripts.wsf.
    return 0
}

function Invoke-RdtOemCopy {
    <# LTIOEM.wsf: copy a media deployment share to the local disk and disable the running TS there. #>
    param([Parameter(Mandatory)][hashtable]$Context)

    $vars = $Context.Variables
    $target = Get-RdtVariable $vars 'OSDisk' (Get-RdtVariable $vars 'DestinationOSDriveLetter' $env:SystemDrive)
    $target = $target.Substring(0, 2)
    $deployDrive = Get-RdtVariable $vars 'DeployDrive'
    $deployRoot = Get-RdtVariable $vars 'DEPLOYROOT'
    $tsGuid = Get-RdtVariable $vars 'TSGUID'
    if (-not $tsGuid) {
        Write-RdtLog -Message 'OEM copy: TSGUID is not set' -Level ERROR -Path $Context.LogPath
        return 6010
    }
    if (-not $deployDrive) {
        if (-not $Context.Simulate) { return 6002 }
        Write-RdtLog -Message 'OEM copy: DeployDrive is not set' -Level ERROR -Path $Context.LogPath
        return 6002
    }
    $copy = New-RdtCommand 'robocopy.exe' @('/E', '/A-:R', '/NP', "$($deployDrive.Substring(0, 2))\Deploy", "$target\Deploy") 'copy media'
    if ($Context.Simulate) { return Invoke-RdtCommandPlan -Commands @($copy) -Context $Context -StepName 'OEM copy' }
    if (-not (Test-Path -LiteralPath "$target\")) { return 6001 }
    if (-not (Test-Path -LiteralPath "$deployDrive\")) { return 6002 }
    $exit = Invoke-RdtCommandPlan -Commands @($copy) -Context $Context -StepName 'OEM copy'
    if ($exit -band 16) { return 6021 }
    if ($exit -band 8) { return 6020 }

    $tsXml = Join-Path $deployRoot 'Control\TaskSequences.xml'
    [xml]$doc = Get-Content -LiteralPath $tsXml -Raw
    $node = $doc.SelectSingleNode("//ts[@guid=$(ConvertTo-RdtXPathLiteral $tsGuid)]")
    if (-not $node) {
        Write-RdtLog -Message "OEM copy: task sequence $tsGuid not in $tsXml" -Level ERROR -Path $Context.LogPath
        return 6010
    }
    $node.SetAttribute('enable', 'False')
    $relDeploy = if ($deployRoot -match '^[A-Za-z]:\\(.*)$') { $Matches[1] } else { 'Deploy' }
    $control = Join-Path $target "$relDeploy\Control"
    New-Item -ItemType Directory -Path $control -Force | Out-Null
    $doc.Save((Join-Path $control 'TaskSequences.xml'))
    $vars['_DoNotCleanLiteTouch'] = 'TRUE'
    return 0
}

$script:RdtSetupRollbackOps = @('SP_EXECUTION_OP_UNKNOWN') + @(
    'COPY_PAYLOAD', 'DOWNLOAD_UPDATES', 'INSTALL_UPDATES', 'INSTALL_RECOVERY_ENVIRONMENT', 'INSTALL_RECOVERY_IMAGE',
    'REPLICATE_OC', 'INSTALL_DRIVERS', 'PREPARE_SAFE_OS', 'PREPARE_ROLLBACK', 'PREPARE_FIRST_BOOT', 'PREPARE_SECOND_BOOT',
    'APPLY_IMAGE', 'MIGRATE_DATA', 'SET_PRODUCT_KEY', 'ADD_UNATTEND', 'ADD_DRIVER', 'ENABLE_FEATURE', 'DISABLE_FEATURE',
    'REGISTER_ASYNC_PROCESS', 'REGISTER_SYNC_PROCESS', 'CREATE_FILE', 'CREATE_REGISTRY', 'BOOT', 'SYSPREP', 'OOBE',
    'BEGIN_FIRST_BOOT', 'END_FIRST_BOOT', 'BEGIN_SECOND_BOOT', 'END_SECOND_BOOT', 'POST_OOBE' | ForEach-Object { "SP_EXECUTION_OP_$_" })

function Invoke-RdtSetupRollback {
    <# ZTISetupRollback.wsf: record why an in-place upgrade rolled back. #>
    param([Parameter(Mandatory)][hashtable]$Context, [Nullable[int]]$Operation)

    if ($null -eq $Operation -and -not $Context.Simulate) {
        try {
            $Operation = [int](Get-ItemProperty 'HKLM:\System\Setup\Rollback' -ErrorAction Stop).Operation
        } catch {
            Write-RdtLog -Message "setup rollback: cannot read HKLM\System\Setup\Rollback: $($_.Exception.Message)" -Level ERROR -Path $Context.LogPath
            return 1
        }
    }
    if ($null -eq $Operation) { return 0 }
    $Context.Variables['UpgradeErrorReturnCode'] = [string]$Operation
    $Context.Variables['UpgradeErrorOperation'] = if ($Operation -ge 0 -and $Operation -lt $script:RdtSetupRollbackOps.Count) { $script:RdtSetupRollbackOps[$Operation] } else { '' }
    Write-RdtLog -Message "setup rollback: operation $Operation ($($Context.Variables['UpgradeErrorOperation']))" -Path $Context.LogPath
    return 0
}

function Find-RdtOemFolder {
    <# LTIApply.wsf FindOEM: the first $OEM$ folder in the task sequence, image, architecture or share root. #>
    param([Parameter(Mandatory)]$Variables, [string]$ImageFile)

    $root = Get-RdtVariable $Variables 'DEPLOYROOT'
    $candidates = @(
        (Join-Path $root "Control\$(Get-RdtVariable $Variables 'TaskSequenceID')\`$OEM`$"),
        $(if ($ImageFile) { Join-Path (Split-Path -Parent $ImageFile) '$OEM$' }),
        (Join-Path $root "$(Get-RdtVariable $Variables 'Architecture')\`$OEM`$"),
        (Join-Path $root '$OEM$')
    )
    foreach ($c in $candidates) { if ($c -and (Test-Path -LiteralPath $c -PathType Container)) { return $c } }
    return ''
}

function Get-RdtOemCommands {
    <#
        Windows Setup /m semantics for a DISM-applied image: $OEM$\$1 lands on
        the OS volume root and $OEM$\$$ in its Windows folder.
    #>
    param([Parameter(Mandatory)]$Variables, [string]$ImageFile)

    $oem = Find-RdtOemFolder -Variables $Variables -ImageFile $ImageFile
    $drive = Get-RdtVariable $Variables 'OSDisk'
    if (-not $oem -or -not $drive) { return @() }
    $drive = $drive.TrimEnd('\')
    $copies = @()
    foreach ($pair in @(@('$1', "$drive\"), @('$$', "$drive\Windows\"))) {
        $src = Join-Path $oem $pair[0]
        if (Test-Path -LiteralPath $src -PathType Container) {
            # xcopy exits 1 when the folder is empty; only 2+ is an error.
            $copies += New-RdtCommand 'cmd.exe' @('/c', 'xcopy', "`"$src\*`"", "`"$($pair[1])`"", '/E', '/I', '/H', '/Y', '/Q', '&', 'if', 'errorlevel', '2', '(exit', '/b', '2)', 'else', 'exit', '/b', '0') "copy $($pair[0])"
        }
    }
    return $copies
}
