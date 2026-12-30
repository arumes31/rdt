# Boot images

A PC that is about to be deployed starts Windows PE with the RDT engine in it, from the network, an ISO or a USB stick.
This page covers building that image in the browser, the Secure Boot certificate of its boot manager, and its speed.
The commands are in the [deployment guide](guide.md).

## Build in the browser

**Boot images** (admins only) builds the image on the server, step by step in the background, with progress, log and
cancel. It goes on when you close the page, and it can run on a [schedule](jobs.md).

| Step | Needs |
| --- | --- |
| WinPE with its packages, once per ADK version | Windows, the Windows ADK with its Windows PE add-on, administrator rights |
| Content of the share, without drivers | The same, or wimlib (Linux), or Docker with Linux containers |
| Content and drivers | Windows, ADK, administrator rights |
| Boot files | The ADK, or a copy of its folder on Linux (`RDT_ADK_ROOT`) |
| ISO | Windows, ADK |

The page says what is missing on your server and what to do about it. The content is that of the share: its engine,
scripts, tools and `Bootstrap.ini`.

Set these variables for `rdt serve` when the defaults do not fit:

| Variable | Default | Meaning |
| --- | --- | --- |
| `RDT_PXE_ROOT` | `RDT_SITES_BOOT` | Folder to publish to: the one `rdt pxe serve` or `rdt pxe tftp` reads |
| `RDT_PXE_ROOT_<ID>` | None | The same for a further share of `RDT_SHARES`: `RDT_PXE_ROOT_LAB` for `/s/lab/`, with `_` for each dash. Without it, that share builds images but publishes none |
| `RDT_BOOT_DIR` | `%ProgramData%\RDT\boot`, `/var/lib/rdt/boot` | Folder for the images and the work. RDT closes it for everybody but administrators, because an image holds the account of the share. It must be outside of all shares. Further shares build in `shares\<id>` below it |
| `RDT_BOOT_POWERSHELL` | `%ProgramFiles%\PowerShell\7` | PowerShell 7 for Windows (x64) that goes into the image. On Linux, unpack the win-x64 zip file |
| `RDT_BOOT_TEMPLATES` | `Templates` in the share | Folder with `Unattend_PE_x64.xml`, when you have one |
| `RDT_ADK_ROOT` | The usual folder | Folder `Assessment and Deployment Kit` |

**Drivers.** Choose folders below `Boot\Drivers`, `Out-of-Box Drivers` or `DriverPacks` of the share. WinPE needs drivers only
to reach the network and the disk.

**Publish.** The new version is complete beside the old one before the first file is replaced, and running transfers keep
the file they read. The version before stays in the hidden folder `.previous`. **Go back to the version before** swaps the
two. [Agents of other sites](sites.md) get the same files within a few minutes. A cancel or a failure leaves the published
version alone, and after a crash the version before is put back when the server or TFTP starts. While PCs are set to the
boot manager of CA 2023, a version without it is not published.

Serve the published folder with `rdt pxe tftp <folder>` and `rdt pxe dhcp --server <ip> --root <folder>`. `rdt pxe serve`
also works, but it copies the boot files of its media tree into the folder first.

On a server without administrator rights, build the base once on a Windows PC with `rdt boot base base-x64.wim` in an
elevated terminal and copy it to `RDT_BOOT_DIR`.

## The CA of the boot manager

With Secure Boot, the firmware starts a boot manager only when it trusts the certificate authority (CA) that signed it.
Microsoft changes that CA:

| | Windows Production PCA 2011 | Windows UEFI CA 2023 |
| --- | --- | --- |
| Older PC without the new certificates | Starts | Refused |
| Most PCs, updated | Starts | Starts |
| New PC that has only the new CA, or a PC where the old one was revoked | Refused | Starts |

`rdt boot stage` and the browser build prepare both boot managers. The new one comes out of the boot image
(`Windows\Boot\EFI_EX`), or else from the Windows the command runs on. It is offered only when its signature is for
exactly this file and names CA 2023. An image of an older ADK has none; the command says so.

**A PC does not tell which CA it trusts before it starts**, so somebody has to choose:

