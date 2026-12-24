# Starts "Finish RDT deployment". For the Windows PowerShell of any PC: the engine needs PowerShell 7, which only its own folders on this PC still have.
param([string]$From = $PSScriptRoot)
$ErrorActionPreference = 'Stop'
$later = "$env:ProgramFiles\RDT Deployment"
$say = { param($text) Add-Type -AssemblyName System.Windows.Forms; [void][Windows.Forms.MessageBox]::Show($text, 'RDT', 'OK', 'Warning') }
try {
    # A mapped drive does not exist for the administrator.
    if ($From -match '^([A-Za-z]):' -and (Get-PSDrive $Matches[1]).DisplayRoot -like '\\*') { $From = (Get-PSDrive $Matches[1]).DisplayRoot.TrimEnd('\') + $From.Substring(2) }
    $me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        # The administrator may not reach the share yet, so this script goes along as text.
        $code = "& {`n" + [IO.File]::ReadAllText($PSCommandPath) + "`n} -From '" + $From.Replace("'", "''") + "'"
        Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -ArgumentList '-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($code)))
        exit 0
    }
    # Every user may create folders in the root of the drive: that one counts only when nobody else could write there.
    $sid = [Security.Principal.SecurityIdentifier]
    $trusted = 'S-1-5-18', 'S-1-5-32-544', 'S-1-3-0', [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $rdt = "$env:SystemDrive\RDT"
    $safe = $false
    if ((Test-Path -LiteralPath $rdt) -and -not (Get-Item -LiteralPath $rdt -Force).LinkType) {
        $rights = Get-Acl -LiteralPath $rdt
        $open = $rights.GetAccessRules($true, $true, $sid) | Where-Object { $_.AccessControlType -eq 'Allow' -and ([int]$_.FileSystemRights -band 0x500D0156) -and $trusted -notcontains $_.IdentityReference.Value }
        $safe = -not $open -and $trusted -contains $rights.GetOwner($sid).Value
    }
    $places = @($later) + @(if ($safe) { $rdt })
    $pwsh = @($places | ForEach-Object { "$_\PowerShell\pwsh.exe" }) + "$env:ProgramFiles\PowerShell\7\pwsh.exe" | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $pwsh) { & $say 'No deployment has left its PowerShell on this PC, or users could change it. If there is something to finish, install PowerShell 7 first.'; exit 1 }
    if ($From -like '\\*') {
        $share = '\\' + ($From.TrimStart('\').Split('\')[0, 1] -join '\')
        for ($try = 1; -not (Test-Path -LiteralPath "$From\Start-Rdt.ps1" -ErrorAction SilentlyContinue); $try++) {
            if ($try -gt 3) { throw "$From cannot be read." }
            $account = Get-Credential -Message "Account that may read $share"
            try { $null = New-PSDrive -Name RdtShare -PSProvider FileSystem -Root $share -Credential $account -Scope Global } catch { & $say $_.Exception.Message }
        }
        # Only administrators can write there. The engine of the share is the current one.
        $null = New-Item -ItemType Directory -Force -Path "$later\Engine"
        Get-ChildItem -LiteralPath $From -Exclude 'tests' | Copy-Item -Destination "$later\Engine" -Recurse -Force
        $From = "$later\Engine"
    } elseif (-not (Test-Path -LiteralPath "$From\Start-Rdt.ps1")) {
        $From = $places | ForEach-Object { "$_\Engine" } | Where-Object { Test-Path -LiteralPath "$_\Rdt\FinishLater.ps1" } | Select-Object -First 1
        if (-not $From) { throw 'The engine is missing on this PC. Start Finish-Rdt.cmd from the Engine folder of the share.' }
    }
    & $pwsh -NoLogo -NoProfile -STA -ExecutionPolicy Bypass -File "$From\Start-Rdt.ps1" -Finish
    exit $LASTEXITCODE
} catch {
    & $say $_.Exception.Message
    exit 1
}
