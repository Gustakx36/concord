//! Interface web (embutida no binário), instalador do Windows e versões do app desktop.

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Response, StatusCode, Uri};
use axum::routing::get;
use axum::{Json, Router};
use concord_shared::AppLatest;
use include_dir::{include_dir, Dir};
use serde::Deserialize;

use crate::app::App;
use crate::files::{self, Served};

static WEB: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../view/dist");

const CSP: &str = "default-src 'self'; img-src 'self' blob: data:; media-src 'self' blob:; connect-src 'self' ws: wss:; \
                   style-src 'self' 'unsafe-inline'; script-src 'self'; worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/install.ps1", get(install_script))
        .route("/download/concord.exe", get(download_exe))
        .route("/download/concord.zip", get(download_zip))
        .route("/api/app/latest", get(app_latest))
        .route("/api/app/download", get(app_download))
        .fallback(static_file)
}

async fn static_file(uri: Uri) -> Response<Body> {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return files::error(StatusCode::NOT_FOUND, "Rota não encontrada.");
    }
    // rotas da interface (sem extensão) caem no index.html
    let file = WEB.get_file(path).or_else(|| if path.contains('.') { None } else { WEB.get_file("index.html") });
    let Some(file) = file else {
        return files::error(StatusCode::NOT_FOUND, "Arquivo não encontrado.");
    };
    let mime = mime_guess::from_path(file.path()).first_or_octet_stream();
    let mut r = Response::new(Body::from(file.contents()));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    let immutable = file.path().starts_with("assets");
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if immutable { "public, max-age=31536000, immutable" } else { "no-cache" }),
    );
    if mime.essence_str() == "text/html" {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
        h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    }
    r
}

/// "concord1.2.3.exe" → [1, 2, 3]
fn version_of(name: &str, ext: &str) -> Option<Vec<u64>> {
    let v = name.strip_prefix("concord")?.strip_suffix(ext)?;
    let parts: Option<Vec<u64>> = v.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| p.len() == 3)
}

/// Versão mais nova publicada em `<releases>/desktop`.
fn latest(dir: &Path, ext: &str) -> Option<(String, PathBuf)> {
    let entries = std::fs::read_dir(dir.join("desktop")).ok()?;
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let v = version_of(&name, ext)?;
            Some((v, e.path()))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(v, p)| (v.iter().map(u64::to_string).collect::<Vec<_>>().join("."), p))
}

#[derive(Deserialize)]
struct Platform {
    platform: Option<String>,
}

async fn app_latest(State(app): State<App>, Query(q): Query<Platform>) -> Json<AppLatest> {
    if q.platform.as_deref().unwrap_or("desktop") != "desktop" {
        return Json(AppLatest { version: None, file: None, download: None });
    }
    match latest(&app.settings.releases_dir, ".exe") {
        Some((version, path)) => Json(AppLatest {
            version: Some(version),
            file: path.file_name().map(|n| n.to_string_lossy().into_owned()),
            download: Some("/api/app/download?platform=desktop".into()),
        }),
        None => Json(AppLatest { version: None, file: None, download: None }),
    }
}

async fn serve_release(app: &App, headers: &HeaderMap, ext: &str, mime: &str) -> Response<Body> {
    let Some((version, path)) = latest(&app.settings.releases_dir, ext) else {
        return files::error(StatusCode::NOT_FOUND, "Nenhuma versão do app publicada ainda.");
    };
    let filename = if ext == ".exe" { "Concord.exe".to_string() } else { format!("Concord-{version}.zip") };
    files::serve(&path, headers, Served { mime, filename: &filename, inline: false, cache: "no-cache" }).await
}

async fn app_download(State(app): State<App>, headers: HeaderMap) -> Response<Body> {
    serve_release(&app, &headers, ".exe", "application/vnd.microsoft.portable-executable").await
}

async fn download_exe(State(app): State<App>, headers: HeaderMap) -> Response<Body> {
    serve_release(&app, &headers, ".exe", "application/vnd.microsoft.portable-executable").await
}

async fn download_zip(State(app): State<App>, headers: HeaderMap) -> Response<Body> {
    serve_release(&app, &headers, ".zip", "application/zip").await
}

/// Instalador por comando: `irm https://concord.cutwise.site/install.ps1 | iex`.
/// Arquivos baixados pelo PowerShell não ganham a marca "veio da internet" (Mark of the
/// Web), então não há bloqueio do navegador nem aviso do SmartScreen.
async fn install_script(State(app): State<App>) -> Response<Body> {
    let script = INSTALL_PS1.replace("{URL}", &app.settings.public_url);
    let mut r = Response::new(Body::from(script));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

const INSTALL_PS1: &str = r#"# Concord: instala o app do computador em %LOCALAPPDATA%\Programs\Concord (sem pedir administrador)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch {}

$dir = Join-Path $env:LOCALAPPDATA 'Programs\Concord'
$exe = Join-Path $dir 'Concord.exe'
New-Item -ItemType Directory -Force -Path $dir | Out-Null

Write-Host 'Baixando o Concord...' -ForegroundColor Cyan
Invoke-WebRequest -UseBasicParsing -Uri '{URL}/download/concord.exe' -OutFile "$exe.new"

$head = [System.IO.File]::ReadAllBytes("$exe.new")[0..1]
if ($head[0] -ne 0x4D -or $head[1] -ne 0x5A) { Remove-Item "$exe.new"; throw 'O arquivo baixado nao e um programa. Tente de novo mais tarde.' }

try {
    if (Test-Path $exe) { Move-Item -Force $exe "$exe.old" }
    Move-Item -Force "$exe.new" $exe
    Remove-Item -Force "$exe.old" -ErrorAction SilentlyContinue
} catch {
    throw 'Feche o Concord e rode o comando de novo.'
}

$shell = New-Object -ComObject WScript.Shell
foreach ($folder in @([Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('Desktop'))) {
    $lnk = $shell.CreateShortcut((Join-Path $folder 'Concord.lnk'))
    $lnk.TargetPath = $exe
    $lnk.WorkingDirectory = $dir
    $lnk.Description = 'Concord'
    $lnk.Save()
}

Write-Host 'Pronto: o Concord esta no Menu Iniciar e na Area de Trabalho.' -ForegroundColor Green
Start-Process $exe
"#;

#[cfg(test)]
mod tests {
    use super::version_of;

    #[test]
    fn versions() {
        assert_eq!(version_of("concord1.2.3.exe", ".exe"), Some(vec![1, 2, 3]));
        assert_eq!(version_of("concord1.10.0.zip", ".zip"), Some(vec![1, 10, 0]));
        assert_eq!(version_of("concord1.2.exe", ".exe"), None);
        assert_eq!(version_of("outro1.2.3.exe", ".exe"), None);
        assert!(version_of("concord1.10.0.exe", ".exe") > version_of("concord1.9.9.exe", ".exe"));
    }
}
