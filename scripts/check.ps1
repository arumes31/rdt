#Requires -Version 7.0
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)
Import-Module PSScriptAnalyzer -RequiredVersion 1.25.0

$files = @(git ls-files -- '*.rs')
if ($LASTEXITCODE -or !$files.Count) { throw 'No tracked Rust sources' }
rustfmt --check --config skip_children=true @files
if ($LASTEXITCODE) { throw 'Run rustfmt on the listed files' }
cargo clippy --workspace --all-targets --locked -- -D warnings
if ($LASTEXITCODE) { throw 'Clippy failed' }
cargo test --workspace --locked
if ($LASTEXITCODE) { throw 'Workspace tests failed' }
pwsh -NoProfile -File powershell/engine/tests/Rdt.Tests.ps1
if ($LASTEXITCODE) { throw 'Engine tests failed' }

$issues = foreach ($dir in 'powershell', 'scripts') {
    Get-ChildItem $dir -File -Recurse -Include *.ps1,*.psm1 |
        Where-Object FullName -NotMatch 'node_modules' |
        ForEach-Object { Invoke-ScriptAnalyzer -Path $_.FullName -Settings ./PSScriptAnalyzerSettings.psd1 }
}
# Existing BitLocker adapter must pass a SecureString to the platform cmdlet.
$issues = @($issues | Where-Object {
    -not ($_.ScriptName -eq 'Disk.ps1' -and $_.RuleName -eq 'PSAvoidUsingConvertToSecureStringWithPlainText' -and
          $_.Extent.Text -eq 'ConvertTo-SecureString $plan.Pin -AsPlainText -Force')
})
if ($issues) {
    $issues | Format-Table ScriptName, Line, RuleName, Message -Wrap
    throw "PSScriptAnalyzer reported $($issues.Count) issue(s)"
}
