# Application installs: the installer launch is stubbed, never run on the test host.
$appModule = Get-Module Rdt
$appShare = New-TempDir
try {
    Write-TestFile (Join-Path $appShare 'Control\Applications.xml') '<applications><application guid="{w}"><Source>.\Applications\App</Source><CommandLine>setup.cmd /S</CommandLine><WorkingDirectory>.\Applications\App</WorkingDirectory></application></applications>'
    $launch = & $appModule {
        param($root)
        function Invoke-RdtInstallerProcess { param($StartInfo) $script:appStart = $StartInfo; [pscustomobject]@{ ExitCode = 0; StandardOutput = ''; StandardError = '' } }
        $code = Install-RdtApplication -Guid '{w}' -Context @{ Variables = @{ DEPLOYROOT = $root }; LogPath = (Join-Path $root 'app.log'); Simulate = $false }
        "$code|$($script:appStart.WorkingDirectory)|$($script:appStart.Arguments)"
    } $appShare
    Assert-Equal "0|$(Join-Path $appShare 'Applications\App')|/d /c `"setup.cmd /S`"" $launch 'a share-relative working directory (.\Applications\<name>) resolves against the share once'
} finally { Remove-Item -LiteralPath $appShare -Recurse -Force }
