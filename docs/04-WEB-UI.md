# Web UI and API

Run `rdt serve ./share` with an existing directory. Open http://127.0.0.1:8080.
Set `RDT_TOKEN` before using a non-loopback bind, or add an admin with `rdt user admin <name>`. People sign in with
[an account of their own](users.md), scripts with a token. A token that is entered in the browser stays in that tab only;
**Lock this browser** in the share menu removes it at once.

## The console

The share tree on the left opens the pages, the tool bar holds the actions of the open page, and the status bar shows
whether the share is writable, whether another process holds `write.lock`, a pending journal and the last change.

- **Grids** sort by a click on a column head and filter by the field below it. Tick rows for the actions that work on
  several at once: update from winget, add to a sequence, bundle as a customer profile, export or remove. The menu at the
  end of a row (or a right click) holds the actions for that row.
- **Applications** and **Monitoring** open a record below the grid. Drag the bar above it, or focus the bar and use the
  arrow keys, to resize it. **Used by** lists the sequences with the position of the application, the customer
  profiles and the machine records.
- **Remove** also takes an application out of the sequences and machine records that still use it, once you confirm that.
  An application that a rule in `CustomSettings.ini` names is not removed: the message has the line, change that first.
- A machine record, an application or a sequence that somebody else changed since you opened it is not overwritten. The
  message says so, and what you typed stays in the form.
