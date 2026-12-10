//! Rotas `/api/*` (JSON). Tudo que muda estado passa por aqui; o WebSocket só avisa.

use std::collections::HashSet;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use concord_shared::{perm, power, Attachment, AttachmentKind, ChannelKind, Me, Message, SearchPage, ServerMsg};
use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tracing::{info, warn};

use crate::app::{fail, Admin, ApiResult, App, Caller, Fail, COOKIE};
use crate::auth::Identity;
use crate::db::{now_ms, AttachmentRow};
use crate::files::{self, Served};
use crate::sfu::SfuCmd;
use crate::storage::{self, FileRef, JournalEvent, Storage};

pub const MAX_MESSAGE_CHARS: usize = 4000;
pub const MAX_ATTACHMENTS: usize = 10;
const MAX_THUMB_BYTES: usize = 4 * 1024 * 1024;
const LINK_TTL_MS: i64 = 6 * 3600 * 1000;
const MAX_AVATAR_BYTES: usize = 10 * 1024 * 1024;
const MAX_ICON_BYTES: usize = 128 * 1024;
const SEARCH_PAGE: u32 = 25;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me).patch(update_me))
        .route("/api/me/avatar", put(set_avatar).delete(remove_avatar))
        .route("/api/people/{name}/avatar", get(avatar))
        .route("/api/games/icons/{hash}", get(game_icon).put(upload_game_icon))
        .route("/api/channels", post(create_channel))
        .route("/api/channels/order", post(reorder_channels))
        .route("/api/channels/{id}", patch(update_channel).delete(delete_channel))
        .route("/api/channels/{id}/rules/{person}", put(set_rule).delete(delete_rule))
        .route("/api/channels/{id}/messages", get(list_messages).post(send_message))
        .route("/api/channels/{id}/search", get(search))
        .route("/api/channels/{id}/read", post(mark_read))
        .route("/api/channels/{id}/attachments", post(upload))
        .route("/api/messages/{id}", patch(edit_message).delete(delete_message))
        .route("/api/attachments/{id}/file", get(attachment_file))
        .route("/api/attachments/{id}/thumb", get(attachment_thumb).post(upload_thumb))
        .route("/api/attachments/{id}/link", get(attachment_link))
        .route("/api/admin/people", get(admin_people))
        .route("/api/admin/tokens", post(create_token))
        .route("/api/admin/tokens/{id}", delete(revoke_token))
        .route("/api/admin/people/{name}", delete(delete_person))
        .route("/api/admin/people/{name}/powers", put(set_powers))
        .route("/api/invites", get(list_invites))
        .route("/api/invites/{id}", delete(revoke_invite))
}

fn bad(message: impl Into<String>) -> Fail {
    fail(StatusCode::BAD_REQUEST, "bad_request", message)
}

fn forbidden(message: impl Into<String>) -> Fail {
    fail(StatusCode::FORBIDDEN, "forbidden", message)
}

fn not_found(message: impl Into<String>) -> Fail {
    fail(StatusCode::NOT_FOUND, "not_found", message)
}

/// Texto de mensagem: sem caracteres de controle (menos quebra de linha e tab), sem \r.
fn clean_text(s: &str) -> String {
    s.replace("\r\n", "\n").chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect::<String>().trim().to_string()
}

/// Nome de pessoa: 1–32 caracteres, sem ':' e ',' (formato do .env) nem controle.
fn clean_person(s: &str) -> Result<String, Fail> {
    let name: String = s.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 32 || name.contains([':', ',', '/', '\\']) {
        return Err(bad("Nome inválido: de 1 a 32 caracteres, sem : , / \\"));
    }
    Ok(name)
}

fn clean_channel_name(s: &str) -> Result<String, Fail> {
    let name: String = s.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 50 {
        return Err(bad("Nome do canal: de 1 a 50 caracteres."));
    }
    Ok(name)
}

fn require(app: &App, me: &Identity, channel: i64, bit: u32, text_only: bool) -> Result<(), Fail> {
    let perms = app.hub.perms();
    let Some(ch) = perms.channel(channel) else { return Err(not_found("Canal não encontrado.")) };
    if text_only && ch.kind != ChannelKind::Text {
        return Err(bad("Esse canal é de voz."));
    }
    let eff = perms.effective(&me.name, me.admin, channel);
    if eff == 0 {
        return Err(not_found("Canal não encontrado."));
    }
    if !perm::has(eff, bit) {
        let what = perm::NAMES.iter().find(|(b, _)| *b == bit).map(|(_, n)| *n).unwrap_or("isso");
        return Err(forbidden(format!("Sem permissão neste canal: {what}.")));
    }
    Ok(())
}

