# Application installs: the installer launch is stubbed, never run on the test host.
$appModule = Get-Module Rdt
$appShare = New-TempDir
try {
    Write-TestFile (Join-Path $appShare 'Control\Applications.xml') '<applications><application guid="{w}"><Source>.\Applications\App</Source><CommandLine>setup.cmd /S</CommandLine><WorkingDirectory>.\Applications\App</WorkingDirectory></application></applications>'
    $launch = & $appModule {
        param($root)
        function Invoke-RdtInstallerProcess { param($StartInfo, $TimeoutSeconds) $script:appStart = $StartInfo; $script:appLimit = $TimeoutSeconds; [pscustomobject]@{ ExitCode = 0; StandardOutput = ''; StandardError = ''; TimedOut = $false } }
        $code = Install-RdtApplication -Guid '{w}' -Context @{ Variables = @{ DEPLOYROOT = $root }; LogPath = (Join-Path $root 'app.log'); Simulate = $false }
        "$code|$($script:appStart.WorkingDirectory)|$($script:appStart.Arguments)|$($script:appLimit)"
    } $appShare
    Assert-Equal "0|$(Join-Path $appShare 'Applications\App')|/d /c `"setup.cmd /S`"|3600" $launch 'a share-relative working directory (.\Applications\<name>) resolves against the share once, and the installer gets a 60-minute limit'
    $stalled = & $appModule {
        param($root)
        function Invoke-RdtInstallerProcess { param($StartInfo, $TimeoutSeconds) $script:appLimit = $TimeoutSeconds; [pscustomobject]@{ ExitCode = $null; StandardOutput = ''; StandardError = ''; TimedOut = $true } }
        $log = Join-Path $root 'stalled.log'
        $code = Install-RdtApplication -Guid '{w}' -Context @{ Variables = @{ DEPLOYROOT = $root; ApplicationTimeoutMinutes = '5' }; LogPath = $log; Simulate = $false }
        "$code|$($script:appLimit)|$([bool](Select-String -LiteralPath $log -SimpleMatch 'did not finish within 5 min' -Quiet))"
    } $appShare
    Assert-Equal '1|300|True' $stalled 'an installer past ApplicationTimeoutMinutes fails its application with a log line naming the limit'
} finally { Remove-Item -LiteralPath $appShare -Recurse -Force }

# A .\ command runs from the application folder, quoted for a share path with spaces.
$spacedShare = Join-Path (New-TempDir) 'Deployment Share'
try {
    Write-TestFile (Join-Path $spacedShare 'Control\Applications.xml') '<applications><application guid="{d}"><Source>.\Applications\App</Source><CommandLine>.\setup.cmd /S</CommandLine></application></applications>'
    $dotArgs = & $appModule {
        param($root)
        function Invoke-RdtInstallerProcess { param($StartInfo, $TimeoutSeconds) $script:appStart = $StartInfo; [pscustomobject]@{ ExitCode = 0; StandardOutput = ''; StandardError = ''; TimedOut = $false } }
        $null = Install-RdtApplication -Guid '{d}' -Context @{ Variables = @{ DEPLOYROOT = $root }; LogPath = (Join-Path $root 'app.log'); Simulate = $false }
        $script:appStart.Arguments
    } $spacedShare
    Assert-Equal "/d /c `"`"$(Join-Path $spacedShare 'Applications\App\setup.cmd')`" /S`"" $dotArgs 'a .\ command line expands to the quoted installer in the application folder'
} finally { Remove-Item -LiteralPath (Split-Path -Parent $spacedShare) -Recurse -Force }
