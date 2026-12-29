# A step with a script of its own: it runs as it is written, and leaves nothing for the steps after it.
$osDir = New-TempDir
try {
    Write-TestFile (Join-Path $osDir 'Scripts/File.ps1') "Write-Output 'from the share'; exit 0"
    Write-TestFile (Join-Path $osDir 'TS.xml') @'
<sequence><step name="Own" type="BDD_RunPowerShellAction" continueOnError="true"><defaultVarList>
<variable name="ScriptText" property="ScriptText">param([string]$Name)
# %OSDComputerName% stays, and 1..2 | % { $_ } % works
Write-Output "Grüße an $Name, $((1..2 | % { $_ * 2 }) -join '+')"
Write-Output "file: $PSCommandPath"
if ($Name -eq 'BAD') { exit 7 }
</variable><variable name="Parameters" property="Parameters">-Name "%OSDComputerName%"</variable></defaultVarList><action>cscript.exe "%SCRIPTROOT%\ZTIPowerShell.wsf"</action></step>
<step name="File" type="BDD_RunPowerShellAction"><defaultVarList><variable name="ScriptName" property="ScriptName">File.ps1</variable><variable name="Parameters" property="Parameters"></variable></defaultVarList><action>cscript.exe "%SCRIPTROOT%\ZTIPowerShell.wsf"</action></step></sequence>
'@
    $run = { param($name)
        $log = Join-Path $osDir "$name.log"
        $done = Invoke-RdtTaskSequence -Path (Join-Path $osDir 'TS.xml') -Variables @{ DEPLOYROOT = $osDir; SCRIPTROOT = (Join-Path $osDir 'Scripts'); OSDComputerName = $name } -LogPath $log -StatePath (Join-Path $osDir "$name.json")
        [pscustomobject]@{ Text = Get-Content -LiteralPath $log -Raw; Variables = $done.Variables } }
    $good = & $run 'PC 01'
    Assert-Contains $good.Text 'Grüße an PC 01, 2+4' 'the script gets its parameters, and % in it is left alone'
    Assert-Contains $good.Text 'from the share' 'the next step runs its own file'
    Assert-True (-not $good.Variables.ContainsKey('ScriptText')) 'the script is no variable of the deployment'
    $file = [regex]::Match($good.Text, 'file: (.+\.ps1)').Groups[1].Value
    Assert-True ($file -and -not (Test-Path -LiteralPath $file)) 'its file is gone afterwards'
    Assert-Contains (& $run 'BAD').Text 'script exited 7' 'its exit code counts'

    # What went wrong, in one line.
    $say = { param([string[]]$lines) & (Get-Module Rdt) { param($l) Get-RdtScriptErrorText $l } $lines }
    Assert-Equal ': Name is not valid. Use {}.' (& $say 'ParserError: x.ps1:3', 'Line |', '   3 | Write-Output', '     |   ~~~~~', '     | Name is not valid.', '     | Use {}.') 'the message of PowerShell without its frame'
    Assert-Equal ': tool: no such file|' "$(& $say 'first', 'tool: no such file')|$(& $say @())" 'else the last line, or nothing'
    $step = { param($text, $off) "<sequence><step name='Mine' disable='$off'><defaultVarList><variable name='ScriptText'>$text</variable></defaultVarList></step></sequence>" }
    $problems = { param($xml) @(& (Get-Module Rdt) { param($x) Get-RdtOwnScriptProblems -Sequence ([xml]$x) } $xml) -join '|' }
    Assert-Contains (& $problems (& $step ("Write-Output 1`n" + 'Write-Output &quot;$Name: x&quot;') 'false')) "step 'Mine' has an error in line 2" 'a script that cannot run is found before the deployment starts'
    $good = & $problems (& $step 'exit 0' 'false'); $off = & $problems (& $step 'if (' 'true')
    Assert-Equal '|' "$good|$off" 'a good one is no problem, and a step that is off does not count'
} finally { Remove-Item -LiteralPath $osDir -Recurse -Force -ErrorAction SilentlyContinue }
