# Web API

Run `rdt serve ./share` with an existing directory. Open http://127.0.0.1:8080.
Set `RDT_TOKEN` before using a non-loopback bind. In the browser enter the token
at the prompt. Clear site data to remove the saved token from this browser.

The API returns JSON. Send `Authorization: Bearer <token>` for all API calls
when authentication is enabled. Use a single writer per share and keep backups.
The event receiver accepts unauthenticated progress messages from deployment
clients. Restrict its network access and treat reported status as untrusted.



The UI is built on a REST API. All endpoints require bearer token authentication when `RDT_TOKEN` is set.

## State
- `GET /api/state` - Get dashboard statistics and share info

## Task Sequences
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

- `GET /api/monitoring` lists recent reports in memory. Restarting clears them.
- `POST /api/winget/refresh` downloads the public catalog with a 300-second timeout.
  Concurrent refreshes return 409. Ordinary saves can proceed during the download.
- `GET /api/winget/search?q=editor` searches the local index.

The server logs route templates, status and elapsed time to stderr.
It drains active HTTP requests on Ctrl+C or SIGTERM on Unix.
