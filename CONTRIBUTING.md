# Contributing to RDT

Start with a [small issue](https://github.com/arumes31/rdt/labels/good%20first%20issue)
or describe a workflow in Discussions. Work on a branch and open a pull request.
Use synthetic shares and submit only work you can license under MIT.

## Local checks

Use Rust 1.100.1, the platform's C toolchain, Git and PowerShell 7.
Install the formatter, linter and hook once per clone.

```powershell
rustup component add clippy rustfmt
Install-PSResource PSScriptAnalyzer -Version 1.25.0 -Scope CurrentUser -TrustRepository
git config --local core.hooksPath .githooks
pwsh -NoProfile -File scripts/check.ps1
```

Format individual files with `rustfmt --config skip_children=true path/to/file.rs`.
The hook runs the same locked workspace tests, Clippy, formatting checks,
PowerShell engine suite and configured analyzer rules as CI.
On Windows you can point `RDT_TEST_TEMPLATES` at a licensed external template
directory for additional compatibility tests. Keep that directory outside Git.

## Automated checks

- **CI** runs the Windows checks above and tests Rust on Linux and macOS.
  It validates Markdown links to local files, README assets, Compose, workflows
  and shell scripts.
- **Security** reviews dependency changes on pull requests, scans reachable
  history for secrets and audits both lockfiles. The weekly and manual runs
  also check the public stable and edge images. Use Node 24 for the media
  scripts. The CSS parser override can go once SVGO supports the patched release.
- **CodeQL** analyzes Rust, JavaScript and Actions. **Assets** rebuilds the
  README media when relevant files change and uploads a preview.
- **Container** runs native amd64 and arm64 tests and critical vulnerability
  scans on pull requests. Pushes to main and manual runs on main publish
  `edge` and a commit tag. Version tags publish stable images. Each published
  candidate gets a provenance attestation, an SBOM, a keyless signature and
  anonymous tests on both platforms before promotion. To roll back, copy the verified image reference including
  its digest from the earlier promotion summary into the Compose image field.
- **Release** builds the programs for Linux and Windows, signs and attests them, and
  attaches them to a release with the changelog of a pushed `vX.Y.Z` tag. The version in
  `Cargo.toml` must match. See [releases](docs/releases.md). To recover
  from an interrupted run, start Release from main with that existing tag.
  It preserves published releases and stops if a draft needs review.

## Change boundaries

- Preserve unknown fields in control files. Use the API write lock and atomic writes.
- Keep deployment functions in their corresponding `powershell/engine/Rdt` file.
- Rebuild WIM, stage the media and create a fresh ISO for any change to boot, disk,
  handoff or sign-in. Complete a deployment on a disposable VM and describe the result.
- See the [media guide](.github/assets/README.md) to refresh screenshots.

Follow the [code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities
[privately](SECURITY.md).
