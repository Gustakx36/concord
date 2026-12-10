//! Estado compartilhado por todas as rotas e quem está chamando.

use std::sync::Arc;

use axum::extract::{FromRef, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use concord_shared::ApiError;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::auth::{Auth, Identity};
use crate::config::Settings;
use crate::db::Db;
use crate::hub::Hub;
use crate::sfu::SfuHandle;
use crate::storage::Storage;

pub const COOKIE: &str = "concord_key";

pub struct AppInner {
    pub settings: Settings,
    pub db: Arc<Db>,
    pub auth: Auth,
    pub hub: Arc<Hub>,
    pub storage: Storage,
    pub sfu: SfuHandle,
    /// assina os links temporários de anexos (o player de vídeo do desktop não manda cabeçalho)
    pub secret: Vec<u8>,
}

pub type App = Arc<AppInner>;

#[derive(Debug)]
pub struct Fail {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

pub fn fail(status: StatusCode, code: &'static str, message: impl Into<String>) -> Fail {
    Fail { status, code, message: message.into() }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.status, Json(ApiError { code: self.code.into(), message: self.message })).into_response()
    }
}

impl From<rusqlite::Error> for Fail {
    fn from(e: rusqlite::Error) -> Self {
        tracing::error!("banco: {e}");
        fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", "Erro no banco do servidor.")
    }
}

pub type ApiResult<T> = Result<T, Fail>;

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

/// Chave de quem chama: `Authorization: Bearer` (desktop) ou o cookie (web).
/// Com cookie, um pedido vindo de outro site (Origin diferente) é recusado.
pub fn caller_key(headers: &HeaderMap) -> Result<String, Fail> {
    if let Some(v) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(k) = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")) {
            return Ok(k.trim().to_string());
        }
    }
    let key = cookie_value(headers, COOKIE).ok_or_else(|| fail(StatusCode::UNAUTHORIZED, "unauthorized", "Entre com a sua chave."))?;
    if let (Some(origin), Some(host)) = (
        headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()),
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
    ) {
        let origin_host = origin.split("://").nth(1).unwrap_or(origin);
        if origin_host != host {
            return Err(fail(StatusCode::FORBIDDEN, "bad_origin", "Pedido de outro site recusado."));
        }
    }
    Ok(key)
}

/// Extrator: quem está chamando (401 se a chave não vale).
pub struct Caller(pub Identity);

impl<S> FromRequestParts<S> for Caller
where
    App: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Fail;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let app = App::from_ref(state);
        let key = caller_key(&parts.headers)?;
        app.auth
            .resolve(&key)
            .map(Caller)
            .ok_or_else(|| fail(StatusCode::UNAUTHORIZED, "unauthorized", "Chave inválida ou revogada."))
    }
}

/// Extrator: só o admin.
pub struct Admin(pub Identity);

impl<S> FromRequestParts<S> for Admin
where
    App: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Fail;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Caller(id) = Caller::from_request_parts(parts, state).await?;
        if !id.admin {
            return Err(fail(StatusCode::FORBIDDEN, "forbidden", "Só o administrador pode fazer isso."));
        }
        Ok(Admin(id))
    }
}

impl AppInner {
    pub fn sign(&self, id: i64, exp: i64) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect("chave HMAC");
        mac.update(format!("{id}:{exp}").as_bytes());
        hex::encode(&mac.finalize().into_bytes()[..16])
    }

    pub fn check_signature(&self, id: i64, exp: i64, sig: &str) -> bool {
        exp > crate::db::now_ms() && {
            let good = self.sign(id, exp);
            good.len() == sig.len() && good.bytes().zip(sig.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
        }
    }
}

/// Lê (ou cria) o segredo dos links assinados.
pub fn load_secret(settings: &Settings) -> std::io::Result<Vec<u8>> {
    let path = settings.data_dir.join("secret.key");
    if let Ok(bytes) = std::fs::read(&path) {
        if bytes.len() >= 32 {
            return Ok(bytes);
        }
    }
    let mut bytes = vec![0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut bytes);
    std::fs::write(&path, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(bytes)
}
