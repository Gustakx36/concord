//! concord-server: API, chat, mediador de áudio e tela (WebRTC SFU) e a interface web,
//! num binário só.
//!
//! ```text
//! concord-server           sobe o servidor
//! concord-server rebuild   refaz mensagens e anexos do banco a partir do storagebox
//! concord-server backup    faz agora a cópia do banco para o storagebox
//! ```

mod api;
mod app;
mod auth;
mod config;
mod db;
mod files;
mod hub;
mod sfu;
mod storage;
mod web;
mod ws;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use tracing::{error, info, warn};

use crate::app::AppInner;
use crate::auth::Auth;
use crate::config::Settings;
use crate::db::{now_ms, Db};
use crate::hub::{Hub, PermCache};
use crate::storage::{JournalEvent, Storage};

fn fatal(msg: impl std::fmt::Display) -> ! {
    error!("{msg}");
    eprintln!("concord-server: {msg}");
    std::process::exit(1)
}

#[tokio::main]
async fn main() {
    let filter = std::env::var("CONCORD_LOG").unwrap_or_else(|_| "info,str0m=warn,dimpl=warn".into());
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::new(filter)).with_target(false).init();

    let settings = Settings::from_env().unwrap_or_else(|e| fatal(format!("configuração: {e}")));
    if std::env::args().nth(1).as_deref() == Some("health") {
        // healthcheck do Docker (a imagem não tem shell nem curl)
        std::process::exit(if health(settings.http_addr) { 0 } else { 1 });
    }
    std::fs::create_dir_all(&settings.data_dir).unwrap_or_else(|e| fatal(format!("{}: {e}", settings.data_dir.display())));
    let fresh = !settings.db_path().exists();
    let db = Arc::new(Db::open(&settings.db_path()).unwrap_or_else(|e| fatal(format!("banco: {e}"))));

    match std::env::args().nth(1).as_deref() {
        None | Some("serve") => {}
        Some("rebuild") => {
            match storage::rebuild(&db, &settings) {
                Ok((m, f)) => println!("banco refeito do storagebox: {m} mensagens, {f} arquivos"),
                Err(e) => fatal(e),
            }
            return;
        }
        Some("backup") => {
            match storage::backup(&db, &settings) {
                Ok(p) => println!("backup salvo em {}", p.display()),
                Err(e) => fatal(e),
            }
            return;
        }
        Some(other) => fatal(format!("comando desconhecido '{other}' (use: serve | rebuild | backup | health)")),
    }

    let storage = Storage::start(&settings).unwrap_or_else(|e| fatal(format!("storage: {e}")));
    if storage.online() {
        info!("storagebox: {}", settings.storage_dir.display());
    } else {
        warn!(
            "storagebox NÃO montado ({} não existe): envio de arquivos desligado; mensagens ficam na fila local até ele voltar",
            settings.storage_marker().display()
        );
    }
    if fresh {
        // os canais iniciais também entram no registro permanente
        for c in db.list_channels().unwrap_or_default() {
            storage.log(JournalEvent::ChannelCreate { id: c.id, kind: c.kind, name: c.name, position: c.position, at: now_ms() });
        }
    }

    let hub = Hub::new(PermCache::load(&db).unwrap_or_else(|e| fatal(format!("banco: {e}"))), db.profiles().unwrap_or_else(|e| fatal(format!("banco: {e}"))));
    let sfu = sfu::start(hub.clone(), settings.media_port, settings.public_ip)
        .await
        .unwrap_or_else(|e| fatal(format!("mídia: porta {} ocupada? {e}", settings.media_port)));
    let secret = app::load_secret(&settings).unwrap_or_else(|e| fatal(format!("segredo: {e}")));
    let http_addr = settings.http_addr;
    let auth = Auth::new(settings.admin_tokens.clone(), db.clone());
    let app = Arc::new(AppInner { settings, db, auth, hub, storage, sfu, secret });

    tokio::spawn(housekeeping(app.clone()));
    tokio::spawn(daily_backup(app.clone()));

    let router = api::routes().merge(web::routes()).route("/api/ws", get(ws::ws)).with_state(app.clone());
    let listener = tokio::net::TcpListener::bind(http_addr).await.unwrap_or_else(|e| fatal(format!("HTTP {http_addr}: {e}")));
    info!("Concord {} em http://{http_addr} (admins: {})", env!("CARGO_PKG_VERSION"), app.auth.admin_names().join(", "));
    if let Err(e) = axum::serve(listener, router).with_graceful_shutdown(shutdown()).await {
        fatal(format!("HTTP: {e}"));
    }
    info!("Concord parado");
}

/// GET /api/health no próprio servidor: true se respondeu 200.
fn health(addr: std::net::SocketAddr) -> bool {
    use std::io::{Read, Write};
    let target = if addr.ip().is_unspecified() { std::net::SocketAddr::from(([127, 0, 0, 1], addr.port())) } else { addr };
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&target, Duration::from_secs(3)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    if s.write_all(b"GET /api/health HTTP/1.0\r\nHost: localhost\r\n\r\n").is_err() {
        return false;
    }
    let mut head = [0u8; 16];
    s.read(&mut head).map(|n| head[..n].starts_with(b"HTTP/1.1 200") || head[..n].starts_with(b"HTTP/1.0 200")).unwrap_or(false)
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// De hora em hora: apaga envios que nunca viraram mensagem (mais de um dia).
async fn housekeeping(app: Arc<AppInner>) {
    let mut every = tokio::time::interval(Duration::from_secs(3600));
    loop {
        every.tick().await;
        match app.db.take_orphan_attachments(now_ms() - 24 * 3600 * 1000) {
            Ok(files) if !files.is_empty() => {
                info!("limpeza: {} arquivos enviados e nunca usados", files.len());
                app.storage.delete(files).await;
            }
            Ok(_) => {}
            Err(e) => warn!("limpeza: {e}"),
        }
    }
}

/// Backup diário do banco para o storagebox, na hora CONCORD_BACKUP_HOUR (UTC).
async fn daily_backup(app: Arc<AppInner>) {
    loop {
        let now = now_ms();
        let day = 86_400_000;
        let mut next = now - now.rem_euclid(day) + app.settings.backup_hour as i64 * 3_600_000;
        if next <= now {
            next += day;
        }
        tokio::time::sleep(Duration::from_millis((next - now) as u64)).await;
        let app2 = app.clone();
        match tokio::task::spawn_blocking(move || storage::backup(&app2.db, &app2.settings)).await {
            Ok(Ok(p)) => info!("backup salvo em {}", p.display()),
            Ok(Err(e)) => warn!("backup: {e}"),
            Err(e) => warn!("backup: {e}"),
        }
    }
}

