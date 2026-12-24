//! Which built-in Windows apps go from each image (`Control\BuiltInApps.json`). The engine's step
//! `RDTRemoveApps` removes them. The list of an image comes from the image itself, or from a kept one.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::Path as FsPath;
use std::process::{Command, Stdio};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::share::{self, guid_key, Share};
use crate::{blocking, monitor, ApiError, AppState};

const FILE: &str = "BuiltInApps.json";
const MAX_APPS: usize = 300;

/// Reading an image takes a minute or two and the whole disk: one at a time.
static SCAN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Apps of current Windows 11 images, for an image nobody has read yet.
const KNOWN: &[(&str, &str)] = &[
    ("Clipchamp.Clipchamp", "Clipchamp video editor"),
    ("Microsoft.BingNews", "News"),
    ("Microsoft.BingSearch", "Bing web search"),
    ("Microsoft.BingWeather", "Weather"),
    ("Microsoft.Copilot", "Copilot"),
    ("Microsoft.GamingApp", "Xbox"),
    ("Microsoft.GetHelp", "Get Help"),
    ("Microsoft.MicrosoftOfficeHub", "Microsoft 365"),
    ("Microsoft.MicrosoftSolitaireCollection", "Solitaire"),
    ("Microsoft.MicrosoftStickyNotes", "Sticky Notes"),
    ("Microsoft.OutlookForWindows", "New Outlook"),
    ("Microsoft.Paint", "Paint"),
    ("Microsoft.PowerAutomateDesktop", "Power Automate"),
    ("Microsoft.ScreenSketch", "Snipping Tool"),
    ("Microsoft.Todos", "To Do"),
    ("Microsoft.Windows.DevHome", "Dev Home"),
    ("Microsoft.Windows.Photos", "Photos"),
    ("Microsoft.WindowsAlarms", "Clock"),
    ("Microsoft.WindowsCalculator", "Calculator"),
    ("Microsoft.WindowsCamera", "Camera"),
    ("Microsoft.WindowsFeedbackHub", "Feedback Hub"),
    ("Microsoft.WindowsNotepad", "Notepad"),
    ("Microsoft.WindowsSoundRecorder", "Sound Recorder"),
    ("Microsoft.WindowsTerminal", "Terminal"),
    ("Microsoft.Xbox.TCUI", "Xbox sign-in windows"),
    ("Microsoft.XboxGamingOverlay", "Game Bar"),
    ("Microsoft.XboxIdentityProvider", "Xbox sign-in"),
    ("Microsoft.XboxSpeechToTextOverlay", "Xbox captions"),
    ("Microsoft.YourPhone", "Phone Link"),
    ("Microsoft.ZuneMusic", "Media Player"),
    ("MicrosoftCorporationII.QuickAssist", "Quick Assist"),
    ("MSTeams", "Teams"),
];

/// Other apps stop without these. `*` ends a prefix. The engine has the same list (BuiltInApps.ps1).
const PROTECTED: &[&str] = &[
    "Microsoft.WindowsStore",
    "Microsoft.StorePurchaseApp",
    "Microsoft.DesktopAppInstaller",
    "Microsoft.Winget.*",
    "Microsoft.VCLibs.*",
    "Microsoft.NET.Native.*",
    "Microsoft.UI.Xaml.*",
    "Microsoft.WindowsAppRuntime.*",
    "Microsoft.Services.Store.Engagement",
    "Microsoft.SecHealthUI",
    "MicrosoftWindows.*",
    "Windows.*",
];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list))
        .route("/{guid}", put(save))
        .route("/{guid}/scan", post(scan))
}

fn is_protected(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    PROTECTED.iter().any(|rule| {
        let rule = rule.to_ascii_lowercase();
        rule.strip_suffix('*')
            .map_or(name == rule, |start| name.starts_with(start))
    })
}

fn is_name(name: &str) -> bool {
    let sign = |b: u8| b.is_ascii_alphanumeric() || b == b'.' || b == b'-';
    (3..=128).contains(&name.len()) && name.bytes().all(sign) && name.as_bytes()[0].is_ascii_alphanumeric()
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Images {
    images: Vec<Image>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Image {
    guid: String,
    /// The apps the image has, and when it was read.
    found: Vec<String>,
    scanned: u64,
    remove: Vec<String>,
}

fn load(share: &Share) -> share::Result<Images> {
    match rdt_share::settings::read_text(&share.root().join("Control").join(FILE)) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|e| share::Error::Invalid(format!("Control\\{FILE} is damaged: {e}")))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Images::default()),
        Err(error) => Err(error.into()),
    }
}

