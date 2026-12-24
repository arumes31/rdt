# Releases, signatures and updates of agents

## What a release contains

| File | Use |
| --- | --- |
| `rdt-linux-x64`, `rdt-linux-arm64` | The `rdt` program for Linux with the C library of Debian 12 or newer. Same build as in the container image. |
| `rdt-windows-x64.exe` | The `rdt` program for Windows. It needs no runtime. |
| `rdt-linux-*.sig` | Signature for [agents that update themselves](#updates-of-rdt-anywhere-agents), when the project has a release key |
| `rdt-powershell.zip` | The PowerShell engine and the [module for administrators](powershell.md) |
| `rdt.cdx.json` | The Rust packages of the program, as a CycloneDX SBOM |
| `SHA256SUMS` | Checksums of all files |

```sh
base=https://github.com/arumes31/rdt/releases/latest/download
curl -fLO "$base/rdt-linux-x64" -O "$base/SHA256SUMS"
sha256sum --check --ignore-missing SHA256SUMS
```

`gh attestation verify` proves that the release workflow of this repository built a file:

```sh
gh attestation verify rdt-linux-x64 --repo arumes31/rdt
```

## Check a container image

Each image has a keyless signature of the workflow that built it, an attestation of its origin, and two SBOMs.
The signature needs [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) 3:

```sh
cosign verify ghcr.io/arumes31/rdt:latest \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/arumes31/rdt/\.github/workflows/docker-publish\.yml@refs/(heads/main|tags/v[0-9.]+)$'

gh attestation verify oci://ghcr.io/arumes31/rdt:latest --repo arumes31/rdt
```

`scripts/verify-signature.sh <image>` runs the first command. Images from before this was introduced have no signature.

The build lists the Debian packages of the image (SPDX), and the workflow adds the Rust packages (CycloneDX):

```sh
docker buildx imagetools inspect ghcr.io/arumes31/rdt:latest --format '{{ json .SBOM }}'
gh attestation verify oci://ghcr.io/arumes31/rdt:latest --repo arumes31/rdt \
  --predicate-type https://cyclonedx.org/bom --format json --jq '.[0].verificationResult.statement.predicate'
```

The Rust list comes from `Cargo.lock`. It covers all systems and the tests, so it can name more than one program contains.

## Updates of rdt-anywhere agents

An agent can take over a newer program from its server. This is off until an admin chooses it for a site on the page
**Sites**, under **Updates of the agent**:

| Choice | The agent takes |
| --- | --- |
| Off | Nothing. [Update it by hand](sites.md#update-an-agent). |
| Signed releases of RDT only | A program with a signature of the release key, and no older version than its own |
| Any program in the programs folder of this server | Whatever is there. The server states its hash over the connection the agent trusts. |

With the last choice, whoever controls the server can run programs as root on the agents. A site can allow less than the
server asks for: `RDT_AGENT_UPDATE=signed` or `off` in `/etc/rdt/anywhere.env`.

Put the program into the folder `RDT_SITES_PROGRAMS` of the server, with its signature beside it:

```sh
base=https://github.com/arumes31/rdt/releases/latest/download
curl -fLO "$base/rdt-linux-x64" -O "$base/rdt-linux-x64.sig"
```

A server on Linux also offers its own program to agents of the same kind, when the folder has none.

What happens then:

1. The agent downloads the program within the bandwidth limit, checks hash and signature, and tries whether it runs.
2. It waits until no PC is being deployed, starts from the network or is connected to its share.
3. It keeps the old program as `/usr/local/bin/rdt.previous`, puts the new one in place and starts again.
4. A systemd timer runs the old program every minute. When the new program did not reach the server within ten minutes,
   the old one puts itself back. This also works when the new program does not start, and after a restart of the device.
5. A program that failed is tried again after a day, three times in all. Turn updates off and on again to try at once.

**Sites** shows the version of each agent, whether it runs the program of the server, and what an update waits for or why
it failed. The audit trail notes each change. The agent must run as the service `rdt-anywhere`.

## The release key

The key signs the programs of a release. Without one, the choice **Signed releases of RDT only** is not available. The
owner of the project sets it up once:

1. Make the pair on a trusted computer: `rdt program key rdt-release.key`. The file is the private half.
2. Add the line it prints to `crates/rdt-agent/release-keys.txt` and merge it. Programs built from then on trust this key.
3. Put the content of the file into the secret `RDT_RELEASE_KEY` of the GitHub environment `release`. Limit that environment
   to tags `v*` and to `main`, and require a review, so that no other workflow run gets the key.
4. Keep a copy offline, for example in a password manager, and delete the file. It never belongs into a repository.

The release workflow then signs both Linux programs, and stops when the public half is missing in them. To keep the key
off GitHub, leave the secret out, sign on your own computer and attach the `.sig` files to the release:

```sh
rdt program sign rdt-linux-x64 --key rdt-release.key --release 1.2.3
rdt program check rdt-linux-x64
```

**Change the key**: add the new line beside the old one, publish a release that the old key signs, and use the new key
from the next release on. Remove the old line when all agents run a version that has both. **After a theft**, remove the
line at once, publish a release with a new key, and update the agents by hand or with the last choice above: agents that
still trust the stolen key take what it signs.

The version in `Cargo.toml` must match the tag of a release. Agents compare it to refuse older programs.
