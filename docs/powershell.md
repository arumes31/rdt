# PowerShell module for administrators

`Rdt.Admin` administers a running RDT server from Windows PowerShell 5.1 or PowerShell 7, also on Linux and macOS. It uses
the [web API](04-WEB-UI.md#api). The deployment engine is another module: this one is only for the computer of an
administrator and never runs on a PC that is being deployed.

## Install

Take `rdt-powershell.zip` from a [release](releases.md) or the folder `powershell/module` of the repository, and copy
`Rdt.Admin` into a folder of `$env:PSModulePath`, for example `Documents\PowerShell\Modules`. Or load it from where it is:

```powershell
Import-Module .\powershell\module\Rdt.Admin
```

## Connect

```powershell
Connect-RdtServer https://rdt.example.com -Token (Read-Host 'Token' -AsSecureString)
Get-RdtServerStatus
```

- The token is a `SecureString`. For scripts, keep it in a vault, for example with the module
  `Microsoft.PowerShell.SecretManagement`. Best is an [API token of your own](users.md#api-tokens): it can do no more than
  you, ends by itself, and the audit trail names you. `RDT_TOKEN` allows everything, `RDT_TECH_TOKEN` what a
  [technician](04-WEB-UI.md#technician-role-and-audit-trail) may do.
- The address needs https, unless the server is on the same computer. `-AllowUnencrypted` sends the token over http anyway:
  everybody on the way can read it then.
- For a [further share](04-WEB-UI.md#more-than-one-share), use its address: `https://rdt.example.com/s/lab`.
- A certificate of your own authority works when the computer trusts it.

## Commands

| Area | Commands |
| --- | --- |
| Server | `Get-RdtServerStatus`, `Get-RdtServerSetting`, `Set-RdtServerSetting`, `Get-RdtAuditEntry` |
| Machine records | `Get-`, `New-`, `Set-`, `Remove-`, `Import-`, `Export-RdtMachine` |
| Task sequences | `Get-`, `New-`, `Set-`, `Remove-RdtTaskSequence`, `Get-RdtOperatingSystem` |
| Applications | `Get-`, `New-`, `Set-`, `Remove-RdtApplication`, `Add-RdtApplication` (to sequences) |
| Deployments | `Get-RdtDeployment`, `Remove-RdtDeployment`, `Get-RdtDeploymentHistory`, `Get-RdtDeploymentLog` |
| Sites | `Get-`, `New-`, `Set-`, `Approve-`, `Block-`, `Unblock-`, `Remove-RdtSite`, `Set-RdtAvailability` (what they get) |
| Rules | `Get-`, `Set-`, `Remove-`, `Test-RdtRule` |
| Everything else | `Invoke-RdtApi`, `Undo-RdtChange`, `Disconnect-RdtServer` |

`Get-Help <command> -Full` describes each one. A list shows four columns, `Format-List *` shows everything.

```powershell
# Records for a delivery of new PCs
Import-Csv pcs.csv | New-RdtMachine -TaskSequenceId W11

# A new version of an application
Get-RdtApplication 7-Zip | Set-RdtApplication -Version 24.09

# What failed this week, and why
Get-RdtDeploymentHistory -Since (Get-Date).AddDays(-7) -Result Failed |
    ForEach-Object { $_.ComputerName; $_ | Get-RdtDeploymentLog | Select-String ERROR }

# What would a PC get?
Test-RdtRule @{ Make = 'LENOVO'; Model = '21AB'; SerialNumber = 'PF123456' }

# A sequence for every other site, and an application for one of them
Get-RdtTaskSequence 'Windows 11' | Set-RdtAvailability -Site All
Get-RdtApplication 7-Zip | Set-RdtAvailability -Site 'Branch office' -Add

# Agents that need attention
Get-RdtSite | Where-Object State -ne Online | Select-Object Name, State, Problem
```

## Safety

- Commands that change something know `-WhatIf` and `-Confirm`. Those that remove something, approve or block an agent, or
  change a server setting ask first. In a script, add `-Confirm:$false`.
- `Undo-RdtChange` takes back the last change of the session within ten minutes. `-Verbose` shows the ID of each change.
- Passwords in rules and machine records show as `(hidden)`. `-ShowSecret` shows them. To set one, use `-SecureValue`, or the
  parameter `-Variable` for a machine record. `Invoke-RdtApi` returns what the server sends, passwords included.
- A rule file that somebody else saved meanwhile is not overwritten.