async fn health(State(app): State<App>) -> Json<Value> {
    Json(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION"), "storage": app.storage.online() }))
}

// ── entrar ─────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct LoginBody {
    key: String,
}

async fn login(State(app): State<App>, headers: HeaderMap, Json(body): Json<LoginBody>) -> ApiResult<Response> {
    let me = app.auth.resolve(&body.key).ok_or_else(|| fail(StatusCode::UNAUTHORIZED, "unauthorized", "Chave inválida ou revogada."))?;
    let https = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https");
    let cookie = format!(
        "{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age=315360000{}",
        body.key.trim(),
        if https { "; Secure" } else { "" }
    );
    let mut r = Json(app.hub.me_of(&me)).into_response();
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).map_err(|_| bad("Chave inválida."))?);
    Ok(r)
}

async fn logout() -> Response {
    let mut r = Json(json!({ "ok": true })).into_response();
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")).unwrap());
    r
}

async fn me(State(app): State<App>, Caller(me): Caller) -> Json<Me> {
    Json(app.hub.me_of(&me))
}

// ── perfil: nome e foto (a própria pessoa muda) ────────────────────────────────

#[derive(Deserialize)]
struct MePatch {
    display: Option<String>,
}

/// Nome mostrado: até 32 caracteres, sem controle; vazio = volta ao nome do acesso.
fn clean_display(s: &str) -> Result<Option<String>, Fail> {
    let name: String = s.chars().filter(|c| !c.is_control()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() > 32 {
        return Err(bad("Nome: no máximo 32 caracteres."));
    }
    Ok((!name.is_empty()).then_some(name))
}

async fn update_me(State(app): State<App>, Caller(me): Caller, Json(body): Json<MePatch>) -> ApiResult<Json<Value>> {
    if let Some(d) = &body.display {
        let shown = clean_display(d)?.filter(|d| *d != me.name);
        app.db.set_display(&me.name, shown.as_deref())?;
        app.hub.reload_profiles(&app.db)?;
        broadcast_people(&app);
        info!("{} trocou o nome para '{}'", me.name, shown.as_deref().unwrap_or(&me.name));
    }
    Ok(Json(json!({ "ok": true })))
}

fn storage_offline() -> Fail {
    fail(StatusCode::SERVICE_UNAVAILABLE, "storage_offline", "Storagebox fora do ar: tente de novo daqui a pouco.")
}

async fn set_avatar(State(app): State<App>, Caller(me): Caller, body: Body) -> ApiResult<Json<Value>> {
    if !app.storage.online() {
        return Err(storage_offline());
    }
    let bytes = axum::body::to_bytes(body, MAX_AVATAR_BYTES).await.map_err(|_| bad("Imagem grande demais (máximo 10 MB)."))?;
    let jpeg = tokio::task::spawn_blocking(move || storage::avatar_from_bytes(&bytes))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| bad("Não consegui abrir essa imagem (use PNG, JPG, GIF ou WebP)."))?;
    let at = now_ms();
    let rel = Storage::avatar_rel(&me.name, at);
    app.storage.put_bytes(&jpeg, &rel).await.map_err(|_| storage_offline())?;
    let old = app.db.set_avatar(&me.name, Some((&rel, at)))?;
    app.storage.delete(old.into_iter().collect()).await;
    app.hub.reload_profiles(&app.db)?;
    broadcast_people(&app);
    info!("{} trocou a foto de perfil", me.name);
    Ok(Json(json!({ "avatar": at })))
}

async fn remove_avatar(State(app): State<App>, Caller(me): Caller) -> ApiResult<Json<Value>> {
    let old = app.db.set_avatar(&me.name, None)?;
    app.storage.delete(old.into_iter().collect()).await;
    app.hub.reload_profiles(&app.db)?;
    broadcast_people(&app);
    Ok(Json(json!({ "ok": true })))
}

/// Foto de perfil (o endereço muda a cada troca: `?v=`, então fica em cache para sempre).
async fn avatar(State(app): State<App>, Caller(_): Caller, headers: HeaderMap, Path(name): Path<String>) -> Response {
    let Some(rel) = app.hub.profile(&name).avatar else { return not_found("Sem foto.").into_response() };
    files::serve(&app.storage.abs(&rel), &headers, Served { mime: "image/jpeg", filename: "foto.jpg", inline: true, cache: "private, max-age=31536000, immutable" }).await
}

// ── ícones de jogos (o app do Windows tira do .exe do jogo e manda) ────────────

