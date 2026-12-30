# Deployment guide

Supply your own licensed templates, installation media, drivers and tools. Use a disposable VM for the first deployment. Disk steps can erase data.

```powershell
# Refresh a share from an extracted template directory and install the PS7 engine
rdt share update D:\Deploy --templates D:\Resources\Templates

# Build an offline media tree for a selection profile
rdt media update D:\Deploy D:\Media --profile Everything

# Simulate all phases and planned restarts without rebooting the host
pwsh -File D:\Deploy\Engine\Start-Rdt.ps1 -Share D:\Deploy -TaskSequenceId Windows10 -Simulate

# Boot image, once per ADK version (elevated: DISM adds the WinPE packages)
rdt boot base D:\RDTBase\winpe-x64.wim --platform x64

# Boot image with the share content: no elevation, wimlib runs in Docker
rdt boot wim D:\Media\Content\Deploy D:\Media\LiteTouchPE_x64.wim --templates D:\Resources\Templates `
    --engine .\powershell\engine --powershell "C:\Program Files\PowerShell\7" --base D:\RDTBase\winpe-x64.wim
# (without --base the whole image is built with DISM, elevated; drivers need that path)

# Copy the ADK media boot files and the boot image into the media tree
rdt boot stage D:\Media D:\Media\LiteTouchPE_x64.wim --platform x64

# Build the ISO; --no-prompt boots UEFI without "Press any key"
rdt boot iso D:\Media D:\Media\LiteTouchPE_x64.iso --no-prompt

# Author task sequences and inventory a share in the browser
rdt serve D:\Deploy            # http://127.0.0.1:8080
```

Offline media keeps the share under `Content\Deploy` with a `Deploy\Scripts\Media.tag`
marker; the engine in WinPE finds it on any drive letter.

### Secure Boot

The media boots with Secure Boot on. Its UEFI boot manager comes from the ADK's
`efisys*.bin`: by default signed by *Windows Production PCA 2011*;
`rdt boot iso --secure-boot-ca 2023` uses the `_EX` images signed by *Windows UEFI
CA 2023*, for firmware that trusts only the new CA. For the deployed OS, set
`SecureBootCA=2023` in CustomSettings.ini: the apply step then runs `bcdboot /bootex`
and fails unless the installed boot manager really is CA 2023-signed (images
serviced before that boot manager shipped carry a PCA 2011 one in `EFI_EX`).

```powershell
# Example: CA 2023 media
rdt boot iso D:\Media D:\Media\LiteTouchPE_x64.iso --no-prompt --secure-boot-ca 2023
```

`rdt boot stage` prepares the boot managers of both CAs for network boot. Which PC gets which one:
[the CA of the boot manager](boot-images.md#the-ca-of-the-boot-manager).

The page **Boot images** does all these steps in the browser, see [Boot images](boot-images.md).

### Out-of-Box drivers (any vendor)

The engine picks Out-of-Box drivers (`Control\Drivers.xml`)
by device: with `DriverInjectionMode=Auto` (default) only drivers whose
`<PNPID>` entries match a `Win32_PnPEntity` HardwareID or CompatibleID of the
PC are injected; `All` injects the whole selection. The selection is
`DriverSelectionProfile` (empty or `Everything` = all) plus the
`DriverGroup001...` folders of `Control\DriverGroups.xml` (with subfolders
unless `SkipGroupSubFolders=YES`). Drivers whose `<Platform>` list excludes the
`Architecture` are skipped. The web UI fills `<PNPID>` from the INF models
sections on import; drivers without them are matched by parsing their INFs at
deployment. The vendor pack below is always added whole (DISM picks).

### Network boot (PXE) and network shares

No WDS needed. `rdt pxe serve` stages a TFTP/HTTP root from a media tree whose boot
files were staged (`rdt boot stage`) and serves **signed UEFI PXE (Secure Boot on) natively
in pure Rust** — no Docker or `dnsmasq` required on either Linux or Windows:

```sh
rdt pxe serve /srv/media /srv/pxe --boot-wim /srv/media/LiteTouchPE_x64.wim \
    --server 10.0.0.5                              # prefer signed iPXE and HTTP, fall back to Windows TFTP
