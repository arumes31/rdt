# Secrets at rest and in logs. Part of the Rdt module: dot-sourced by Rdt.psm1.
#
# legacy base64-"obfuscates" ZTIUtility's sensitive list (USERPASSWORD,
# DOMAINADMINPASSWORD, ADMINPASSWORD, BDEPIN, TPMOWNERPASSWORD,
# SAFEMODEADMINPASSWORD, OSDJOINPASSWORD, PRODUCTKEY, ...) in VARIABLES.DAT and
# drops any log line containing "password". RDT instead:
#  - masks known secret values (and name=value pairs) in every log line;
#  - encrypts sensitive variables in the state files with AES-256-CBC under a
#    random per-deployment key. The key sits next to the state file as
#    rdt.key (ACL: SYSTEM + Administrators) while WinPE is involved, because
#    DPAPI keys differ between WinPE and the applied OS; in the full OS it is
#    re-wrapped with DPAPI LocalMachine (rdt.key.dpapi) and the plain file is
#    deleted; Remove-RdtStateSecrets deletes it at the end (crypto-shredding).
# Trade-offs: an attacker with offline disk access during the deployment can
# read the key file (ACLs do not bind offline) and, without BitLocker, can
# also recover DPAPI machine keys from the SYSTEM/SECURITY hives. What this
# buys: state files and copied logs carry no plain secrets, and deleting a
# 32-byte key makes every leftover copy of the state unreadable. No MAC: an
# attacker able to alter the state can already alter the engine on disk.

# Values Write-RdtLog replaces with ******** (client secrets and the like).
function Add-RdtSecret { param([string]$Value) if ($Value) { [void]$script:RdtSecretValues.Add($Value) } }

$script:RdtStateKey = $null

$script:RdtStateKeyDirs = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)

$script:RdtSecretValues = [System.Collections.Generic.HashSet[string]]::new()

$script:RdtSecretPrefix = 'rdt:aes256:'

function Test-RdtSecretName {
    <# Variables stored encrypted: ZTIUtility's sensitive list plus any *Password*, *Pin and product key; not mode flags (SkipAdminPassword, ...CreateRecoveryPassword). The server knows the same names (is_secret_name, crates/rdt-share/src/passwords.rs). #>
    param([string]$Name)
    $Name -match '(?i)password|secret|token|productkey|userdatakey|api_key|private_key|pin\s*$' -and $Name -notmatch '(?i)^\s*(skip|OSDBitLockerCreateRecoveryPassword\s*$)'
}

function Register-RdtSecrets {
    <# Remember secret values so Write-RdtLog masks them wherever they appear. #>
    param($Variables)
    if (-not $Variables) { return }
    foreach ($key in @($Variables.Keys)) {
        $value = [string]$Variables[$key]
        # Short values and booleans would blank unrelated text across the log.
        if ((Test-RdtSecretName $key) -and $value.Length -ge 4 -and
            $value -notmatch '^(?i)(yes|no|true|false)$' -and -not $value.StartsWith($script:RdtSecretPrefix)) {
            [void]$script:RdtSecretValues.Add($value)
        }
    }
}

function Hide-RdtSecrets {
    <# A log line with registered secret values, Password=/Pin= pairs and command-line password switches (-p x, -pw x, --password x, /p:x) masked. #>
    param([string]$Text)
    if (-not $Text) { return $Text }
    # Longest first: a secret that contains a shorter one must not be left partly visible.
    foreach ($secret in @($script:RdtSecretValues | Sort-Object Length -Descending)) { $Text = $Text.Replace($secret, '********') }
    # A switch needs its separator: -path, -passive or /p alone stay as they are.
    $Text -replace ('(?i)(\b\w*(?:password|pwd)\s*[=:]\s*|\b\w*pin\s*=\s*|(?<![\w-])--?(?:p|pw|pwd|pass|passwd|password)(?:\s+|[=:]\s*)|' +
        '(?<![\w/])/(?:p|pw|pwd|pass)[=:]\s*)(?!\*{8})("[^"]*"|''[^'']*''|\S+)'), '$1********'
}

