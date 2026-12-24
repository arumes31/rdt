# Applications: hashes, winget on the share, replacements and faster downloads

Everything here is off until you use it. Existing applications run as before.

## Recorded installer hashes

**Record hashes** on the page **Applications** (for the selected rows, or on the tab **Installers** of one application)
reads the installers of an application and writes the SHA-256 of each beside it, as `<file>.hash.json`. A PC compares
the recorded files right before it starts the application. If one was changed, damaged or removed since, the application
is not started and counts as failed, with error 10952 and the name of the file in the log.

- Installers are programs, packages and scripts: `exe msi msp msu mst cab msix appx ps1 cmd bat vbs wsf js reg` and
  bundles. Other data in the folder is not recorded.
- After you replaced an installer on purpose, record it again. The column **Installer hashes** and the filter
  **Installer changed** show which ones wait for that.
- An upload in the console that replaces a file of a recorded application removes the old hash and records the new one.
- A damaged copy on the PC (see below) is deleted, and the application runs from the share.
- The [job](jobs.md) **Installer check** reads every recorded file on the server and names those that are not as recorded.
  It changes nothing.
- `VerifyInstallers=NO` in the rules turns the check off.

The hash is on the same share as the file. It finds damage and mistakes. It does not stop somebody who can write both.

## winget installers on the share

A winget application normally downloads its installer on every PC. **Keep on share** lets the server do that once:

| Choice | A PC installs |
| --- | --- |
| From the share, from the internet when a file is missing (`prefer`) | the kept file; winget does it when the file is missing or damaged |
| From the share only (`only`) | the kept file, or the application fails with error 10953 |
| From the internet (`off`) | with winget, as before; the kept files are removed |

The server reads the manifest of the package from Microsoft's repository `microsoft/winget-pkgs`, downloads the installer
it names, compares the SHA-256 and keeps it in `Applications\<name>\winget`, together with the packages it needs, such as
a Visual C++ runtime. The PC starts the installer itself with the silent options of the manifest. It needs no winget, so
this also works in the phases that run as SYSTEM, where winget often does not. An installer that starts and fails is not
tried again from the internet.

- `--version`, `--override`, `--custom` and `--scope user` in the command line are respected.
- **Update from winget** fetches the new version too. The job **winget installers on the share** does it for all
  applications by schedule; plan it after **winget catalog refresh**. An application that somebody changes during its
  download stays as it was changed; the next run follows. The version before stays for PCs that still install it.
- The schedule of that job also says which architectures are kept: x64, and on request arm64. A
  package that has only an x86 installer is kept with that one.
- Packages that winget has only as `zip`, `portable` or from the Microsoft Store cannot be kept. The job says so.
- The server needs `raw.githubusercontent.com` and the download addresses of the makers.

## Replace an application

**Replace by another application** in the row menu marks an application as replaced. From then on a PC installs the new
one wherever the old one is still named: in a sequence, a profile, a machine record, the rules or a choice in the wizard.
The new one must exist, be enabled and support the PC's architecture, else the old one is installed. It must not need the
old one, also not by way of another application: the console refuses that.

- **Also change every place that names it** puts the new application into all sequences, profiles, machine records and
  `CustomSettings.ini` in one change. **Undo** takes all of it back.
- **Remove the old version from the PC first** runs before the new one installs: the **Uninstall command** of the old
  application, else the silent command Windows has under its **Uninstall key**, else `msiexec /x` for a product code. A
  command that would show a window is not used. If the removal fails, the new version is installed anyway.

## Download while another application installs

`ApplicationPreload=YES` in the rules: while one application installs, the PC copies the next ones from the share, also
those of later steps, and runs them from the copy.

- `ApplicationPreloadLimitGB` limits the space of the copies (10 by default). 10 GB of the disk always stay free.
- A complete copy survives a restart and is used after it. The copies are in `MININT\RDTApps` and go with the deployment,
  also when it fails.
- An application runs from the share when it needs that path. RDT sees it when the command line, or a script it starts,
  names the share, when the application reads other folders, or when its working directory is elsewhere. For any other
  case tick **Needs the share path** in its record.
- Recorded hashes are compared on the copy.

## Peer caching

`PeerCache=YES` in the rules: PCs that deploy at the same time in one network fetch large content from each other, and
from the share only what no other PC has. This covers the Windows image, the driver pack of the model and applications of
50 MB and more. It turns parallel downloads on as well, unless `ApplicationPreload=NO`.

1. Run the [job](jobs.md) **Hashes for peer caching** once, and by schedule after images, packs or applications change.
   Content without these hashes, or changed after they were recorded, comes from the share as before.
2. Set `PeerCache=YES`.

In a test on one computer, with a share that gives each PC 80 MB/s, 2, 4 and 8 PCs that started together read 1.2, 1.5 and
1.8 copies of a 400 MB file from the share instead of 2, 4 and 8.

**What is exchanged.** Content travels in pieces of 4 MB. The server records the SHA-256 of every piece, and a PC checks
each piece before it writes it, wherever it came from. A PC that sends a wrong piece is not asked for this content again. A
request may take 30 seconds, and the share takes over what another PC does not deliver. A PC offers only content it
fetched for this deployment by this list. Rules, answer files and passwords are never in it. Names and paths are not sent. Requests are signed and answers encrypted with a key made from the hash on the share, so a computer that
cannot read the share gets nothing.

**Limits.** `PeerCacheUploads` (4) is the number of PCs one PC serves at the same time, `PeerCacheUploadMBps` limits what
it sends (0, no limit). `PeerCachePort` (47110, TCP and UDP) is the port.

**The end.** PCs find each other by a broadcast in their own network. The port is open for that network and for the engine
only. The firewall rule `RDT peer cache` is removed before every restart and at the end, also after a failure; the final
cleanup removes it once more. The copies are in `MININT\RDTPeer`.

**The image.** It is fetched to the new Windows drive after the disk was prepared, which needs room for about five times
its size. With less room it is applied from the share. Because every piece is checked, the image is not read as a whole
before the disk is erased, as long as the list of pieces belongs to this image and to its
[recorded hash](recovery.md#check-of-the-windows-image). `VerifyImage=YES` brings that check back, at the price of one
full read from the share per PC.

**Sites.** PCs at a [site](sites.md) exchange content too, from the share of their agent.

If anything goes wrong, the PC uses the share. The log has a line for each content: how much came from other PCs, how much
from the share, and how long it took.

Windows has three means of its own, and none fits: [BITS peer caching](https://learn.microsoft.com/en-us/windows/win32/bits/peer-caching)
ended with Windows 7. BranchCache needs a Windows file server with its own role service, is
[deprecated](https://learn.microsoft.com/en-us/windows-server/get-started/removed-deprecated-features-windows-server), and
[does not cover images in Windows PE](https://learn.microsoft.com/en-us/intune/configmgr/core/plan-design/hierarchy/fundamental-concepts-for-content-management).
[Delivery Optimization](https://learn.microsoft.com/en-us/windows/deployment/do/waas-delivery-optimization) serves
Microsoft's own content by way of its cloud service, not files of a share.
