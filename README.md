<div align="center"><a name="readme-top"></a><img alt="RDT logo: an owl in a gear holding {rDT}" src=".github/assets/logo.png" width="160"><br>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg">
  <img alt="RDT — Build, simulate and monitor Windows deployments." src=".github/assets/banner-light.svg" width="100%">
</picture>

**Deploy Windows PCs from one share of images, drivers and apps.**

[Quick start](#quick-start) · [Docs](docs/README.md) · [Demo](#demo) · [Changelog](CHANGELOG.md) · [Discussions][discussions]

[![Release][release-badge]][releases] [![CI][ci-badge]][ci] [![MIT][license-badge]](LICENSE) [![GHCR][container-badge]][ghcr] [![Stars][stars-badge]][stars]

</div>

<a name="demo"></a>
<!-- Optional MP4 user-attachments URL goes here after upload through the GitHub editor. -->
<a href=".github/assets/demo-dark.webp">
<picture>
  <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)" srcset=".github/assets/builder-dark.webp">
  <source media="(prefers-reduced-motion: reduce)" srcset=".github/assets/builder-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/demo-dark.webp">
  <img src=".github/assets/demo-light.webp" width="100%" alt="Open a studio workstation sequence, check its settings, browse applications and follow three PCs through deployment">
</picture>
</a>

RDT is a self-hosted toolkit for IT teams that image Windows PCs. A Rust CLI and
web UI edit the same deployment share. A PowerShell 7 engine runs the steps on
each target. You can try the editor without connecting a PC.

<details>
<summary>Contents</summary>

