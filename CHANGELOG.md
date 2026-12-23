# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `rdt-anywhere`, an agent for other sites: a small Linux box boots and deploys PCs there. It fetches what a deployment
  needs before the disk is erased, keeps it for 30 days, and works without the server when everything is there.
  The page **Sites** installs it with one command, and an admin approves it. See `docs/sites.md`.
- Admins can view and control a PC during its deployment (**View screen**). The access ends with the deployment.
- Monitoring and History show the site of a deployment.
- Applications can list further folders they read, and `rdt service install` starts the server or an agent with the computer.
- Driver packs are managed in the browser: add models, update one or all in the background with progress and cancel, remove,
  and see version, size, source and errors. A coverage report lists models with an outdated, missing or no official pack.
- Driver packs unpack without Docker, with 7-Zip, `expand.exe`, innoextract or the vendor's own signed extraction.
- The page **Jobs** runs driver sync, Windows image updates and other work daily, weekly or some days after patch day.
- A failed step can be retried or skipped on the failure screen, also after a restart. `FailureChoiceMinutes` sets how long
  it waits (60 minutes).
- Steps can repeat and have a time limit: `retryCount`, `retryPauseSeconds`, `timeLimitMinutes`.
- PCs check the SHA-256 of the Windows image before they erase the disk. `rdt os hash <share>` or the page Operating systems
  records it for existing images.
- Common error codes are explained on the failure screen, in the log, the finish summary, Monitoring and History.
- Steps for BIOS and firmware updates and for BIOS settings (Secure Boot, TPM, boot order) of Lenovo, Dell and HP.
- A finish screen: the client sends its deployment summary and log to the server, which shows them at a keyed URL
  and keeps them for up to 14 days.
- A new web console: share tree, tool bar, grids with column filters, bulk actions, a record pane, a work queue, runs per day,
  a status bar and `Ctrl K` search.
- Undo for changes made in the browser, and removal of an application together with its sequence steps.
- One settings grid for both rule files and the server settings, with a draft, the winning section and the simulator.
- Newer winget versions are shown and applied to several applications at once.
- Optional server settings `RDT_ENV_FILE`, `RDT_SHARES` and `RDT_WEBHOOK_URL`, and a technician view for admins.
- Monitoring reports name the task sequence and the model of the PC.

### Changed

- With the progress screen running, a failed deployment keeps its encrypted passwords until somebody decides or the time is over.
- `rdt drivers` downloads by itself and resumes a cut download. Docker is only used for unpacking.
- Downloads from a vendor's own catalog must stay on that vendor's domains, redirects included.

### Fixed

- Driver packs with very long paths no longer fail to unpack. Files that DISM and pnputil cannot read are reported.
- Network boot recovers from a lost first TFTP block at once instead of after the timeout, and slows down for clients
  that drop packets.
- The overall percentage no longer falls after a restart, and the progress screen shows system load in full Windows.
- `rdt os update` accepts update packages above 4 GiB, as Windows 11 cumulative updates now are.
- Windows Update shows which update is installing, reports every minute, and logs how long searches and installs take.

## [0.1.0] - 2026-12-17

### Added

- File-backed deployment authoring, a Rust CLI, a browser UI and a local MCP server.
- PowerShell 7 simulation, deployment phases, driver selection and progress reporting.
- Locked builds, request diagnostics, graceful HTTP shutdown and automated checks.

### Fixed

- A catalog download no longer holds the share write lock. Its timeout is five minutes.
- The guided editor opens and saves existing sequences using the API's flat response.
- Best-effort progress and local group operations report failures.
