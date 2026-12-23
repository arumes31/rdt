# Passwords, recovery keys, domain join, compliance and secure wipe

Everything here is off until you turn it on. Rules go into `CustomSettings.ini` or a machine record.

## BitLocker recovery keys

`BdeRecoveryKey` (or `OSDBitLockerCreateRecoveryPassword`) says where the recovery key of the encrypted drive goes.

| Value | Backup |
| --- | --- |
| `AD` | Active Directory |
| `ENTRA` or `AAD` | Entra ID. The PC must have joined it before the BitLocker step runs. |
| `AD,ENTRA` | Both |
| `AUTO` | What the PC has joined when the step runs |

RDT looks for the entry Windows logs when the directory has the key: event 784 or 783 for Active Directory, 845 for Entra ID.
Only then the backup counts as proven.

`BdeRecoveryKeyFile` decides about the readable text file on the drive that `BdeKeyLocation` names:

| Value | File |
| --- | --- |
| Not set | Only when no backup is proven |
| `YES` | Always |
| `NO` | Never |

**What changed:** with `BdeRecoveryKey=AD`, RDT wrote that file after every backup. Now it does not when the backup is proven.
Set `BdeRecoveryKeyFile=YES` to keep the old behavior. A backup that failed stopped the step before the file was written.
Now the file is written, the step goes on, and the log has a warning. When there is no backup and no other drive for the
file, the step still fails with code 6720: the drive is encrypted and nobody has its key.

## Passwords on request

The share holds passwords in readable files, and every PC and technician with access to the share can read them. With
passwords on request they are in a folder only the server can read. The files keep empty places. When a deployment starts, the
PC asks the server for the passwords over HTTPS.

It covers `CustomSettings.ini`, `Bootstrap.ini`, `Machines.xml` and the answer files (`Unattend*.xml`) of the task
sequences. Passwords inside task sequences, scripts and command lines are not recognized and stay where they are.

### Turn it on

1. Set `RDT_EVENT_TOKEN` on the server, and `EventToken` and `EventService=https://...` in the rules.
2. Run `rdt share update`, and build and roll out new boot images. An older boot image does not ask, and deploys with empty
   passwords.
3. Set `RDT_PASSWORDS_DIR` if the default folder does not suit you: `%ProgramData%\RDT\passwords`, or
   `/var/lib/rdt/passwords`. In a container it must be on a volume.
4. Open **Passwords** in the console. It lists what will move. Choose **Keep them on the server**.
5. Add the folder to your backup. Without it no PC can deploy.
6. Change the passwords. Old backups of the share still have the old ones.

**Put them back into the files** reverses it. Nothing else is lost.

If the folder is lost and there is no backup, no rule file can be saved and no PC can deploy. **Turn it off without the
passwords** ends that. The places stay empty until you enter new passwords.

### What stays readable

- `EventToken`: a PC proves its deployment with it.
- `UserPassword` in `Bootstrap.ini`: a PC opens the share with it. The boot image has a copy of the whole `Bootstrap.ini`, so
  build a new one when that file had other passwords.

### What a PC gets

A PC gets the passwords of the rules, of the machine record that matches its serial number, UUID or MAC address, and of the
answer file it uses. It sends a proof made from `EventToken` and the ID of its deployment. The proof ends with the deployment,
and the audit trail notes each request.

Somebody who can read the share can read `EventToken` too, and ask in the name of a PC. The gain is that passwords are no
longer in copies and backups of the share, that they do not travel without encryption, and that each request leaves a trace.

If the server does not answer, the PC tries for half a minute. Then it stops with the reason, before its disk is erased.

### Edit passwords

Settings and machine records show **kept on the server** in place of the value. Type a new value to replace it. **Passwords**
replaces those in answer files. No page and no answer of the API shows a stored value. Undo does not work for a change of
a password. The version history does not have stored passwords either: when it brings back a sequence, a machine record or a
line that was deleted, it lists the passwords that are empty now. Enter them again. A copy of a sequence has the passwords of
the original.

A password that somebody writes into a file by hand still works, and is readable. **Passwords** shows it and moves it.

### Copies of the share

- **Offline media** and shares filled with `rdt share sync` work without the server, so they carry the passwords in readable
  files, as before. Run `rdt media update` and `rdt share sync` on the server, with the same `RDT_PASSWORDS_DIR`. Elsewhere
  they stop with an error.
- Do not turn it on for a share that `rdt share sync` fills: the next sync brings the passwords back.
- **rdt-anywhere** agents work as before. They get the passwords from the master for each deployment.

## Offline domain join

A PC joins the domain without a domain controller in reach. The computer account is prepared beforehand, and WinPE writes it
into the new Windows.

