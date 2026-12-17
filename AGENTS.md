# RDT project rules

- Work on a branch, never on `main`. No AI attribution in commits.
- Never run `cargo fmt` at workspace level (use rustfmt on individual files and scripts/check.ps1 for verification).
- Checks before a commit: `cargo test --workspace`, `cargo clippy --workspace --all-targets` (0 warnings),
  `pwsh -NoProfile -File powershell/engine/tests/Rdt.Tests.ps1`.
- One file per job. `crates/rdt-cli/tests/file_size.rs` fails past 1000 lines: split by job, not by line count.
- Engine: `powershell/engine/Rdt.psm1` only loads `Rdt/*.ps1`. Add a function to the file of its job and,
  if it is public, to `Export-ModuleMember` in `Rdt.psm1`. Copy the engine with its `Rdt` folder.
- The share on disk is the only source of truth; every control-file write goes through `write_atomic`
  under the API write lock (`AppState::writable`).
- The web API must not listen off loopback without `RDT_TOKEN`.
- Engine changes that touch boot, disk, handoff or sign-in are not done until one full VM deployment
  has run from a rebuilt ISO (`rdt boot wim` -> `boot stage` -> `boot iso`).
- `vendor/` (external tools) is proprietary reference material: never commit it.