rdt pxe serve ... --tftp-only                     # force the native Windows boot manager
rdt pxe serve ... --docker                        # legacy dnsmasq proxyDHCP in Docker (Linux host only)
rdt pxe serve ... --ipxe                          # iPXE + wimboot over HTTP in Docker (Secure Boot off)
rdt pxe serve ... --no-run                        # stage only; print TFTP and proxyDHCP/docker commands
rdt pxe tftp /srv/pxe --bind 10.0.0.5:69          # standalone read-only RFC 7440 TFTP server
rdt pxe dhcp --server 10.0.0.5                    # standalone pure-Rust proxyDHCP responder (UDP 67 + 4011)
```

- **Native HTTP boot (default on Linux and Windows).** Before starting, put the
  [signed iPXE pair and wimboot](sites.md#http-boot-at-a-site) in the PXE root
  as regular files named `uefi/snponly-shim.efi`, `uefi/snponly.efi` and `wimboot`.
  Supply trusted binaries yourself. RDT does not download them or verify signatures.
  Allow TCP 8081 on the deployment LAN. RDT finds the subnet of `--server` using
  `ip` on Linux or `Get-NetIPAddress` on Windows and limits HTTP to that subnet
  and the boot files. UEFI x64 HTTP Boot clients (architecture 16) get a shim URL.
  Ordinary x64 PXE clients fetch the shim over TFTP. iPXE then fetches the boot
  script over HTTP and shows download progress. Each payload download retries
  over TFTP if HTTP fails.
- **Fallback.** When the files are incomplete, subnet detection fails or the
  listener is unavailable, ordinary PXE clients get the Windows boot manager.
  Restart after fixing startup errors. Use `--tftp-only` or per-MAC Windows
  loader rules for firmware that does not trust the shim or clients that cannot
  reach the HTTP script. Select PXE in firmware if native HTTP Boot cannot start.
  The separate `pxe dhcp` and `pxe tftp` commands remain TFTP-only by default.
- **Native network services.** `rdt pxe serve`
  binds a zero-dependency Rust proxyDHCP responder (`UDP 67` + `UDP 4011`) alongside the
  native read-only RFC 7440 TFTP server (`UDP 69`). No IP leases are handed out (`yiaddr`
  is always `0.0.0.0`), the boot filename is written directly into the BOOTP `file` field
  (no option 52 overload, avoiding `0xc0000225` in `bootmgfw.efi`), and both `BC_EFI`
  (arch 7) and `x86-64_EFI` (arch 9) are answered.
- **Docker path (`--docker` or `--ipxe`, Linux Docker host on the clients' network only).**
  proxyDHCP answers broadcasts, so the container runs with `--network host`. Docker Desktop
  on Windows/macOS runs containers in a VM that never sees those broadcasts; use the native
  mode above on Windows, or stage with `--no-run` and run on a Linux host bridged to the
  client network.
- **Windows TFTP path (Secure Boot on).** The firmware TFTP-loads the signed
  `bootmgfw.efi` (the media's `EFI\Boot\bootx64.efi`), which reads `\Boot\BCD` (staged from
  `EFI\Microsoft\Boot\BCD` for `winload.efi`), `boot.sdi`
  and `\sources\boot.wim` over TFTP. `dnsmasq.conf` sets `dhcp-no-override` so the boot
  filename stays in the BOOTP header (required by `bootmgfw.efi`, which otherwise stops with
  `0xc0000225`), and advertises both `BC_EFI` (arch 7) and `x86-64_EFI` (arch 9).
  All names are stored lower-case, and `rdt pxe serve` runs a native read-only Rust TFTP
  server (`rdt pxe tftp`) on UDP 69 alongside the `dnsmasq` proxyDHCP container. It folds
  bootmgr's mixed-case, backslashed requests and implements RFC 2347/2348/2349 options plus
  RFC 7440 `windowsize`. The staged BCD (never the source media) is patched with
  `ramdisktftpblocksize=4096` and `ramdisktftpwindowsize=16`, transferring a 635 MB
  `boot.wim` in 37.4 s (16.2 MB/s measured with Secure Boot on, versus ~1.25 MB/s with
  dnsmasq's lock-step TFTP).
- **iPXE path (`--ipxe`).** The firmware loads `snponly.efi`; iPXE fetches `wimboot`,
  `bootmgfw.efi`, BCD, `boot.sdi` and `boot.wim` over HTTP (busybox httpd in the same
  container). Much faster, but iPXE and wimboot are unsigned for Secure Boot: turn Secure Boot
  off, or enrol your own keys/shim. wimboot holds the WIM in RAM while bootmgr builds its
  ramdisk, so clients need well over twice the WIM size in memory (1.3 GB failed with
  0xc0000017 for a 630 MB WIM). UEFI HTTP boot of `bootmgfw.efi` (DHCP option 60
  `HTTPClient`) keeps Secure Boot but depends on firmware support and a full DHCP server
  (proxyDHCP cannot answer it), so it is not offered.
- Block and window size per PC, a smaller image and the measured speed: [a faster start](boot-images.md#a-faster-start-from-the-network).
- Ports: UDP 67 and 4011 (proxyDHCP), UDP 69 (TFTP), TCP 80 (iPXE path).

**Network share.** Put the share in the boot image's `Bootstrap.ini`; the engine starts the
network in WinPE (`wpeutil InitializeNetwork`), waits for an IPv4 address, then runs
`net use` with 12 tries 10 s apart. The progress screen shows each stage, and a failure
names the share, the server and what to check (password masked):

```ini
[Default]
DeployRoot=\\deploy01\Deploy$
UserID=svc-rdt-read
UserDomain=CONTOSO
UserPassword=...
```

Share the folder read-only from Windows (elevated):

```powershell
New-LocalUser svc-rdt-read -Password (Read-Host -AsSecureString) -PasswordNeverExpires
New-SmbShare -Name 'Deploy$' -Path D:\Deploy -ReadAccess svc-rdt-read
icacls D:\Deploy /grant 'svc-rdt-read:(OI)(CI)RX'
```

Steps that write to the share (log copies via `SLShare`, captures, USMT stores) need
write access to their folders; grant that separately. A capture writes `<name>.wim.new` and replaces the image of that name
only when it is complete, so the share needs room for both. Any SMB2/3 server works (tested with Samba).

### Vendor driver packs

`rdt drivers` downloads a model's driver pack from the vendor's catalog, checks
its SHA-256 and unpacks it into `<share>\DriverPacks\<Make>\<Key>`. The page **Driver packs**
does the same in the background: add models, update one or all, remove, and see version, size, source and errors.

```powershell
rdt drivers lenovo D:\DeploymentShare 21CB --os win11 --release 24H2   # machine type
rdt drivers dell   D:\DeploymentShare 0A6C --os win11                  # system SKU
rdt drivers hp     D:\DeploymentShare 8B41 --os win11 --release 24H2   # baseboard product
```

| Vendor | Catalog | Key (folder) |
|--------|---------|--------------|
| Lenovo | `catalogv2.xml` | machine type: first 4 characters of `Win32_ComputerSystem.Model` |
| Dell | `DriverPackCatalog.cab` | `Win32_ComputerSystem.SystemSKUNumber` |
| HP | `HPClientDriverPackCatalog.cab` | `Win32_BaseBoard.Product` |

**What unpacks a pack.** RDT takes the first way that works and says which one it was. Everything comes from the vendor's
own servers over https, and nothing is opened before its SHA-256 matches the catalog.

| | Dell and HP (`.exe`) | Dell (`.cab`), catalogs | Lenovo (`.exe`) |
|-|-|-|-|
| 1. A program that only reads the file | 7-Zip | `expand.exe`, 7-Zip, cabextract | innoextract |
| 2. Docker with Linux containers | yes | yes | yes |
| 3. The pack's own silent extraction | on Windows | | on Windows |

The third way starts the vendor's program. It runs only with a valid signature of Lenovo, Dell or HP. HP's packs ask for
administrator rights then; installing 7-Zip avoids that. `--unpack docker` or `--unpack local` (never Docker) decides
instead of RDT, for the web server the variable `RDT_DRIVER_UNPACK` does. `RDT_7Z` names a 7-Zip outside the usual places.

**Long paths.** On Windows packs are unpacked in a folder at the root of the drive of `--work` (default: the temporary
folder), which only administrators and you can open, and copied from there, so that a deep pack does not fail. DISM and
pnputil on the PC still read no path over 259 characters. RDT counts from the longest `DeployRoot` in `Bootstrap.ini` and
warns about such files, in the output, in `DriverPack.txt` and on the page. A shorter server or share name helps.

**Coverage.** `rdt drivers report <share>` writes a CSV with every model known from machine records, kept deployments and
the queue: covered, outdated, missing, or without an official pack, with the vendor's page. The page **Coverage** shows the
same and downloads what is missing. Deployments name their exact pack from this version of the engine on. For older ones,
and for PCs that only report to Monitoring, RDT looks the model name up in the catalogs of Dell and HP. Virtual machines are
left out.

The newest pack for the requested OS and a release up to `--release` wins
(Dell packs are per OS only). `--catalog <xml>` uses a local catalog,
`--work <dir>` sets the download folder. During deployment the engine
(`Get-RdtDriverPackKey`) builds the same `DriverPacks\<Make>\<Key>` path from
the hardware, upper-cased, and adds the folder with `dism /Add-Driver /Recurse`.
`DriverPack.txt` in the folder records which pack was unpacked. The wizard and engine require this file to recognize a completed model pack. Reinstall incomplete packs before deployment.

For model-first driver injection, set `DriverModelGroupRoot` on an Inject Drivers
step, for example `Windows 11 x64`. The engine tries a complete vendor pack in
`DriverPacks\<root>\<Make>\<Key>`, then the corresponding MDT driver group
`<root>\<Make>\<Model>` or `<root>\<Make>\<Key>`. An explicitly selected
`DriverPack` still uses the standard pack location. If no model source applies,
the engine checks the enabled driver catalog by hardware ID and architecture.
Catalog entries marked `rdtModelOnly="True"` stay in their assigned groups
during the fallback so OEM-specific drivers do not become general candidates.
`DriverInjectionMode=ALL` stages the matched model group, including drivers
for devices that enumerate after setup. The general fallback still matches
hardware IDs when that mode is set.
Configure the step after applying the OS image to inject into the deployed OS.
Keep the separate WinPE boot image profile focused on boot-critical drivers.

A driver selection profile can name the logical folders of `Control\DriverGroups.xml`. A driver in
several of them is used when at least one is included. Offline media does not know logical folders
yet and goes by the source folder alone.

New and refreshed vendor packs share byte-identical payload files using hard
links on supported filesystems. Each model retains its own pack manifest and
the paths needed by its INF files. The shared files are in `DriverPacks\.rdt-payloads`;
media and share sync leave that folder out, and `rdt drivers sync` removes what no pack uses any more.
Update packs through import or sync so that
the importer replaces the files instead of editing shared payloads in place.

**Keeping packs current.** `rdt drivers sync <share> [--os win11] [--release 24H2]`
reads each vendor catalog once and brings every model folder, plus the
`<Make> <Key>` lines of `DriverPacks\Models.txt`, to the newest pack; packs
whose SHA-256 has not changed are not downloaded again. List upcoming models in
`Models.txt` (e.g. `Lenovo 21NX`) to have their packs before the first device
arrives. When the engine meets a Lenovo, Dell or HP model without a pack and the
share is writable, it adds the model to `Models.txt` itself, so a scheduled sync
(see [Jobs](jobs.md)) fetches it for the next
deployment. Run `rdt media update` afterwards to carry new packs to offline media.

**What is still needed.** The pages **Drivers** and **Driver packs** show under **Last used** how many days ago a PC last
needed each entry, and filter what was not used for 180 days. A driver counts when it matched a device of the PC, a pack
when it was given to Windows. The dates come from the finish summaries and stay when the deployments are deleted, in
`.rdt-state\driver-use.json`. An entry without a date was not used since RDT began to record this. That alone does not
mean that no PC needs it.

**A pack that is missing.** When a Lenovo, Dell or HP PC without a driver pack starts to install Windows, the server begins to
download its pack. The driver step waits for it: at most `DriverPackWaitMinutes` (20), and no longer than 5 minutes without
any progress. Then it goes on with the other drivers that match and writes a warning. `DriverPackWaitMinutes=0` turns this
off. It needs `EventService` and `EventToken` in the rules, and works on the main share.

**Remove what nobody needs.** Select drivers or packs and choose **Remove**. For drivers you can delete the folders on the share
as well. A folder that another driver of the catalog uses stays.

**Vendor updates after setup.** Driver packs lag behind the vendor's latest
drivers, BIOS and firmware. The step *Vendor driver and firmware updates*
(type `RDTVendorUpdate`), which the task-sequence builder adds after the
applications, runs the vendor's own tool in the new OS. The step is disabled by
default. It runs only when you enable it and set `VendorUpdate=YES`, for
example in `CustomSettings.ini`:

| Make | Tool (winget package) | Command |
|------|-----------------------|---------|
| Lenovo | System Update (`Lenovo.SystemUpdate`) | `tvsu.exe /CM -search A -action INSTALL -includerebootpackages 3 -noreboot -noicon -nolicense -exporttowmi` |
| Dell | Command \| Update (`Dell.CommandUpdate.Universal`) | `dcu-cli.exe /applyUpdates -silent -reboot=disable -autoSuspendBitLocker=enable` |
| HP | Image Assistant (`HP.ImageAssistant`) | `HPImageAssistant.exe /Operation:Analyze /Category:All /Selection:All /Action:Install /Silent` |

- **Tool install:** if the tool is missing, winget installs it from the
  community source. The client needs internet access at that point.
- **Exit codes:** an exit code that means "reboot needed" restarts the
  computer after the step. Dell's "reboot pending" restarts the computer and
  runs the step once more.
- **Skipped:** other makes and virtual machines.
- **Errors:** tool errors are logged as warnings unless `VendorUpdateRequired=YES`.
- **Lenovo repository:** `VendorUpdateRepository=<path or URL>` points Lenovo
  System Update at an Update Retriever repository instead of Lenovo's servers.
- **Lenovo reboot types:** only reboot-type 3 packages install. Types 1, 4
  and 5 (most Lenovo BIOS and firmware) restart the computer or show a prompt
  on their own, so the step leaves them out. The
  [BIOS and firmware step](recovery.md#bios-and-firmware-updates) installs them.

## Web UI

`rdt serve <share>` runs a headless control plane (default `127.0.0.1:8080`,
override with `--bind` or `RDT_BIND`). It edits deployment control files in place, so
the share stays compatible with the Workbench and the PS7 engine.

- **Dashboard and monitoring** — live deployments, a work queue, finished runs.
- **Task sequences** — create and edit TS XML with a guided step list
  (injected drivers, offline/online updates, applications, capture).
- **Applications / OS / drivers / packages** — grids with column filters, bulk
  actions, where each application is used and folder-existence checks.
- **Settings** — `CustomSettings.ini`, `Bootstrap.ini` and the server's tokens
  in one grid, with a rule simulator for the unsaved draft.

People sign in with [an account of their own](users.md). Environment variables: `RDT_TOKEN` enables bearer-token auth, `RDT_READ_ONLY=1`
mounts the share read-only. [The console](04-WEB-UI.md#the-console) describes the
pages, shortcuts and undo. The UI is embedded HTML, JS, CSS and fonts —
no Node build step, no CDN.

### Import an operating system from an ISO

**Operating Systems > Import from ISO** lists the ISO files in `<share>\ISO` on the server, or in the folder
`RDT_ISO_DIR` names. The import copies `sources\install.wim` (or `install.esd`) into
`Operating Systems\<folder>`, reads the editions from the image and registers the ones you tick. This works for
every Windows setup ISO, client and server; an ISO without that file is refused. Split images (`install.swm`)
and ARM64 editions are not supported. The server needs 7-Zip to read ISO files: `7z` on the `PATH`, the default
Windows install folder, or `RDT_7Z`. The container image includes it. Choose a new folder for each new ISO.
To register more editions, choose **Reopen an existing image folder** in the ISO list, enter its folder name
and verify the displayed image path before registration.

### Keep the Windows images current

`rdt os update <share> [--work <dir>]` puts the newest cumulative update into every Windows 11 and Windows Server (2019,
2022, 23H2, 2025) image the share's `OperatingSystems.xml` names, so a new PC starts on this month's build and Windows Update has little left to do.
It runs on Windows from an elevated prompt (DISM mounts the images; the ADK's DISM is used when installed). Each
WIM file is serviced once, with all its editions: copied into the work folder (default `%TEMP%\rdt-os-update`,
it needs about three times the image size), given the release's update (DISM adds the checkpoint updates the image still needs from the same folder),
cleaned up with `/ResetBase` and exported. Downloaded updates stay in the work folder for 40 days. Only a result whose editions all report the new build replaces the
share's file, under the share's write lock; the replaced file stays in `Servicing\Previous`. An image that is
already current is skipped, so the command can run on a schedule, for example monthly after Patch Tuesday:

```
schtasks /Create /TN "RDT OS update" /SC MONTHLY /MO THIRD /D WED /ST 03:00 /RL HIGHEST /RU SYSTEM ^
  /TR "\"C:\RDT\rdt.exe\" os update D:\DeploymentShare"
