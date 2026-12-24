# Failed steps, image check and firmware

## When a step fails

The failure screen names the step, the error code with what it means, and the last errors of the log. The person at
the PC then chooses:

- **Retry this step** runs it again and goes on with the sequence.
- **Skip this step** goes on without it. Log, finish summary and monitoring keep it as skipped after an error.
- **Stop** ends the deployment. Nothing continues it by itself, and the automatic sign-in of the new Windows is turned
  off. In the installed Windows the button is called **Stop, finish later**: see the next section.

Skip is only offered where the PC still works without the step: never for disk, image, boot, answer file, user data and
validation steps. A step that erases data asks once more before it runs again.

Without an answer the deployment stops after 60 minutes. While the choice is open, the saved passwords stay encrypted
as during the deployment. Their key is deleted when the deployment stops, or at its end. The choice also comes back
after a restart: in the installed Windows by itself, in Windows PE once the Windows image is on the disk and the PC
starts Windows PE again. Before that, a restart begins the deployment anew. The time goes on while the PC is off. Until
the PC starts again, its disk holds the state and the key, as with any interrupted deployment.

| Rule | Meaning |
|------|---------|
| `FailureChoiceMinutes=60` | How long the screen waits for an answer. `0` does not ask: a failed step stops the deployment at once. |
| `AutomaticStepRetries=0` | How often a failed step runs again by itself, for steps without a count of their own. Up to 20. |

The choice needs the progress screen (`RDT_PROGRESSUI=NO` turns it off, and the choice with it). Monitoring shows
*Waiting for a decision*, and the failure webhook is sent when the wait begins. An administrator can answer with
**View screen**.

## Finish a deployment later

When Windows is installed and works, a deployment that failed, was stopped, or passed over failed steps can be finished
at the PC, also days later. Correct the cause on the share first, then open **Finish RDT deployment** on the desktop or
in the start menu. It asks for administrator rights.

The window lists all steps. Failed steps and steps that did not run are ticked.

- **Run selected steps** runs the ticked ones, in the order of the sequence. In an application step, single applications
  can be ticked. While other steps are open the deployment stays *Failed*, and the list stays on the PC.
- **Finish the sequence** runs everything that is not done yet, failed steps included, and cleans up at the end.
- **Remove from this PC** gives up: the list, its shortcuts and the files of the deployment go.

Some rules of the list:

- A step runs in its current version from the share when a step of the same name, in groups of the same names, is there.
  The list says when it changed, or when the saved version runs. Applications always come from the share. Steps that are
  new on the share are not added.
- Steps of Windows PE, steps that erase data or apply an image, and Sysprep and capture are grey and never run here.
- A step whose condition is not met runs only after a confirmation.

The run is an ordinary one: progress screen, log, time limits, Retry/Skip/Stop, and restarts after which it goes on. In
monitoring and in the history it continues the same deployment. The automatic sign-in is not turned on again: after a
restart the run goes on without anyone signed in.

Passwords are not kept on the PC. They come from the rules or, with passwords on request, from the server. If the share
does not open with the account of the administrator, the window asks for one, and it asks for passwords that were typed
at the start of the deployment. The PC keeps the token of its deployment, which is valid for 48 hours. Later it asks for
a new one for its reports, and passwords on request may be refused.

Without the shortcut, for example after a failure with an older engine, start `Engine\Finish-Rdt.cmd` from the share. It
needs the PowerShell that the deployment left in `C:\RDT` or `C:\Program Files\RDT Deployment`, or an installed
PowerShell 7.

## Interrupted and stopped deployments

