# RDT documentation

- [Deployment guide](guide.md) covers share preparation, boot media, device rules and simulation.
- [Boot images](boot-images.md) covers building them in the browser, the Secure Boot CA and a faster network boot.
- [Target checks and wizard](target.md) covers disk selection, hardware compatibility and required apps.
- [Deployment runtime](runtime.md) covers network, updates, application retries and simulated restarts.
- [Applications](applications.md) covers installer hashes, winget on the share, replacements, parallel downloads and peer caching.
- [Labels](labels.md) covers label printers and templates.
- [Failed steps, image check and firmware](recovery.md) covers retries, time limits, error codes, BIOS updates and settings.
- [Share writes and offline media](share.md) covers recovery and resuming interrupted copies.
- [Look after a share](share-tools.md) covers checks, cleanup, backup and the import of an MDT share.
- [Users, profiles and sign-in](users.md) covers accounts, permissions, Microsoft Entra ID and API tokens.
- [Passwords, keys and retired PCs](identity.md) covers passwords on request, BitLocker recovery keys, offline domain join,
  built-in apps, the compliance check and the secure wipe.
- [Other sites](sites.md) covers rdt-anywhere, the agent that boots and deploys PCs at a branch office.
- [Jobs](jobs.md) covers what the server does at set times.
- [Releases](releases.md) covers the files of a release, signatures, and updates of agents.
- [PowerShell module](powershell.md) covers the commands for administrators.
- [Browser and HTTP API](04-WEB-UI.md) covers authorization, endpoints and logging.
- [Monitoring history and statistics](statistics.md) covers what the server keeps, slow steps and learned install times.
- [Alerts, logs and support](diagnostics.md) covers messages, the log viewer, hardware, the support bundle and AI summaries.
- [Editing in the console](editor.md) covers version history, the step editor, uploads, languages and branding.
- [Local MCP setup](guide.md#mcp-server) connects a client over standard input and output.
- [Security policy](../SECURITY.md) explains access boundaries and private reporting.

RDT supplies its own engine. You supply licensed OS images, tools, drivers,
distribution templates and packages. RDT does not grant redistribution rights
to those inputs. Platform-specific protocol names, paths and component names
in the source exist for compatibility. This project is independent.
