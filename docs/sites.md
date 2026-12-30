# Deploy at other sites with rdt-anywhere

`rdt-anywhere` is the agent for other sites: a small Linux box at a branch office. PCs there start from the network and
deploy as usual, but from the agent. It fetches only what a deployment needs from the RDT server (the master), keeps it
for 30 days and serves it on the local network. The commands are part of the `rdt` program: `rdt agent ...`.

`rdt share sync` copies a whole share to a full branch server. Use an agent when the site has a few PCs and a slow line.

## What the agent needs

- Debian 13, Ubuntu 24.04 or a similar system with systemd, on x64 or arm64, with a wired network
- `sudo` and `curl`, which a minimal Debian does not have
- An SSD with room for the images and packs of the site. An SD card is too slow.
- A connection to the master on one TCP port, for example through a VPN. The master never connects to the agent.

A mini PC with a TPM chip is the better choice when the site keeps the administrator password, see
[Security](#security).

## Set up the master

Set these variables for `rdt serve` and restart it:

| Variable | Meaning |
| --- | --- |
| `RDT_SITES_BIND` | Address and port for agents, for example `0.0.0.0:8443`. Without it, agents are off. |
| `RDT_SITES_BOOT` | Folder with the boot files, as the page [Boot images](boot-images.md) publishes them, or as `rdt pxe serve <media-dir> <folder> --boot-wim <wim> --server <ip> --no-run` makes it |
| `RDT_SITES_ADDRESS` | Name or address the agents use, when it is not the name of this computer |
| `RDT_SITES_PROGRAMS` | Folder with the program for new agents, as `rdt-linux-x64` and `rdt-linux-arm64`. Default: `programs` in the folder below. |
| `RDT_SITES_IMAGE` | Container image new agents take the program from when that folder has none. Default: `ghcr.io/arumes31/rdt:edge`. Or the address of a [release](releases.md): `https://github.com/arumes31/rdt/releases/latest/download` |
| `RDT_SITES_ALIASES` | Further names of the share that scripts use, separated by commas: `\\alias\Deploy$` |
| `RDT_SITES_STATE` | Folder for the key, the index and the list of sites. Default: `%ProgramData%\RDT\site-agents`, or `/var/lib/rdt/site-agents`. It must be outside the share. |

The master then reads the whole share once, which can take hours. Agents wait until that is done.
Later it looks for changes every minute (rules, scripts, boot files) and every 15 minutes (everything). New folders of
applications, images and driver packs make it look at everything within a few minutes.

`rdt service install server <share-dir> --bind <addr> --env-file <file>` keeps the server running: a systemd service on
Linux, a scheduled task that starts with Windows and restarts after a failure on Windows.

## HTTP boot at a site

For x64 UEFI, place the [signed iPXE release](https://ipxe.org/secboot) files
`x86_64-sb/snponly-shim.efi` and `x86_64-sb/snponly.efi` under `uefi/` in
`RDT_SITES_BOOT`. Copy the shim as a regular file, resolving the archive symlink.
Put [wimboot](https://ipxe.org/wimboot) in the root of that folder.
Allow TCP 8081 from the deployment LAN to the agent.

After sync, the agent serves the site's customized Windows PE image over HTTP.
Both Kea and proxyDHCP advertise the signed shim to PXE clients and a local
HTTP URL to native HTTP Boot clients. iPXE shows download progress.
The firmware must trust the shim's signing authority. For PCs that require a
Windows boot manager directly, specify their MAC and CA in `loader.conf`.
When the boot set is incomplete or the HTTP listener cannot start, the agent
uses the Windows TFTP path.

## Install an rdt-anywhere agent

1. Open **Sites** in the browser and select **Install new rdt-anywhere agent**. Enter a name and choose whether the site has a DHCP
   server or the agent assigns the addresses.
2. The page shows one command. Run it on the device within 15 minutes. It works once:

   ```sh
   curl -fsSk --pinnedpubkey 'sha256//...' https://rdt.example.com:8443/install/... | sudo bash
   ```

3. The agent shows up as **Waiting for approval**, with the address and name of the machine it joined from. Select
   **Approve**. Before that it gets no files and no passwords.
4. PCs can start once its boot image is **Current**.

The command installs Samba, Kea and wimtools, gets the `rdt` program, joins this server with a key of its own and starts
the agent as the service `rdt-anywhere`. `curl` accepts only the certificate of this server. The program comes from the folder
`RDT_SITES_PROGRAMS` of the server, or else from the project's container image or a release, see `RDT_SITES_IMAGE`. A Linux server also offers its own
program to devices of the same kind.

To put the program on the server yourself, take it from a [release](releases.md) or from the image:

```sh
docker create --platform linux/amd64 --name rdt-program ghcr.io/arumes31/rdt:edge
docker cp rdt-program:/usr/local/bin/rdt rdt-linux-x64
docker rm rdt-program
```

Without the script, install `samba kea-dhcp4-server wimtools` and the program, then run:

```sh
sudo rdt agent join --master rdt.example.com:8443 --code <code> --dhcp-range 10.20.0.100-10.20.0.199
sudo rdt service install agent
```

The second command turns off the `smbd`, `nmbd` and `kea-dhcp4-server` services of the packages. The agent runs these
programs itself, with its own settings.

## Update an agent

Put a newer program in its place, or let the agent update itself:

```sh
sudo install -m 0755 rdt-linux-x64 /usr/local/bin/rdt
sudo systemctl restart rdt-anywhere
```

For the second way, choose it under **Updates of the agent** in the
record of the site. The agent takes the program from the server while no PC is connected, and goes back by itself when the new one
does not report. See [updates of agents](releases.md#updates-of-rdt-anywhere-agents).

## Choose what a site gets

A new application, profile or task sequence is on the main share only. No other site sees it until an admin chooses so
under **Available at**, in its form or for several selected rows of the list:

| Choice | Who can use it |
| --- | --- |
| **Master only** | PCs of the main share. This is the default, also for entries without a choice, copies and imports from MDT. |
| **All sites** | Every site, also one that joins later |
| **Selected sites** | The chosen sites, also one that still waits for approval |

PCs of the main share can always use everything. The master enforces the choice for each agent: what a site may not have is
not in its lists and catalogs, and the master refuses to send it.

- **Images** follow the task sequences. A site gets the images that its sequences install. When a sequence leaves the image open
  and no rule names one, it gets all of them.
- **Drivers, packages, scripts and tools** are not restricted. A site fetches drivers and packages when a deployment needs
  them.
- **Profiles** show only the applications the site has. A profile without any is not shown. An application with a dependency
  the site does not have is not shown either.
- **Shared folders** in `Applications` or `Operating Systems` that belong to no entry go to a site when something it has names
  them. A folder under **Also reads** goes along with its application, also when it is the folder of another one.
- **Passwords of the answer file** go only to sites that have the sequence. Those of the rules go to every site.

A sequence can need an application that is not available at the site: in a step, a profile, as a dependency or by a rule.
Saving works, and the console then names the applications and offers **Release these applications too**. The page **Sites** shows
for each site what it gets and what is missing, and `rdt check` warns.

Rules or a machine record can name a sequence that the site does not have. A PC there stops before it changes anything and says
that the sequence is not released for the site.

After **Master only** the site loses the entry at the next sync, within a few minutes, and then its files. A deployment that
already runs there keeps what it needs until it ends.

A choice belongs to one agent. When you remove a site and join it again, choose anew.

## DHCP

Settings are in `/etc/rdt/anywhere.env`. Restart the agent after a change.

| Variable | Default | Meaning |
| --- | --- | --- |
| `RDT_AGENT_DHCP` | `on` | `on` assigns addresses unless another DHCP server answers. `proxy` only adds the boot information. `off` does neither. |
| `RDT_AGENT_DHCP_RANGE` | None | Addresses for PCs. Without a range the agent works as `proxy`. |
| `RDT_AGENT_DHCP_ROUTER` | The agent's gateway | Gateway for the PCs |
| `RDT_AGENT_DHCP_DNS` | The agent's DNS servers | DNS servers for the PCs |
| `RDT_AGENT_KEEP_ADMIN_PASSWORD` | `yes` | `no` keeps the administrator password off this agent, whatever the page **Sites** says |
| `RDT_AGENT_INTERFACE` | The one with the default route | Network the agent serves |
| `RDT_AGENT_ADDRESS` | The first one of that network | Address of the agent for the PCs, when its network card has more than one |
| `RDT_AGENT_PORT` | `8444` | TCP port on which the agent answers the PCs |
| `RDT_AGENT_STATE` | `/var/lib/rdt-anywhere` | Folder for the files, the keys and the database of the agent. Set it before the agent joins. |
| `RDT_AGENT_SAMBA` | `on` | `off`: the agent does not start Samba. You then have to share its folder `share` yourself. |

An agent that is installed again keeps the settings in this file, except those you choose anew. The command prints what
it kept.

Before it assigns addresses, the agent asks the network for another DHCP server, and again every five minutes. When one
answers, or when the agent's own address comes from DHCP, it changes to `proxy`. The page **Sites** shows why.
The agent needs a fixed address to assign addresses. Only UEFI PCs can start from it.

## What happens at a deployment

1. The PC starts from the agent. The agent wrote its own address and account into its copy of the boot image.
2. The wizard works as usual, with the sequences and applications that are [available at the site](#choose-what-a-site-gets).
   They, the rules, scripts, tools, driver INF files and the data about the Windows images are always there.
3. After **Deploy**, and before the disk is erased, the PC shows **Preparing build data - downloading from master**.
   The agent fetches the Windows image, the drivers of the model and the selected applications.
4. If something cannot be fetched, the PC says what and offers to try again. Its disk is unchanged.

An application brings its source and working folders and those of its dependencies. The engine also looks for folders of
the share in the command line and in the scripts it starts: `%DEPLOYROOT%\...`, the address of the share, or
`...\Applications\<name>`. List a folder under **Also reads** in the application when a script builds its name from
variables.

Scripts, rules and catalogs that contain the address of the main share get the address of the agent instead. The names
come from `DeployRoot` in `Bootstrap.ini`, `UNCPath` in `Settings.xml` and `RDT_SITES_ALIASES`. Signed scripts stay as
they are, because a change would break the signature.

Other servers in scripts are not changed. WinGet, Windows Update and vendor tools use the internet line of the site.

## The 30 days

A file goes 30 days after its download, or after the last **new deployment** that used it. A restart of the same
deployment, a sync, a preload or somebody reading the share does not count.

- Files of a running deployment stay until it ends, or was silent for a day.
- When space runs out, the content that no deployment used for the longest time goes first. If that is not enough, the
  preparation stops before the disk is erased.
- **Pinned** content is always there and never goes. **Preload** fetches content once, before a PC asks for it.
  Neither brings content that is not [available at the site](#choose-what-a-site-gets).
- A bandwidth limit can apply all day or between two hours.

## The boot manager of the site

PCs get the same boot files as at the main share, with the same exceptions by MAC address. **Secure Boot CA of the boot
manager** on the page **Sites** sets another default for one site, for example 2023 where all PCs are new.
See [the CA of the boot manager](boot-images.md#the-ca-of-the-boot-manager).

## Without the master

PCs deploy when everything they need is at the site. Reports, finish summaries and wipe certificates wait on the agent,
also while the server is read-only. Of the progress reports it keeps the last 5000. When 512 MB of reports wait, it takes
no more, and a secure wipe does not start, because nobody would get its certificate. Without the master
the rules have no passwords, except the default administrator password if the site keeps it. Otherwise the wizard asks for
one. A domain join by RDT has to wait for the master.

## Watch deployments

**Monitoring** and **History** on the master list the deployments of all sites, with a column for the site.

[View and control](04-WEB-UI.md#view-and-control-a-pc) works for them as for PCs of the main share: the pictures, and the
mouse and keyboard, go through the agent.
## Security

- Agent and master know each other by a certificate fingerprint and a key per agent. An admin must approve each new agent.
  **Block agent** ends the access.
- Every deployment gets all passwords it needs. They are only not stored on the agent: its copies of
  `CustomSettings.ini`, `Bootstrap.ini`, `Machines.xml` and the answer files have empty values. When a deployment starts,
  the PC asks the master for them through the agent and puts them back into its own copy. The audit trail notes that.
- With [passwords on request](identity.md#passwords-on-request) the master takes them from its store. Nothing changes for the agent.
- Passwords inside task sequences, scripts, `Unattend.txt` and `Sysprep.inf` are not recognized. They reach the PC, but are also stored on the agent.
- An agent can ask for every file that is [available at its site](#choose-what-a-site-gets), all rules, scripts, drivers and
  packages, and every password of the rules. Block a stolen one.
- The share of the agent is read-only, encrypted and has its own account. As with any network boot, somebody who can
  start a PC from the agent can read that account out of the boot image.
- The kept administrator password is encrypted with `systemd-creds`: with the TPM chip if there is one, or else with a
  key on the same disk. After a theft, block the agent and change the default password.
- Updates of the agent are off by default. The setting **Any program** lets the server run programs as root on the agent;
  signed releases do not. `RDT_AGENT_UPDATE` in `/etc/rdt/anywhere.env` limits what the server may choose.
- The boot image comes with the account of the main share. The agent puts its own there and deletes the original. To never
  send it, build a boot image without `UserID` and `UserPassword` for `RDT_SITES_BOOT`.
