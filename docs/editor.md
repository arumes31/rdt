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
- The first line of the tree is the sequence itself: its name, description and variables.
- Attributes, elements and comments that RDT does not know stay where they are, also when a step moves. They are listed
  under **Kept as it is**. **Edit this step as XML** changes them.
- Nothing is written before you save. RDT refuses a step without a name, success codes that are no numbers, broken XML,
  and an application or image that is not in the catalog. It also refuses when somebody else changed the sequence since
  you opened it.
- A sequence of the guided builder stays one as long as the builder has a field for every change.

A deployment that is running notices a changed sequence at its next restart and stops, as with every other edit.

- `GET /api/task-sequences/{id}/steps` - The tree, its `revision` and the kinds of step
- `PUT /api/task-sequences/{id}/steps` (admin only) - Save the edited tree. Each node names the element it came from in
  `ref`. 409 when the revision is no longer the current one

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
