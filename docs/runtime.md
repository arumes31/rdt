# Deployment runtime

## Deployment share access

For UNC deployment roots, the engine brings up the network in WinPE, resolves
the server name, and connects to the share over SMB. The progress screen and log
identify DNS and SMB separately. Unavailability is retried. Authentication and
access errors identify the share and Windows error code and stop immediately.
When Windows reports error 1219, an existing session may be reused if it can
open and read the selected root's `Control\CustomSettings.ini`. The engine
leaves the existing session in place.

Set `WinPENetworkDriverPath` in the launch image's `Bootstrap.ini` to a local
INF file or a directory containing NIC driver INFs. If WinPE does not acquire
an IPv4 address during the initial wait, the engine loads the packaged INF files
with `drvload`, runs `wpeutil InitializeNetwork` again, then waits for DHCP.
For example, stage the driver into the boot image and set
`WinPENetworkDriverPath=X:\NetworkDrivers`.

## Applications and vendor tools

`MandatoryApplications001`, `MandatoryApplications002`, and the rest of the
mandatory application list are validated before the first task sequence action.
The engine checks that each required application and dependency exists in
`Control\Applications.xml`, is enabled, and has an installer or dependencies.
The check includes applicable step defaults. Requirements that depend on values
only available at runtime are checked at installation. An explicit single-app
step fails if its catalog is missing. Optional application IDs missing from
the catalog produce warnings.

Specify `<EstimatedInstallSeconds>180</EstimatedInstallSeconds>` on an
application to estimate installer time. RDT totals the selected application
installers for the task sequence, including dependencies and applications
selected by a step. Each unique installer counts once. An installer without
an estimate contributes 120 seconds. The total is logged and exposed in the
`RdtEstimatedApplicationSeconds` deployment variable. The estimate describes
the selected applications known at sequence startup.

Installer output and error streams are drained concurrently and included in
the deployment log with the installer exit code on failure. Optional failures
are collected by application ID and reported together at the end. Set
`RetryOptionalApplications=YES` to retry the group once automatically. The
engine offers a retry on an interactive console or through a 60-second graphical prompt
when running in an interactive desktop session with the wizard enabled. For SYSTEM
sessions without an interactive desktop, choose a retry policy in advance.
Set `RetryOptionalApplications=NO` to suppress the offer. An unsuccessful
retry leaves a warning with the IDs still failing. A required install or a
step that explicitly selects a single application keeps its step failure
behavior. With a **Check compliance** step the retry comes before the check,
and so does the restart when the applications asked for one.

Each installer has a time limit of 60 minutes. An installer that is still
running then, usually because it waits for an answer in a window nobody sees,
is stopped together with every process it started, and its application counts
as failed (optional or required as above). Set `ApplicationTimeoutMinutes` to
change the limit, or to 0 to turn it off. After a stopped MSI installer the
Windows Installer service can still be busy, so the next MSI may fail with 1618.

Exit codes 0, 3010 and 1641 mean success, and so do those that the variable
`ApplicationSuccessCodes` of the step lists (`0 3010 5`). A list in the
`<SuccessCodes>` element of an application in `Control\Applications.xml`
replaces all of them for this application. Separate the codes with spaces or
commas.

Applications that indicate a pending restart share the next task sequence
reboot boundary. If the sequence reaches its end with requests pending, the
engine schedules one final restart. Configure installers to defer their own
restarts so RDT can persist the task sequence before rebooting.

[Applications](applications.md) describes recorded installer hashes, replacements, parallel downloads
and peer caching.

An already installed vendor update tool is used directly. For a tool that still
needs to be installed, provide `Tools\VendorUpdate\Lenovo\installer.msi`,
`Tools\VendorUpdate\Dell\installer.msi`, or
`Tools\VendorUpdate\HP\installer.msi` in the deployment share. To select a
different local package, set `VendorUpdateInstaller` to its absolute path or a
path relative to the share. MSI packages are installed quietly with reboot
suppression. For an EXE, set `VendorUpdateInstallerArguments` to the vendor's
silent, no-restart options. RDT tries winget if the selected package or
installation does not provide the tool.

## Speed settings

These are on by default. `NO` in the rules turns one off.

| Setting | During the deployment | At the end |
| --- | --- | --- |
| `HighPerformancePowerPlan` | The power plan High performance is active | The plan of the new Windows is back |
| `DefenderStagingExclusions` | Defender does not scan `RDT`, `MININT`, `SWSetup`, `Windows\Temp` and the temporary folder on the system drive. This applies in Windows, not in Windows PE | The exclusions that RDT added are removed, also after a failure |
| `SkipFirstLogonAnimation` | The policy `EnableFirstLogonAnimation` is 0, so the first sign-in is quicker | After a successful deployment the policy is as it was in the image |

## Windows Update

Windows Update logs the stage, update ID, title, HRESULT, and attempt number
for an individual failure. A successful installation clears its failure count.
After two failed attempts, that update is named and skipped on subsequent
searches for the deployment. Other updates continue, subject to the overall
limit of eight rounds. The counts survive a task sequence reboot.

When monitoring is configured, event 41017 reports the update ID and percentage
at the start, during transfer, and on completion of each successful download.
The Windows Update Agent provides the per-update progress and result data.
[Microsoft Windows Update Agent download progress reference](https://learn.microsoft.com/en-us/windows/win32/api/wuapi/nn-wuapi-idownloadprogress)

## Phase numbers and simulation

The deployment starts at phase 1. Task sequence phase changes and boot handoffs
advance the phase number. Logs and progress JSON include the current number.
The handoff snapshot records the current and next numbers, including a FullOS
to FullOS restart. Older snapshots can still be resumed. Monitoring event
41016 announces a planned restart with the current and next phase numbers.
Event 41018 clears that state when execution resumes. For a restart of the
running full OS, RDT registers and queries the resume task before handing
control back to the launcher. If either operation fails, the restart stops
and the client reports a deployment failure.

```powershell
pwsh -NoProfile -File .\powershell\engine\Start-Rdt.ps1 -Share D:\DeploymentShare -TaskSequenceId W11 -Phase WinPE -Simulate
```

Simulation follows reboot boundaries in memory, carries the task sequence
variables and completed steps forward, and applies the same phase gating after
the transition to WinPE or FullOS. It writes the simulation log and progress and
leaves the target image and boot artifacts untouched. The result includes a
list of simulated reboots. Simulation skips deployment hooks and user exits. Verify their results on a disposable target before rollout. Direct callers of `Invoke-RdtTaskSequence` can
request the same behavior with `-Simulate -SimulateReboots`.
