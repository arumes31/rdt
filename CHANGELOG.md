# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- A PC without a driver pack asks the server for it when its deployment starts. The server downloads it while Windows is installed, and
  the driver step waits for it, for `DriverPackWaitMinutes` at most.
- Drivers and driver packs can be removed in the console, several at once, drivers with their folders.
- Several people can work in the console at the same time. A change waits for its turn while somebody else saves, and open lists show within
  seconds what others saved. A page to edit only says so and is never replaced.
- The pages **Drivers** and **Driver packs** show how many days ago a PC last needed each entry, and filter what was not used for a long
  time.
- The step **Recover from domain** has fields for the domain and the organizational unit. Without a domain it is skipped. A domain in the
  step counts more than `JoinWorkgroup` in the rules.
- The wizard takes several customer profiles. The rule `ApplicationProfile` preselects one or more of them, for example a baseline
  for every PC, and the technician can clear it.
- One task sequence can offer several Windows images. The wizard asks for **Windows edition** and **Windows language**, or the rules
  `WindowsEdition` and `WindowsLanguage` choose. See `docs/editor.md`.
- **Convert** turns the steps of a sequence from MDT into steps of the step editor, and shows every change before it is saved.
- The step editor has a step for a script written in the console, and knows all steps of MDT.
- `rdt-anywhere`, an agent for other sites: a small Linux box boots and deploys PCs there. It fetches what a deployment
  needs before the disk is erased, keeps it for 30 days, and works without the server when everything is there.
  The page **Sites** installs it with one command, and an admin approves it. See `docs/sites.md`.
- Applications and task sequences say which sites get them: only the main share (the default), all sites, or selected
  ones. The server never sends a site anything else. **After this update a site gets no application, sequence or image
  until you release it there.** The console names what a site would miss and releases it with one click.
- The console shows the settings of a task sequence and of its steps as a property sheet, like the page **Settings**. The
  partitions of a disk step are a table with choices instead of a list of variables. Fields, dropdowns and check boxes
  look the same on every page.
- Finish a deployment later: when Windows works but steps failed or did not run, **Finish RDT deployment** on the PC
  repeats single steps or applications, or runs the rest of the sequence. See `docs/recovery.md`.
- Monitoring and History show which deployments can be finished later, and keep them as one deployment.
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
- The page **Statistics** shows runs per week, success rate, durations by sequence and model, slowest steps and applications and
  repeated failures, with CSV export. Records stay two years by default (`RDT_STATISTICS_DAYS`).
- Monitoring marks a step that takes clearly longer than usual on the same model, and the dashboard points out what failed at
  least three times in seven days.
- Install times are estimated from finished deployments instead of 120 seconds per application.
- Alerts by e-mail and webhook for failed, silent, successful and started deployments, finished batches and offline site agents,
  with filters, quiet hours, an hourly limit and a test button.
- A reporting token for each PC. `RDT_REQUIRE_PC_TOKEN=1` refuses the shared one.
- A page for each run with its steps, hardware and a searchable log, a support bundle without passwords, and a hardware
  inventory with CSV export (`HardwareInventory=NO` turns it off).
- A QR code on the failure screen opens the record of the PC. An AI draft of the cause of a failed run is optional and off.
- Passwords on request: the share keeps no passwords, and a PC gets those of its deployment from the server over HTTPS. Off by
  default.
- BitLocker recovery keys can go to Entra ID as well as Active Directory, and RDT checks that they arrived.
- Offline domain join with accounts prepared in the console, a choice of built-in Windows apps to remove per image, a compliance
  check at the end of a deployment, and a secure wipe with a certificate for PCs that are being retired.
- `rdt check` and `rdt doctor` find mistakes in rules, sequences and references, missing files, passwords in scripts, too long
  paths, and files the deployment account cannot read. The page of a task sequence notes a risky order of steps.
- `rdt storage`, `rdt cleanup`, `rdt backup` and `rdt restore`, also as pages. Cleanup moves unused content to an archive.
- `rdt import mdt` brings applications, images, drivers, packages, sequences, profiles and rules over from an MDT share.
- The MCP server has named tools for applications, machine records, rules, history, monitoring, sites and undo.
  `rdt mcp <server address>` asks a running server. Passwords never reach the client.
- `Rdt.Admin`, a PowerShell module for administrators. See `docs/powershell.md`.
- Releases contain the `rdt` program for Linux and Windows with checksums, an SBOM and attestations, and container images are
  signed. See `docs/releases.md`.
- rdt-anywhere agents can update themselves from the server and go back when the new program does not report. Off by default.
- A step editor for every task sequence, with drag and drop, conditions, repeats, time limits and undo. Sequences can be duplicated.
- A version history of rules, sequences and answer files with differences and a way back, and uploads of installers with suggested
  silent command lines. See `docs/editor.md`.