- The default is 2011, as before. Change it for all PCs with `--secure-boot-ca 2023` or on the page **Boot images**.
- Exceptions go by MAC address, on the same page or in `loader.conf` of the PXE folder:

  ```ini
  default=2011
  52:54:00:12:34:56=2023
  ```

- A [site](sites.md) can have its own default, on the page **Sites**. Exceptions apply there too.

When a PC loads the boot manager and then asks for nothing more within 45 seconds, its firmware probably refused it. The
server writes that to its log and to **Last network starts**, with the address of the PC and the CA to try.

```sh
rdt boot stage D:\Media D:\Media\LiteTouchPE_x64.wim --secure-boot-ca 2023   # USB and ISO content start with the new one
rdt pxe serve ... --secure-boot-ca 2023                                      # default for network boot
rdt pxe dhcp --server 10.0.0.5 --root /srv/pxe                               # follows loader.conf
```

`--secure-boot-ca` of `rdt boot stage` changes what the media tree starts with. Network boot has both in any case.
The boot sector of an ISO is chosen by `rdt boot iso --secure-boot-ca`. With a DHCP server of your own that names the boot
file (option 67), use `bootmgfw.efi` for 2011 or `bootmgfw-2023.efi` for 2023. A change in `loader.conf` applies to the
next PC, except for `rdt pxe serve --docker`, which reads it at its start.

This is about the first program only. The CA of the installed Windows is `SecureBootCA` in the rules, see
[Secure Boot](guide.md#secure-boot).

## A faster start from the network

Every PC loads the whole image into memory before it does anything.

**See what is in it.** `rdt boot report <boot.wim>` lists the size of each part, in the file and unpacked. The page shows it
for the published image. It reads the image itself and needs no DISM and no administrator rights.

**Slim image.** `rdt boot wim ... --slim`, or the switch on the page, leaves out what WinPE cannot use:

- Languages and WPF of PowerShell 7. RDT draws with Windows Forms.
- Tools for other processors, user state tools and vendor installers of the share. They still run from the share.
- Drivers other than network, storage, USB, keyboard and mouse, and those for other processors. The log lists them.

Without DISM, it also packs the image anew with maximum LZX compression, which removes replaced files. DISM does that in
any case. PowerShell 7 on its own shrinks from 283 to 201 MB, and compressed from about 112 to 80 MB. Your saving depends
mostly on the tools and drivers of your share. Windows PE itself and its packages stay complete.

Stronger compression (`recovery`, as in ESD files) is not used: a PC cannot start from it.

**Block and window size.** TFTP sends 16 blocks of 4096 bytes at a time by default. Both are written into the boot settings
that the boot manager reads. `tftp.conf` in the PXE folder, or the page, changes them for single PCs:

```ini
# who = block size, window size
default=4096,16
52:54:00=1456,8       # network cards whose address begins like this: often one model
10.20.0.50=1456,32
adapt=yes             # for a day, halve the window of a PC that lost more than 5 % of the blocks
```

- The most exact rule wins: IP address, then the longest part of the MAC address, then `default`.
- The MAC address is known only for PCs in the network of the server, not behind a router. Use the IP address there.
- Blocks above 1456 bytes are split into several packets. That is faster with most firmware and slower with some: when many
  blocks are sent again, try `1456` with a window of 8 to 64.
- `rdt pxe serve ... --block-size 1456 --window-size 32` sets the default.
- Without `tftp.conf` nothing changes.
- Up to 256 files go out at a time, at most 8 to one address. More requests get `server busy`.

**Windows variable windows.** For a Windows boot manager that supports the WDS TFTP extension, enable
`ramdisktftpvarwindow` on the ramdisk options in the staged `boot/bcd`:

```powershell
bcdedit /store C:\staging\boot\bcd /set "{7619dcc8-fafe-11d9-b411-000476eba25f}" ramdisktftpvarwindow yes
```

The client can then ask for a different window in each acknowledgement. RDT uses fixed windows for clients that
do not request the extension and for clients with a configured or learned window limit in `tftp.conf`.

**Measure.** The server notes each transfer from 1 MB on in `.transfers.jsonl` of the PXE folder, with speed and
blocks sent again; the page lists them. Change one value, start the PC again, and compare. No value is best for
all firmware, so RDT does not guess one.
