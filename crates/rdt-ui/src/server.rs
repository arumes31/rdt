//! HTTP diagnostics and process signals. Standard output belongs to JSON-RPC in MCP mode.

use axum::extract::{MatchedPath, Request};
use axum::middleware::Next;
use axum::response::Response;
use std::time::Instant;

pub(super) async fn log_request(request: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = request.method().clone();
    // Log the route template only. Even paths and API errors can contain share secrets.
    let route = request.extensions().get::<MatchedPath>().cloned();
    let response = next.run(request).await;
    let status = response.status();
    let level = if status.is_server_error() {
        "ERROR"
    } else if status.is_client_error() {
        "WARN"
    } else {
        "INFO"
    };
    eprintln!(
        "{level} {method} {} {status} {}ms",
        route.as_ref().map_or("<unmatched>", MatchedPath::as_str),
        start.elapsed().as_millis()
    );
    response
}

pub(super) async fn shutdown_signal() {
    if let Err(error) = wait_for_signal().await {
        eprintln!("ERROR cannot listen for shutdown signals: {error}");
    }
    eprintln!("RDT UI shutting down, waiting for active requests");
}

async fn wait_for_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}