```

`--image <name>` (repeatable) updates only that operating system or image file. `--dotnet` also adds the newest .NET
Framework update, after the cumulative one. The image does not say which .NET update it has, so RDT notes it by the hash
of the file; an image that somebody else serviced gets it once more. In the browser, **Operating systems > Update images**
offers the same choices and runs as a [job](jobs.md).

Older Windows (Server 2019 and 2022, Windows 11 23H2 and before) can need an older update first. RDT reads that from the
page of the release and adds it in the right order: servicing stack, required update, newest update. From build 26100
on, DISM finds the checkpoint updates by itself.

The release comes from Microsoft's update history pages (preview updates are skipped), and the files from these pages
or the Microsoft Update Catalog; behind a proxy set `HTTPS_PROXY` (and `NO_PROXY`) for the task. ESD and split images are listed and left alone; Windows 10 images are not
serviced. A server image counts as such by its installation type: Windows 11 24H2 and Server 2025 share a build number. Run `rdt media update` afterwards to carry the new images to offline media.

### Watch deployments

The Monitoring page refreshes every three seconds and shows, for each PC, the running step, a progress bar and
the event log. Set `EventService` to the reporting service URL in `CustomSettings.ini`.
Use [authenticated reporting](04-WEB-UI.md#monitoring-and-catalog-refresh) for production.
The monitor distinguishes planned restarts, stale connections, and unverified legacy reports.
WinPE reads the hardware clock as Pacific time, so its clock can be hours off and the server's certificate would
look expired or not yet valid. With an HTTPS `EventService`, WinPE first sets the time zone the new Windows gets
(`TimeZoneName`) and takes the time from the server's `Date` header when it is more than two minutes off. That one
request accepts a certificate whose dates fail but nothing else: the name and the chain to a trusted root still count.

### Finish screen

With [authenticated reporting](04-WEB-UI.md#finish-summaries) (`EventService` over HTTPS and `EventToken`) every
deployment ends, successful or failed, by sending its summary and log to the server. The summary lists the result,
computer, task sequence, operating system, customer profile, start and end, deployment time, every step with its
status and duration, the applications (installed or failed), the warning and error counts and the network. The log
is the whole deployment's (WinPE's part included), at most its last 2 MB.
A successful deployment in Windows sends it after the cleanup: the progress screen shows `Clean up` as the last step
and steps aside once the cleanup is done, then the finish page opens. The log is read before the cleanup, and nothing
is written to the PC after it (only a log kept with `KeepDeploymentLogs=YES`). `FinishAction` and the task that removes
`C:\RDT` follow the summary.
On a signed-in Windows desktop the engine then opens the server's finish page in a small InPrivate Edge window
(`msedge --app --inprivate`), so its keyed address stays out of Edge's history. Without Edge the default browser
opens it, and that browser's history keeps the address (the link stops working when the summary expires). The page comes
from the server: nothing of the summary is written on the PC, and the cleanup removes the one-shot `RDT Finish`
task with the rest. WinPE and a PC without a desktop send the summary but open nothing; `-Simulate` sends nothing.
A successful deployment whose `FinishAction` restarts or shuts down the PC opens no page either: the summary is
still on the server's History page. A summary that cannot be sent is a warning in the log, never a failed
deployment. Without a connection, or when the server answers with an error of its own (5xx), the PC tries three times, ten
seconds apart. It needs `EventToken` and HTTPS (plain HTTP only on loopback): legacy or plain-HTTP reporting shows no
finish screen. Anyone who can read `Logs` on the share can read the kept logs.

The server keeps each summary and log in `<share>\Logs\Deployments\<id>` for 14 days at most and deletes older
ones at start and every hour; a share holding 5000 summaries refuses new ones (a warning in the client's log). `RDT_FINISH_RETENTION_DAYS` (1 to 14) shortens that, never lengthens
it. The History page lists the kept summaries, and Monitoring links each finished PC to its own.
[Statistics](statistics.md) keep durations and results for longer.

### winget applications

**Catalog > winget catalog** searches the public winget catalog. A writable RDT server
automatically downloads a missing catalog and refreshes it daily at 02:00 server time.
The job waits for deployment activity to finish. Admins can change or disable the
schedule under **Jobs > winget catalog refresh**. **Refresh catalog**
downloads `https://cdn.winget.microsoft.com/cache/source2.msix` and caches its
SQLite index in `Control\Winget\index.db` together with the download time and URL. Search matches id, name, publisher and moniker (max 100 hits).
**Add applications** creates normal entries in `Control\Applications.xml` with the
command line `winget install --id <Id> --exact --source winget --silent --scope machine
--accept-package-agreements --accept-source-agreements --disable-interactivity`
and `Comments` set to `winget:<Id>`; packages already added are skipped. Only ids
made of letters, digits, `.`, `-`, `_` and `+` are accepted.

