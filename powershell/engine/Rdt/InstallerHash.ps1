# Checks the installers of an application against their recorded SHA-256 right before it runs.
# The server records them beside the files (<file>.hash.json, crates/rdt-ui/src/apps/pins.rs). Part of the Rdt module: dot-sourced by Rdt.psm1.

function Get-RdtInstallerProblem {
    <# '' when every recorded file is the one whose hash was recorded, or else what is wrong with the first that is not.
       -Files checks exactly these, which then need a record; without it every recorded file below $Folder. #>
    param([Parameter(Mandatory)][string]$Folder, [string[]]$Files, [string]$LogPath)
    $needed = $PSBoundParameters.ContainsKey('Files')
    if (-not $needed) {
        $Files = @(Get-ChildItem -LiteralPath $Folder -Filter '*.hash.json' -File -Recurse -ErrorAction SilentlyContinue |
                ForEach-Object { $_.FullName.Substring(0, $_.FullName.Length - '.hash.json'.Length) } |
                # The kept winget installers of an application that no longer uses them.
                Where-Object { -not $_.StartsWith((Join-Path $Folder 'winget\'), [StringComparison]::OrdinalIgnoreCase) })
    }
    foreach ($file in $Files) {
        $record = Get-RdtRecordedHash $file
        if (-not $record) {
            if ($needed) { return "$file has no recorded hash" }
            Write-RdtLog -Message "installer check: the record of $file cannot be read and is ignored" -Level WARN -Path $LogPath
            continue
        }
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { return "$file is missing" }
        $length = (Get-Item -LiteralPath $file).Length
        if ($length -ne $record.Size) { return "$file has $length bytes instead of $($record.Size)" }
        $actual = Get-RdtFileHash -Path $file
        if ($actual -ne $record.Hash) { return "$file has the SHA-256 $actual instead of $($record.Hash)" }
    }
    if ($Files.Count) { Write-RdtLog -Message "installer check: $($Files.Count) file(s) are as recorded" -Path $LogPath }
    ''
}

function Confirm-RdtInstaller {
    <# $true when the application may run. VerifyInstallers=NO turns the check off. -Copy: $Folder is on this PC, and the share can still be used. #>
    param([Parameter(Mandatory)][hashtable]$Context, [string]$Name, [string]$Folder, [switch]$Copy)
    if (-not $Folder -or (Get-RdtVariable $Context.Variables 'VerifyInstallers') -ieq 'NO' -or -not (Test-Path -LiteralPath $Folder -PathType Container)) { return $true }
    $problem = Get-RdtInstallerProblem -Folder $Folder -LogPath $Context.LogPath
    if (-not $problem) { return $true }
    if ($Copy) { Write-RdtLog -Message "install application: ${Name}: the copy on this PC is not used: $problem" -Level WARN -Path $Context.LogPath; return $false }
    Write-RdtLog -Message "install application: $Name was not started: $problem. It was changed or damaged since its hash was recorded." -Level ERROR -Path $Context.LogPath
    Set-RdtStepError -Context $Context -Source 'rdt' -Code 10952
    $false
}
