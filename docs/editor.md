# Editing sequences, applications and versions

What the console offers for authoring, beyond the guided builder and the grids of [the web UI](04-WEB-UI.md).

## Duplicate a task sequence

**Duplicate** in the list or on the page of a sequence makes a copy with a new name and ID. The copy has the steps, the
answer file, every other file in the Control folder and the settings of the catalog entry. Machine records and rules
keep using the original. A sequence of the guided builder stays one.

`POST /api/task-sequences/{id}/duplicate` with `{"name": "...", "id": "..."}`. Without an ID one is made from the name.
409 when the ID or its folder exists.

## Step editor

**Edit steps** on a sequence opens its groups and steps as a tree. It works for every sequence that RDT can read, also
imported ones.

- Move a step by dragging it, or with `Alt` and the arrow keys: up and down also go into and out of open groups, left
  takes a step out of its group, right puts it into the group above. `Delete` removes it. `Ctrl Z` and `Ctrl Y` undo and
  redo, `Ctrl S` saves.
- **Add step** offers the kinds of step the engine knows, with fields for what they need. Every step has a name, a
  description, the phase it runs in, success codes, **Enabled**, **Continue after an error**, conditions and variables.
- The step that formats the disk shows its partitions as a table, with the types, file systems and units the engine
  takes. **Add partition** puts the new one before a partition that takes the rest of the disk. RDT warns when a
  partition no longer fits. The variables behind the table are under **Advanced**, **Show all**.
- The first line of the tree is the sequence itself: its name, description and variables.
- Attributes, elements and comments that RDT does not know stay where they are, also when a step moves. They are listed
  under **Kept as it is**. **Edit this step as XML** changes them.
- Nothing is written before you save. RDT refuses a step without a name, success codes that are no numbers, broken XML,
  and an application or image that is not in the catalog. It also refuses when somebody else changed the sequence since
  you opened it.
- **Run your own script** keeps a PowerShell script in the sequence itself. It runs in PowerShell 7 as it is written: `%` in it is
  left alone. Values come in through **Parameters** and `param()`, such as `-Name "%OSDComputerName%"`. A script that
  belongs to several sequences is better a file in `Scripts`, with **Run PowerShell script**. A script that PowerShell cannot
  read stops the deployment before the disk is erased. Do not write passwords into it.
