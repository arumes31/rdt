//! The jobs a server can run. To add one, write its function and add an entry to [`KINDS`]: the page
//! Jobs, the schedule, the log and the cancel button come with it.
//!
//! ```text
//! Kind {
//!     id: "backup",
//!     name: "Back up the share",
//!     about: "Rules, catalogs and sequences, kept for 30 days.",
//!     run: |run| run.rdt(&["backup", &run.share()]),
//!     ..Kind::NEW
//! },
//! ```

use super::{Kind, Run, Setting};
use crate::apps::{content, pins, winget_cache};
use crate::{bootimage, driver_packs, image_updates, labels, tools, winget, AppState};

pub(super) static KINDS: &[Kind] = &[
    Kind {
        id: driver_packs::SYNC,
        name: "Driver pack sync",
        about: "Updates every driver pack and downloads the models in DriverPacks\\Models.txt.",
        settings: driver_packs::SETTINGS,
        lane: driver_packs::LANE,
        run: driver_packs::sync,
        ..Kind::NEW
    },
    Kind {
        id: driver_packs::CATALOGS,
        name: "Driver pack catalogs",
        about: "Reads what Lenovo, Dell and HP offer, for the coverage report. Downloads no packs.",
        lane: driver_packs::LANE,
        run: driver_packs::catalogs,
        ..Kind::NEW
    },
    Kind {
        id: image_updates::JOB,
        name: "Windows image update",
        about: "Installs the newest cumulative update into every Windows 11 and Windows Server image (rdt os update). It takes an hour or more per image.",
        settings: image_updates::SETTINGS,
        problem: needs_dism,
        run: image_updates::run,
        ..Kind::NEW
    },
    Kind {
        id: bootimage::JOB,
        name: "Boot image",
        about: "Builds the boot image with the settings of the page Boot images and publishes it for network boot.",
        problem: bootimage::problem,
        run: bootimage::build,
        ..Kind::NEW
    },
    Kind {
        id: "winget",
        name: "winget catalog refresh",
        about: "Downloads the public winget catalog, so that new versions of applications show up.",
        run: refresh_winget,
        ..Kind::NEW
    },
    Kind {
        id: tools::BACKUP,
        name: "Backup",
        about: "Saves rules, catalogs and sequences outside the share. The page Backups lists them; old ones are removed.",
        settings: tools::BACKUP_SETTINGS,
        run: tools::scheduled_backup,
        ..Kind::NEW
    },
    Kind {
        id: winget_cache::JOB,
        name: "winget installers on the share",
        about: "Downloads the new version of every winget application that is kept on the share. Refresh the winget catalog first.",
        settings: winget_cache::SETTINGS,
        run: winget_cache::run,
        ..Kind::NEW
    },
    Kind {
        id: pins::CHECK,
        name: "Installer check",
        about: "Reads every installer whose hash is recorded and names those that were changed or damaged since. It changes nothing.",
        run: pins::run,
        ..Kind::NEW
    },
    Kind {
        id: content::JOB,
        name: "Hashes for peer caching",
        about: "Records the hashes of images, driver packs and large applications, which PCs need to fetch them from each other (PeerCache=YES).",
        run: content::run,
        ..Kind::NEW
    },
    Kind {
        id: labels::JOB,
        name: "Labels",
        about: "Prints the labels of finished PCs. It starts by itself. Run now prints those again that failed.",
        run: labels::run,
        ..Kind::NEW
    },
];

impl Kind {
    /// The values most jobs share. Every job needs its own `id`, `name`, `about` and `run`.
    pub(super) const NEW: Kind = Kind {
        id: "",
        name: "",
        about: "",
        settings: &[] as &[Setting],
        lane: "",
        problem: |_| None,
        run: |_| Err("this job does nothing".into()),
    };
}

/// DISM services images on Windows only, and only for an administrator.
fn needs_dism(_: &AppState) -> Option<String> {
    if !cfg!(windows) {
        return Some("Only a server on Windows can update images: DISM does the work.".into());
    }
    (!elevated()).then(|| {
        "The server does not run as administrator, which DISM needs. Start it from an elevated terminal, or as \
the system account with: rdt service install server <share>"
            .into()
    })
}

#[cfg(windows)]
pub(crate) fn elevated() -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn IsUserAnAdmin() -> i32;
    }
    // SAFETY: it takes no argument and only reads the token of this process.
    unsafe { IsUserAnAdmin() != 0 }
}

#[cfg(not(windows))]
pub(crate) fn elevated() -> bool {
    false
}

fn refresh_winget(run: &Run) -> Result<String, String> {
    let _refresh = run
        .state
        .refresh_lock
        .try_lock()
        .map_err(|_| "a refresh is already running")?;
    run.log(&format!("downloading {}", winget::SOURCE_URL));
    let bytes = winget::download()?;
    run.check()?;
    let info = winget::install(run.state.share.root(), &bytes, winget::SOURCE_URL)?;
    Ok(format!("{} packages", info.packages))
}