function Get-RdtStateKey {
    <# The deployment key: in memory, else loaded from rdt.key / rdt.key.dpapi in $Dir. $null when there is none. #>
    param([string]$Dir, [switch]$ReadOnly)
    if (!$ReadOnly -and $script:RdtStateKey) { return , $script:RdtStateKey }
    if (-not $Dir) { return $null }
    $plain = Join-Path $Dir 'rdt.key'
    $wrapped = Join-Path $Dir 'rdt.key.dpapi'
    try {
        $key = $null
        if (Test-Path -LiteralPath $plain) { $key = [IO.File]::ReadAllBytes($plain) }
        elseif (Test-Path -LiteralPath $wrapped) {
            $key = [Security.Cryptography.ProtectedData]::Unprotect(
                [IO.File]::ReadAllBytes($wrapped), $null, 'LocalMachine')
        }
    } catch {
        Write-Warning "cannot load the deployment key from ${Dir}: $($_.Exception.Message)"
    }
    if (!$key -or $key.Length -ne 32) { return $null }
    if (!$ReadOnly) {
        $script:RdtStateKey = $key
        [void]$script:RdtStateKeyDirs.Add($Dir)
    }
    , $key
}

function Save-RdtStateKey {
    <#
        Persist the deployment key next to a state file in $Dir: DPAPI
        LocalMachine in the full OS, a plain ACL'd file when WinPE writes it or
        will read it (-Plain), since WinPE cannot unwrap the OS's DPAPI blob.
    #>
    param([Parameter(Mandatory)][string]$Dir, [switch]$Plain)
    $key = Get-RdtStateKey -Dir $Dir
    if (-not $key) { $key = $script:RdtStateKey = [Security.Cryptography.RandomNumberGenerator]::GetBytes(32) }
    if (-not (Test-Path -LiteralPath $Dir)) { New-Item -ItemType Directory -Path $Dir -Force | Out-Null }
    [void]$script:RdtStateKeyDirs.Add($Dir)
    $plainFile = Join-Path $Dir 'rdt.key'
    $wrappedFile = Join-Path $Dir 'rdt.key.dpapi'
    if (-not $Plain -and (Get-RdtCurrentPhase) -ne 'WinPE') {
        try {
            $same = $false
            if (Test-Path -LiteralPath $wrappedFile) {
                $existing = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($wrappedFile), $null, 'LocalMachine')
                $same = $existing.Length -eq $key.Length -and [Convert]::ToHexString($existing) -eq [Convert]::ToHexString($key)
            }
            if (-not $same) {
                $stage = "$wrappedFile.$([guid]::NewGuid()).tmp"
                try {
                    [IO.File]::WriteAllBytes($stage, [Security.Cryptography.ProtectedData]::Protect($key, $null, 'LocalMachine'))
                    [IO.File]::Move($stage, $wrappedFile, $true)
                } finally { [IO.File]::Delete($stage) }
            }
            Remove-Item -LiteralPath $plainFile -Force -ErrorAction SilentlyContinue
            return
        } catch {
            Write-Warning "cannot DPAPI-protect the deployment key: $($_.Exception.Message)"
        }
    }
    $plainSame = $false
    if (Test-Path -LiteralPath $plainFile) {
        $existing = [IO.File]::ReadAllBytes($plainFile)
        $plainSame = $existing.Length -eq $key.Length -and [Convert]::ToHexString($existing) -eq [Convert]::ToHexString($key)
    }
    if (-not $plainSame) {
        $stage = "$plainFile.$([guid]::NewGuid()).tmp"
        try {
            [IO.File]::Open($stage, 'CreateNew', 'Write', 'None').Dispose()
            # Restrict the empty file before writing key bytes so it is never world-readable.
            $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            & icacls.exe $stage /inheritance:r /grant:r '*S-1-5-18:F' '*S-1-5-32-544:F' "*${me}:F" *> $null
            if ($LASTEXITCODE -ne 0) { throw "cannot restrict access to $plainFile (icacls exit $LASTEXITCODE)" }
            [IO.File]::WriteAllBytes($stage, $key)
            [IO.File]::Move($stage, $plainFile, $true)
        } finally { [IO.File]::Delete($stage) }
    }
    Remove-Item -LiteralPath $wrappedFile -Force -ErrorAction SilentlyContinue
}

function Remove-RdtStateSecrets {
    <# Forget the key and delete every key file this process used or $Dirs names: leftover state can no longer be decrypted. #>
    param([string[]]$Dirs = @())
    foreach ($dir in @($script:RdtStateKeyDirs) + $Dirs) {
        if (-not $dir) { continue }
        foreach ($leaf in 'rdt.key', 'rdt.key.dpapi') {
            Remove-Item -LiteralPath (Join-Path $dir $leaf) -Force -ErrorAction SilentlyContinue
        }
    }
    if ($script:RdtStateKey) { [Array]::Clear($script:RdtStateKey, 0, $script:RdtStateKey.Length) }
    $script:RdtStateKey = $null
    $script:RdtStateKeyDirs.Clear()
}

