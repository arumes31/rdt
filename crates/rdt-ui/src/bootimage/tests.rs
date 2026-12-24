use super::*;
use crate::share::Share;
use axum::body::{to_bytes, Body};
use axum::http::Request;
use serde_json::{json, Value};
use tower::ServiceExt;

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, content) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn share(root: &Path) -> AppState {
    write(
        root,
        &[
            ("Control/Bootstrap.ini", "[Settings]"),
            ("Engine/Start-Rdt.ps1", "#"),
            ("Engine/Rdt.psm1", "#"),
            ("Scripts/a.cmd", "rem"),
            ("Boot/Drivers/Net/net.inf", "[Version]\nClass=Net\n; NTamd64"),
            ("DriverPacks/Lenovo/21CB/x.inf", "x"),
        ],
    );
    AppState::new(Share::new(root).unwrap(), Some("admin".into()), false).with_tech_token(Some("tech".into()))
}

async fn send(state: &AppState, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = crate::router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_admin_sets_it_up_and_only_with_folders_of_the_share() {
    let dir = tempfile::tempdir().unwrap();
    let state = share(dir.path());
    for (method, path) in [
        ("GET", "/api/boot"),
        ("PUT", "/api/boot"),
        ("POST", "/api/boot/restore"),
    ] {
        assert_eq!(
            send(&state, method, path, "tech", json!({})).await.0,
            403,
            "{method} {path}"
        );
    }
    let (status, page) = send(&state, "GET", "/api/boot", "admin", Value::Null).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(
        page["driverFolders"],
        json!(["Boot/Drivers/Net", "DriverPacks/Lenovo/21CB"])
    );
    assert_eq!(page["settings"]["slim"], false, "a smaller image is a choice");

    let mut wanted = json!({
        "drivers": ["Boot/Drivers/Net"], "slim": true, "scratch": 256, "mediaCa": "2023",
        "iso": false, "prompt": true, "publish": false
    });
    assert_eq!(send(&state, "PUT", "/api/boot", "admin", wanted.clone()).await.0, 204);
    let (_, page) = send(&state, "GET", "/api/boot", "admin", Value::Null).await;
    assert_eq!(page["settings"], wanted);
    for (key, value) in [
        ("drivers", json!(["../outside"])),
        ("drivers", json!(["Control"])),
        ("scratch", json!(5)),
        ("mediaCa", json!("2019")),
    ] {
        let before = std::mem::replace(&mut wanted[key], value);
        assert_eq!(
            send(&state, "PUT", "/api/boot", "admin", wanted.clone()).await.0,
            400,
            "{key}"
        );
        wanted[key] = before;
    }
    // Jobs run in the server only, and this one was not started.
    let (status, answer) = send(&state, "POST", "/api/boot/build", "admin", json!({})).await;
    assert_eq!(status, 409, "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_server_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    share(dir.path());
    let state = AppState::new(Share::new(dir.path()).unwrap(), Some("admin".into()), true);
    let settings = json!(Settings::default());
    let loader = json!({ "defaultCa": "2011", "exceptions": "" });
    for (method, path, body) in [
        ("PUT", "/api/boot", settings),
        ("PUT", "/api/boot/loader", loader),
        ("PUT", "/api/boot/tuning", json!({ "text": "" })),
        ("POST", "/api/boot/restore", Value::Null),
    ] {
        assert_eq!(send(&state, method, path, "admin", body).await.0, 403, "{path}");
    }
}

#[test]
fn a_further_share_never_publishes_over_the_main_one() {
    let dir = tempfile::tempdir().unwrap();
    let (main, lab) = (dir.path().join("pxe"), dir.path().join("lab"));
    fs::create_dir_all(&main).unwrap();
    let build = |link: &str, own: Option<PathBuf>| {
        Files::named(link, |name| match name {
            "RDT_BOOT_DIR" => Some(dir.path().join("boot")),
            "RDT_SITES_BOOT" => Some(main.clone()),
            "RDT_PXE_ROOT_OFFLINE_MEDIA" => own.clone(),
            _ => None,
        })
    };
    assert_eq!(build("", None).publish, Some(main.clone()));
    let further = build("offline-media", None);
    assert_eq!(further.publish, None);
    assert_eq!(further.folder, dir.path().join("boot/shares/offline-media"));
    let facts = Facts {
        publish_variable: further.variable,
        ..Facts::default()
    };
    let missing = plan::steps(&facts, &Settings::default(), false).unwrap_err();
    assert!(
        missing.last().unwrap().contains("RDT_PXE_ROOT_OFFLINE_MEDIA"),
        "{missing:?}"
    );
    assert_eq!(build("offline-media", Some(lab.clone())).publish, Some(lab));
    assert_eq!(build("offline-media", Some(main.join("."))).publish, None);
    // The folder of the main share holds those of the others.
    fs::create_dir_all(further.folder).unwrap();
    build("", None).own().unwrap();
}

#[test]
fn what_was_built_is_staged_and_published() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = share(&root.join("share"));
    let adk = Adk::from_root(&root.join("adk"), Platform::X64);
    write(
        &adk.media_dir(),
        &[
            ("EFI/Boot/bootx64.efi", "manager"),
            ("EFI/Microsoft/Boot/BCD", "bcd"),
            ("Boot/BCD", "bios"),
            ("Boot/boot.sdi", "sdi"),
        ],
    );
    let run = Run::for_test(state, false);
    let pxe = root.join("pxe");
    let mut build = Build {
        run: &run,
        share: root.join("share"),
        settings: Settings::default(),
        files: Files {
            folder: root.join("boot"),
            publish: Some(pxe.clone()),
            variable: String::new(),
        },
        adk,
        powershell: root.join("pwsh"),
    };
    let runner = JobRunner {
        run: &run,
        label: String::new(),
    };
    build.files.own().unwrap();
    build.clear().unwrap();
    build.files.own().unwrap();
    fs::write(root.join("boot/letter.docx"), "x").unwrap();
    assert!(build.files.own().unwrap_err().to_string().contains("letter.docx"));
    fs::remove_file(root.join("boot/letter.docx")).unwrap();
    let copy = build.content().unwrap();
    assert!(copy.join("Engine/Start-Rdt.ps1").is_file() && copy.join("Control/Bootstrap.ini").is_file());
    assert!(!copy.join("DriverPacks").exists() && !copy.join("Boot").exists());

    for (image, before) in [("one", None), ("two", Some("one"))] {
        fs::write(build.files.image(), image).unwrap();
        build.step(Step::Stage, &runner).unwrap();
        build.step(Step::Publish, &runner).unwrap();
        assert_eq!(fs::read_to_string(boot_publish::image(&pxe)).unwrap(), image);
        assert_eq!(fs::read_to_string(pxe.join("bootmgfw.efi")).unwrap(), "manager");
        let kept = fs::read_to_string(pxe.join(".previous/sources/boot.wim")).ok();
        assert_eq!(kept.as_deref(), before);
    }
    assert!(boot_publish::current(&pxe).unwrap().built > 0);

    // A driver folder that somebody removed since stops the build instead of leaving its drivers out.
    build.settings.drivers = vec!["Boot/Drivers/Net".into()];
    assert_eq!(build.drivers().unwrap().len(), 1);
    build.settings.drivers.push("Boot/Drivers/Gone".into());
    assert!(build
        .drivers()
        .unwrap_err()
        .to_string()
        .contains("choose the drivers again"));
}

#[test]
fn a_cancel_ends_the_work_but_not_the_clean_up() {
    let dir = tempfile::tempdir().unwrap();
    let run = Run::for_test(share(dir.path()), true);
    let runner = JobRunner {
        run: &run,
        label: String::new(),
    };
    let (program, args): (_, &[&str]) = if cfg!(windows) {
        ("cmd", &["/c", "echo done"])
    } else {
        ("sh", &["-c", "echo done"])
    };
    let call = Invocation {
        program: program.into(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
    };
    assert!(runner.run(&call).is_err());
    runner.run_cleanup(&call).unwrap();
}