The engine runs these through the normal Install Applications step. As SYSTEM
winget is not on `PATH`, so it uses the newest
`%ProgramFiles%\WindowsApps\Microsoft.DesktopAppInstaller_*_x64__8wekyb3d8bbwe\winget.exe`.
"Already installed" and "no applicable update" results count as success. The
client needs App Installer and internet access to the winget source, unless the
installer is [kept on the share](applications.md#winget-installers-on-the-share).

API: `GET /api/winget`, `POST /api/winget/refresh`, `GET /api/winget/search?q=`,
`POST /api/winget/add` with `{"ids": [...]}`.

`rdt share update` seeds `Control\{Bootstrap.ini,CustomSettings.ini,Settings.xml,SelectionProfiles.xml}`
only when missing, so operator rules survive updates. `rdt media update` keeps
media-specific rules in `Media\Content\Deploy\Control`.

### Machine records

The **Machines** page pre-stages a PC, using a machine record.
A record has identifiers (serial number, UUID, asset tag, MAC addresses), a
task sequence, applications and any other variables (`OSDComputerName`,
`JoinDomain`, `MachineObjectOU`, `TimeZoneName`, `UILanguage`, ...). Records
live in `Control\Machines.xml`, so offline media carry them (`/api/machines`).

After `CustomSettings.ini` is resolved the engine matches the PC by serial
number, UUID or any MAC address. The record's variables override the rules,
and its applications are appended to `Applications001`, `Applications002`, ...
The matched record (or no match) is logged.

## MCP server

`rdt mcp <share-dir>` speaks the Model Context Protocol on stdio, so an AI client
can create, edit and build task sequences. The tools use the web API. Web and MCP
writers coordinate through a [share lock and recovery journal](share.md).
`rdt_build` launches the CLI and rejects write operations under `RDT_READ_ONLY=1`.

`rdt mcp <server address>` asks a running RDT server instead of the share. Only the server knows running deployments
and [sites](sites.md). It needs a token in `RDT_TOKEN`, and the token decides what is allowed: an
[API token](users.md#api-tokens) of somebody who may only read gives a client that can only read. The address must be https, or http on this computer.

```json
{ "mcpServers": {
  "rdt": { "command": "C:/src/rdt/target/release/rdt.exe", "args": ["mcp", "C:/Deploy"] },
  "rdt-server": { "command": "C:/src/rdt/target/release/rdt.exe", "args": ["mcp", "http://127.0.0.1:8080"], "env": { "RDT_TOKEN": "..." } }
} }
```

| Tools | Do |
|------|------|
| `rdt_state`, `get_status`, `get_audit_trail` | overview, write lock, last changes |
| `list_task_sequences`, `get_task_sequence` | read task sequences, steps and TS.xml |
| `create_task_sequence`, `update_task_sequence` | build from wizard settings (OS, apps, drivers, updates, capture) |
| `set_task_sequence_xml`, `delete_task_sequence` | write an edited TS.xml back (step-level changes), remove one |
| `list_applications`, `get_application`, `create_application`, `update_application`, `remove_application`, `add_applications_to_sequences` | the application catalog |
| `winget_search`, `winget_add`, `winget_versions` | applications from winget |
| `list_operating_systems` | images for a sequence |
| `list_machines`, `get_machine`, `create_machine`, `update_machine`, `delete_machine` | machine records |
| `get_rules`, `set_rule`, `remove_rule`, `save_rules`, `simulate_rules` | `CustomSettings.ini` and `Bootstrap.ini` |
| `list_finished_deployments`, `get_finished_deployment` | history, summary and log |
| `list_deployments`, `get_deployment`, `dismiss_deployment` | running deployments, with a server address only |
| `list_sites`, `get_site`, `update_site`, `release_to_sites`, `approve_site`, `block_site`, `unblock_site`, `remove_site` | sites and what they get, with a server address only |
| `undo_change` | takes a change back within ten minutes |
| `rdt_api` | any other `/api/...` endpoint (drivers, packages, ...). Every method but `GET` needs the confirmation. |
| `rdt_build` | runs `rdt share/media/boot/drivers/settings ...` (e.g. `boot wim`, `boot iso`) and returns the output, with a share only |

- **Read-only tools** are marked as such, so a client can allow them without asking.
- **Tools that remove or replace something** do nothing at first. Their answer says what would happen and which text
  confirms it, usually the name of the thing.
- **Passwords** never reach the client. Rules, sequences, machine records, command lines and logs show `[hidden-1]` where
  one stands. A client that saves the text with the mark in its place keeps the password. RDT recognizes passwords by
  the name beside them, such as `AdminPassword=`, `PASSWORD="..."` or `/password:`. One without such a name is not recognized.

## Target engine

See [target checks](target.md) for disk selection, TPM, machine conflicts and image compatibility.
[Runtime settings](runtime.md) covers application estimates, retry behavior, vendor tool sources and update progress.

The engine lives in `powershell/engine` and is deployed to `<share>\Engine`
(and `Media\Content\Deploy\Engine`). It implements:

- `Bootstrap.ini` -> share/credentials resolution
- Partition safety: the disk step refuses to wipe a USB disk or the disk that holds the deployment media. Set `OSDDiskIndex` to the internal disk, or `OSDAllowUsbDisk=YES` to install onto a USB disk on purpose
- CIM gather (`Make`, `Model`, `SerialNumber`, `UUID`, `Architecture`,
  network, OS version) using `Get-CimInstance`
- `CustomSettings.ini` priority resolution with `%VAR%` expansion
- A gateway's own rules in a section named after its address, or `10.20.0.1=Berlin` in `[DefaultGateway]` with a section `[Berlin]`
- TS XML v3.00 parsing, `equals`/`notequals`/numeric conditions on variables and registry values, `or`/`and`. Other
  conditions of MDT (file, folder, "none of", `exists`) count as not met; the log names them at the start
- sequential step execution, success codes, `continueOnError`, per-step
  conditions, `SMS_TaskSequence_SetVariableAction`, reboot requests
- JSON state + log for reboot/resume across phases; a deployment runs and resumes from a copy of TS.xml taken at its start, so saving the sequence on the share does not affect running deployments
- `-Simulate` mode for dry runs

Native handlers now support partitioning, image apply/capture,
application install, driver injection, and updates.

### Technician flow and deployment wizard

The technician connects the PC, boots the RDT image (PXE, USB or ISO) and answers the wizard. After that the
deployment runs unattended: Windows is installed, signs in by itself, installs Windows updates (restarting as
often as the updates need), then installs the applications. The progress screen comes back after every restart.

Windows PE opens with a **start menu**: deploy Windows, erase this PC for good (when the share offers a
[secure wipe](identity.md#secure-wipe)), look at the PC (model, serial number, firmware, network, disks), open a command
prompt (F8), or restart and leave the PC as it is. Enter or 1 goes on to the wizard. The menu shows only where somebody answers the wizard:
with `SkipWizard=YES` a deployment starts by itself. `SkipStartMenu=YES` goes straight to the wizard, except where a
secure wipe is offered. `StartMenuCommandPrompt=NO` takes the command prompt off the menu.

The graphical wizard shows its pages in a sidebar: Windows, This PC (computer name, drivers, the disk to erase when more
than one fits, language and keyboard), Customer (searchable checkboxes for profiles and a preview of their
applications) and Apps (individual applications to add to that selection). Clear a customer checkbox to remove its
applications from the selection. Mandatory applications from the rules still install.
Every other page the rules leave on follows in the sidebar.
The wizard takes the whole screen in Windows PE. Problems and the disk question show on the page,
above the buttons, not in a pop-up: when Deploy erases a disk, the first click lists the disk and its volumes and
turns the button into a red Erase disk and deploy; only that second click goes on, and Back keeps the disk. WinPE
lacks the regular Segoe UI face, so the wizard and the progress screen draw regular text in Segoe UI Semilight there.

The progress screen shows the overall share on the left, weighted by how long each kind of step usually takes
(image, Windows Update and capture most, each application a little), the current step, the step counter and
the time left from the active time of every boot. The time left is worked out every half second: a running step
counts by its time at the pace of the finished steps, so the time left counts down, and grows again when a step
runs longer than that pace. A light sweeps over the running segment, and a small live box shows how long the
current step has run, how far the running program is, and the last messages of the log (warnings in amber). The checklist on the right opens the applications step into
the named applications as they install.

| Wizard page | Variable | Default | Hide the page with |
|---|---|---|---|
| Operating system | `TaskSequenceID` (listed by the operating system each sequence installs) | first entry | `SkipTaskSequence=YES` |
| Applications: customer profiles | `ApplicationProfile` (one GUID or a comma-separated list) | no profile unless set by rules | `SkipApplications=YES` |
| Applications: additional applications | `Applications001`... | none | `SkipApplications=YES` |
| Updates | `WindowsUpdate` (`YES` or `NO`) | `YES` | `SkipWindowsUpdate=YES` |
| Drivers | `InstallDrivers` (`YES` or `NO`); the page names the detected vendor and model | `YES` | `SkipDriverSelection=YES` |
| Driver pack (only when the model has none in the share) | `DriverPack` (`<Make>\<Key>` under `DriverPacks`) | none | `SkipDriverSelection=YES` |
| Windows edition and language (only when the sequence offers several images) | `WindowsEdition` (`Pro`, `Enterprise`, or the ID of the edition), `WindowsLanguage` (`de-DE` or `de`) | the image of the sequence | `SkipTaskSequence=YES` |
| Language, format, keyboard | `UILanguage`, `UserLocale`, `KeyboardLocale` | formats and keyboard `de-DE`; Windows language `de-DE` in the graphical wizard only when the image lists it (`Language` of its entry in `OperatingSystems.xml`), else the image's first language, else the image's own | `SkipLocaleSelection=YES` |

A customer profile is an application that only lists other applications. Create one on the Applications page of
the web UI ("New customer profile") or by posting `dependencies` to `/api/applications`.
To preselect a baseline profile, put its GUID in `ApplicationProfile` in CustomSettings.ini, for example in
`[Default]`. The technician can clear that profile and select other profiles or individual apps.
If several profiles are selected, they install in selection order, and a shared application is installed once.

The Windows Update step repeats until no update is left. It stops with a warning after 8 rounds, or when the
updates that are left cannot be installed, so one bad update neither keeps a PC restarting nor fails the deployment.
It asks only for software updates: drivers come from the driver packs and the vendor update step, and Windows Update
offering older or generic drivers on top only costs time. The task sequence needs the "Install updates from Windows Update"
option, which is on by default for new sequences.

### What stays on the PC

Nothing from the deployment, when every step succeeded. When the task sequence has finished, the engine removes `MININT`, the secrets and
the automatic sign-in, and a one-time task then deletes the `RDT` folder (engine, PowerShell, state),
`SetupComplete.cmd`, `LTIBootstrap.vbs`, Setup's copy of the answer file and the RDT scheduled tasks, and finally itself. A PC
that finishes before anyone has signed in keeps the answer file (no secrets left in it) and the task until the next
start after the first sign-in. The logs go too; set
`KeepDeploymentLogs=YES` to keep them in `%WINDIR%\Temp\DeploymentLogs`. The finish page opens InPrivate in Edge, so
its address stays out of the history; a PC without Edge keeps it in the default browser's history. A failed deployment retains diagnostics and removes the state key.

When a deployment ends in the installed Windows with failed or open steps, `C:\Program Files\RDT Deployment` stays, with
the shortcut **Finish RDT deployment** on the desktop and in the start menu. It can be read by administrators only and
holds the steps with their results, a copy of the sequence, the variables without passwords, and the token of this
deployment, encrypted for this PC. After a deployment that succeeded apart from passed-over steps, the engine and its
PowerShell move there too. The folder goes when every step is done, or with **Remove from this PC** in its window. See
[Finish a deployment later](recovery.md#finish-a-deployment-later).

At completion, cleanup verifies scheduled tasks and files. If artifacts remain, it reports a warning
on the Windows console and in the Application log (RDT event 125) and retries at startup.

On new-computer deployments, RDT tags `TempAccount` and any additional accounts listed in
`RdtTemporaryAccount001` and following entries when the answer file explicitly adds them.
At successful completion it disables and deletes only matching accounts with this run's marker, using
their local SIDs. It retains the built-in administrator and keeps a temporary account if it cannot
confirm a separate enabled, permanent local administrator. A matching name alone never authorizes removal.
On a refresh with a custom answer file that creates `TempAccount`, the account is not removed.

### Progress screen

`Start-Rdt.ps1` opens a full-screen progress screen (`Show-RdtProgress.ps1`, Windows Forms) in its own process and minimises its console. It lists every task sequence step with its status (done, running, pending, skipped, failed), the current step, step N of M, the phase, the computer and task sequence names. On failure it turns red and shows the failing step and the log path, and the console is restored. The engine writes the state to `RDTProgress.json` (in `%TEMP%`, or next to the log); if the screen cannot start, the deployment continues without it. Set `ProgressUI=NO` (a deployment rule, or the `RDT_PROGRESSUI=NO` environment variable before start) to turn it off; it is never shown with `-Simulate` or without a desktop.

### Secrets

RDT encrypts them and keeps them out of the logs:

- **Logs.** Every `Write-RdtLog` line is masked. This covers the values of sensitive variables and any `…Password=` or `…Pin=` pair in variable dumps and command lines.
- **State files.** Sensitive variables are stored as AES-256 ciphertext in `RDT-state.json` and in the handoff state `RDT\state\handoff.json`. Sensitive means the list (`*Password*`, `BDEPin`, `ProductKey`, …), excluding mode flags such as `SkipAdminPassword`.
- **Key.** Each deployment gets a random key, kept next to the state file:
  - While WinPE writes the state or will read it, the key is a plain `rdt.key` that only SYSTEM and Administrators can read. DPAPI keys differ between WinPE and the applied OS, so WinPE cannot use DPAPI.
  - Once the full OS reads the state, it re-wraps the key with DPAPI LocalMachine (`rdt.key.dpapi`) and deletes the plain file.
- **Cleanup.** When the deployment ends or fails, the key is deleted, so leftover state cannot be decrypted. A failed deployment therefore cannot resume with its secrets.
- **Rights.** Signed-in users can read the engine in `C:\RDT` and the folder `C:\MININT` during the deployment, but not change them. `C:\RDT\state` is only open to SYSTEM and administrators.
- **Answer files and logs at completion.** `Complete-RdtDeployment` scrubs `AutoLogon`, password, join-credential and product-key nodes from `Windows\Panther\unattend.xml`, `Panther\unattend\unattend.xml` and `Sysprep\unattend.xml`. The kept `DeploymentLogs` copy excludes the state file and the key.

**Limits.**
- Anyone with offline access to the disk during the deployment can read the key file.
- Without BitLocker, DPAPI machine keys can be recovered from the registry hives.
- A BitLocker recovery key is written to the key drive in plain text when no [backup to a directory](identity.md#bitlocker-recovery-keys) is proven.
- The share has the passwords in readable files unless you turn on [passwords on request](identity.md#passwords-on-request).

### Autopilot and Entra ID

All settings are deployment rules (`CustomSettings.ini` or a machine record). Relative paths resolve against the deployment share. None of them changes a task sequence; the work runs inside existing steps.

| Rule | Effect |
| --- | --- |
| `AutopilotHash=YES` | In State Restore (with the Tattoo step, or an explicit step whose command line contains `RDTAutopilotHash`), reads the hardware hash like `Get-WindowsAutopilotInfo` (`root/cimv2/mdm/dmmap`, `MDM_DevDetail_Ext01`, `DeviceHardwareData`; serial from `Win32_BIOS`) and writes the Intune import CSV to `<share>\Autopilot\<serial>.csv`, or to the log folder if the share is read-only. |
| `AutopilotGroupTag`, `AutopilotAssignedUser` | Optional `Group Tag` / `Assigned User` columns of the CSV and the Graph import. |
| `AutopilotTenantId`, `AutopilotClientId` and `AutopilotClientSecret` or `AutopilotCertificateThumbprint` | Also imports the device directly via Graph (`POST /v1.0/deviceManagement/importedWindowsAutopilotDeviceIdentities`, app-only token) and polls until the import is `complete` or `error`. Error 806 (already registered) is normal on a redeploy. Upload failures are warnings, never a failed deployment. |
| `AutopilotConfigurationFile` | A profile JSON exported from Intune (`Get-AutopilotProfile \| ConvertTo-AutopilotConfigurationJSON`). The Configure step in Postinstall writes it as ASCII to `Windows\Provisioning\Autopilot\AutopilotConfigurationFile.json` on the applied OS ("Autopilot for existing devices"). The unattend then loses its oobeSystem `OOBE` skip settings, `AutoLogon`, `FirstLogonCommands` and local accounts, so the first boot shows the Autopilot OOBE. The RDT full-OS phase does not need autologon; it resumes through `SetupComplete.cmd` and a boot task as SYSTEM, before OOBE. Only user-driven profiles work from a JSON file (the platform documentation specifies that self-deploying and pre-provisioning need a registered device). |
| `ProvisioningPackage` | A `.ppkg` (for example a Windows Configuration Designer package with an Entra bulk enrollment token) that the Configure step applies with `DISM /Image:<OS> /Add-ProvisioningPackage` in WinPE, or with `DISM /Online` in the full OS. This is the way to join Entra without Autopilot. Bulk tokens expire after at most 180 days. |

Tenant prerequisites for the direct upload:

1. An Intune license in the tenant. The Graph Intune APIs require it.
2. Entra admin center > App registrations > New registration (single tenant, no redirect URI).
3. API permissions > Graph > **Application** permission `DeviceManagementServiceConfig.ReadWrite.All`, then **Grant admin consent**.
4. Certificates & secrets: either a client secret (`AutopilotClientSecret`) or, preferably, upload the public key of a certificate whose private key is in `LocalMachine\My` on the client (`AutopilotCertificateThumbprint`; the engine signs an RS256 client assertion).
5. Set `AutopilotTenantId` (tenant GUID or `contoso.onmicrosoft.com`) and `AutopilotClientId` (application ID).

The engine masks the secret and the access token in the log as `********` and clears `AutopilotClientSecret` after the upload. The secret still sits in plain text in `CustomSettings.ini`, so anyone who can read the share can read it, and until the upload it is also in the deployment state on the target disk. Use a certificate or the CSV import where that matters. The hash capture and the profile copy were tested with mocked WMI and Graph. A real import needs a tenant.

### Multi-site deployment and share sync

For a site with a few PCs and a slow line, use [rdt-anywhere](sites.md): it fetches only what a deployment needs.

Provision a turnkey branch or new-location server in one command:

```sh
rdt site init /srv/rdt-site --server 10.20.0.5
rdt site init /srv/rdt-site --server 10.20.0.5 --domain deploy.branch.example --share-dir /srv/deploy
```

This creates the share skeleton (including `Logs\Deployments`), generates random secrets in mode-`0600` `.env` (`RDT_TOKEN`, `RDT_EVENT_TOKEN`, `RDT_SMB_PASSWORD`), writes `docker-compose.site.yml` (RDT web UI behind Caddy HTTPS plus read-only Samba `Deploy$`), `Caddyfile` (`tls internal` for IP-only sites, automatic ACME when `--domain` is set), a reference native `smb.conf`, and matching starter `Control\Bootstrap.ini` and `Control\CustomSettings.ini` (`EventService=https://<host>` with the same `EventToken`). Re-running preserves existing files unless `--force` is passed.

Keep branch shares aligned with an HQ share without overwriting site-local rules:

```sh
rdt share sync /srv/hq-deploy /srv/branch-deploy --dry-run
rdt share sync /srv/hq-deploy /srv/branch-deploy --delete --preserve SiteAssets
```

The preview does not initialize or recover the HQ share. It needs an existing shared source lock and stops if a control transaction needs recovery. Resolve either condition separately on HQ before retrying. Preview does not lock the branch destination, so a later apply can see different files.

`rdt share sync` copies content files first and then publishes all `Control\` updates and deletions in a single atomic journaled transaction. `Control\Bootstrap.ini`, `Control\CustomSettings.ini`, and `Control\Settings.xml` are seeded if missing and preserved once present. `Logs`, `Captures`, `Autopilot` (hardware hashes), `ISO` and names that begin with `.rdt-` belong to one server and are never copied or deleted. Add `--preserve <rel>` (repeatable) to keep additional site-local files or folders. `--dry-run --delete` lists the files that would go.

People at HQ can go on working while files are copied. If a file changes before its turn, the sync stops and no control file of the branch changes; run it again, and it goes on where it stopped. The sync also removes `.rdt-copy-*` files that an interrupted copy left in the branch share more than two days ago.
