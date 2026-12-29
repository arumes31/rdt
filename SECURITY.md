# Security policy

Report issues through [private vulnerability reporting](https://github.com/arumes31/rdt/security/advisories/new).
Include the build or digest, environment, impact and minimal synthetic reproduction.
Remove all passwords, tokens, certificates, customer data and deployment images.
Fixes target the latest release and main.

## Trust boundaries

A deployment share can control programs executed with system privileges.
Only trusted administrators should be able to write to it. Treat imported
scripts, packages, templates and command lines as executable code.

Keep HTTP on loopback. For remote access, use an authenticated TLS proxy on
a restricted management network. Give people [accounts of their own](docs/users.md) with a profile that fits, over
https. Set a random bearer token for programs and rotate it if exposed. The browser keeps this token in session storage until the tab is closed. Read-only mode still
allows access to sensitive settings. With `RDT_ENV_FILE` an admin can replace the tokens in that file from the
browser; leave it unset if the console must not change them. A webhook address often holds a secret: treat it like a token. Legacy progress reports can be forged. Set `RDT_LEGACY_EVENTS=0` to disable them.
Use a separate `RDT_EVENT_TOKEN` for reports over TLS. The shared reporting token
identifies a trusted sender group. It does not prove which PC sent a report.
Keep it separate from the editor token and restrict access to the monitoring endpoint.

Use a separate read-only identity for deployment clients. Avoid permanent
credentials in configuration and images. Protect state files and logs, including
recovery keys, even when a value has been masked. Back up the entire share
before making changes. Run disk tests only in isolated, disposable VMs.