function ConvertTo-RdtStateVariables {
    <# The variable map for a state file in $Dir: sensitive values AES-256 encrypted. #>
    param($Variables, [Parameter(Mandatory)][string]$Dir, [switch]$PlainKey)
    $map = New-RdtOrderedMap
    $key = $null
    foreach ($name in $Variables.Keys) {
        $value = [string]$Variables[$name]
        if ($value -and (Test-RdtSecretName $name) -and -not $value.StartsWith($script:RdtSecretPrefix)) {
            if (-not $key) { Save-RdtStateKey -Dir $Dir -Plain:$PlainKey; $key = $script:RdtStateKey }
            $aes = [Security.Cryptography.Aes]::Create()
            try {
                $aes.Key = $key
                $cipher = $aes.EncryptCbc([Text.Encoding]::UTF8.GetBytes($value), $aes.IV)
                $value = $script:RdtSecretPrefix + [Convert]::ToBase64String([byte[]]($aes.IV + $cipher))
            } finally { $aes.Dispose() }
        }
        $map[[string]$name] = $value
    }
    Register-RdtSecrets $Variables
    $map
}

function ConvertFrom-RdtStateVariables {
    <# Decrypt a loaded state's Variables in place; a value that cannot be decrypted becomes empty (never ciphertext as a password). #>
    param($State, [Parameter(Mandatory)][string]$Dir, [switch]$ReadOnly)
    if (-not $State -or -not $State.PSObject.Properties['Variables'] -or -not $State.Variables) { return }
    foreach ($prop in $State.Variables.PSObject.Properties) {
        $value = [string]$prop.Value
        if (-not $value.StartsWith($script:RdtSecretPrefix)) { continue }
        $key = Get-RdtStateKey -Dir $Dir -ReadOnly:$ReadOnly
        $plain = $null
        if ($key) {
            $aes = [Security.Cryptography.Aes]::Create()
            try {
                $aes.Key = $key
                $blob = [Convert]::FromBase64String($value.Substring($script:RdtSecretPrefix.Length))
                $plain = [Text.Encoding]::UTF8.GetString($aes.DecryptCbc([byte[]]$blob[16..($blob.Length - 1)], [byte[]]$blob[0..15]))
            } catch { $plain = $null } finally {
                $aes.Dispose()
                if ($ReadOnly) { [Array]::Clear($key, 0, $key.Length) }
            }
        }
        if ($null -eq $plain) {
            Write-Warning "cannot decrypt state variable $($prop.Name); it is left empty"
            # A resume must not run on with blank passwords (the key is shredded when a deployment stops).
            $State | Add-Member -NotePropertyName RdtSecretsLost -NotePropertyValue $true -Force
        }
        $prop.Value = [string]$plain
    }
    $vars = @{}
    foreach ($prop in $State.Variables.PSObject.Properties) { $vars[$prop.Name] = [string]$prop.Value }
    Register-RdtSecrets $vars
    # Resumed in the full OS: re-wrap a key WinPE left in plain text.
    if (!$ReadOnly -and $script:RdtStateKey -and (Test-Path -LiteralPath (Join-Path $Dir 'rdt.key')) -and (Get-RdtCurrentPhase) -ne 'WinPE') {
        Save-RdtStateKey -Dir $Dir
    }
}

function Clear-RdtUnattendSecrets {
    <# LTICleanup's unattend scrub: drop password, autologon, join-credential and product-key nodes from answer files left on the OS. #>
    param([Parameter(Mandatory)][string]$TargetRoot)
    $root = $TargetRoot.TrimEnd('\')
    foreach ($file in "$root\Windows\Panther\unattend.xml", "$root\Windows\Panther\unattend\unattend.xml",
        "$root\Windows\System32\Sysprep\unattend.xml") {
        if (-not (Test-Path -LiteralPath $file)) { continue }
        try {
            $doc = [xml]::new()
            $doc.Load($file)
            $nodes = @($doc.SelectNodes("//*[local-name()='AutoLogon' or local-name()='AdministratorPassword' or local-name()='Password' or local-name()='Credentials' or local-name()='ProductKey' or local-name()='DomainAdminPassword' or local-name()='AccountData']"))
            foreach ($node in $nodes) { if ($node.ParentNode) { [void]$node.ParentNode.RemoveChild($node) } }
            $doc.Save($file)
        } catch {
            # An answer file we cannot parse may still hold secrets: remove it.
            Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
        }
    }
}
