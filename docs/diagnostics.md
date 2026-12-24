# Alerts, logs and support

What tells you how deployments go when nobody watches, and what helps when one of them fails.

The settings on this page that hold passwords are kept on the server, not on the share, in a folder only the server and
administrators can open: `%ProgramData%\RDT\server` on Windows, `/var/lib/rdt/server` elsewhere, or the folder in
`RDT_STATE_DIR`. In a container mount it, or the settings are gone with the container. Each share has its own settings.
A folder inside a share is refused.

## Alerts

**Settings > Alerts** sends messages by e-mail or to a webhook (Slack, Teams, Mattermost). Each target has its own:

- **Events:** a deployment failed, stopped reporting, succeeded or started, a batch is finished, a
  [site agent](sites.md) is offline. A batch is two or more deployments, and it is finished when nothing has run for ten
  minutes. An agent counts as offline after ten minutes; one more message tells when it answers again.
- **Filters:** sites and task sequences. None selected means all of them. Site agents and batches have no sequence of
  their own: a batch counts only the deployments that match both filters.
- **Quiet hours:** nothing is sent between the two times. What happened comes afterwards in one summary, failures first.
  A restart of the server does not lose it. The clock is the one of the server; the form shows its time. A container
  runs in UTC unless you set `TZ`.
- **Limit:** at most so many messages an hour, 12 by default. More events than that come in a summary. Unverified
  reports count apart, so nobody can keep the real ones back with false ones.

Each event is told once. A message that cannot be delivered is tried five times within about a quarter of an hour, and the
target then shows **Not delivered** with the reason. When the mail server refuses only some recipients, the others get
the mail and the target shows **Not to everybody**. What waits survives a restart of the server.
**Send test** tries a saved target.

`RDT_WEBHOOK_URL` works as before, for failed and silent deployments, without filters, quiet hours or limit.

### Mail server

E-mail always goes out encrypted, by STARTTLS (usually port 587) or TLS from the start (usually port 465). A server
that offers neither gets nothing. The certificate must come from a public authority. For an internal server with its own
certificate, send a test: the error names the SHA-256 of the certificate. Compare it, then enter it in the form. After
that only this certificate is accepted.

Passwords and webhook addresses are not shown again. When you change the mail server or its user, enter the password
again: the saved one goes to no other server.

## A token for each PC

All PCs know `EventToken`, so it cannot prove which of them reports. At its first report a PC exchanges it for a token
that works for its own deployment only: for reports, the finish summary and the screen view. It ends ten minutes after the
summary of the finished deployment has arrived, and after 48 hours at the latest. After a failure it stays valid until then,
because the deployment can go on. Once a deployment has its own token, the shared one no longer speaks for it.

PCs with an older engine go on with the shared token. To refuse that, turn on `RDT_REQUIRE_PC_TOKEN` on the Settings
page, once every share and boot image has the current engine. PCs at another site report to their agent and are not
affected. Legacy reports without any token are a different switch, `RDT_LEGACY_EVENTS`.

## Runs and their log

A click on a run in the **History** opens it with its steps, hardware and log. The log viewer filters by
level and step and searches.

- A click on a step goes to its first line, one on its number of errors to the next error in it.
- The name beside an error goes to the begin of its step, and **Back to line** returns.
- The number of a line is a link to it. The address in the browser follows, so you can pass it on.

The log is cut into steps where the engine writes `step: <name>`. In logs of older engines only failed steps have a
place.

**Support bundle** (admin only) downloads a ZIP file: log, summary, sequence and answer files, rules, the machine record,
the last reports and versions. Passwords, tokens, product keys and recovery keys are taken out, and `REMOVED.txt` lists
every place. When a file with rules, machine records, answers or a sequence cannot be checked for passwords, there is no
bundle and no AI summary: the error names the file to repair. Names, addresses and serial numbers stay in it: read it
before you pass it on.

### QR code on the failure screen

With `EventService` in the rules, the failure screen shows a QR code. It opens the page of this deployment in the
console, where you sign in as usual. The code holds the address of the server and the ID of the deployment, nothing else.
PCs at another site show it only when `EventService` is set there too.

## Hardware

The finish summary carries the hardware of the PC: model, serial number, firmware, Secure Boot, TPM, processor, memory,
disks, network adapters and the wear of the battery. It is shown with the run, and **Hardware** lists every PC once with its newest
state and exports it as CSV. It is deleted together with the summary, see `RDT_FINISH_RETENTION_DAYS`.
`HardwareInventory=NO` in the rules turns it off.

WinPE knows less than Windows. When a deployment fails there, some fields stay empty.

## AI summary of a failed run

Off by default. **Settings > AI summary of failed runs** takes a model and an API key for the
[Anthropic API](https://platform.claude.com/docs), or the address of a server that takes the same requests at
`/v1/messages`. A failed run then has the button **Draft a cause (AI)**, for admins only.

Nothing is sent by itself. The button first shows the exact request: the facts of the run and the part of the log around
warnings and errors, at most 30,000 characters. Secrets are taken out, and the name and serial number of the PC are
replaced. Other names and addresses can still be in the log, so read it. Only **Send** sends it, and only that text. The
answer is a draft that can be wrong. It is not saved.

Turning it off deletes the key. Settle with your data protection rules whether logs may go to that provider.

## API

All of them need the admin token except where noted.

- `GET /api/server/alerts`, `PUT /api/server/alerts` - Targets and mail server. Secrets come back empty; send them empty
  to keep them. `revision` must be the one you read, or the answer is 409
- `POST /api/server/alerts/{id}/test` - Send a test message to a saved target
- `GET /api/server/ai`, `PUT /api/server/ai` - Settings of the AI summary
- `GET /api/finish/{id}/details` - Summary, log, level of each line and place of each step (technicians too)
- `GET /api/finish/{id}/bundle` - The support bundle
- `GET /api/finish/{id}/ai` - What would be sent. `POST` with `{"request": "<value of the preview>"}` sends it
- `GET /api/hardware` - The newest hardware of each PC (technicians too)
- `POST /events/token` - For PCs, with `EventToken`: `{"uniqueID": "...", "proof": "<64 hex digits>"}` returns the token
  of this deployment. 409 when another PC has it