1. Open **Offline domain join** and choose **Prepare**. The server needs Windows, and its account needs the right to create
   computer accounts. Otherwise run `djoin /provision /domain corp.example.com /machine PC-0001 /savefile join.txt` on a PC of
   the domain and choose **Upload a djoin file**.
2. Set `OfflineDomainJoin=YES` for the PC. The form does it when the PC has a machine record.
3. The computer name must be known before the deployment starts, and must be the prepared one.

The prepared join works like the password of the computer account. It is in the folder of the passwords, outside the share. The PC
that takes it can take it again until it has used it, no other PC can. Then the server deletes it. A join that was taken and
never confirmed is deleted after a day.

RDT runs `djoin` of WinPE or of the new Windows. When that does not work, Windows Setup joins with the answer file. In both cases
the domain, account and password for a normal join are removed from the PC's answer file. The PC needs its domain controller
when a user signs in for the first time.

## Built-in Windows apps

**Built-in apps** keeps one list per Windows image, in `Control\BuiltInApps.json`. **Read the image** finds the apps of the image
with DISM, which needs a server with administrator rights, or with `wimlib-imagex` (package `wimtools`) on Linux. Without it the page
shows the usual apps of Windows 11.

Turn on **Remove built-in apps** in the task sequence. The step (`RDTRemoveApps`) runs in WinPE after the image was applied. In
a step for the running Windows it also removes the apps from the users. `RemoveBuiltInApps=Microsoft.BingNews,...` adds names by
rule.

The Store, App Installer (winget), Windows Security and the runtime frameworks stay, whatever the list says.

## Compliance check

Turn on **Check compliance** in the task sequence. The step (`RDTCompliance`) is the last one. It compares the PC with these rules:

| Rule | Wanted |
| --- | --- |
| `ComplianceBitLocker=YES` | Protection of the Windows drive is on. A drive that still encrypts fails. |
| `ComplianceTpm=2.0` | An active TPM of this version or newer |
| `ComplianceSecureBoot=YES` | Secure Boot is on |
| `ComplianceDefender=YES` | Defender and its real-time protection are on, and its definitions are at most `ComplianceDefenderDays` old (7) |
| `ComplianceFirewall=YES` | The firewall is on for every network type |
| `ComplianceUpdates=YES` | Windows Update finds no missing update. This can take some minutes. |
| `ComplianceJoin=corp.example.com` | The PC is in this domain. `ENTRA` and `WORKGROUP` work too, and `corp.example.com,ENTRA` wants both. |
| `ComplianceApplications=YES` | Every application of this deployment was installed, and is still registered when it has an uninstall key |
| `ComplianceFail=YES` | A failed check fails the deployment |

A check without a rule is **not applicable**. A state that cannot be read fails its check. The finish summary and the page
**Compliance** show the results, and the page exports them as CSV. They stay as long as the finish summaries.

## Secure wipe

For a PC that leaves the company. It erases every internal disk and writes a certificate to the server.

1. Open **Wipe certificates** and choose **Offer secure wipe on PCs**. It creates the task sequence `SECURE-WIPE`.
2. Start the PC into WinPE. It asks whether to install Windows or to erase the PC for good.
3. It lists the disks and what it will do with each. Type the serial number or the name of the PC, and your name.

**It cannot start by accident.** It starts only from that choice, in WinPE, after that approval. Rules, machine records,
`SkipWizard=YES` and a restart cannot start it. A task sequence that mixes the wipe with other steps does not run. USB disks
and the disk with the deployment media stay as they are, and the certificate says so.

| Disk | Ways, in this order |
| --- | --- |
| NVMe | Sanitize with crypto erase, sanitize with block erase, the erase the drive chooses, overwriting |
| SATA | Secure erase of the disk (enhanced if it has that), overwriting |
| Others, also behind a RAID controller | Overwriting |

Before each way RDT writes a mark to 256 places of the disk, and afterwards reads them. If one still shows the mark, or the disk
refuses, the next way follows. Overwriting takes hours on large disks. It does not reach the spare areas of an SSD: the
certificate says that and calls the result *Clear* instead of *Purge* (NIST SP 800-88).

Many PCs freeze the security of SATA disks at start. The secure erase is then refused and RDT overwrites. If a secure erase fails
halfway and the disk asks for a password, it is `RDT`.

The certificate has the serial numbers of PC and disks, the method, the result, the times and the technician. Open it from
**Wipe certificates** and print it, or save it as PDF. It is in `Logs\WipeCertificates` and is not deleted with the other logs.
Without a connection to the server nothing is erased. If the connection breaks afterwards, the PC keeps the certificate beside
its log and says so: copy it before the PC restarts.