- The console, the wizard and the progress screen also speak German (`RdtLanguage`), and a share can have its own name, colour and logo.
- Network boot with a boot manager signed by Windows UEFI CA 2023: for all PCs, per site, or per PC by MAC address.
- The page **Boot images** builds Windows PE on the server, publishes it for network boot and sites, and goes back to the version
  before. `rdt boot report` shows what takes the room, and `rdt boot wim --slim` leaves out what Windows PE does not need.
- TFTP block and window size per PC (`tftp.conf`), and a record of the speed of each transfer.
- `rdt os update` updates images of Windows Server 2019, 2022, 23H2 and 2025, with `--image` to choose and `--dotnet` for .NET
  Framework. The console offers the same.
- A backup can run as a job.
- Installer hashes: record them in the console, and a PC does not start an installer that was changed or damaged. An upload
  renews them for an application that has some. See `docs/applications.md`.
- winget installers can be kept on the share, with updates by schedule. PCs then need neither winget nor the internet.
- An application can be replaced everywhere in one change. PCs follow old references and can remove the old version.
- `ApplicationPreload=YES` copies the next applications while one installs. `PeerCache=YES` lets PCs that deploy together fetch
  images, driver packs and large applications from each other.
- Labels for finished PCs on Zebra, Brother or any Windows printer, with templates, preview and reprint. Labels wait while a
  printer is off. See `docs/labels.md`.
- A finish screen: the client sends its deployment summary and log to the server, which shows them at a keyed URL
  and keeps them for up to 14 days.
- A new web console: share tree, tool bar, grids with column filters, bulk actions, a record pane, a work queue, runs per day,
  a status bar and `Ctrl K` search.
- Undo for changes made in the browser, and removal of an application together with its sequence steps.
- One settings grid for both rule files and the server settings, with a draft, the winning section and the simulator.
- Newer winget versions are shown and applied to several applications at once.
- Optional server settings `RDT_ENV_FILE`, `RDT_SHARES` and `RDT_WEBHOOK_URL`, and a technician view for admins.
- Monitoring reports name the task sequence and the model of the PC.
- Windows PE opens with a start menu: deploy Windows, erase the PC for good, look at the PC, open a command prompt or restart.
  `SkipStartMenu=YES` goes straight to the wizard. See `docs/guide.md`.

### Changed

- Imported sequences open in the step editor instead of as XML. The XML is under **More**.
- A server downloads the winget catalog on its own when it has none, and refreshes it daily at 02:00. Change or turn that off under
  **Jobs**; existing schedules stay.
- The wizard takes the whole screen in Windows PE. Its fields, lists, scroll bars and buttons have one look, small fields stand
  side by side, the list of task sequences shows name, image and ID, and the Review page is one table with the disk to erase in red.
- The server refuses a private folder inside a share, or one that contains a share, and takes over or refuses one that belongs to
  another user.
- USB, ISO and network boot folders also get the CA 2023 boot manager as a second file, and the TFTP server records its transfers there.
- The Compose example has a second volume, `rdt_state`, for settings, history and passwords outside the share.
- `rdt boot wim --base` uses an installed wimlib-imagex on Linux instead of Docker.
- The monitoring list and closed remote access survive a restart of the server (`RDT_STATE_DIR`), and pages get changes from the
  server instead of asking every three seconds.
- A click on a run in the history opens the run page. The deployment log names each step when it begins.
- `BdeRecoveryKey=AD` no longer writes a readable key file when the backup is proven. `BdeRecoveryKeyFile=YES` brings it back.
- A failed AD backup no longer fails the BitLocker step when the key could be written to another drive.
- MCP tools that delete or replace something need a `confirm` text.
- With the progress screen running, a failed deployment keeps its encrypted passwords until somebody decides or the time is over.
- `rdt drivers` downloads by itself and resumes a cut download. Docker is only used for unpacking.
- Downloads from a vendor's own catalog must stay on that vendor's domains, redirects included.
- The live box of the progress screen shows a real progress bar with the time left, and the last log messages below it, warnings
  in amber. A long installer no longer shows a network warning.
- The Review page of the wizard shows full values and names required applications. A sequence is no longer marked as "capture"
  only because it has a step for it.
- A deployment that stops while the user's files may only be on that disk is never followed by an automatic new one. RDT says
  what to copy and which file to delete.
- `rdt share sync` leaves the source free while it copies, never touches `Autopilot` and `ISO`, and `--dry-run --delete` names
  the files that would go.
- A backup also holds job schedules, boot image settings and wipe certificates, and `--keep` counts per share and kind.
- The console asks before it discards input or stops an upload, refuses to overwrite what somebody else changed meanwhile, and
  writes readable dates into exports.