- **Undo** in the message after a change puts the files of the share back, as long as nobody changed them since. The
  message closes after twelve seconds, or later while the pointer or the focus is on it. Changes to the `.env` file have no undo.
  Later, the [version history](editor.md#version-history) brings files back.
- **Settings** shows both rule files and the server settings in one grid. Edits stay a draft until you save, also when
  you open another page. **Simulate** resolves the draft for one PC and marks the section that supplies each value.
  Saving changes the edited lines only; comments and order stay. A file that somebody else saved meanwhile is not
  overwritten: your edits move on top of it, and you save again. **Raw** edits the whole file.
- **Dashboard** adds a work queue with what needs attention first, and the finished runs per day.
- **Statistics** shows runs per week, durations and repeated failures for up to two years. See
  [Monitoring history and statistics](statistics.md).
- [Editing in the console](editor.md) covers the step editor, uploads of installers, the version history, German and branding.

| Key | Action |
| --- | --- |
| `Ctrl K` | Search PCs, machines, sequences, applications, pages and actions |
| `Alt N` | New task sequence |
| `Ctrl ,` | Settings |
| `Esc` | Close the dialog, menu or navigation. A dialog with text you entered, or with work that would stop, asks first |

## API

The API returns JSON. Send `Authorization: Bearer <token>` for all API calls
when authentication is enabled. See [share locking and recovery](share.md).
The two client event routes outside `/api` have their own authentication rules.

## State
- `GET /api/state` - Get dashboard statistics, health checks and share info
- `GET /api/sites`, and for admins `POST /api/sites`, `PUT` and `DELETE /api/sites/{id}`, `POST /api/sites/{id}/approve` and
  `/blocked` -
  [rdt-anywhere agents](sites.md)
- `GET /api/site-content` - The names of the sites, and what they miss: `gaps`. `POST`, for admins, sets
  [which sites get](sites.md#choose-what-a-site-gets) several entries:
  `{"applications": ["{...}"], "sequences": ["ID"], "sites": ["all"], "add": false}`. `sites` has IDs, or `all`, or nothing
  for the main share only. With `add` the entries keep the sites they have.
- `GET /api/status` - Write lock, pending journal, running and failed deployments and the last change
- `POST /api/undo/{id}` - Undo one change. A changing request that can be undone answers with the ID in `X-RDT-Undo`.
  409 when a file changed since or when a sequence or machine would then use an application or image that is gone,
  404 after ten minutes or a restart.

## Passwords, domain join, built-in apps, compliance and wipes

See [the guide](identity.md). No answer has a password or a prepared join.

- `GET /api/passwords` (admin) - Places of passwords, whether each is stored or readable, and what is missing to turn it on
- `POST /api/passwords` - `{"on": true, "bootImages": true}` moves them to the server, `{"on": false}` puts them back.
  With `"abandon": true` it also works when the folder of the passwords is lost: they are gone then.
- `PUT /api/passwords` - Replace one: `file` and `key` from the list, and `value`
- `PUT /api/settings/{file}` answers 412 when a save would delete a stored password. Send `"forget": true` to do it.
- `GET /api/domain-join`, and for admins `POST /api/domain-join`, `POST /api/domain-join/upload`, `DELETE /api/domain-join/{computer}`
- `GET /api/built-in-apps`, and for admins `PUT /api/built-in-apps/{guid}` and `POST /api/built-in-apps/{guid}/scan`
- `GET /api/compliance` and `GET /api/compliance.csv` (times in UTC)
- `GET /api/wipes`, `GET /api/wipes/{id}` (HTML to print), and for admins `POST /api/wipes/sequence`
- `POST /events/passwords`, `/events/offline-join` and `/events/wipe` are for PCs. The bearer token is the HMAC-SHA256 of
  `<purpose>:<deployment>` with `RDT_EVENT_TOKEN` as the key. The event token itself does not open them.

## Task Sequences

The guided editor stores `minimumTpmVersion` as `MinimumTpmVersion` in the global variable list.
Choose 1.2, 2.0 or the default from the deployment rules. Use **Edit conditions** in the XML panel
to select a step or group and nest AND / OR groups. **Apply to XML** updates the draft.
Review it and use **Save XML**. Custom conditions may move the sequence into XML editing mode.
- `GET /api/task-sequences` - List all task sequences
- `GET /api/task-sequences/{id}` - Get task sequence details
- `PUT /api/task-sequences/{id}/xml` - Replace the sequence XML
- `POST /api/task-sequences` - Create new task sequence
- `PUT /api/task-sequences/{id}` - Update task sequence
- `DELETE /api/task-sequences/{id}` - Delete task sequence

`GET` of a sequence, an application or a machine record has a `revision`. Send it back with a `PUT`, and the answer is 409
when somebody else saved since. Without it the `PUT` replaces what is there.

Sequences and applications have `sites`, the [other sites that get them](sites.md#choose-what-a-site-gets). Left out of a
`PUT`, it stays as it is. The answer to `POST` and `PUT` has `siteGaps` when a site misses applications for the entry.

## Applications
- `GET /api/applications` - List all applications
- `POST /api/applications` - Create new application
- `PUT /api/applications/{guid}` - Update application
- `GET /api/applications/{guid}/xml` - Its element in `Control\Applications.xml`
- `DELETE /api/applications/{guid}` - Delete application; 409 while a sequence, machine or rule uses it
- `POST /api/applications/sequences` - Append to guided sequences: `{"guids": ["{...}"], "sequences": ["ID"]}`
- `POST /api/applications/remove` - Delete several: `{"guids": ["{...}"], "detach": true}`. With `detach` the sequences
  and machine records lose them in the same transaction.
- `GET /api/applications/pins` and `GET /api/applications/{guid}/files` - Installers and their [recorded hashes](applications.md#recorded-installer-hashes)
- `POST /api/applications/pins` - Record them in a job: `{"guids": ["{...}"]}`; with `"pin": false` remove the records
- `POST /api/applications/{guid}/replace` - [Replace](applications.md#replace-an-application):
  `{"by": "{...}", "references": true, "uninstall": true}`. An empty `by` takes the mark back
- `GET /api/winget/cache` and `POST /api/winget/cache` - [Installers kept on the share](applications.md#winget-installers-on-the-share):
  `{"guids": ["{...}"], "mode": "prefer"}`, `only` or `off`

## Operating Systems

`GET /api/os-import` lists ISO sources. Post `{"iso":"setup.iso","folder":"Lab","jobId":"<uuid>"}`
to the same route to copy the image. While copying, **Cancel import** sends
`DELETE /api/os-import/{jobId}`. The worker stops 7-Zip and discards the temporary directory.
Use **Reopen an existing image folder** to register additional editions. New imports require a fresh folder.
The API accepts `reuse: true` with an empty ISO name for explicit reuse.

Before deleting an OS or application, remove its task sequence and machine references. To change
architectures in the guided editor, keep both stock templates and the unchanged original answer file.
Create a separate sequence if you need to keep a customized answer file.
- `GET /api/operating-systems` - List all OS images
- `POST /api/operating-systems` - Add new OS
- `DELETE /api/operating-systems/{guid}` - Remove OS
- `POST /api/operating-systems/{guid}/hash` (admin only) - Read the image file and record its SHA-256; answers when it is done

### Updates for Windows images
- `GET /api/os-update` - Images that can be updated, with product and version, and why others cannot
- `POST /api/os-update` (admin only) - Update them in the background: `{"files": ["Operating Systems\\W11\\install.wim"], "dotnet": true}`.
  Progress, log and cancel are those of the [job](jobs.md) `os-update`

## Boot images

See [Boot images](boot-images.md). Admins only.
- `GET /api/boot` - Settings, what is missing on this server, the published version and the one before, and the last transfers
- `PUT /api/boot` - What to build. Driver folders must be on the list that `GET` returns
- `POST /api/boot/build` - Build in the background: `{"newBase": false}`. 409 with the reasons when this server cannot
- `POST /api/boot/restore` - Publish the version before
- `PUT /api/boot/loader` - Who gets which boot manager: `{"defaultCa": "2011", "exceptions": "52:54:00:12:34:56=2023"}`
- `PUT /api/boot/tuning` - The content of `tftp.conf`: `{"text": "default=4096,16"}`

## Drivers
- `GET /api/drivers` - List all drivers
- `POST /api/drivers` - Add new driver
- `DELETE /api/drivers/{guid}` - Remove driver

### Vendor driver packs

See [vendor driver packs](guide.md#vendor-driver-packs). Technicians read; the changes need an admin.
- `GET /api/driver-packs` - Packs with version, size, source and last error, the queue, and running downloads
- `POST /api/driver-packs/update` - Update in the background: `{"models": ["Lenovo 21CB"]}`, or `[]` for every pack and the queue.
  Progress, log and cancel are those of the [job](jobs.md) `drivers`
- `POST /api/driver-packs/remove` - Delete a downloaded pack and its queue entry: `{"make": "Lenovo", "key": "21CB"}`.
  409 while it is being updated or a PC reads it
- `GET /api/driver-packs/report` and `/report.csv` - Coverage. `POST /api/jobs/driver-catalogs/run` reads the catalogs first

## Packages
- `GET /api/packages` - List all packages
- `POST /api/packages` - Add new package
- `DELETE /api/packages/{guid}` - Remove package

## Settings
- `GET /api/settings/{file}` - Get settings file content (CustomSettings.ini or Bootstrap.ini)
- `PUT /api/settings/{file}` - Update settings file: `{"content": "...", "base": "..."}`. With `base`, the text you
  started from, it answers 409 when the file changed since

### Server settings

Start the server with `RDT_ENV_FILE=<path of the .env file>` to change tokens, the webhook, legacy reports,
`RDT_REQUIRE_PC_TOKEN`, the retention and `RDT_STATISTICS_DAYS` on the Settings page. A value in that file wins over the environment variable of the same name. The running
server keeps the values it started with, so restart it after a change. Tokens never leave the server: the page only
shows whether one is set. The address, the read-only switch and all paths are shown but cannot be changed there.

In a container mount the folder of the file, not the file itself: the server replaces the file, which a single mounted
file does not allow.

- `GET /api/server` and `PUT /api/server` (admin only) - Read the settings; change some: `{"RDT_TECH_TOKEN": "..."}`.
  With the `revision` of the answer to `GET` it answers 409 when the file changed since

What the server keeps lies outside the share, because PCs can read the share. Back these folders up with it. On Windows they are
below `C:\ProgramData\RDT`, on Linux and in the container below `/var/lib/rdt`:

| Variable | What it sets | Guide |
| --- | --- | --- |
| `RDT_STATE_DIR` | Folder for users, monitoring, statistics, alerts and report tokens | [Users](users.md), [statistics](statistics.md), [alerts](diagnostics.md) |
| `RDT_PASSWORDS_DIR` | Folder for passwords on request. Without it no PC can deploy | [Passwords](identity.md) |
| `RDT_VERSIONS_DIR`, `_KEEP`, `_DAYS` | Folder and limits of the version history | [Editing](editor.md) |
| `RDT_BACKUP_DIR`, `_KEEP` | Folder and number of backups | [Share tools](share-tools.md) |
| `RDT_PXE_ROOT`, `RDT_BOOT_DIR` | Folder for network boot (`RDT_PXE_ROOT_<ID>` for a further share), and for building boot images | [Boot images](boot-images.md) |
| `RDT_UPLOAD_LIMIT_GB` | Largest upload | [Editing](editor.md) |
| `RDT_REQUIRE_PC_TOKEN` | `1` refuses reports with the shared token | [Alerts and diagnostics](diagnostics.md) |
| `RDT_SITES_...` | rdt-anywhere | [Other sites](sites.md) |

### More than one share

`RDT_SHARES="Lab=\\lab01\Deploy$;Media=E:\Media"` adds shares to the menu at the top right. Each one is served
below `/s/<id>/`, its name in lower case with dashes (`Lab` is `/s/lab/`), with the same tokens and its own monitoring list. A share that is offline at start is left out
with a warning.

## Jobs

What the server does at set times, and its API: [Jobs](jobs.md).

## Labels

[Labels for finished PCs](labels.md), with their API.

## Monitoring and catalog refresh

Set `RDT_EVENT_TOKEN` on the server to a dedicated random reporting token. On the client, set
`EventService=https://deploy.example.org` and `EventToken` to the matching secret in protected
deployment rules. The client refuses to send its token over HTTP outside loopback. Use a TLS proxy for remote access. The client sends JSON to `POST /events`
with a bearer token. A failed authenticated request never falls back to the legacy route.
The token only grants reporting access. Protect the plaintext rules and any media carrying them.
Each PC exchanges it for [a token of its own](diagnostics.md#a-token-for-each-pc) at its first report.

Legacy clients use `GET /MDTMonitorEvent/PostEvent`. They appear as unverified, separately
from authenticated reports with the same ID. Set `RDT_LEGACY_EVENTS=0` to disable this route.
The console shows changes as they arrive. Filters and sort order persist. Contact becomes overdue after ten minutes
by default, or twice the selected timeout after a restart announcement (41016).
A failed refresh keeps the last result and retries after 6, 12, 24 and then 48 seconds.

- `GET /api/monitoring` lists recent reports. They survive a [restart](statistics.md).
- `GET /api/monitoring/stream` pushes [what changes](statistics.md#the-stream) instead.
- `DELETE /api/monitoring/{id}` dismisses one row.

Set `RDT_WEBHOOK_URL` (https, or http on the same computer) to get a JSON message when a deployment fails or stays
silent. PCs report at the start of a step and installers may run for an hour, so silence counts after 65 minutes (20
after a restart announcement). `text` is a line that Slack, Mattermost and Teams workflows show; `alerts` holds the details.
Each problem is sent once; a message that cannot be delivered is tried five times. `POST /api/server/webhook-test` (admin only) sends a test message.
E-mail, further targets and other events are on the page [Alerts, logs and support](diagnostics.md#alerts).

- `POST /api/winget/refresh` downloads the public catalog with a 300-second timeout.
  Concurrent refreshes return 409. Ordinary saves can proceed during the download.
- `GET /api/winget/search?q=editor` searches the local index.
- `GET /api/winget/versions` compares each winget application with the index; `POST /api/winget/update {"guids": [...]}`
  sets the version of the index. A command line that pins `--version` follows; the generated one has none, so a PC always
  installs the newest version.

The server logs route templates, status and elapsed time to stderr.
It drains active HTTP requests on Ctrl+C or SIGTERM on Unix.

## View and control a PC

**View screen** on a deployment under **Monitoring** shows the screen of the PC. **Take control** passes on mouse and
keyboard. Only an admin can do that, and only during the deployment:

- The progress screen of the engine sends the pictures, and only while somebody looks. Nothing is installed.
- When the deployment is finished, the server refuses further access, the progress screen closes, and the cleanup removes
  its files. After a failure the access stays until the progress screen is closed or the PC restarts.
- The PC shows a note on its progress screen while somebody looks or controls it.
- With control, every key goes to the PC. **Ctrl+Alt+End** gives the keyboard back. Control ends when the PC restarts.
- The audit trail has who was looked at and controlled, but not what was typed. Pictures are not stored.
- There is no picture while the PC restarts, during Windows Setup, and on the sign-in or lock screen.

PCs of the main share need [verified reports](#monitoring-and-catalog-refresh): `EventService` with https, and
`EventToken`. PCs at another site use their [agent](sites.md) and need no settings. `ScreenView=VIEW` in the rules allows
looking only, `ScreenView=NO` turns it off.

`GET /api/monitoring/{id}/screen` returns the newest picture, `POST .../control` begins or ends the control, and
`POST .../input` takes mouse and keyboard. PCs use `/events/screen` with a token for their own deployment.

## Finish summaries

At the end of a deployment the client posts `{"summary": {...}, "log": "..."}` to `POST /events/summary` with the
same `Authorization: Bearer <RDT_EVENT_TOKEN>` as `POST /events`; without `RDT_EVENT_TOKEN` the route answers 404, and
legacy clients get no finish screen. The server checks the token before it reads the body. Requests may carry 8 MB
(more answers 413, a summary over 256 KB too, bad JSON 400); the server keeps the last 2 MB of the log. It stores the
upload in `Logs\Deployments\<id>`, without waiting for the share write lock, and returns `201` with
`{"id": "<32 hex>", "url": "/finish/<id>?k=<64 hex>", "days": 14}`; `url` continues the EventService address, so it
also works below `/s/<id>/`. A read-only share answers 403. The share keeps at most 5000 summaries: a full store answers 507 (the client logs a warning) rather than delete a summary still
inside the retention window; uploads never purge, the hourly purge makes room.

`summary.SubmissionId` (32 lower case hex digits, random, the same in every try of one run) makes it safe to repeat an
upload whose answer got lost: the run is kept once, and the links of both answers work. The server does not keep that value.
Without it every upload is a run of its own. `summary.Site` is ignored: the server sets it for PCs at a site.

`summary.CanFinish` (`true`) says that a technician can [finish the deployment later](recovery.md#finish-a-deployment-later),
like `canFinish=YES` in event 41014 or 41015. The token of the deployment then stays valid for the rest of its 48 hours.
Each part sends a summary; the list shows one row for the deployment, with the IDs of the other parts in `earlier`.

- `GET /finish/{id}?k={key}` is the finish page. It needs no API token, only the key; the server keeps just the
  key's SHA-256. A wrong key, an unknown id and an expired summary all answer 404. The page is read-only, sent with
  `Cache-Control: no-store`, and escapes every value from the client.
- `GET /api/finish` lists the newest 500 kept summaries (API token), including `operatingSystem`, `activeSeconds`, `timingBreakdown`, `warnings`, `errors`, and `topStep`. `GET /api/finish/{id}` returns the same page and `GET /api/finish/{id}/data` summary and log as JSON (API token).

Summaries are deleted after `RDT_FINISH_RETENTION_DAYS` days (default and maximum 14), at start and every hour. A small
[record without log and messages](statistics.md#what-a-record-holds) stays longer.

## Operations, rules simulator, machines CSV, and Autopilot

- `GET /api/ops/status` — Driver pack completeness (`DriverPacks\<Make>\<Key>\DriverPack.txt`), `DriverPacks\Models.txt` queue, OS image timestamps and `Servicing\Previous` backup count, `Boot\*.wim`/`*.iso` files, and Autopilot CSV count.
- `POST /api/ops/models` and `POST /api/ops/models/remove` — Add or remove a `<make> <key>` entry in `DriverPacks\Models.txt`.
- `POST /api/settings/simulate` — Evaluate candidate `CustomSettings.ini` content against submitted hardware facts (never reading host env); secrets are redacted from resolved values and trace output.
- `GET /api/machines/export.csv` and `POST /api/machines/import` — Bulk RFC 4180 CSV export/import for `Control\Machines.xml` (optional `updateExisting` matches by serial number, UUID, or MAC). A column that is not in the file changes nothing; an empty cell empties the field. Semicolons work as well as commas. All rows are saved at once, and rows with errors are listed. A value that a spreadsheet would take for a formula has a `'` in front, which the import takes away.
- `GET /api/autopilot`, `GET /api/autopilot/{file}`, and `GET /api/autopilot/all.csv` — List and download captured Autopilot hash CSV files (single or merged Intune import CSV).

## Share check, storage, backups and MDT import

Admins only. [Look after a share](share-tools.md) describes what the jobs do.

- `POST /api/tools/jobs/{kind}` starts a job and answers `202`; `409` while the same kind runs. Kinds and their JSON
  body: `doctor` (`account`, `skipRights`), `storage` (`duplicates`), `cleanup` (`items`: paths of the storage report),
  `purge` (`days`), `backup` (`content`), `mdt-analysis` (`source`, `address`), `mdt-import` (also `items`, `replace`).
- `GET /api/tools/jobs/{kind}` returns `state` (`none`, `running`, `done`, `failed`, `cancelled`), `progress`, `result` and
  `error`. `DELETE` cancels it. The last result stays until the server restarts.
- `GET /api/tools/backups`, `GET /api/tools/archives`, `POST /api/tools/archives/{id}/restore`
- `GET /api/task-sequences/{id}/lint` lists a risky order of steps. `PUT` with `{"ignore": ["missing-restart"]}` (admin)
  sets the rules that are off for that sequence.

A cleanup answers `409` while a PC deploys. `cleanup`, `purge` and `mdt-import` answer `403` on a read-only server.

## Technician role and audit trail

What somebody may do depends on their [profile](users.md#profiles). `RDT_TOKEN` has the profile Admin. Set `RDT_TECH_TOKEN` alongside it for a token with the profile Technician (`GET /api/state` returns `"role": "technician"` and the `rights`). Technicians read inventory, monitoring, finish history, operations status and Autopilot CSVs, manage pre-staged machines (including CSV import/export), queue/remove `DriverPacks\Models.txt` entries, print labels and dismiss monitoring rows. Everything else answers `403`. Without the right to see passwords an answer has `[locked-1]` in their place; sent back with an edit, the mark becomes the password again.

An admin can look at the console as somebody with another profile: **View as** in the share menu. The browser then sends
`X-RDT-View: technician`, for example, and the server applies the limits of that profile to the request. The header never
adds rights.

- `GET /api/audit` returns up to 200 recent state-changing API calls from `Logs\audit.jsonl`, and up to 200 notes of what PCs and site agents did, such as reading passwords, from `Logs\audit-pcs.jsonl` (role `agent`). Both rotate at 2 MiB (they record time, user, profile, method, path, and status only—never headers, tokens, or bodies).