fn icon_hash_ok(h: &str) -> bool {
    h.len() == 16 && h.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

async fn upload_game_icon(State(app): State<App>, Caller(_): Caller, Path(hash): Path<String>, body: Body) -> ApiResult<Json<Value>> {
    if !icon_hash_ok(&hash) {
        return Err(bad("Ícone inválido."));
    }
    let rel = Storage::game_icon_rel(&hash);
    if tokio::fs::try_exists(app.storage.abs(&rel)).await.unwrap_or(false) {
        return Ok(Json(json!({ "ok": true })));
    }
    if !app.storage.online() {
        return Err(storage_offline());
    }
    let bytes = axum::body::to_bytes(body, MAX_ICON_BYTES).await.map_err(|_| bad("Ícone grande demais."))?;
    use sha2::Digest;
    if hex::encode(&sha2::Sha256::digest(&bytes)[..8]) != hash {
        return Err(bad("Ícone não confere."));
    }
    let check = bytes.clone();
    if !tokio::task::spawn_blocking(move || storage::valid_game_icon(&check)).await.unwrap_or(false) {
        return Err(bad("Ícone inválido."));
    }
    app.storage.put_bytes(&bytes, &rel).await.map_err(|_| storage_offline())?;
    Ok(Json(json!({ "ok": true })))
}

async fn game_icon(State(app): State<App>, Caller(_): Caller, headers: HeaderMap, Path(hash): Path<String>) -> Response {
    if !icon_hash_ok(&hash) {
        return not_found("Sem ícone.").into_response();
    }
    files::serve(&app.storage.abs(&Storage::game_icon_rel(&hash)), &headers, Served { mime: "image/png", filename: "jogo.png", inline: true, cache: "private, max-age=31536000, immutable" }).await
}

// ── mensagens ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Page {
    before: Option<i64>,
    limit: Option<u32>,
}

async fn list_messages(State(app): State<App>, Caller(me): Caller, Path(channel): Path<i64>, Query(q): Query<Page>) -> ApiResult<Json<Vec<Message>>> {
    require(&app, &me, channel, perm::VIEW, true)?;
    Ok(Json(app.db.list_messages(channel, q.before, q.limit.unwrap_or(50).clamp(1, 100))?))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    before: Option<i64>,
}

async fn search(State(app): State<App>, Caller(me): Caller, Path(channel): Path<i64>, Query(q): Query<SearchQuery>) -> ApiResult<Json<SearchPage>> {
    require(&app, &me, channel, perm::VIEW, true)?;
    if q.q.chars().count() > 200 {
        return Err(bad("Busca longa demais."));
    }
    let (messages, more) = app.db.search(channel, &q.q, q.before, SEARCH_PAGE)?;
    Ok(Json(SearchPage { messages, more }))
}

#[derive(Deserialize)]
struct NewMessage {
    #[serde(default)]
    content: String,
    #[serde(default)]
    attachments: Vec<i64>,
}

fn file_refs(app: &App, m: &Message) -> Vec<FileRef> {
    m.attachments.iter().filter_map(|a| app.db.get_attachment(a.id).ok().flatten()).map(|row| FileRef::from(&row)).collect()
}

async fn send_message(State(app): State<App>, Caller(me): Caller, Path(channel): Path<i64>, Json(body): Json<NewMessage>) -> ApiResult<Json<Message>> {
    require(&app, &me, channel, perm::SEND, true)?;
    let content = clean_text(&body.content);
    let ids: Vec<i64> = body.attachments.iter().copied().collect::<HashSet<_>>().into_iter().collect();
    if !ids.is_empty() {
        require(&app, &me, channel, perm::ATTACH, true)?;
    }
    if ids.len() > MAX_ATTACHMENTS {
        return Err(bad(format!("No máximo {MAX_ATTACHMENTS} arquivos por mensagem.")));
    }
    if content.chars().count() > MAX_MESSAGE_CHARS {
        return Err(bad(format!("Mensagem longa demais (máximo {MAX_MESSAGE_CHARS} caracteres).")));
    }
    if content.is_empty() && ids.is_empty() {
        return Err(bad("Mensagem vazia."));
    }
    let mut sorted = ids;
    sorted.sort();
    let message = app.db.insert_message(channel, &me.name, &content, &sorted)?;
    if message.content.is_empty() && message.attachments.is_empty() {
        // os anexos não eram desta pessoa/deste canal
        let _ = app.db.delete_message(message.id);
        return Err(bad("Arquivos inválidos."));
    }
    app.storage.log(JournalEvent::MessageCreate { files: file_refs(&app, &message), message: message.clone() });
    app.hub.broadcast_channel(channel, &ServerMsg::MessageCreate { message: message.clone() });
    // quem envia já leu
    let _ = app.db.set_read(&me.name, channel, message.id);
    Ok(Json(message))
}

