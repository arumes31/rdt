//! A running server with `RDT_ENV_FILE` and `RDT_SHARES`. Alone in this file: it sets environment
//! variables, which every test of a process shares.

use std::io::{Read, Write};

fn http(address: &str, request: &str) -> String {
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}

fn call(address: &str, method: &str, path: &str, token: &str, body: &str) -> String {
    http(
        address,
        &format!(
            "{method} {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
}

#[test]
fn an_env_file_supplies_the_tokens_and_further_shares_have_their_own_address() {
    let main = tempfile::tempdir().unwrap();
    let lab = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(lab.path().join("Control")).unwrap();
    std::fs::write(lab.path().join("os.wim"), "image").unwrap();
    let env = main.path().join("server.env");
    std::fs::write(&env, "# kept\nRDT_TOKEN=from-the-file-0001\n").unwrap();
    std::env::set_var("RDT_ENV_FILE", &env);
    std::env::set_var("RDT_TOKEN", "from-the-environment");
    std::env::set_var("RDT_SHARES", format!("Lab={}", lab.path().display()));
    let kept = tempfile::tempdir().unwrap();
    std::env::set_var("RDT_STATE_DIR", kept.path());
    let versions = tempfile::tempdir().unwrap();
    std::env::set_var("RDT_VERSIONS_DIR", versions.path());

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("127.0.0.1:{port}");
    let (root, bind) = (main.path().to_path_buf(), address.clone());
    std::thread::spawn(move || rdt_ui::serve_blocking(&root, &bind));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(&address).is_err() {
        assert!(std::time::Instant::now() < deadline, "the server did not start");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let token = "from-the-file-0001";
    assert!(call(&address, "GET", "/api/state", "from-the-environment", "").starts_with("HTTP/1.1 401"));
    let state = call(&address, "GET", "/api/state", token, "");
    assert!(
        state.contains("\"id\":\"lab\"") && state.contains("\"currentShare\":\"\""),
        "{state}"
    );

    // The second share: own page, own catalog, same token.
    assert!(call(&address, "GET", "/s/lab", "", "").contains("location: /s/lab/"));
    assert!(call(&address, "GET", "/s/lab/", "", "").contains("<!doctype html>"));
    assert!(call(&address, "GET", "/s/lab/app.css", "", "").starts_with("HTTP/1.1 200"));
    assert!(call(&address, "GET", "/s/lab/api/state", "", "").starts_with("HTTP/1.1 401"));
    let os = r#"{"name":"W11","platform":"x64","imageFile":"os.wim","imageIndex":"1"}"#;
    assert!(call(&address, "POST", "/s/lab/api/operating-systems", token, os).starts_with("HTTP/1.1 200"));
    assert!(lab.path().join("Control").join("OperatingSystems.xml").is_file());
    assert!(!main.path().join("Control").join("OperatingSystems.xml").exists());
    let state = call(&address, "GET", "/s/lab/api/state", token, "");
    assert!(
        state.contains("\"currentShare\":\"lab\"") && state.contains("\"operatingSystems\":1"),
        "{state}"
    );
    assert!(call(&address, "GET", "/s/other/", "", "").starts_with("HTTP/1.1 404"));
    // Each share has its own history, and the page about it says that it is on. The users belong to both.
    assert_eq!(std::fs::read_dir(kept.path()).unwrap().count(), 3);
    assert!(kept.path().join("users.db").is_file());
    let statistics = call(&address, "GET", "/s/lab/api/statistics", token, "");
    assert!(statistics.contains("\"enabled\":true"), "{statistics}");

    // A new technician token reaches the file, not the answer, and waits for a restart.
    let change = r#"{"RDT_TECH_TOKEN":"technician-token-01"}"#;
    let saved = call(&address, "PUT", "/api/server", token, change);
    assert!(
        saved.starts_with("HTTP/1.1 200") && saved.contains("\"restart\":true"),
        "{saved}"
    );
    assert!(
        !saved.contains("technician-token-01") && !saved.contains(token),
        "secrets stay on the server"
    );
    assert_eq!(
        std::fs::read_to_string(&env).unwrap(),
        "# kept\nRDT_TOKEN=from-the-file-0001\nRDT_TECH_TOKEN=technician-token-01\n"
    );
    assert!(call(&address, "GET", "/api/state", "technician-token-01", "").starts_with("HTTP/1.1 401"));
    // A save that is based on an older file is refused; the answer to GET names the current one.
    let revision = |answer: &str| {
        let from = answer.find("\"revision\":\"").unwrap() + 12;
        answer[from..from + 16].to_string()
    };
    let now = revision(&call(&address, "GET", "/api/server", token, ""));
    let keep = |base: &str| format!("{{\"RDT_FINISH_RETENTION_DAYS\":\"7\",\"revision\":\"{base}\"}}");
    assert!(call(&address, "PUT", "/api/server", token, &keep(&now)).starts_with("HTTP/1.1 200"));
    assert!(call(&address, "PUT", "/api/server", token, &keep(&now)).starts_with("HTTP/1.1 409"));
    let same = format!("{{\"RDT_EVENT_TOKEN\":\"{token}\"}}");
    assert!(call(&address, "PUT", "/api/server", token, &same).starts_with("HTTP/1.1 400"));
}