- **Also offer** at the step that installs Windows names more images. See [several images](#several-images-in-one-sequence).
- An imported sequence opens here. **More** has its XML, its versions and the rest.
- A sequence of the guided builder stays one as long as the builder has a field for every change.

### Convert a sequence from MDT

MDT writes most steps as calls of its scripts, with settings only MDT reads. They work as they are. **Convert** makes
them steps like those of **Add step**: with a type, without what nothing reads, and without steps that do nothing in RDT
(copy scripts, WinRE for Windows 7, migration file for USMT 3). Names, order, groups, conditions, phases and settings stay.
Command lines and scripts that RDT does not know stay as they are. The dialog lists every change, and can also remove
what is switched off. The result is in the editor, not on the share: look through it, undo it or save it.

### Several images in one sequence

Tick more images under **Also offer**, for example Pro and Enterprise in German and English. The wizard then asks for
**Windows edition** and **Windows language** below the list of sequences, and Windows speaks the language of the image.
Images that edition and language do not tell apart are listed by name.

- The steps, applications and drivers are the same for all of them. **Built-in apps** has its choice for each image.
- Edition and language come from the image. The rules or a machine record can choose with `WindowsEdition` and
  `WindowsLanguage`: the wizard starts with that, and a deployment without the wizard uses it. It stops before the disk is
  erased when the sequence does not offer what they ask for.
- Sites get all images that a sequence released for them offers.
- An older engine or boot image ignores the choice and installs the image under **Operating system**.

A deployment that is running notices a changed sequence at its next restart and stops, as with every other edit.

- `GET /api/task-sequences/{id}/steps` - The tree, its `revision` and the kinds of step
- `PUT /api/task-sequences/{id}/steps` (admin only) - Save the edited tree. Each node names the element it came from in
  `ref`. 409 when the revision is no longer the current one
- `GET /api/task-sequences/{id}/convert?removeOff=false` - The converted tree and the `changes`. It writes nothing

## Upload installers

**Upload installer** on the page Applications makes a new application from files or a folder on your computer.
**Upload files** in the record of an application adds files to it or replaces them. Only an admin can do that.

- The files wait in a hidden folder beside the applications until all have arrived. Only then they move into the folder of
  the application, all or none. PCs, other shares, media and sites never see half an upload.
- After a broken connection the browser tries again by itself. After closing the page, choose the same files again: the
  upload goes on where it stopped. An upload in which nothing arrived for seven days is removed when the next one starts.
- RDT asks before it replaces files, and keeps the old ones when a move fails. An upload has no undo.
- The volume of the share must have space for the whole upload and 512 MB more. `RDT_UPLOAD_LIMIT_GB` sets the largest
  upload, default 30. A path in the folder can have 200 characters.
- Afterwards RDT suggests a silent command line: for MSI, MSP, MSU, app packages and scripts, and for programs made with Inno
  Setup, NSIS, WiX, InstallShield, Advanced Installer, Squirrel, Wise or InstallBuilder. For an unknown program it is a
  guess and marked as one. Test it once. **Suggest a command line** in the menu of an application does the same later.

A proxy in front of the console must let requests of 8 MB through (`client_max_body_size 10m` in nginx).

- `POST /api/uploads` (admin only, like all of these) - `{"application": "{...}", "files": [{"path": "setup.exe", "size": 1234, "modified": 0}]}`.
  The answer has the `id`, the size of a `chunk` and what was `received` of each file. The same list again returns the same upload
- `PUT /api/uploads/{id}/files/{number}?offset=0` - The next piece of a file, as it is. 409 when another offset is next
- `POST /api/uploads/{id}/publish` - `{"replace": false}`. 409 when a file is missing or already there
- `GET /api/uploads`, `GET` and `DELETE /api/uploads/{id}` - Uploads that are not finished
- `GET /api/applications/{guid}/installers` - Installers in the folder of an application and their command lines

## Version history

Every change of a control file through RDT keeps the version before it: rules, catalogs, sequences with their answer
files, and machine records. **Version history** in the share tree lists the changes with time, role and what was done.
**Versions** on a sequence or on the Settings page shows only those of its files.

- The difference shows XML with one element on each line, whatever the file looks like.
- Passwords, tokens, product keys and PINs are hidden for everyone. A changed one is marked as such. RDT finds them by
  the name of the rule, variable, element or option, and hides the same value wherever else it stands in these files. A password
  that nothing marks as one, for example alone in a comment, is shown.
- **Restore** puts back the state before or after a change. It first shows what that does to the files as they are now.
  A restore is a new change, so it can be undone and has a version of its own. It is refused when a sequence or
  machine would then use an application or image that is gone.
- Changes that the winget job or an import from MDT makes are listed as those of a job.
- An edit made in another program appears as "Outside RDT" as soon as RDT changes the same file again. Only the last
  state before the change by RDT is known.

Versions hold passwords, so they are kept outside the share, where PCs cannot read them:

| Variable | Meaning |
| --- | --- |
| `RDT_VERSIONS_DIR` | Folder of the versions. Default: `%ProgramData%\RDT\versions`, or `/var/lib/rdt/versions`. It must be outside the share. A folder that RDT creates is open only to its account and administrators |
| `RDT_VERSIONS_KEEP` | Versions kept of each file, default 100 |
| `RDT_VERSIONS_DAYS` | Versions are deleted after this many days, default 365 |

The versions of one share take at most 512 MB; then the oldest go. In a container put `/var/lib/rdt` on a volume, or the
versions are gone with the next image. Back up the folder like the share, and treat it as secret.

- `GET /api/versions?file=Control/SEQ&below=120` (admin only) - Changes, newest first, 100 at a time. `file` is a file or a folder
- `GET /api/versions/{id}` - The difference. With `?restore=before` or `after`: what a restore would change
- `POST /api/versions/{id}/restore` - `{"state": "before", "files": ["Control/CustomSettings.ini"]}`. Without `files` all
  files of the change
  The answer lists under `empty` the passwords that the server no longer has: `[{"file": "...", "place": "..."}]`.

## Branding

**Branding** on the Settings page sets a name, an accent colour and a logo for the share. The console, the deployment
wizard and the progress screen show them. Leave a field empty for the default.

- The logo is a PNG or JPEG picture of at most 512 KB, 32 to 1024 pixels on each side. SVG is refused, because it can hold
  scripts.
- White text must be readable on the colour: RDT refuses a contrast below 4.5 to 1 and names a darker shade that works.
  Lighter and darker shades for the dark theme and the dark deployment screens are derived from it.
- The settings are in `Control\Branding.json` and `Control\BrandingLogo.png` or `.jpg`, so offline media and other sites
  carry them. The boot image keeps the default look until it has reached the share.
- Every share has its own, but `rdt share sync` copies them like every control file. To keep those of the other share, add
  `--preserve Control/Branding.json --preserve Control/BrandingLogo.png`.
- The console loads name, colour and logo without a token, because the sign-in shows them too.

- `GET /api/branding`, and for admins `PUT /api/branding` with `{"name": "...", "accent": "#0f5ea8"}`, `PUT` and `DELETE
  /api/branding/logo` with the picture as the body

## Language

The console and the deployment screens speak English and German.

- **Console**: the language of the browser, or the one chosen under **Language** in the menu at the top right. The choice is
  kept in the browser.
- **Wizard, progress and failure screen**: `RdtLanguage=de` or `en` in the rules. Without it the keyboard decides
  (`KeyboardLocale`, in the boot image `KeyboardLocalePE`), then the Windows language (`UILanguage`, `UserLocale`). Put
  `RdtLanguage` into `Bootstrap.ini` as well for the first seconds before the share is reached.
- Logs, error details that come from Windows or from the log, names of your own steps and applications, and the
  finish page stay as they are. Steps with the names that the guided builder gives them are translated.

A text without a translation appears in English. To add a language, copy the German file and translate it:
`powershell\engine\Rdt\Text.<language>.json` for the deployment screens, `crates\rdt-ui\assets\lang\<language>.json` for
the console, which also needs its name in `assets\js\language.js` and one line in `lib.rs`. The tests list texts that a
file lacks.
