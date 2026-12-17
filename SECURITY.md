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
a restricted management network. Set a random bearer token and rotate it if
exposed. The browser stores this token in local storage. Read-only mode still
allows access to sensitive settings. Progress reports are unauthenticated
and can be forged. Restrict access to the monitoring endpoint.

Use a separate read-only identity for deployment clients. Avoid permanent
credentials in configuration and images. Protect state files and logs, including
recovery keys, even when a value has been masked. Back up the entire share
before making changes. Run disk tests only in isolated, disposable VMs.