/// Change the entry of one image. The caller holds the write lock.
fn change(share: &Share, guid: &str, edit: impl FnOnce(&mut Image)) -> share::Result<()> {
    let mut images = load(share)?;
    let at = images.images.iter().position(|i| guid_key(&i.guid) == guid_key(guid));
    let at = at.unwrap_or_else(|| {
        images.images.push(Image {
            guid: guid.into(),
            ..Image::default()
        });
        images.images.len() - 1
    });
    edit(&mut images.images[at]);
    // Images that are no longer registered.
    let known: Vec<String> = share.operating_systems()?.iter().map(|os| guid_key(&os.guid)).collect();
    images.images.retain(|image| known.contains(&guid_key(&image.guid)));
    let bytes = serde_json::to_vec_pretty(&images).map_err(|e| share::Error::Invalid(e.to_string()))?;
    share.write_control(&[(&share.root().join("Control").join(FILE), Some(&bytes))])
}

async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let images = load(&state.share)?.images;
        let title = |name: &str| KNOWN.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map_or("", |(_, title)| title);
        let list: Vec<Value> = state
            .share
            .operating_systems()?
            .into_iter()
            .map(|os| {
                let image = images.iter().find(|i| guid_key(&i.guid) == guid_key(&os.guid)).cloned().unwrap_or_default();
                let mut names: BTreeSet<String> = image.remove.iter().chain(&image.found).cloned().collect();
                if image.scanned == 0 {
                    names.extend(KNOWN.iter().map(|(name, _)| name.to_string()));
                }
                let apps: Vec<Value> = names
                    .iter()
                    .map(|name| {
                        json!({ "name": name, "title": title(name), "protected": is_protected(name), "remove": image.remove.contains(name),
                            "present": image.scanned == 0 || image.found.contains(name) })
                    })
                    .collect();
                json!({ "guid": os.guid, "name": os.name, "exists": os.exists, "scanned": image.scanned, "apps": apps })
            })
            .collect();
        Ok(Json(json!({ "images": list })))
    })
    .await
}

#[derive(Deserialize)]
struct Choice {
    remove: Vec<String>,
}

fn known_system(share: &Share, guid: &str) -> Result<crate::model::OperatingSystemDto, ApiError> {
    let systems = share.operating_systems()?;
    let found = systems.into_iter().find(|os| guid_key(&os.guid) == guid_key(guid));
    found.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            format!("operating system {guid} is not registered"),
        )
    })
}

async fn save(
    State(state): State<AppState>,
    Path(guid): Path<String>,
    Json(input): Json<Choice>,
) -> Result<StatusCode, ApiError> {
    if input.remove.len() > MAX_APPS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("at most {MAX_APPS} apps can be chosen"),
        ));
    }
    if let Some(name) = input.remove.iter().find(|name| !is_name(name)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("'{name}' is not the name of an app package"),
        ));
    }
    if let Some(name) = input.remove.iter().find(|name| is_protected(name)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{name} must stay: Windows or other apps need it"),
        ));
    }
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let os = known_system(&state.share, &guid)?;
        let remove: BTreeSet<String> = input.remove.into_iter().collect();
        change(&state.share, &os.guid, |image| {
            image.remove = remove.into_iter().collect()
        })?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// The app of a line that names a folder in `Program Files\WindowsApps`, as DISM and wimlib list them.
fn app_of(line: &str) -> Option<String> {
    let line = line.trim().replace('\\', "/");
    let (_, rest) = line.split_once("Program Files/WindowsApps/")?;
    let package = rest.split('/').next()?;
    // Name_Version_Architecture_Resource_Publisher
    let parts: Vec<&str> = package.split('_').collect();
    (parts.len() == 5 && parts[4].len() == 13 && parts[1].contains('.') && is_name(parts[0]))
        .then(|| parts[0].to_string())
}

