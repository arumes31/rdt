# Installer hashes, winget installers on the share and replaced applications. No installer runs: the launch is stubbed.
$apModule = Get-Module Rdt
$apRoot = New-TempDir
try {
    $sha = { param($path) (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() }
    $record = { param($path) Write-TestFile "$path.hash.json" (@{ sha256 = & $sha $path; size = (Get-Item -LiteralPath $path).Length; modified = 1 } | ConvertTo-Json) }
    $install = {
        param($root, $guid, $variables = @{}, $codes = @(0), $local = '')
        & $apModule {
            param($root, $guid, $variables, $codes, $local)
            $script:apStarts = [Collections.Generic.List[string]]::new()
            $script:apCodes = [Collections.Generic.Queue[int]]::new([int[]]$codes)
            function Invoke-RdtInstallerProcess { param($StartInfo, $TimeoutSeconds) $script:apStarts.Add("$(Split-Path -Leaf $StartInfo.FileName) $($StartInfo.Arguments)".Trim()); [pscustomobject]@{ ExitCode = $(if ($script:apCodes.Count) { $script:apCodes.Dequeue() } else { 0 }); StandardOutput = ''; StandardError = ''; TimedOut = $false } }
            function Get-RdtUninstallEntry { param($Key) if ($Key -eq '{11111111-1111-1111-1111-111111111111}') { [pscustomobject]@{ DisplayName = 'Old' } } }
            function Resolve-RdtWingetPath { 'C:\winget\winget.exe' }
            $log = Join-Path $root 'install.log'
            Remove-Item -LiteralPath $log -ErrorAction Ignore
            $context = @{ Variables = @{ DEPLOYROOT = $root } + $variables; LogPath = $log; Simulate = $false }
            $code = Install-RdtApplication -Guid $guid -Context $context -LocalFolder $local
            [pscustomobject]@{ Code = $code; Starts = @($script:apStarts); Log = [string](Get-Content -LiteralPath $log -Raw); Error = [string]$context['StepError']?.Code }
        } $root $guid $variables $codes $local
    }

    Write-Host "`n-- Installer hashes --"
    $tool = Join-Path $apRoot 'Applications\Tool'
    Write-TestFile (Join-Path $tool 'setup.exe') 'one'
    Write-TestFile (Join-Path $tool 'sub\data.cab') 'two'
    Write-TestFile (Join-Path $apRoot 'Control\Applications.xml') @'
<applications><application guid="{t}"><Name>Tool</Name><Source>.\Applications\Tool</Source><CommandLine>setup.exe /S</CommandLine></application></applications>
'@
    Assert-Equal 0 (& $install $apRoot '{t}').Code 'without a recorded hash an application runs as before'
    & $record (Join-Path $tool 'setup.exe'); & $record (Join-Path $tool 'sub\data.cab')
    $run = & $install $apRoot '{t}'
    Assert-Equal '0|1' "$($run.Code)|$($run.Starts.Count)" 'recorded installers that are unchanged run'
    Assert-Contains $run.Log '2 file(s) are as recorded' 'the log says what was checked'
    Write-TestFile (Join-Path $tool 'sub\data.cab') 'TWO'
    $run = & $install $apRoot '{t}'
    Assert-Equal '1|0|10952' "$($run.Code)|$($run.Starts.Count)|$($run.Error)" 'a changed file of the same size stops the application before anything runs'
    Assert-Contains $run.Log 'data.cab has the SHA-256' 'the log names the file'
    # A copy on this PC, first damaged and then the share as well.
    $damaged = { param($from) $to = Join-Path $apRoot 'copy'; Copy-Item -LiteralPath $from -Destination $to -Recurse; $to }
    $copy = & $damaged $tool; Write-TestFile (Join-Path $tool 'sub\data.cab') 'two'
    $run = & $install $apRoot '{t}' @{} @(0) $copy
    Assert-Equal '0|1|False|' "$($run.Code)|$($run.Starts.Count)|$(Test-Path $copy)|$($run.Error)" 'a damaged copy on this PC is deleted and the application runs from the share'
    Assert-Contains $run.Log '[WARN] install application: Tool: the copy on this PC is not used' 'the log says so'
    Write-TestFile (Join-Path $tool 'sub\data.cab') 'TWO'
    Assert-Equal '1|10952' ((& $install $apRoot '{t}' @{} @(0) (& $damaged $tool)) | ForEach-Object { "$($_.Code)|$($_.Error)" }) 'when the share is damaged too it does not run'
    Assert-Equal 0 (& $install $apRoot '{t}' @{ VerifyInstallers = 'NO' }).Code 'VerifyInstallers=NO turns the check off'
    Remove-Item -LiteralPath (Join-Path $tool 'sub\data.cab')
    Assert-Contains (& $install $apRoot '{t}').Log 'data.cab is missing' 'a recorded file that is gone stops it too'

    Write-Host "`n-- winget installers on the share --"
    $app = Join-Path $apRoot 'Applications\W'
    Write-TestFile (Join-Path $app 'winget\aa\Need_1_x64.exe') 'need'
    Write-TestFile (Join-Path $app 'winget\bb\W_2_x64.msi') 'own'
    & $record (Join-Path $app 'winget\aa\Need_1_x64.exe'); & $record (Join-Path $app 'winget\bb\W_2_x64.msi')
    $arch = & $apModule { Get-RdtWingetArch }
    $cache = { param($file = 'bb\W_2_x64.msi') Write-TestFile (Join-Path $app 'winget\cache.json') (@{ id = 'W'; version = '2'; architectures = @{ $arch = @(
                    @{ id = 'Need'; version = '1'; file = 'aa\Need_1_x64.exe'; start = 'exe'; arguments = '/quiet'; success = @(); restart = @() }
                    @{ id = 'W'; version = '2'; file = $file; start = 'msi'; arguments = '/quiet /norestart'; success = @(5, 4294967294); restart = @(9) }) } } | ConvertTo-Json -Depth 6) }
    & $cache
    $winget = { param($mode) Write-TestFile (Join-Path $apRoot 'Control\Applications.xml') "<applications><application guid=`"{w}`"><Name>W</Name><Source>.\Applications\W</Source><CommandLine>winget install --id W</CommandLine>$mode</application></applications>" }
    & $winget '<WingetCache>only</WingetCache>'
    $run = & $install $apRoot '{w}' @{} @(1638, 9)
    Assert-Equal 3010 $run.Code 'a needed package that is there in a newer version is fine, and a restart code of the manifest asks for a restart'
    Assert-Equal "Need_1_x64.exe /quiet|msiexec.exe /i `"$(Join-Path $app 'winget\bb\W_2_x64.msi')`" /quiet /norestart" ($run.Starts -join '|') 'the kept installers start without winget, the needed one first'
    Assert-Equal 0 (& $install $apRoot '{w}' @{} @(0, -2)).Code 'a code the manifest writes without a sign counts too'
    Assert-Equal 1 (& $install $apRoot '{w}' @{} @(0, 1603)).Code 'an installer that fails is not tried again from the internet'
    $copy = & $damaged $app; Write-TestFile (Join-Path $copy 'winget\bb\W_2_x64.msi') 'bad'
    $run = & $install $apRoot '{w}' @{} @(0, 0) $copy
    Assert-True ($run.Code -eq 0 -and $run.Starts.Count -eq 2 -and $run.Starts[1].Contains($app) -and -not (Test-Path $copy)) 'a damaged copy of a kept installer comes from the share too'
    Write-TestFile (Join-Path $app 'winget\bb\W_2_x64.msi') 'bad'
    $run = & $install $apRoot '{w}'
    Assert-Equal '1|0|10953' "$($run.Code)|$($run.Starts.Count)|$($run.Error)" 'a damaged file with "only" stops the application'
    & $winget '<WingetCache>prefer</WingetCache>'
    $run = & $install $apRoot '{w}'
    Assert-True ($run.Code -eq 0 -and $run.Starts.Count -eq 1 -and $run.Starts[0] -match 'winget\.exe" install') 'a damaged file with "prefer" falls back to winget'
    & $cache '..\..\..\evil.msi'
    Assert-Contains (& $apModule { param($f) Get-RdtWingetCachePlan -Folder $f } $app).Problem 'is no path in the folder' 'a path that leaves the folder is refused'
    & $winget ''
    Assert-Contains (& $install $apRoot '{w}').Starts[0] 'winget.exe" install' 'without the mark winget does it as before'

    Write-Host "`n-- Replaced applications --"
    $catalog = [xml]@'
<applications>
<application guid="{O}"><Name>Old</Name><UninstallKey>{11111111-1111-1111-1111-111111111111}</UninstallKey><CommandLine>old.exe</CommandLine><ReplacedBy>{m}</ReplacedBy><UninstallReplaced>True</UninstallReplaced></application>
<application guid="{M}"><Name>Middle</Name><CommandLine>middle.exe</CommandLine><ReplacedBy>{N}</ReplacedBy></application>
<application guid="{N}"><Name>New</Name><SupportedPlatform>x64</SupportedPlatform><CommandLine>new.exe</CommandLine></application>
<application guid="{P}"><Name>Profile</Name><Dependency>{O}</Dependency><Dependency>{N}</Dependency></application>
<application guid="{X}"><Name>Gone</Name><CommandLine>x.exe</CommandLine><ReplacedBy>{missing}</ReplacedBy></application>
<application guid="{1}"><Name>A</Name><CommandLine>a.exe</CommandLine><ReplacedBy>{2}</ReplacedBy></application>
<application guid="{2}"><Name>B</Name><CommandLine>b.exe</CommandLine><ReplacedBy>{1}</ReplacedBy></application>
<application guid="{D}"><Name>Off</Name><CommandLine>d.exe</CommandLine><ReplacedBy>{E}</ReplacedBy></application>
<application guid="{E}" enable="False"><Name>Disabled</Name><CommandLine>e.exe</CommandLine></application>
</applications>
'@
    $queue = { param($guid, $arch = 'x64') & $apModule { param($g, $c, $a) Get-RdtApplicationQueue -Variables @{ ApplicationGUID = $g; Architecture = $a } -Catalog $c } $guid $catalog $arch }
    $plan = & $queue '{o}'
    Assert-Equal '{N}|Old by New' "$($plan.Queue -join ',')|$($plan.Replaced -join ',')" 'an old reference installs the newest version, by way of the one between'
    Assert-Equal '{N},{P}' ((& $queue '{P}').Queue -join ',') 'a profile that names both installs the new one once'
    Assert-Equal '{M}' ((& $queue '{O}' 'x86').Queue -join ',') 'a replacement for another architecture does not count'
    Assert-Equal '{X}|{D}' "$((& $queue '{X}').Queue)|$((& $queue '{D}').Queue)" 'neither does one that is missing or disabled'
    Assert-Equal '{2}' ((& $queue '{1}').Queue -join ',') 'a circle ends'
    $needs = { param($xml, $guid) $plan = & $apModule { param($g, $c) Get-RdtApplicationQueue -Variables @{ ApplicationGUID = $g; Architecture = 'x64' } -Catalog $c } $guid ([xml]"<applications>$xml</applications>"); "$($plan.Queue -join ',')|$($plan.Cycles.Count)" }
    $entry = { param($id, $more) "<application guid=`"{$id}`"><Name>$id</Name><CommandLine>x</CommandLine>$more</application>" }
    Assert-Equal '{B}|0' (& $needs ((& $entry 'A' '<ReplacedBy>{B}</ReplacedBy>') + (& $entry 'B' '<Dependency>{A}</Dependency>')) '{B}') 'a new version that names the old one as its prerequisite installs'
    $through = (& $entry 'A' '<ReplacedBy>{B}</ReplacedBy>') + (& $entry 'B' '<Dependency>{C}</Dependency>') + (& $entry 'C' '<Dependency>{A}</Dependency>')
    Assert-Equal '{C},{B}|0|{B},{C}|0' "$(& $needs $through '{B}')|$(& $needs $through '{C}')" 'also by way of another application, whichever comes first'
    Assert-Equal '|1' ((& $needs ((& $entry 'A' '<Dependency>{B}</Dependency>') + (& $entry 'B' '<Dependency>{A}</Dependency>')) '{A}') -replace '^.*(?=\|)') 'a real circle is still an error'

    Write-TestFile (Join-Path $apRoot 'Control\Applications.xml') $catalog.OuterXml
    $run = & $install $apRoot '{N}' @{} @(1605, 0)
    Assert-True ($run.Code -eq 0 -and $run.Starts.Count -eq 2 -and $run.Starts[0] -match 'msiexec\.exe /x \{11111111' -and $run.Starts[1] -match 'new\.exe') 'the old version is removed before the new one is installed'
    Assert-Equal 0 (& $install $apRoot '{N}' @{} @(1603, 0)).Code 'an old version that cannot be removed does not stop the new one'
    $arm = $catalog.OuterXml.Replace('<Name>New</Name><SupportedPlatform>x64', '<Name>New</Name><SupportedPlatform>arm64')
    Write-TestFile (Join-Path $apRoot 'Control\Applications.xml') $arm
    $run = & $install $apRoot '{M}' @{ Architecture = 'x64' } @(0, 0)
    Assert-True ($run.Starts.Count -eq 2 -and $run.Starts[0] -match 'msiexec\.exe /x') 'where the newest is for another architecture, the one before it removes the old version'
    Write-TestFile (Join-Path $apRoot 'Control\Applications.xml') $catalog.OuterXml
    $uninstall = { param($xml, $entry) & $apModule { param($x, $e) $p = Get-RdtUninstallPlan -Node ([xml]$x).DocumentElement -Entry $e -Folder 'C:\App'; "$($p.Command)|$($p.Known)" } $xml $entry }
    Assert-Equal '|True' (& $uninstall '<a><UninstallKey>K</UninstallKey><UninstallCommand>x</UninstallCommand></a>' $null) 'what is not installed is not removed'
    Assert-Equal '"C:\App\un.exe" /S|True' (& $uninstall '<a><UninstallCommand>.\un.exe /S</UninstallCommand></a>' $null) 'the command of the catalog runs from the application folder'
    Assert-Equal 'quiet.exe|True' (& $uninstall '<a><UninstallKey>K</UninstallKey></a>' ([pscustomobject]@{ QuietUninstallString = 'quiet.exe' })) 'else the silent command Windows knows'
    Assert-Equal '|False' (& $uninstall '<a><UninstallKey>K</UninstallKey></a>' ([pscustomobject]@{ UninstallString = 'asks.exe' })) 'a command that would ask is never used'
    $choices = & $apModule { param($r) Get-RdtWizardChoices -DeployRoot $r } $apRoot
    $old = $choices.Applications | Where-Object Value -EQ '{O}'
    Assert-Equal 'True|Old, replaced by Middle' "$($old.Hidden)|$($old.Label)" 'the wizard shows that an application is replaced'
} finally { Remove-Item -LiteralPath $apRoot -Recurse -Force -ErrorAction SilentlyContinue }
