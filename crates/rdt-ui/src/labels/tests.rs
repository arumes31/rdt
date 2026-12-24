use super::*;
use axum::body::Body;
use axum::http::Request;
use std::io::Read;
use tower::ServiceExt;

fn printer(address: &str) -> Printer {
    Printer {
        id: "p1".into(),
        name: "Desk".into(),
        address: address.into(),
        dpi: 203,
        template: "standard".into(),
        automatic: true,
        copies: 1,
        ..Printer::default()
    }
}

fn summary(site: &str, result: &str, finished: &str) -> Value {
    json!({ "summary": { "UniqueId": "{1}", "ComputerName": "PC-7", "SerialNumber": "ABC\n123", "Result": result, "Finished": finished,
        "Site": site, "DriverModel": { "Make": "Example", "Model": "Book 1" } }, "log": "" })
}

async fn call(app: &Router, method: &str, path: &str, token: &str, body: &Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn state(dir: &std::path::Path) -> AppState {
    std::fs::create_dir_all(dir.join("Control")).unwrap();
    let mut state =
        AppState::new(Share::new(dir).unwrap(), Some("admin".into()), false).with_tech_token(Some("tech".into()));
    state.event_token = Some("reporter".into());
    jobs::serve(&state);
    state
}

/// The next label a printer gets, or nothing within the time.
fn receive(listener: &std::net::TcpListener, wait: u64) -> Option<String> {
    listener.set_nonblocking(true).unwrap();
    let until = std::time::Instant::now() + Duration::from_millis(wait);
    while std::time::Instant::now() < until {
        if let Ok((mut stream, _)) = listener.accept() {
            stream.set_nonblocking(false).unwrap();
            let mut text = String::new();
            stream.read_to_string(&mut text).unwrap();
            return Some(text);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn names_in_braces_are_filled_in() {
    let summary = &summary("Vienna", "Success", "x")["summary"];
    let show = |text: &str| fill(text, &|name| field(1_800_000_000, summary, name));
    assert_eq!(show("{ComputerName} / {serialnumber} {Model}"), "PC-7 / ABC123 Book 1");
    assert_eq!(show("{Site} {AssetTag}{Typo} {"), "Vienna {Typo} {");
    assert_eq!(show("{Year}"), "2027");
    let main = json!({});
    assert_eq!(fill("{Site}", &|name| field(0, &main, name)), "Main");
}

#[test]
fn settings_that_cannot_print_are_refused() {
    let good = Labels {
        printers: vec![printer("10.20.0.9")],
        ..Labels::default()
    };
    assert_eq!(check(&good), Ok(()));
    let mut cases: Vec<(&str, Labels)> = Vec::new();
    let mut with = |what, change: &dyn Fn(&mut Labels)| {
        let mut labels = good.clone();
        change(&mut labels);
        cases.push((what, labels));
    };
    with("no template", &|l| l.templates.clear());
    with("same ID", &|l| l.printers.push(l.printers[0].clone()));
    with("unknown template", &|l| l.printers[0].template = "x".into());
    with("address", &|l| l.printers[0].address = "http://x".into());
    with("driver without a queue", &|l| l.printers[0].language = Language::Driver);
    with("queue name", &|l| {
        l.printers[0].queue = true;
        l.printers[0].address = " ".into();
    });
    with("resolution", &|l| l.printers[0].dpi = 100_000);
    with("Brother without media", &|l| {
        l.printers[0].language = Language::Brother;
        l.printers[0].dpi = 300;
    });
    with("copies", &|l| l.printers[0].copies = 0);
    with("size", &|l| l.templates[0].width = 5000.0);
    with("place", &|l| l.templates[0].items[0].x = f64::NAN);
    for (what, labels) in cases {
        assert!(check(&labels).is_err(), "{what}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_pc_gets_one_label_at_its_site_and_can_get_another() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let app = crate::router(state.clone());
    let desk = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (_, shown) = call(&app, "GET", "/api/labels", "tech", &Value::Null).await;
    let mut own = printer(&desk.local_addr().unwrap().to_string());
    own.sites = vec!["vienna".into()];
    let body = json!({ "revision": shown["revision"], "templates": shown["templates"], "printers": [own] });
    assert_eq!(
        call(&app, "PUT", "/api/labels", "tech", &body).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(call(&app, "PUT", "/api/labels", "admin", &body).await.0, StatusCode::OK);
    assert_eq!(
        call(&app, "PUT", "/api/labels", "admin", &body).await.0,
        StatusCode::CONFLICT,
        "an old revision"
    );

    let mut last = Value::Null;
    for (site, result, finished) in [
        ("", "Success", "1"),
        ("Vienna", "Failed", "2"),
        ("Vienna", "Success", "3"),
        ("Vienna", "Success", "3"),
    ] {
        // Only an agent speaks for a site.
        let (state, body) = (state.clone(), summary(site, result, finished));
        last = tokio::task::spawn_blocking(move || finish::take(&state, site, body).unwrap())
            .await
            .unwrap();
    }
    let label = receive(&desk, 10_000).expect("a label");
    assert!(label.starts_with("^XA^PW464^LL184^") && label.ends_with("^PQ1^XZ\n"));
    assert_eq!(
        receive(&desk, 700),
        None,
        "not for another site, a failure or the same summary again"
    );

    let again = json!({ "summary": last["id"], "printer": "p1" });
    assert_eq!(
        call(&app, "POST", "/api/labels/print", "tech", &again).await.0,
        StatusCode::OK
    );
    assert_eq!(receive(&desk, 10_000).as_ref(), Some(&label), "the same label");
    let test = json!({ "printer": "p1" });
    assert_eq!(
        call(&app, "POST", "/api/labels/test", "tech", &test).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, "POST", "/api/labels/test", "admin", &test).await.0,
        StatusCode::OK
    );
    assert_ne!(receive(&desk, 10_000), Some(label));
    for (body, status) in [
        (json!({ "summary": "../x", "printer": "p1" }), StatusCode::NOT_FOUND),
        (json!({ "summary": last["id"], "printer": "p9" }), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(call(&app, "POST", "/api/labels/print", "admin", &body).await.0, status);
    }
    let preview = json!({ "template": shown["templates"][0] });
    let (status, answer) = call(&app, "POST", "/api/labels/preview", "admin", &preview).await;
    assert_eq!((status, &answer["problems"]), (StatusCode::OK, &json!([])));
    assert!(answer["image"]
        .as_str()
        .unwrap()
        .starts_with("data:image/bmp;base64,Qk"));
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_wait_for_a_printer_that_is_off_and_print_once_each() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let desk = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // Nobody listens there until later.
    let off = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let off_address = off.local_addr().unwrap();
    drop(off);
    let mut store = printer(&off_address.to_string());
    (store.id, store.name) = ("p0".into(), "Store".into());
    let labels = Labels {
        printers: vec![store, printer(&desk.local_addr().unwrap().to_string())],
        ..Labels::default()
    };
    std::fs::write(
        dir.path().join("Control").join(FILE),
        serde_json::to_vec(&labels).unwrap(),
    )
    .unwrap();
    let app = crate::router(state.clone());
    let started = std::time::Instant::now();
    let mut ids = Vec::new();
    for finished in ["1", "2", "3", "4"] {
        let body = summary("", "Success", finished);
        ids.push(call(&app, "POST", "/events/summary", "reporter", &body).await.1["id"].clone());
        assert!(receive(&desk, 10_000).is_some(), "the printer that works");
    }
    let idle = || {
        let runs = state.jobs.runs(state.share.root(), JOB);
        !runs.iter().any(|(run, _)| run.outcome == jobs::Outcome::Running)
    };
    let done = || async {
        while !idle() {
            assert!(started.elapsed() < Duration::from_secs(60));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    done().await;
    let runs = state.jobs.runs(state.share.root(), JOB);
    let tries: usize = runs
        .iter()
        .map(|(run, _)| {
            let log = std::fs::read_to_string(dir.path().join(jobs::FOLDER).join(format!("{}.log", run.id)));
            log.unwrap().matches(" of 3: ").count()
        })
        .sum();
    assert_eq!(tries, 3, "the printer that is off is not asked for every label");
    let (_, shown) = call(&app, "GET", "/api/labels", "tech", &Value::Null).await;
    let open = shown["open"].as_array().unwrap();
    assert_eq!(open.len(), 4);
    assert!(open
        .iter()
        .all(|label| label["printer"] == "Store" && label["error"] != ""));

    // Forgotten runs do not matter. Run now prints the open ones, and only on the printer that lacks them.
    let off = std::net::TcpListener::bind(off_address).unwrap();
    let again = || jobs::start(&state, Job::find(JOB).unwrap(), Vec::new(), false).unwrap();
    again();
    for _ in 0..4 {
        assert!(receive(&off, 10_000).is_some());
    }
    done().await;
    again();
    done().await;
    assert_eq!(receive(&desk, 300), None, "printed there before");
    assert_eq!(receive(&off, 300), None, "nothing is left");
    let (_, shown) = call(&app, "GET", "/api/labels", "tech", &Value::Null).await;
    assert_eq!(shown["open"], json!([]));
}
