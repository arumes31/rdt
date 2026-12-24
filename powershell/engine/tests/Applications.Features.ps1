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
    # Success codes of the step and of the catalog, and the drive letter pushd leaves behind.
    $codes = & $appModule {
        param($root)
        function Invoke-RdtInstallerProcess { [pscustomobject]@{ ExitCode = $script:appExit; StandardOutput = ''; StandardError = ''; TimedOut = $false } }
        $log = Join-Path $root 'codes.log'
        foreach ($case in @('0 1 3010', '', 1), @('0 3010', '', 1), @('5', '', 0), @('5', '', 3010), @('', '', 1641), @('0 oops,4294967295', '', -1), @('7', '0,3010', 0), @('7', '0,3010', 7), @('', '3', 0), @('', 'oops', 0)) {
            $script:appExit = $case[2]
            $app = ([xml]"<application guid=`"{s}`"><Name>S</Name><CommandLine>x</CommandLine><SuccessCodes>$($case[1])</SuccessCodes></application>").DocumentElement
            Install-RdtApplication -Guid '{s}' -App $app -Context @{ Variables = @{ DEPLOYROOT = $root; ApplicationSuccessCodes = $case[0] }; LogPath = $log; Simulate = $false }
        }
    } $appShare
    Assert-Equal '0,1,0,3010,1641,0,0,1,1,0' ($codes -join ',') 'the step adds success codes to 0, 3010 and 1641, a list in the catalog stands alone, and what is no number does not count'
    Assert-Contains (Get-Content -LiteralPath (Join-Path $appShare 'codes.log') -Raw) "[WARN] install application: success code 'oops' is not a number" 'a success code that is no number is a warning'
    $letters = & $appModule {
        param($root)
        $script:appGone = @()
        function Invoke-RdtInstallerProcess { param($StartInfo) $script:appStart = $StartInfo; $script:appDrives = $script:appAfter; if ($script:appThrow) { throw 'stopped' }; [pscustomobject]@{ ExitCode = 0; StandardOutput = ''; StandardError = ''; TimedOut = $false } }
        function Get-RdtNetworkDrives { $script:appDrives }
        function Remove-RdtNetworkDrive { param($Letter) $script:appGone += $Letter }
        $app = ([xml]'<application guid="{p}"><Name>P</Name><CommandLine>x</CommandLine><WorkingDirectory>\\Srv\Deploy\Applications\P</WorkingDirectory></application>').DocumentElement
        foreach ($case in @(@{ 'Z:' = '\\srv\deploy' }, @{ 'Z:' = '\\srv\deploy'; 'Y:' = '\\srv\deploy'; 'S:' = '\\srv\deploy' }, $false),
            @(@{}, @{ 'Z:' = '\\srv\other' }, $false), @(@{}, @{ 'Z:' = '\\srv\deploy' }, $true)) {
            $script:appDrives, $script:appAfter, $script:appThrow = $case
            $null = Install-RdtApplication -Guid '{p}' -App $app -Context @{ Variables = @{ DEPLOYROOT = $root }; LogPath = ''; Simulate = $false } 6>$null
        }
        $script:appGone -join ','
    } $appShare
    Assert-Equal 'Y:,Z:' $letters 'only the new letter that pushd took for the share goes, also when the installer failed'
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