/// Read the names of the apps out of an image without mounting it.
fn read_image(image: &FsPath, index: u32) -> Result<Vec<String>, String> {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("dism.exe");
        command
            .args(["/English", "/List-Image"])
            .arg(format!("/ImageFile:{}", share::display_path(image)))
            .arg(format!("/Index:{index}"));
        command
    } else {
        let mut command = Command::new("wimlib-imagex");
        command
            .arg("dir")
            .arg(image)
            .arg(index.to_string())
            .arg("--path=/Program Files/WindowsApps");
        command
    };
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            format!(
                "cannot start {}: {e}",
                if cfg!(windows) {
                    "DISM"
                } else {
                    "wimlib-imagex (package wimtools)"
                }
            )
        })?;
    let mut names = BTreeSet::new();
    let mut last = String::new();
    // Not `lines()`: a file name in the image can be anything.
    for line in BufReader::new(child.stdout.take().expect("piped")).split(b'\n') {
        let line = String::from_utf8_lossy(&line.map_err(|e| e.to_string())?).into_owned();
        names.extend(app_of(&line));
        if !line.trim().is_empty() {
            last = line.trim().chars().take(200).collect();
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    match status.code() {
        Some(0) if names.is_empty() => Err("the image has no built-in apps".into()),
        Some(0) => Ok(names.into_iter().take(MAX_APPS).collect()),
        Some(740) => Err("DISM needs administrator rights: start the server elevated, or as a service".into()),
        code => Err(format!(
            "the image could not be read (exit {}): {last}",
            code.unwrap_or(-1)
        )),
    }
}

async fn scan(State(state): State<AppState>, Path(guid): Path<String>) -> Result<Json<Value>, ApiError> {
    state.check_writable()?;
    let _one = SCAN
        .try_lock()
        .map_err(|_| ApiError::new(StatusCode::CONFLICT, "another image is being read"))?;
    let share = state.share.clone();
    let (guid, names) = blocking(move || {
        let os = known_system(&share, &guid)?;
        let file = share.resolve(os.image_file.trim_start_matches(".\\"))?;
        if !file.is_file() {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("{} is missing on the share", os.image_file),
            ));
        }
        let index = os.image_index.trim().parse().unwrap_or(1);
        let names = read_image(&file, index).map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
        Ok((os.guid, names))
    })
    .await?;
    let lock = state.writable().await?;
    let count = names.len();
    blocking(move || {
        let _lock = lock;
        change(&state.share, &guid, |image| {
            image.found = names;
            image.scanned = monitor::now();
        })?;
        Ok(Json(json!({ "found": count })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[test]
    fn apps_are_read_from_the_listing_of_an_image() {
        for line in [
            r"\Program Files\WindowsApps\Microsoft.BingNews_4.55.62231.0_neutral_~_8wekyb3d8bbwe",
            r"\Program Files\WindowsApps\Microsoft.BingNews_4.55.62231.0_neutral_~_8wekyb3d8bbwe\AppxManifest.xml",
            "/Program Files/WindowsApps/Microsoft.BingNews_4.55.62231.0_x64__8wekyb3d8bbwe\r",
        ] {
            assert_eq!(app_of(line).as_deref(), Some("Microsoft.BingNews"), "{line}");
        }
        for line in [
            r"\Program Files\WindowsApps",
            r"\Program Files\WindowsApps\Deleted\x",
            r"\Windows\Microsoft.X_1.0_a_b_8wekyb3d8bbwe",
            "",
        ] {
            assert_eq!(app_of(line), None, "{line}");
        }
    }

    #[test]
    fn what_windows_needs_is_protected_here_and_in_the_engine() {
        for name in [
            "Microsoft.WindowsStore",
            "microsoft.desktopappinstaller",
            "Microsoft.VCLibs.140.00.UWPDesktop",
            "MicrosoftWindows.CrossDevice",
        ] {
            assert!(is_protected(name), "{name}");
        }
        assert!(KNOWN.iter().all(|(name, _)| !is_protected(name) && is_name(name)));
        let engine = FsPath::new(env!("CARGO_MANIFEST_DIR")).join("../../powershell/engine/Rdt/BuiltInApps.ps1");
        let engine = std::fs::read_to_string(engine).unwrap();
        for rule in PROTECTED {
            assert!(engine.contains(&format!("'{rule}'")), "{rule} is missing in the engine");
        }
    }

    #[tokio::test]
    async fn the_choice_is_kept_per_image() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Control")).unwrap();
        let systems = "<operatingSystems><os guid=\"{A}\"><Name>Windows 11</Name><ImageFile>.\\Operating Systems\\W\\install.wim</ImageFile><ImageIndex>1</ImageIndex></os></operatingSystems>";
        std::fs::write(dir.path().join("Control/OperatingSystems.xml"), systems).unwrap();
        let state = AppState::new(Share::new(dir.path()).unwrap(), Some("admin".into()), false)
            .with_tech_token(Some("tech".into()));
        let send = |method: &str, path: &str, token: &str, body: Value| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            let app = router(state.clone());
            async move {
                let response = app.oneshot(request).await.unwrap();
                let status = response.status().as_u16();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };
        let path = "/api/built-in-apps/%7BA%7D";
        assert_eq!(send("PUT", path, "tech", json!({ "remove": [] })).await.0, 403);
        for name in ["Microsoft.WindowsStore", "a b", "../x"] {
            assert_eq!(
                send("PUT", path, "admin", json!({ "remove": [name] })).await.0,
                400,
                "{name}"
            );
        }
        assert_eq!(
            send("PUT", "/api/built-in-apps/%7BB%7D", "admin", json!({ "remove": [] }))
                .await
                .0,
            404
        );
        assert_eq!(
            send(
                "PUT",
                path,
                "admin",
                json!({ "remove": ["Microsoft.BingNews", "Contoso.Tool"] })
            )
            .await
            .0,
            204
        );
        let (_, list) = send("GET", "/api/built-in-apps", "tech", Value::Null).await;
        let apps = list["images"][0]["apps"].as_array().unwrap();
        let chosen: Vec<_> = apps
            .iter()
            .filter(|app| app["remove"] == true)
            .map(|app| app["name"].as_str().unwrap())
            .collect();
        assert_eq!(chosen, ["Contoso.Tool", "Microsoft.BingNews"]);
        // The missing image is said, and nothing is started.
        assert_eq!(send("POST", &format!("{path}/scan"), "admin", Value::Null).await.0, 404);
    }
}
