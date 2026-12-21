# Share writes and offline media

## Share writes and recovery

The web API and MCP coordinate changes through a filesystem lock at `.rdt-state/write.lock` in the deployment share. Processes using the same share wait for the current writer. Keep the lock file in place. The operating system releases the lock when its process exits.

Before upgrading, stop writers and let the previous journal-aware version finish any pending control transaction. If an old journal has already lost a stage and has no fingerprint, verify the destination against a backup and complete recovery with that previous version. The current version refuses to guess which bytes were published.

Control-file edits stage and flush each replacement beside its destination before publication. Initial control files inherit the template's Unix file mode or Windows read-only attribute. Task sequence edits publish the body and answer file before the catalog. At startup and before a write, a writable RDT instance discards unprepared transactions and finishes any transaction that reached publication. Recovery checks each journaled replacement against its SHA-256 digest, even when the staged file has already moved. Replacing an existing control file on Unix preserves its mode. If recovery fails, the error identifies the affected file or filesystem operation. Correct the underlying filesystem problem, then restart RDT or retry the write. Keep the journal at `.rdt-state/control` until recovery completes. RDT versions older than this lock and journal do not take part in them. Before an older RDT writes to the share, finish recovery with a current writable RDT (start it or retry a write) and stop every current writer.

`RDT_READ_ONLY=1` prevents MCP from launching write-producing `rdt_build` commands. `rdt settings resolve <file.ini>` remains available.

## Build or resume offline media

```powershell
rdt media update D:\DeployShare D:\OfflineMedia --profile "Everything"
```

RDT locks the source share and destination before reading the selection profile and holds both locks through publication. A read-only source can use an existing `.rdt-state/write.lock` with read access. Initialize the lock from a writable client before exporting from a read-only mount. If a source has an interrupted control transaction ready for publication, RDT needs write access to finish that transaction before the export.

The selection profile controls which content files and catalog entries go into `Content\Deploy`. An OS entry requires its image file. Application bundles require their referenced applications, and a task sequence requires its selected folder plus any OS and application GUIDs explicitly named outside disabled steps or groups. RDT checks literal application lists and bundle references and reports sequences omitted for missing references. Verify references built from deployment variables on a test target. It preserves pre-staged machine records and clears application and task sequence assignments that the media cannot use. RDT warns when it removes a mandatory application assignment.

RDT records exported profile files in `.rdt-media-files.json` beside `Content`. During a refresh it removes catalog files, sequence files, and payloads that the manifest identifies as part of a previous export and that the new profile leaves out. For older media without a manifest, RDT uses the existing catalogs to identify individual payloads and standard task sequence files. Files with no known export ownership stay in place, including operator additions within sequence and content folders.

The media keeps its own `Bootstrap.ini`, `CustomSettings.ini`, and `Settings.xml`. Scripts, tools, engine files, boot WIMs, and model driver packs support deployment outside the network and are copied independently of the content catalogs. The manifest tracks these support files too, so refresh removes obsolete copies and preserves untracked additions.

RDT reserves temporary filesystem space for each pending file before modifying the content tree. Each file is published after its full copy has been flushed. Pressing Ctrl+C stops between safe copy checkpoints, prints the last completed checkpoint, and returns exit code 130. To resume after an interruption, rerun `rdt media update` with the same share, destination, and profile. RDT verifies existing files by comparing their bytes and reuses matching copies. A subsequent run can also apply a changed source or profile.

The `.rdt-media-incomplete` marker beside `Content` identifies an unfinished media update. RDT clears it after publication and stale-file cleanup. Boot staging, ISO generation, and PXE staging require the media update to finish first.

Run `rdt boot stage` after upgrading older media and after changing the boot image. It records the image and BCD stores in `.rdt-state/boot.sha256` only after copying them. If ISO creation reports a missing or changed boot stage, restage from a known good WIM before retrying.