#[derive(Deserialize)]
struct EditBody {
    content: String,
}

async fn edit_message(State(app): State<App>, Caller(me): Caller, Path(id): Path<i64>, Json(body): Json<EditBody>) -> ApiResult<Json<Message>> {
    let m = app.db.get_message(id)?.ok_or_else(|| not_found("Mensagem não encontrada."))?;
    require(&app, &me, m.channel, perm::VIEW, true)?;
    if m.author != me.name {
        return Err(forbidden("Só quem escreveu pode editar."));
    }
    let content = clean_text(&body.content);
    if content.chars().count() > MAX_MESSAGE_CHARS {
        return Err(bad(format!("Mensagem longa demais (máximo {MAX_MESSAGE_CHARS} caracteres).")));
    }
    if content.is_empty() && m.attachments.is_empty() {
        return Err(bad("Mensagem vazia: para tirar, apague."));
    }
    app.db.update_message(id, &content)?;
    let m = app.db.get_message(id)?.ok_or_else(|| not_found("Mensagem não encontrada."))?;
    app.storage.log(JournalEvent::MessageEdit { id, channel: m.channel, content: m.content.clone(), at: m.edited.unwrap_or_else(now_ms) });
    app.hub.broadcast_channel(m.channel, &ServerMsg::MessageUpdate { message: m.clone() });
    Ok(Json(m))
}

async fn delete_message(State(app): State<App>, Caller(me): Caller, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    let m = app.db.get_message(id)?.ok_or_else(|| not_found("Mensagem não encontrada."))?;
    require(&app, &me, m.channel, perm::VIEW, true)?;
    if m.author != me.name && !app.hub.perms().can(&me.name, me.admin, m.channel, perm::MODERATE) {
        return Err(forbidden("Só quem escreveu ou um moderador do canal pode apagar."));
    }
    let files = app.db.delete_message(id)?;
    app.storage.delete(files).await;
    app.storage.log(JournalEvent::MessageDelete { id, channel: m.channel, at: now_ms() });
    app.hub.broadcast_channel(m.channel, &ServerMsg::MessageDelete { channel: m.channel, id });
    if m.author != me.name {
        info!("{} apagou uma mensagem de {} no canal {}", me.name, m.author, m.channel);
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct ReadBody {
    id: i64,
}

async fn mark_read(State(app): State<App>, Caller(me): Caller, Path(channel): Path<i64>, Json(body): Json<ReadBody>) -> ApiResult<Json<Value>> {
    require(&app, &me, channel, perm::VIEW, true)?;
    app.db.set_read(&me.name, channel, body.id)?;
    Ok(Json(json!({ "ok": true })))
}

// ── anexos ─────────────────────────────────────────────────────────────────────

fn classify(mime: &str) -> AttachmentKind {
    match mime {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => AttachmentKind::Image,
        "video/mp4" | "video/webm" | "video/quicktime" | "video/ogg" => AttachmentKind::Video,
        _ => AttachmentKind::File,
    }
}

fn clean_filename(raw: &str) -> String {
    let decoded = percent_decode_str(raw).decode_utf8_lossy();
    let base = decoded.rsplit(['/', '\\']).next().unwrap_or("");
    let name: String = base.chars().filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c)).take(200).collect();
    let name = name.trim().trim_matches('.').to_string();
    if name.is_empty() {
        "arquivo".into()
    } else {
        name
    }
}

fn extension_of(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_default()
}