- [Features](#features) · [How it works](#how-it-works)
- [Quick start](#quick-start) · [Installation](#installation) · [Configuration](#configuration)
- [Documentation](#documentation) · [Contributing](#contributing)
- [Community & support](#community--support) · [Star history](#star-history) · [License](#license)

</details>

## Features

Review [disk and image checks](docs/target.md), edit nested conditions and [simulate across restarts](docs/runtime.md) before building offline media.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/features-dark.svg">
  <img src=".github/assets/features-light.svg" width="100%" alt="Task sequences, software bundles, machine records, boot media, simulation and live progress">
</picture>

<table>
<tr>
<td width="50%" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/builder-dark.webp">
  <img src=".github/assets/builder-light.webp" alt="Task sequence form with OS, driver and update settings" width="100%">
</picture>
<strong>Sequence builder</strong><br>
Choose an image and software bundle, then review the generated XML.
</td>
<td width="50%" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/monitor-dark.webp">
  <img src=".github/assets/monitor-light.webp" alt="Three test machines at different deployment steps" width="100%">
</picture>
<strong>Deployment monitor</strong><br>
Check the last step, warnings and progress for each machine.
</td>
</tr>
</table>

## How it works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/how-it-works-dark.svg">
  <img src=".github/assets/how-it-works-light.svg" width="100%" alt="Prepare the share, build a task sequence, simulate it, then deploy">
</picture>

Place your licensed images and installers in a deployment share.
Save a task sequence and simulate it against your rules.
Test the boot media in a disposable VM before deploying to hardware.

## Quick start

With Docker Compose and OpenSSL, run these commands in a new directory.
The second command creates `.env` and refuses to replace an existing token.

```sh
curl -fsSLO https://raw.githubusercontent.com/arumes31/rdt/main/docker-compose.yml
(umask 077; set -C; token=$(openssl rand -hex 32) && printf 'RDT_TOKEN=%s\n' "$token" > .env)
docker compose up -d --wait
```

Open [127.0.0.1:8080](http://127.0.0.1:8080) and paste the value after `RDT_TOKEN=`.
An empty volume shows setup warnings until you add share files. Open **Applications** to add your first installer.
The [deployment guide](docs/guide.md) covers the templates and files needed to boot a PC.

## Installation

<details open>
<summary><strong>Docker (GHCR)</strong></summary>

Save this as `docker-compose.yml` next to the `.env` file from Quick start.

```yaml
services:
  rdt:
    image: ghcr.io/arumes31/rdt:latest
    container_name: rdt
    restart: unless-stopped
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    ports:
      - "127.0.0.1:8080:8080" # Keep HTTP local
    env_file: .env # Set RDT_TOKEN here
    environment:
      RDT_TOKEN: ${RDT_TOKEN:?Set RDT_TOKEN in .env}
    volumes:
      - rdt_data:/data # Persist share files
      - rdt_state:/var/lib/rdt # Settings, history and passwords, outside the share
volumes:
  rdt_data:
    name: rdt_data
  rdt_state:
    name: rdt_state
```

```sh
docker compose up -d
```

For a standalone container, use the same token file and volume.

```sh
docker run -d --name rdt -p 127.0.0.1:8080:8080 \
  -v rdt_data:/data -v rdt_state:/var/lib/rdt --env-file .env --restart unless-stopped \
  ghcr.io/arumes31/rdt:latest
```

[Container registry][ghcr] · `linux/amd64` and `linux/arm64`

| Tag | Use |
| --- | --- |
| `latest` | Current stable release |
| `X.Y.Z` | Exact release, recommended for production |
| `X.Y` | Newest patch in a release line |
| `edge` | Current main build |
| `sha-<short>` | Specific build by commit |

**Update** — Back up `rdt_data` and `rdt_state` first. Then run `docker compose pull && docker compose up -d`.
Web and MCP edits use a [shared file lock and recovery journal](docs/share.md). Keep backups before changing profiles.

<details>
<summary>Troubleshooting</summary>

- **Denied** — Check [package visibility][ghcr] and the tag. A public image supports anonymous pulls.
- **Apple Silicon** — Remove any forced `linux/amd64` setting to use the native arm64 image.
- **Permissions** — The container runs as UID and GID 1001. Allow that identity to write the mounted share.
- **Startup** — Run `docker logs -f rdt`. A blank token prevents the container from starting.
- **Empty dashboard** — Mount your existing share at `/data`. The image contains no operating system payloads.

</details>
</details>

<details>
<summary><strong>Windows · native CLI and target engine</strong></summary>

Install Git, Rust 1.99.1 or later, a C compiler and PowerShell 7.

```powershell
git clone https://github.com/arumes31/rdt.git
Set-Location rdt
cargo build --release --locked --bin rdt
New-Item -ItemType Directory -Force ./share/Control
./target/release/rdt.exe serve ./share
```

Use Windows deployment tools for boot-media operations. See the [operator guide](docs/guide.md).

</details>

<details>
<summary><strong>Linux and macOS · native web UI</strong></summary>

Install Git, Rust 1.99.1 or later and your platform's C toolchain.

```sh
git clone https://github.com/arumes31/rdt.git && cd rdt
mkdir -p share/Control
cargo run --release --locked --bin rdt -- serve ./share
```

</details>

## Configuration

| Variable | Default | Required | Description |
| --- | --- | --- | --- |
| `RDT_BIND` | `127.0.0.1:8080` | No | The container listens on `0.0.0.0:8080` internally. |
| `RDT_TOKEN` | Unset | Outside loopback, without users | Bearer token for the API. Required in Docker. |
| `RDT_READ_ONLY` | `0` | No | Set to `1` to prevent share edits. |
| `RDT_ISO_DIR` | `<share>/ISO` | No | Windows ISO files for **Import from ISO** (`RDT_7Z`: path of 7-Zip). |

Set a separate `RDT_EVENT_TOKEN` and `RDT_LEGACY_EVENTS=0` for [authenticated progress reports](docs/04-WEB-UI.md#monitoring-and-catalog-refresh) and the [finish screen](docs/guide.md#finish-screen).
More settings, such as folders outside the share, alerts and a token per PC, are in [server settings](docs/04-WEB-UI.md#server-settings).
Read the [security policy](SECURITY.md) before sharing access. Before rebuilding an ISO, rerun `rdt boot stage`. See [share and media recovery](docs/share.md).
## Documentation

- [Prepare shares, boot media and driver packs](docs/guide.md), or [deploy at other sites](docs/sites.md)
- [Use the browser and HTTP API](docs/04-WEB-UI.md), [add users and sign in with Entra](docs/users.md), or [connect a local MCP client](docs/guide.md#mcp-server)
- [All guides](docs/README.md): jobs, recovery, statistics, alerts, passwords, share tools, editing, releases, PowerShell

## Contributing

See the [contributor guide](CONTRIBUTING.md), [automated checks](CONTRIBUTING.md#automated-checks) and [good first issues][first].
Use a synthetic share for tests. Never attach credentials or proprietary deployment media.

[![Contributors][contributors-image]][contributors]

## Community & Support

Ask a question in [Discussions][discussions] or [file a reproducible issue][issues]. Report suspected vulnerabilities [privately](SECURITY.md).

## Star History

<a href="https://star-history.com/#arumes31/rdt&amp;Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=arumes31/rdt&amp;type=Date&amp;theme=dark">
    <img alt="RDT GitHub stars over time" src="https://api.star-history.com/svg?repos=arumes31/rdt&amp;type=Date" width="100%">
  </picture>
</a>

## License

RDT is available under the [MIT License](LICENSE). Bring your own licensed deployment assets.

[releases]: https://github.com/arumes31/rdt/releases
[ci]: https://github.com/arumes31/rdt/actions/workflows/ci.yml
[stars]: https://github.com/arumes31/rdt
[ghcr]: https://github.com/arumes31/rdt/pkgs/container/rdt
[issues]: https://github.com/arumes31/rdt/issues/new/choose
[first]: https://github.com/arumes31/rdt/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22
[discussions]: https://github.com/arumes31/rdt/discussions
[contributors]: https://github.com/arumes31/rdt/graphs/contributors
[contributors-image]: https://contrib.rocks/image?repo=arumes31/rdt
[release-badge]: https://img.shields.io/github/v/release/arumes31/rdt?style=flat-square&labelColor=black&logo=github
[ci-badge]: https://img.shields.io/github/actions/workflow/status/arumes31/rdt/ci.yml?style=flat-square&labelColor=black&logo=githubactions&label=CI
[license-badge]: https://img.shields.io/badge/license-MIT-087a51?style=flat-square&labelColor=black&logo=opensourceinitiative
[container-badge]: https://img.shields.io/badge/GHCR-rdt-087a51?style=flat-square&labelColor=black&logo=docker
[stars-badge]: https://img.shields.io/github/stars/arumes31/rdt?style=flat-square&labelColor=black&logo=github
