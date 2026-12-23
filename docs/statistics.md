# Monitoring history and statistics

`rdt serve` keeps three things in a file of its own, one for each share:

- the monitoring list, so a restarted server shows the same deployments with their events, site and status
- which deployments are closed for [remote control](04-WEB-UI.md#view-and-control-a-pc); they stay closed
- a small record of every ended deployment, for the page **Statistics**

## Where it is

| | Default folder | Change it with |
| --- | --- | --- |
| Windows | `%ProgramData%\RDT\server` | `RDT_STATE_DIR` |
| Linux, container | `/var/lib/rdt/server` | `RDT_STATE_DIR` |

The server creates the folder for itself and the administrators only. It refuses a folder inside a share, because PCs
could read it there. When it cannot use the folder it says why in its log, and works as it did before: the list is in
memory only, and there are no statistics. The file belongs to the path of the share. Under another path the history
starts again.

In a container, put a volume on `/var/lib/rdt`. Without one the file is gone when the container is replaced.

Reports of PCs never wait for this file: a separate thread writes what changed, at most once a second. The end of a
remote access is written at once. A server with `RDT_READ_ONLY` reads an existing file, but never writes it.

Deployments leave the list after `RDT_FINISH_RETENTION_DAYS` without a report, or when somebody dismisses them.

## What a record holds

Time, computer, site, task sequence, operating system, model, result, duration, warnings, errors, the failed step, the
error code, and for each step and application its duration and whether it failed. No log text, no messages, no variables
and no passwords.

A record needs [authenticated reports](04-WEB-UI.md#monitoring-and-catalog-refresh). Unverified reports are shown under
Monitoring, but anybody can send them, so they do not count. A PC that fails and tries again counts twice, as under
History. Without a finish summary, for example when the network was gone, the record has no steps.

Records stay for `RDT_STATISTICS_DAYS`, 730 by default and at most 3650. They contain computer names: choose a shorter
time if your rules ask for it. `0` keeps none and deletes those that exist. At the first start
the server takes over the finish summaries it still has.

## The page

**Statistics** shows, for the chosen time, the runs per week (from Monday, UTC), the median duration by task sequence and
model, the slowest steps and applications, and what failed at least twice. Durations count successful work only. **1 in
10 over** is the time that one run in ten exceeds.

Repeated failures are grouped by application, by step and by model. Open a row for its runs; their finish summaries open as
long as they are kept. An optional application that fails counts although its deployment succeeds.

The dashboard shows a hint when the same thing failed at least three times in seven days. It leaves out a step or a model
when a more precise entry already explains it, such as the application that the step installs.

**Export runs** gives a CSV file with a line for each deployment, **Export durations** one with a line for each step and
application. Times are UTC.

## Slow steps

Monitoring marks a running step that takes clearly longer than usual, with the current and the usual duration. It compares
with the last 50 runs of the same step in the same task sequence on the same model, from the last 180 days, and says nothing
with fewer than five. A step is slow when it runs longer than all of these:

- twice the median
- the median and two minutes, because short steps vary without meaning anything
- the third quartile and three times the distance between the quartiles, which leaves room for steps that always vary,
  such as Windows Update

Median and quartiles do not move when one earlier run hung for hours. An average would. The mark is only a hint: it stops
nothing and sends no message.

## Learned install times

The engine estimates the time left, and the wizard the time for the chosen applications. An application without
`EstimatedInstallSeconds` in `Applications.xml` used to count 120 seconds. Now the server writes the median of the newest 20
successful installs to `Control\InstallTimes.json`:

1. `EstimatedInstallSeconds`, when the catalog has it
2. the learned time
3. 120 seconds

The server looks once an hour and writes only when an application is new or gone, or its time changed by more than a tenth
(at least five seconds). It finds applications by name, so a renamed one starts again. The file also reaches offline
media and [other sites](sites.md). You can delete it at any time.

## API

- `GET /api/statistics?days=90` - The page as JSON. `{"enabled": false, "reason": "..."}` when there are no records
- `GET /api/statistics/repeated` - What failed at least three times in seven days
- `GET /api/statistics/runs.csv?days=90` and `/api/statistics/durations.csv?days=90` - The CSV files
- `GET /api/monitoring/stream` - Changes of the monitoring list as server-sent events

Technicians may read all of them.

### The stream

Monitoring and the dashboard get changes from the server, at most one message a second. The first message has
`"full": true` and the whole list. Later ones have the changed `deployments`, the IDs of `removed` ones, and `summaries`,
a number that grows when a finish summary arrives. `usual` on a deployment has the usual `seconds` of its step, the
`limit` after which it is slow, and the number of `runs`.

The stream needs the same `Authorization` header as every call, so read it with `fetch` and not with `EventSource`. The
server sends a comment every 15 seconds and allows 64 open streams for each share; more get 503. A page without the
stream, for example behind a proxy that collects answers, asks every three seconds and tries again after a minute. A tab
in the background gives its stream back and asks as well.