- **After a failure**, the next start in Windows PE is a new deployment with the answers given then. To keep the
  installed Windows, [finish the deployment later](#finish-a-deployment-later).
- **A refresh that is interrupted** goes on when the PC starts Windows PE again, also when the old Windows is already
  deleted. Then the PC no longer starts from its disk: start it from the network or a boot stick.
- **A refresh that stopped with the user's files on the disk** (`UserDataLocation=AUTO` or a local path) blocks a new
  deployment, because that could erase the only copy. The PC names the folder and a file `RDT\state\handoff.stopped.json`
  on its disk. Copy the user's files, delete that file, and start again.
- **When the new Windows does not start** and the PC comes back to Windows PE, RDT sends it to its disk again, up to five
  times. A few times are normal for a PC that starts from the network first. After that the deployment is given up with
  a message, and the next start of Windows PE begins a new one. With `SkipWizard=YES` that one asks nothing.
- **When the old Windows starts instead of Windows PE**, nothing runs there. Start the PC from the network or a boot stick.

## Repeats and time limit of a step

These attributes of a `<step>` in `TS.xml` count for command lines and for the steps the engine runs itself. Set them in
the XML editor of the sequence. A sequence that uses them is no longer offered in the guided builder.

```xml
<step type="SMS_TaskSequence_RunCommandLineAction" name="Install the scanner driver"
      retryCount="2" retryPauseSeconds="60" timeLimitMinutes="20"
      disable="false" continueOnError="false" successCodeList="0 3010" description="">
  <action>msiexec.exe /i "%DEPLOYROOT%\Applications\Scanner\driver.msi" /qn /norestart</action>
</step>
```

| Attribute | Meaning | Without it |
|-----------|---------|------------|
| `retryCount` | More tries after a failure, 0 to 20 | `AutomaticStepRetries`, else 0 |
| `retryPauseSeconds` | Pause before each of them, up to 3600 | 30 |
| `timeLimitMinutes` | Limit of one try, 1 to 10080 | no limit |
| `allowSkip="false"` | The failure screen does not offer to skip the step | offered where it is safe |

- A step over its limit is ended with every process it started and fails with 1460. Work that a Windows service does for
  the step, such as an MSI installation in the Windows Installer service, can go on for a while.
- `continueOnError` counts after the last try.
- A step that erases data (partition, format, wipe, apply image, DiskPart commands) is never repeated by itself, whatever
  the attributes say. A firmware update has no time limit.

## Check of the Windows image

Before the first step that erases data, the PC reads the image file and compares it with its recorded SHA-256. A damaged
or half-copied image stops the deployment while the old system is still there. The check has its own row with progress
on the screen, and reads each version of the file once per deployment. It takes as long as reading the image over the
network once.

RDT records the hash when it imports an image from an ISO and when `rdt os update` replaces one. For images that were
there before:

```powershell
rdt os hash D:\DeploymentShare
```

or right-click the image on the page *Operating systems* and choose **Record file hash**. The column *File hash* shows
which images have one, and *Outdated* when the file changed since. Record the hash again after you replace an image by
hand: a PC refuses an image that does not match.

The record is `<image>.hash.json` beside the image: `sha256`, `size` in bytes and `modified` in milliseconds since 1970.
Without one, the log says so and the deployment goes on. `VerifyImage=NO` turns the check off. At other sites the
rdt-anywhere agent has checked the file when it downloaded it, so the PC does not repeat that. With
[`PeerCache=YES`](applications.md#peer-caching) the PC checks the image in pieces while it fetches it, after the disk was
prepared; `VerifyImage=YES` also reads it before. A list of pieces that does not belong to this image and its recorded hash
does not count: the PC then reads the image before.

## Error codes

The failure screen, the log, the finish summary and Monitoring explain common codes of Windows, DISM, BCDBoot, DiskPart,
Windows Installer, WinGet, Windows Update, domain join, network shares, Robocopy and the vendor tools. All texts are in
`Engine\Rdt\ErrorCodes.json`, which engine and server share. A code of an unknown program is only explained when it is
unmistakable, because many programs return 1 or 2 for anything.

## BIOS and firmware updates

The option **Update BIOS and firmware** in the guided builder adds a step of the type `RDTFirmwareUpdate` after the
applications. In other sequences, add it behind the restart into the installed Windows:

```xml
<step type="RDTFirmwareUpdate" name="BIOS and firmware updates" disable="false" continueOnError="false"
      successCodeList="0 3010" description="" startIn=""><action>RDTFirmwareUpdate</action></step>
```

It runs Lenovo System Update, Dell Command | Update or HP Image Assistant for BIOS and firmware only. The tool is
installed as for the [vendor update step](guide.md), with the same `VendorUpdateInstaller` and `VendorUpdateRepository`.
Before it starts, the PC must be on mains power with at least 30 % battery, and BitLocker is suspended on the Windows
drive for the next two starts. RDT then restarts the PC, and the sequence goes on.

| Rule | Meaning |
|------|---------|
| `FirmwareUpdate=NO` | Turns the step off for these PCs. |
| `FirmwareUpdateRequired=YES` | A problem fails the step. Without it, there is only a warning. |
| `FirmwareMinimumBattery=30` | Lowest battery charge in percent. |
| `BIOSPassword` | Supervisor password, needed when the PC has one (Dell and HP). |

- **Lenovo:** some updates restart the PC by themselves. The deployment then goes on with this step, three rounds at
  most. Updates that turn the PC off (restart type 4) are left out. System Update takes no supervisor password.
- **Dell:** the password is stored in the settings of the tool while it runs, and removed afterwards.
- **HP:** the password reaches the tool through an environment variable.
- Virtual machines, other makes and Windows PE are skipped.

## BIOS settings

A step of the type `RDTFirmwareSettings` compares BIOS settings with the rules, through the WMI interface of Lenovo,
Dell (PCs since 2018) or HP. It changes nothing until you set `BIOSSettingsMode=APPLY`.

```xml
<step type="RDTFirmwareSettings" name="BIOS settings" disable="false" continueOnError="false"
      successCodeList="0 3010" description="" startIn=""><action>RDTFirmwareSettings</action></step>
```

```ini
[Default]
BIOSSettingsMode=APPLY
BIOSSecureBoot=Enabled
BIOSTPM=Enabled
BIOSBootOrder=disk,network,usb
BIOSSetting001=WakeOnLAN=Disable
BIOSPassword=...
```

| Rule | Meaning |
|------|---------|
| `BIOSSecureBoot`, `BIOSTPM` | `Enabled` or `Disabled`. RDT finds the name and value of the model. |
| `BIOSBootOrder` | Order of the groups `disk`, `network` and `usb`. Entries of no group stay behind them. |
| `BIOSSetting001`, `002`, ... | Any other setting as `Name=Value`, with the name the model uses. |
| `BIOSSettingsMode=APPLY` | Changes what differs. Without it, the step only compares. |
| `BIOSSettingsRequired=YES` | A refused setting, or a difference that was only compared, fails the step. |
| `BIOSPassword` | Supervisor password. It is a secret: encrypted in the saved state, and in no log. |

The log lists every setting as right, changed, different or refused, with the reason. RDT only sets values the PC itself
offers. It does not turn on Secure Boot for a PC that starts in BIOS mode, because its Windows would no longer start.
After a wrong password it tries nothing more: a PC locks its firmware after a few. In the installed Windows, BitLocker is
suspended first and RDT restarts the PC afterwards. In Windows PE the changes count from the next restart of the sequence.
