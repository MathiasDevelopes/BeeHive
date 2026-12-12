//! Start the hub: the accounts, the Roblox build keeper, and the dashboard on one port.
//!
//! `beehive healthcheck` asks a running hub whether it is up (the image's HEALTHCHECK).

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use beehive_hub::account;
use beehive_hub::auth::Auth;
use beehive_hub::config::Config;
use beehive_hub::hub::Hub;
use beehive_hub::web::{self, App};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::signal::unix::{SignalKind, signal};

/// How long the container's health check waits for the hub's answer.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(3);

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let level = std::env::var("BEEHIVE_LOG_LEVEL").ok().and_then(|l| l.parse().ok()).unwrap_or(tracing::Level::INFO);
    tracing_subscriber::fmt().with_max_level(level).with_target(false).with_ansi(false).init();
    let cfg = match Config::load() {
        Ok(cfg) => Arc::new(cfg),
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return healthcheck(cfg.listen_port).await;
    }
    match run(cfg).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cfg: Arc<Config>) -> std::io::Result<()> {
    let hub = Hub::new(Arc::clone(&cfg));
    let auth = Arc::new(Auth::new(cfg.hub_dir().join("admin.hash")));
    let app =
        web::router(App { hub: Arc::clone(&hub), auth, web_dir: cfg.web.clone(), cookie_secure: cfg.cookie_secure });
    hub.start().await?;
    let listener = tokio::net::TcpListener::bind((cfg.listen_host.as_str(), cfg.listen_port)).await?;
    tracing::info!("BeeHive is up on port {} with {} account(s)", cfg.listen_port, hub.accounts().len());
    log_graphics(&cfg);

    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let stopped = async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = interrupt.recv() => {}
        }
        tracing::info!("shutting down");
    };
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(stopped)
        .await?;
    hub.shutdown().await;
    Ok(())
}

/// Say once what will draw the games, and what to do when a Windows GPU is half passed in.
fn log_graphics(cfg: &Config) {
    match account::graphics(cfg, false) {
        account::Graphics::Gpu => tracing::info!("graphics: the GPU"),
        account::Graphics::DirectX => tracing::info!("graphics: the GPU through DirectX (Windows)"),
        _ if cfg.directx_device.exists() => tracing::warn!(
            "graphics: the CPU. The Windows GPU is passed in, but not WSL's libraries: \
             add compose.wsl.yaml (it mounts /usr/lib/wsl), see the README"
        ),
        _ => tracing::info!("graphics: the CPU (no GPU passed in; see the README)"),
    }
}

/// Exit 0 when the dashboard answers /healthz on this machine.
async fn healthcheck(port: u16) -> ExitCode {
    let ask = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        stream.write_all(b"GET /healthz HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n").await?;
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).await?;
        Ok::<_, std::io::Error>(head.ends_with(b" 200"))
    };
    match tokio::time::timeout(HEALTH_TIMEOUT, ask).await {
        Ok(Ok(true)) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
