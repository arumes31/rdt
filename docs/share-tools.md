# Look after a share

Commands that check, clean up, back up and fill a deployment share. The console has a page for each in the group
**Share**; admins only. Every command takes the folder of the share, best on the server that holds it.

| Command | Changes something |
|---|---|
| `rdt check <share>` | No |
| `rdt doctor <share>` | No |
| `rdt storage <share>` | No |
| `rdt cleanup <share>` | Only with `--yes`: moves to an archive |
| `rdt backup <share> <file or folder>` | Writes the backup |
| `rdt restore <file> <share>` | Only with `--yes` |
| `rdt import mdt <mdt-share> <share>` | Only with `--yes` |

Exit codes: 0 fine, 1 errors found or failed, 2 wrong usage, 130 interrupted. `check`, `doctor`, `storage` and
`import mdt` print JSON with `--json`.

## Check rules, sequences and references

`rdt check` needs only the `Control` folder, no Windows and no network, so it also runs in a build pipeline. It finds
damaged XML, mistakes in the rule files, references that point at nothing (images, applications, task sequences,
profiles, driver folders, machine records) and a risky order of steps. Warnings do not change the exit code.
With [other sites](sites.md#choose-what-a-site-gets) it also names applications that a site does not get although something
there needs them, and rules and machine records with a sequence that not every site gets.

With `--cases <file>` it also runs test cases against the rules: what a PC is, and what the rules must make of it.

```json
[
  { "name": "Lenovo notebook",
    "given": { "Make": "LENOVO", "Model": "21CB", "SerialNumber": "PF0001" },
    "expect": { "TaskSequenceID": "W11", "JoinDomain": null } }
]
```

`null` expects that the variable is not set. The order is that of a deployment: `Bootstrap.ini`, what the PC is,
`CustomSettings.ini`, then the machine record with that serial number, UUID or MAC address. Values are compared without
regard to case. Give the default gateway as `DefaultGateway`. UserExit scripts are not part of it.

### Order of steps

`rdt check rules` lists the rules with their IDs: drivers or offline updates before the image, a disk erased after it,
no answer file, no restart before a step that needs Windows, a step in the wrong phase or one that never runs, domain
join before the network settings, BitLocker before a firmware update, applications after the cleanup, own update
commands without a restart, capture without Sysprep, ignored errors of a critical step, conditions the engine does not
know (such as files and folders), scripts it does not replace, and a secure wipe among other steps. They read the sequence as
a new computer runs it and stay quiet when a condition decides that only the PC can answer. The Windows Update step
restarts by itself, so it never counts as an update without a restart.

The page of a task sequence shows the same notes. **Ignore here** turns one rule off for that sequence. It is kept as
`<LintIgnore>` in its entry in `Control\TaskSequences.xml`.

## Doctor

`rdt doctor` does what `check` does and then reads the files of the share:

- applications, drivers and packages without a source folder, images whose file or index is missing
- command lines and scripts that name files which do not exist
- paths longer than 259 characters as a PC sees them
- scripts and command lines with a password in plain text (the line, never the password) or with the address of another
  server
- files the deployment account cannot read

A file that is moved within a drive keeps the permissions of its old place. The share then looks complete to an
administrator, while PCs get "access denied". On Windows, doctor compares the permissions of every file with the account
in `Bootstrap.ini`, or the one after `--account`, and its groups. It reports folders and prints the `icacls` command for
each: `/reset` where the folder above gives the right to read, or else `/grant`. `/reset` also removes permissions that
somebody set there on purpose, so read the folder names first. Run it as an administrator on the server that holds the
files. It does not look at the permissions of the network share itself (`Get-SmbShareAccess`). On Linux this part is
left out. `--no-rights` skips it.

Findings in texts are hints: a script can build a path or a password in ways that no reading finds.

## Storage and cleanup

`rdt storage` lists the largest content, what nothing uses, catalog entries that nothing uses, and with `--duplicates`
large files that are there more than once.

Content counts as unused when no catalog names it and no rule, task sequence, machine record, command line or script
mentions it. Disabled steps, answer files and `Packages\LanguagePacks` count as used. While a catalog is missing or
damaged, nothing in its folder counts as unused, and while a task sequence is damaged, nothing at all does. When a script
builds a path with a variable (`$share\Applications\$name`), nothing in that folder counts as
unused, and the report names the script. Driver packs, captures and ISO files are never offered for cleanup. Images that
`rdt os update` replaced are.

`rdt cleanup <share>` lists what would go. With `--yes` it moves it to `.rdt-state\archive` in the share, which no
deployment, offline medium, site or share sync reads. Content that changed in the last 24 hours stays, and so does all
content of a catalog that changed in that time: a deployment that began before may still need it
(`--idle-hours <n>`). The console refuses a cleanup while a PC deploys. The command cannot know that, so run it when no
PC does.

```powershell
rdt cleanup D:\Deploy                               # what would go, and why
rdt cleanup D:\Deploy --yes                         # move it
rdt cleanup list D:\Deploy                          # what is in the archive
rdt cleanup restore D:\Deploy 20261223-184500       # put it back
rdt cleanup purge D:\Deploy --older-than 30 --yes   # delete it for good
```

The archive is on the same drive, so the space is free only after `purge`.

## Backup and restore

`rdt backup` writes rules, catalogs, task sequences, scripts, answer files, machine records and settings to one ZIP file,
also those of older shares in `Task Sequences`, and reads it back before it gets its name. The schedules of the page **Jobs**,
the settings of the page **Boot images** and the [wipe certificates](identity.md#secure-wipe) are in it as well. `--content` adds
applications, images, drivers, packages, the engine and every other folder except logs, captures and ISO files.

Nobody can save changes while the rules and catalogs are read, which takes seconds. The content follows without the lock. A file
of the content that somebody changes or deletes before its turn is left out, and the command and the page name it: make
another backup then. Files and folders in the root of the share whose name begins with a dot (`.DS_Store`, `.git`, a recycle
bin) are left out and named too.

**The file holds the passwords of the share.** Only administrators, SYSTEM and its owner can open it. A copy on another
device needs the same care. A target inside the share is refused.

With [passwords on request](identity.md) they come from the store of the server (`RDT_PASSWORDS_DIR`) into the backup. A
restore puts them back into the store when it is on for the share, and otherwise into the files, where PCs can read them.
So a backup also works on a new server, and one made before or after you turned it on does no harm.

Files that cannot be read stop the backup. Links to other places are not followed; the command names them.

With a folder as the target the file is named after the time in UTC, and `--keep <n>` deletes older ones in that folder. It counts
only backups of the same share, and those with content apart from those without. A file that cannot be read is named and
stays.

```powershell
rdt backup D:\Deploy E:\Backup\ --keep 14
rdt restore E:\Backup\rdt-backup-20261223-184500.zip D:\Deploy         # lists the changes
rdt restore E:\Backup\rdt-backup-20261223-184500.zip D:\Deploy --yes   # writes them
```

A restore replaces and adds files, and never deletes one that the backup does not have. A wipe certificate that the share has
already is never replaced. Everything in `Control` changes in one step. It is not part of the undo in the console.

**Schedules:** stop the server before a restore. It reads the schedules when it starts, and a running server writes its own over
them. A restore starts no job by itself. After the next start of the server the restored schedules count again, also in a copy
of the share on another server: a job that missed its time meanwhile starts at once if **Make up for a missed run** is on.

The button on the page **Backups** writes to `RDT_BACKUP_DIR`, by default `%ProgramData%\RDT\backups` or
`/var/lib/rdt/backups`, and keeps the newest 10 with content and the newest 10 without (`RDT_BACKUP_KEEP`). In a container,
mount a folder there. What the server keeps outside the share is not part of a backup: its settings (`.env`), monitoring, statistics
and alerts (`RDT_STATE_DIR`), the version history (`RDT_VERSIONS_DIR`) and the state of the site agents. Back up
[these folders](04-WEB-UI.md#server-settings) as well.

## Import from MDT

`rdt import mdt \\old01\DeploymentShare$ D:\Deploy` looks at an MDT share and says for each part whether it comes over as
it is, is converted, needs attention or has no equivalent. The old share is only read.

- **As it is:** applications, images, drivers with their folders, packages, task sequences with their answer files,
  selection profiles, `$OEM$`.
- **Converted:** the address of the old share in command lines, task sequences and rules. In an application's command line
  the new address takes its place (`--deploy-root`, by default the one in `Bootstrap.ini`), because the engine passes
  that line to Windows without putting in variables. Elsewhere it becomes `%DEPLOYROOT%`.
- **No equivalent:** database rules (use machine records), `SLShare` (the server keeps the logs), monitoring of MDT, linked
  shares, media and boot images. Such lines of the rules stay as comments with the reason.
- **Needs attention:** own `.wsf` and `.vbs` scripts that use `ZTIUtility.vbs`, an order of steps that fails here, missing
  files, other servers.

```powershell
rdt import mdt \\old01\DeploymentShare$ D:\Deploy --yes --only sequences,rules
rdt import mdt \\old01\DeploymentShare$ D:\Deploy --yes --item "sequence:W11" --item "drivers:WinPE"
```

What a chosen task sequence or application needs comes along. Files are copied, never moved, so they get the permissions
of the new share. After an interruption the same command goes on: files that are there with the same size and time are
not copied again. The catalogs are written at the end, in one step.

Entries and files this share has already stay as they are unless you add `--replace`, also those that somebody makes while the
import copies. An application whose folder has other
files here is left out, and nothing replaces the folder of another entry. If the share has rules of its own, the converted
ones are written beside them as `Control\CustomSettings.from-mdt.ini`, without their passwords. With passwords on request,
passwords of the old rules and answer files go to the store. The report is in `Logs\mdt-import-<time>.json`. Run
`rdt doctor` afterwards.
