# Jobs of the server

The page **Jobs** shows what the server does by itself, with the next run, the last results and a log of each run.
Only admins see it. Every job is off until you give it a schedule; **Run now** works at any time.

| Job | What it does | Needs |
| --- | --- | --- |
| Driver pack sync | Updates every [driver pack](guide.md#vendor-driver-packs) and downloads the queued models | 7-Zip, innoextract or Docker, see there |
| Driver pack catalogs | Reads the vendors' catalogs for the coverage report, without downloading packs | |
| Windows image update | `rdt os update`: the newest cumulative update into every Windows 11 and Server image, with .NET Framework when you set it | Windows, administrator rights |
| Backup | Writes a [backup](share-tools.md#backup-and-restore) and removes old ones | |
| Boot image | Builds the [boot image](boot-images.md) as set on its page and publishes it | See there |
| winget catalog refresh | Downloads the public winget catalog | |
| winget installers on the share | Downloads new versions of the [winget applications kept on the share](applications.md#winget-installers-on-the-share) | |
| Installer check | Compares every installer with its [recorded hash](applications.md#recorded-installer-hashes) | |
| Hashes for peer caching | Records the hashes that [peer caching](applications.md#peer-caching) needs | |
| Labels | Prints the [labels](labels.md) of finished PCs. It starts by itself | |

## Schedule

- **Every day**, **every week**, or **after patch day**: a number of days (0 to 27) after the second Tuesday of the month.
  Three days leave time to hear of a bad update.
- Times are the local time of the server. In a container set `TZ`, for example `TZ=Europe/Vienna`;
  without it the time is UTC. The page shows the time the server has.
- **Wait until no deployment runs** holds a due job back while a PC deploys or another program holds the share lock. A
  deployment that has not reported for 65 minutes no longer counts.
- **Make up for a missed run** starts a job with the server when the server was off at its time. Without it the run is
  listed as missed. Several missed runs are made up for once.

A job never runs twice at the same time. A schedule that comes while you run the same job by hand is left out. Jobs that download driver packs also wait for each other, over all shares of the
server. A job goes on when you close the page. When the server ends, the run ends too and is listed as interrupted.

## Administrator rights

DISM needs them. The page says so when the server does not have them. `rdt service install server <share>`, run as
administrator, starts the server with Windows under the system account, which has them. Then use a local path or a share
that the computer account can write.

Cancel ends the job with everything it started. An image that was being updated stays as it was. The next run of
`rdt os update` takes the half finished work folder away. A half finished copy in the share (`.rdt-wim-...` beside the image,
`.rdt-import-...` after a cut off ISO import) is removed by the server or the next run once nothing in it changed for two
days. Until then **Storage & cleanup** lists it.

## Where it is kept

Schedules and the last 20 runs of each job, with their logs, are in `.rdt-state\jobs` of the share. Share sync, offline
media and agents leave that folder out. A share that is served read-only runs no jobs.

## Add a job

Jobs are listed in `crates/rdt-ui/src/jobs/kinds.rs`. An entry with an ID, a name, a sentence for the page and a function
is enough. `run.rdt(&["command", ...])` runs a command of `rdt` with its output in the log.

## API

All for admins only, below `/api/jobs`:

- `GET /` lists the jobs with schedule, next run, running and last run, and why one cannot run here.
- `PUT /{id}` sets the schedule: `{"schedule": {"enabled": true, "every": "patchDay", "days": 3, "time": "02:00",
  "idle": true, "catchUp": true}, "settings": {"release": "25H2"}}`. `every` is `daily`, `weekly` (with `weekday`, 0 for
  Monday) or `patchDay` (with `days`).
- `POST /{id}/run` starts it. 409 when it runs already or cannot run on this server.
- `GET /{id}/runs` lists the kept runs, `GET /{id}/runs/{run}` returns one with the end of its log, and
  `POST /{id}/runs/{run}/cancel` cancels it.
