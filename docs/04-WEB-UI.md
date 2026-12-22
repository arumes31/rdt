# Web API

Run `rdt serve ./share` with an existing directory. Open http://127.0.0.1:8080.
Set `RDT_TOKEN` before using a non-loopback bind. In the browser enter the token
at the prompt. Clear site data to remove the saved token from this browser.

The API returns JSON. Send `Authorization: Bearer <token>` for all API calls
when authentication is enabled. See [share locking and recovery](share.md).
The two client event routes outside `/api` have their own authentication rules.

## State
- `GET /api/state` - Get dashboard statistics and share info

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

## Applications
- `GET /api/applications` - List all applications
- `POST /api/applications` - Create new application
- `DELETE /api/applications/{guid}` - Delete application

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

## Drivers
- `GET /api/drivers` - List all drivers
- `POST /api/drivers` - Add new driver
- `DELETE /api/drivers/{guid}` - Remove driver

## Packages
- `GET /api/packages` - List all packages
- `POST /api/packages` - Add new package
- `DELETE /api/packages/{guid}` - Remove package

## Settings
- `GET /api/settings/{file}` - Get settings file content (CustomSettings.ini or Bootstrap.ini)
- `PUT /api/settings/{file}` - Update settings file

## Monitoring and catalog refresh

Set `RDT_EVENT_TOKEN` on the server to a dedicated random reporting token. On the client, set
`EventService=https://deploy.example.org` and `EventToken` to the matching secret in protected
deployment rules. The client refuses to send its token over HTTP outside loopback. Use a TLS proxy for remote access. The client sends JSON to `POST /events`
with a bearer token. A failed authenticated request never falls back to the legacy route.
The token only grants reporting access. Protect the plaintext rules and any media carrying them.

Legacy clients use `GET /MDTMonitorEvent/PostEvent`. They appear as unverified, separately
from authenticated reports with the same ID. Set `RDT_LEGACY_EVENTS=0` to disable this route.
Filters and sort order persist during refresh. Contact becomes overdue after ten minutes
by default, or twice the selected timeout after a restart announcement (41016).
A failed refresh keeps the last result and retries after 6, 12, 24 and then 48 seconds.

- `GET /api/monitoring` lists recent reports in memory. Restarting clears them.

- `POST /api/winget/refresh` downloads the public catalog with a 300-second timeout.
  Concurrent refreshes return 409. Ordinary saves can proceed during the download.
- `GET /api/winget/search?q=editor` searches the local index.

The server logs route templates, status and elapsed time to stderr.
It drains active HTTP requests on Ctrl+C or SIGTERM on Unix.

## Finish summaries

At the end of a deployment the client posts `{"summary": {...}, "log": "..."}` to `POST /events/summary` with the
same `Authorization: Bearer <RDT_EVENT_TOKEN>` as `POST /events`; without `RDT_EVENT_TOKEN` the route answers 404, and
legacy clients get no finish screen. The server checks the token before it reads the body. Requests may carry 8 MB
(more answers 413, a summary over 256 KB too, bad JSON 400); the server keeps the last 2 MB of the log. It stores the
upload in `Logs\Deployments\<id>` under the share write lock and returns `201` with
`{"id": "<32 hex>", "url": "/finish/<id>?k=<64 hex>", "days": 14}`. A read-only share answers 403. The share keeps
at most 5000 summaries: a full store answers 507 (the client logs a warning) rather than delete a summary still
inside the retention window; uploads never purge, the hourly purge makes room.

- `GET /finish/{id}?k={key}` is the finish page. It needs no API token, only the key; the server keeps just the
  key's SHA-256. A wrong key, an unknown id and an expired summary all answer 404. The page is read-only, sent with
  `Cache-Control: no-store`, and escapes every value from the client.
- `GET /api/finish` lists the newest 500 kept summaries (API token), including `operatingSystem`, `activeSeconds`, `timingBreakdown`, `warnings`, `errors`, and `topStep`. `GET /api/finish/{id}` returns the same page (API token).

Summaries are deleted after `RDT_FINISH_RETENTION_DAYS` days (default and maximum 14), at start and every hour.

## Operations, rules simulator, machines CSV, and Autopilot

- `GET /api/ops/status` — Driver pack completeness (`DriverPacks\<Make>\<Key>\DriverPack.txt`), `DriverPacks\Models.txt` queue, OS image timestamps and `Servicing\Previous` backup count, `Boot\*.wim`/`*.iso` files, and Autopilot CSV count.
- `POST /api/ops/models` and `POST /api/ops/models/remove` — Add or remove a `<make> <key>` entry in `DriverPacks\Models.txt`.
- `POST /api/settings/simulate` — Evaluate candidate `CustomSettings.ini` content against submitted hardware facts (never reading host env); secrets are redacted from resolved values and trace output.
- `GET /api/machines/export.csv` and `POST /api/machines/import` — Bulk RFC 4180 CSV export/import for `Control\Machines.xml` (optional `updateExisting` matches by serial number, UUID, or MAC).
- `GET /api/autopilot`, `GET /api/autopilot/{file}`, and `GET /api/autopilot/all.csv` — List and download captured Autopilot hash CSV files (single or merged Intune import CSV).

## Technician role and audit trail

Set `RDT_TECH_TOKEN` alongside `RDT_TOKEN` to issue a scoped technician bearer token (`GET /api/state` returns `"role": "technician"`). Technicians may read inventory, monitoring, finish history, operations status, and Autopilot CSVs, manage pre-staged machines (including CSV import/export), queue/remove `DriverPacks\Models.txt` entries, and dismiss monitoring rows. Settings (including simulation), task-sequence/application/OS edits, and the audit log require the admin `RDT_TOKEN` (`403` otherwise). Non-loopback binds still require `RDT_TOKEN`.

- `GET /api/audit` (admin only) returns up to 200 recent state-changing API calls from `Logs\audit.jsonl` (rotated at 2 MiB; records time, role, method, path, and status only—never headers, tokens, or bodies).