- Downloaded Windows updates are removed after 40 days, and copies that were cut off after two days.
- An application that a rule in `CustomSettings.ini` names cannot be removed.
- The rule simulator, `rdt check` and the PowerShell module read rules exactly as the PC does. `[DefaultGateway]` can map a gateway
  to a section.

### Fixed

- The share lock is held only for moments. The index for other sites kept it for minutes while it wrote its list, and removing or updating a
  driver pack kept it until the last old file was deleted. Meanwhile saving in the console answered
  "share busy".
- Drivers of the share that name an INF file, as those from MDT do, are added to the new Windows again. DISM refused each one with error 87.
- A driver pack from the console or `rdt drivers` is found by sequences with `DriverModelGroupRoot`, when it is for the same Windows.
- Fewer false warnings: updates that wait for the restart of another one, a report that gets no answer once, a missing driver pack when
  other drivers match, and the driver step before Windows is applied.
- The secure wipe starts: it stopped with an error before it could list the disks. Wipe certificates, passwords kept on the server, BitLocker
  keys and prepared domain joins reach the server again instead of failing with "does not answer".
- Imported MDT entries are no longer shown as missing when their files are there: drivers that name an INF file, packages that name
  a CAB or MSU, and applications with their own source or working folder. Offline patching installs only the file a package names.
- Removing an application also removes it from its folders in the catalog.
- `rdt check` no longer reports the step **Add Windows Recovery (WinRE)** of MDT sequences: it does nothing on Windows 10 and 11.
- After a failure the progress screen shows the failed step instead of the top of the list, and has a **Close** button once
  the deployment has ended in the installed Windows. It no longer guesses the time left from the first percent of a step.
- Applications and command steps that use `powershell.exe` find their own modules again: they got the module folders of
  PowerShell 7, so signatures, certificates and module installs failed in them.
- `rdt os update` finds updates for Windows 11 23H2 and older, whose release pages no longer link files.
- Driver packs with very long paths no longer fail to unpack. Files that DISM and pnputil cannot read are reported.
- Network boot recovers from a lost first TFTP block at once instead of after the timeout, and slows down for clients
  that drop packets.
- The overall percentage no longer falls after a restart, and the progress screen shows system load in full Windows.
- `rdt os update` accepts update packages above 4 GiB, as Windows 11 cumulative updates now are.
- Windows Update shows which update is installing, reports every minute, and logs how long searches and installs take.
- A refresh finds its way back after a power failure while the new Windows is applied, and keeps a local store of user data when
  Windows PE gives the disk another letter.
- A PC whose new Windows does not start is no longer sent back to it for ever: after five times RDT stops with a message.
- Server roles are installed on new servers. The BitLocker step can be repeated, and no longer clears the BitLocker policy.
- Users who sign in during a deployment can no longer change the engine, and a failed deployment ends the automatic sign-in.
- WMI conditions of MDT work, such as a group for one maker of PCs. Their steps were skipped without a word.
- Steps with an MDT condition RDT does not know are named in the log and by `rdt check`. The console can open and save such sequences.
- Rules saved in an old Windows code page keep their umlauts, also in passwords.
- Capturing over an image that exists works, and the old image stays until the new one is complete.
- Success codes of an Install Application step count, and long lists of applications no longer run out of drive letters.
- The wizard opens on PCs whose storage provider in Windows PE never answers, and the progress screen says what happens until
  then. A click beside the wizard no longer puts it behind the progress screen.
- The progress screen and the finish page open on laptops without mains power. The finish summary is sent again when the server
  restarts, and kept once.
- A failed save could lose passwords on request. On Windows, saving waits for a PC that reads the file.
- One odd network packet could end the DHCP or TFTP server, and only 64 PCs could load boot files at the same time.
- Site agents keep finish summaries and wipe certificates while the server is away, start applications with recorded hashes, and
  keep their local settings when they are installed again.
- A CSV import no longer empties fields the file has no column for, and editing an imported MDT sequence no longer renames it.
- Changes of admins stay in the audit trail when many PCs deploy, and support bundles hide passwords from all rules files.
- A backup of a share with hidden files in its root can be restored, and an MDT import keeps what somebody saved during the copy.

## [0.1.0] - 2026-12-17

### Added

- File-backed deployment authoring, a Rust CLI, a browser UI and a local MCP server.
- PowerShell 7 simulation, deployment phases, driver selection and progress reporting.
- Locked builds, request diagnostics, graceful HTTP shutdown and automated checks.

### Fixed

- A catalog download no longer holds the share write lock. Its timeout is five minutes.
- The guided editor opens and saves existing sequences using the API's flat response.
- Best-effort progress and local group operations report failures.