async fn upload(State(app): State<App>, Caller(me): Caller, Path(channel): Path<i64>, headers: HeaderMap, body: Body) -> ApiResult<Json<Attachment>> {
    require(&app, &me, channel, perm::ATTACH, true)?;
    if !app.storage.online() {
        return Err(fail(StatusCode::SERVICE_UNAVAILABLE, "storage_offline", "Storagebox fora do ar: envio de arquivos indisponível agora."));
    }
    let max = app.settings.max_upload;
    let too_big = || fail(StatusCode::PAYLOAD_TOO_LARGE, "too_large", format!("Arquivo maior que o limite de {} MB.", max / 1024 / 1024));
    if let Some(len) = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()) {
        if len > max {
            return Err(too_big());
        }
    }
    let name = clean_filename(headers.get("x-filename").and_then(|v| v.to_str().ok()).unwrap_or("arquivo"));
    let declared = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).and_then(|v| v.split(';').next()).map(|v| v.trim().to_ascii_lowercase());
    let mime = declared
        .filter(|m| !m.is_empty() && m != "application/octet-stream")
        .unwrap_or_else(|| mime_guess::from_path(&name).first_or_octet_stream().essence_str().to_string());
    let mut kind = classify(&mime);

    let mut token = [0u8; 8];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut token);
    let staging = app.storage.staging_file(&format!("up-{}.part", hex::encode(token)));
    let result = async {
        let mut file = tokio::fs::File::create(&staging).await.map_err(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "io", "Sem espaço no servidor."))?;
        let mut size: u64 = 0;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| bad("Envio interrompido."))?;
            size += chunk.len() as u64;
            if size > max {
                return Err(too_big());
            }
            file.write_all(&chunk).await.map_err(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "io", "Sem espaço no servidor."))?;
        }
        file.flush().await.map_err(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "io", "Sem espaço no servidor."))?;
        if size == 0 {
            return Err(bad("Arquivo vazio."));
        }
        Ok(size)
    }
    .await;
    let size = match result {
        Ok(s) => s,
        Err(e) => {
            let _ = tokio::fs::remove_file(&staging).await;
            return Err(e);
        }
    };

    // imagem: miniatura e dimensões (se não decodificar, vira arquivo comum)
    let mut thumb = None;
    let (mut width, mut height) = (None, None);
    if kind == AttachmentKind::Image {
        let path = staging.clone();
        match tokio::task::spawn_blocking(move || storage::make_thumbnail(&path)).await.ok().flatten() {
            Some((bytes, w, h)) => {
                thumb = Some(bytes);
                (width, height) = (Some(w), Some(h));
            }
            None => kind = AttachmentKind::File,
        }
    }

    let at = now_ms();
    let mut row = AttachmentRow {
        id: 0,
        channel,
        message: None,
        uploader: me.name.clone(),
        kind,
        name: name.clone(),
        mime: mime.clone(),
        size,
        width,
        height,
        path: String::new(),
        thumb: None,
        created_at: at,
    };
    row.id = app.db.insert_attachment(&row)?;
    row.path = Storage::attachment_rel(row.id, &extension_of(&name), at);
    let stored = async {
        app.storage.put(&staging, &row.path).await?;
        if let Some(bytes) = &thumb {
            let rel = Storage::attachment_rel(row.id, "thumb.jpg", at);
            app.storage.put_bytes(bytes, &rel).await?;
            row.thumb = Some(rel);
        }
        Ok::<_, std::io::Error>(())
    }
    .await;
    let _ = tokio::fs::remove_file(&staging).await;
    if let Err(e) = stored {
        warn!("envio de '{}' para o storagebox falhou: {e}", row.name);
        app.storage.delete(vec![row.path.clone()]).await;
        let _ = app.db.delete_attachment(row.id);
        return Err(fail(StatusCode::SERVICE_UNAVAILABLE, "storage_offline", "Não consegui gravar no storagebox. Tente de novo."));
    }
    app.db.set_attachment_files(row.id, &row.path, row.thumb.as_deref())?;
    info!("{} enviou '{}' ({:.1} MB) no canal {channel}", me.name, row.name, size as f64 / 1e6);
    Ok(Json(row.public()))
}

/// Pode ver o anexo: VIEW no canal e, se ainda não virou mensagem, só quem enviou.
fn can_view(app: &App, me: &Identity, row: &AttachmentRow) -> bool {
    if row.message.is_none() {
        return row.uploader == me.name;
    }
    app.hub.perms().can(&me.name, me.admin, row.channel, perm::VIEW)
}

#[derive(Deserialize)]
struct Signed {
    exp: Option<i64>,
    sig: Option<String>,
}

async fn attachment_row(app: &App, headers: &HeaderMap, id: i64, signed: &Signed) -> Result<AttachmentRow, Fail> {
    let row = app.db.get_attachment(id)?.ok_or_else(|| not_found("Arquivo não encontrado."))?;
    if let (Some(exp), Some(sig)) = (signed.exp, signed.sig.as_deref()) {
        if app.check_signature(id, exp, sig) {
            return Ok(row);
        }
    }
    let key = crate::app::caller_key(headers)?;
    let me = app.auth.resolve(&key).ok_or_else(|| fail(StatusCode::UNAUTHORIZED, "unauthorized", "Chave inválida ou revogada."))?;
    if !can_view(app, &me, &row) {
        return Err(not_found("Arquivo não encontrado."));
    }
    Ok(row)
}

async fn attachment_file(State(app): State<App>, headers: HeaderMap, Path(id): Path<i64>, Query(signed): Query<Signed>) -> Response {
    let row = match attachment_row(&app, &headers, id, &signed).await {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let inline = row.kind != AttachmentKind::File || files::inline_safe(&row.mime);
    files::serve(&app.storage.abs(&row.path), &headers, Served { mime: &row.mime, filename: &row.name, inline, cache: "private, max-age=31536000, immutable" }).await
}

async fn attachment_thumb(State(app): State<App>, headers: HeaderMap, Path(id): Path<i64>, Query(signed): Query<Signed>) -> Response {
    let row = match attachment_row(&app, &headers, id, &signed).await {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let Some(thumb) = &row.thumb else { return not_found("Sem miniatura.").into_response() };
    files::serve(&app.storage.abs(thumb), &headers, Served { mime: "image/jpeg", filename: "miniatura.jpg", inline: true, cache: "private, max-age=31536000, immutable" }).await
}

/// Link temporário (6 h) para quem não manda cabeçalho (o player de vídeo do desktop).
async fn attachment_link(State(app): State<App>, Caller(me): Caller, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    let row = app.db.get_attachment(id)?.ok_or_else(|| not_found("Arquivo não encontrado."))?;
    if !can_view(&app, &me, &row) {
        return Err(not_found("Arquivo não encontrado."));
    }
    let exp = now_ms() + LINK_TTL_MS;
    Ok(Json(json!({ "url": format!("/api/attachments/{id}/file?exp={exp}&sig={}", app.sign(id, exp)) })))
}

/// Capa do vídeo: quem enviou o vídeo manda um quadro (o servidor não tem ffmpeg).
async fn upload_thumb(State(app): State<App>, Caller(me): Caller, Path(id): Path<i64>, body: Body) -> ApiResult<Json<Attachment>> {
    let row = app.db.get_attachment(id)?.ok_or_else(|| not_found("Arquivo não encontrado."))?;
    if row.uploader != me.name || row.kind != AttachmentKind::Video {
        return Err(forbidden("Só quem enviou o vídeo define a capa."));
    }
    let bytes = axum::body::to_bytes(body, MAX_THUMB_BYTES).await.map_err(|_| bad("Capa grande demais (máximo 4 MB)."))?;
    let (jpeg, w, h) = tokio::task::spawn_blocking(move || storage::thumbnail_from_bytes(&bytes))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| bad("Capa inválida."))?;
    let rel = Storage::attachment_rel(id, "thumb.jpg", row.created_at);
    app.storage.put_bytes(&jpeg, &rel).await.map_err(|_| fail(StatusCode::SERVICE_UNAVAILABLE, "storage_offline", "Storagebox fora do ar."))?;
    app.db.set_attachment_thumb(id, &rel)?;
    // a capa tem o tamanho do vídeo: o chat reserva o espaço certo antes de carregar
    app.db.set_attachment_size(id, w, h)?;
    let fresh = app.db.get_attachment(id)?.ok_or_else(|| not_found("Arquivo não encontrado."))?;
    if let Some(mid) = fresh.message {
        if let Some(m) = app.db.get_message(mid)? {
            app.hub.broadcast_channel(m.channel, &ServerMsg::MessageUpdate { message: m });
        }
    }
    Ok(Json(fresh.public()))
}

// ── canais e permissões ────────────────────────────────────────────────────────
// O admin faz tudo. Quem tem o poder de criar canais cria e renomeia/apaga os que criou;
// permissões e ordem continuam só com o admin.

fn perms_changed(app: &App) -> Result<(), Fail> {
    app.hub.reload_perms(&app.db)?;
    app.hub.send_channels();
    let _ = app.sfu.send(SfuCmd::PermsChanged);
    Ok(())
}

#[derive(Deserialize)]
struct NewChannel {
    kind: ChannelKind,
    name: String,
}

/// Pode mexer no canal: o admin, ou quem o criou (e ainda tem o poder de criar canais).
fn can_manage_channel(app: &App, me: &Identity, id: i64) -> Result<(), Fail> {
    let perms = app.hub.perms();
    let ch = perms.channel(id).ok_or_else(|| not_found("Canal não encontrado."))?;
    if me.admin || (ch.created_by.as_deref() == Some(me.name.as_str()) && app.hub.can_power(&me.name, me.admin, power::CHANNELS)) {
        Ok(())
    } else {
        Err(forbidden("Só o administrador ou quem criou o canal pode mudar ele."))
    }
}

async fn create_channel(State(app): State<App>, Caller(me): Caller, Json(body): Json<NewChannel>) -> ApiResult<Json<Value>> {
    if !app.hub.can_power(&me.name, me.admin, power::CHANNELS) {
        return Err(forbidden("Você não tem permissão para criar canais."));
    }
    let name = clean_channel_name(&body.name)?;
    let id = app.db.create_channel(body.kind, &name, Some(&me.name))?;
    let position = app.db.list_channels()?.iter().find(|c| c.id == id).map(|c| c.position).unwrap_or(0);
    app.storage.log(JournalEvent::ChannelCreate { id, kind: body.kind, name: name.clone(), position, at: now_ms() });
    perms_changed(&app)?;
    info!("{} criou o canal '{name}'", me.name);
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
struct ChannelPatch {
    name: Option<String>,
    everyone: Option<u32>,
}

async fn update_channel(State(app): State<App>, Caller(me): Caller, Path(id): Path<i64>, Json(body): Json<ChannelPatch>) -> ApiResult<Json<Value>> {
    can_manage_channel(&app, &me, id)?;
    if body.everyone.is_some() && !me.admin {
        return Err(forbidden("Só o administrador muda as permissões."));
    }
    if let Some(name) = &body.name {
        let name = clean_channel_name(name)?;
        app.db.rename_channel(id, &name)?;
        app.storage.log(JournalEvent::ChannelRename { id, name, at: now_ms() });
    }
    if let Some(everyone) = body.everyone {
        app.db.set_everyone(id, everyone & perm::ALL)?;
    }
    perms_changed(&app)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Order {
    ids: Vec<i64>,
}

async fn reorder_channels(State(app): State<App>, Admin(_): Admin, Json(body): Json<Order>) -> ApiResult<Json<Value>> {
    app.db.reorder_channels(&body.ids)?;
    perms_changed(&app)?;
    Ok(Json(json!({ "ok": true })))
}

async fn delete_channel(State(app): State<App>, Caller(me): Caller, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    can_manage_channel(&app, &me, id)?;
    let files = app.db.delete_channel(id)?.ok_or_else(|| not_found("Canal não encontrado."))?;
    let n = files.len();
    app.storage.delete(files).await;
    app.storage.log(JournalEvent::ChannelDelete { id, at: now_ms() });
    perms_changed(&app)?;
    info!("{} apagou o canal {id} ({n} arquivos)", me.name);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct RuleBody {
    allow: u32,
    deny: u32,
}

async fn set_rule(State(app): State<App>, Admin(_): Admin, Path((id, person)): Path<(i64, String)>, Json(body): Json<RuleBody>) -> ApiResult<Json<Value>> {
    if app.hub.perms().channel(id).is_none() {
        return Err(not_found("Canal não encontrado."));
    }
    let person = clean_person(&person)?;
    let allow = body.allow & perm::ALL;
    let deny = body.deny & perm::ALL & !allow;
    if allow == 0 && deny == 0 {
        app.db.delete_rule(id, &person)?;
    } else {
        app.db.set_rule(id, &person, allow, deny)?;
    }
    perms_changed(&app)?;
    Ok(Json(json!({ "ok": true })))
}

async fn delete_rule(State(app): State<App>, Admin(_): Admin, Path((id, person)): Path<(i64, String)>) -> ApiResult<Json<Value>> {
    app.db.delete_rule(id, &person)?;
    perms_changed(&app)?;
    Ok(Json(json!({ "ok": true })))
}

// ── acessos (admin) ────────────────────────────────────────────────────────────

fn broadcast_people(app: &App) {
    let people = app.hub.people(&app.db, &app.auth.admin_names());
    app.hub.broadcast_all(&ServerMsg::People { people });
}

async fn admin_people(State(app): State<App>, Admin(_): Admin) -> ApiResult<Json<Vec<Value>>> {
    let tokens = app.db.list_tokens()?;
    let people = app.hub.people(&app.db, &app.auth.admin_names());
    Ok(Json(
        people
            .into_iter()
            .map(|p| {
                let own: Vec<Value> = tokens
                    .iter()
                    .filter(|t| t.name == p.name)
                    .map(|t| json!({ "id": t.id, "last4": t.last4, "created_at": t.created_at, "created_by": t.created_by, "last_used": t.last_used }))
                    .collect();
                let powers = app.hub.powers(&p.name, p.admin);
                json!({ "name": p.name, "display": p.display, "avatar": p.avatar, "admin": p.admin, "online": p.online, "fixed": app.auth.is_admin_name(&p.name), "powers": powers, "tokens": own })
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct NewToken {
    name: String,
}

/// O admin gera chave para qualquer nome (inclusive mais uma para quem já existe). Quem tem o
/// poder de criar logins só cria para um nome novo: ninguém vira outra pessoa por aqui.
async fn create_token(State(app): State<App>, Caller(me): Caller, Json(body): Json<NewToken>) -> ApiResult<Json<Value>> {
    let name = clean_person(&body.name)?;
    if !me.admin {
        if !app.hub.can_power(&me.name, me.admin, power::INVITE) {
            return Err(forbidden("Você não tem permissão para criar logins."));
        }
        let lower = name.to_lowercase();
        if app.db.name_taken(&name)? || app.auth.admin_names().iter().any(|a| a.to_lowercase() == lower) {
            return Err(fail(StatusCode::CONFLICT, "name_taken", "Esse nome já existe. Escolha outro."));
        }
    }
    let (id, token) = app.auth.create(&name, &me.name)?;
    info!("{} gerou o acesso #{id} para '{name}'", me.name);
    broadcast_people(&app);
    Ok(Json(json!({ "id": id, "name": name, "token": token })))
}

async fn revoke_token(State(app): State<App>, Admin(me): Admin, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    let name = app.auth.revoke(id)?.ok_or_else(|| not_found("Acesso não encontrado."))?;
    app.hub.close_token(id);
    info!("{} revogou o acesso #{id} de '{name}'", me.name);
    broadcast_people(&app);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct PowersBody {
    powers: u32,
}

async fn set_powers(State(app): State<App>, Admin(me): Admin, Path(name): Path<String>, Json(body): Json<PowersBody>) -> ApiResult<Json<Value>> {
    let name = clean_person(&name)?;
    if app.auth.is_admin_name(&name) {
        return Err(bad("O administrador já pode tudo."));
    }
    let powers = body.powers & power::ALL;
    app.db.set_powers(&name, powers)?;
    app.hub.reload_profiles(&app.db)?;
    app.hub.send_me(&name);
    info!("{} mudou os poderes de '{name}' para {powers:#06b}", me.name);
    Ok(Json(json!({ "ok": true, "powers": powers })))
}

/// Logins que eu criei (quem tem o poder de criar logins).
async fn list_invites(State(app): State<App>, Caller(me): Caller) -> ApiResult<Json<Vec<Value>>> {
    if !app.hub.can_power(&me.name, me.admin, power::INVITE) {
        return Err(forbidden("Você não tem permissão para criar logins."));
    }
    Ok(Json(
        app.db
            .tokens_created_by(&me.name)?
            .into_iter()
            .map(|t| json!({ "id": t.id, "name": t.name, "last4": t.last4, "created_at": t.created_at, "last_used": t.last_used }))
            .collect(),
    ))
}

async fn revoke_invite(State(app): State<App>, Caller(me): Caller, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    if app.db.token_creator(id)?.as_deref() != Some(me.name.as_str()) {
        return Err(not_found("Acesso não encontrado."));
    }
    let name = app.auth.revoke(id)?.ok_or_else(|| not_found("Acesso não encontrado."))?;
    app.hub.close_token(id);
    info!("{} revogou o acesso #{id} de '{name}' (que tinha criado)", me.name);
    broadcast_people(&app);
    Ok(Json(json!({ "ok": true })))
}

async fn delete_person(State(app): State<App>, Admin(me): Admin, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    if app.auth.is_admin_name(&name) {
        return Err(fail(StatusCode::CONFLICT, "fixed_token", "Esse acesso está fixo no .env do servidor; mude por lá."));
    }
    let revoked = app.auth.revoke_all(&name)?;
    app.db.delete_rules_of(&name)?;
    let photo = app.db.delete_profile(&name)?;
    app.storage.delete(photo.into_iter().collect()).await;
    app.hub.reload_profiles(&app.db)?;
    app.hub.close_person(&name);
    perms_changed(&app)?;
    broadcast_people(&app);
    info!("{} apagou '{name}' ({revoked} acessos)", me.name);
    Ok(Json(json!({ "ok": true, "revoked": revoked })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning() {
        assert_eq!(clean_text("  oi\r\ntudo\u{0007} bem  "), "oi\ntudo bem");
        assert_eq!(clean_filename("..%2F..%2Fetc%2Fpasswd"), "passwd");
        assert_eq!(clean_filename("C:\\fotos\\praia%20top.JPG"), "praia top.JPG");
        assert_eq!(clean_filename("..."), "arquivo");
        assert_eq!(extension_of("praia top.JPG"), "jpg");
        assert_eq!(extension_of("semextensao"), "");
        assert!(clean_person("ana:x").is_err());
        assert_eq!(clean_person("  Ana Clara ").unwrap(), "Ana Clara");
        assert_eq!(classify("image/png"), AttachmentKind::Image);
        assert_eq!(classify("text/html"), AttachmentKind::File);
        assert_eq!(clean_display("  Ana   Clara\u{0007} ").unwrap().as_deref(), Some("Ana Clara"));
        assert_eq!(clean_display("   ").unwrap(), None);
        assert!(clean_display(&"x".repeat(33)).is_err());
        assert!(icon_hash_ok("0123456789abcdef"));
        assert!(!icon_hash_ok("../../etc/passwd"));
        assert!(!icon_hash_ok("0123456789ABCDEF"));
    }
}
