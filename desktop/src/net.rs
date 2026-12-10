//! Rede do desktop: a mesma API do site (REST + WebSocket em concord.cutwise.site), com
//! `Authorization: Bearer <chave>`. O estado fica em `Store`, que a interface lê a cada quadro.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use concord_shared::{Activity, ApiError, Attachment, Channel, ClientMsg, Me, Message, Person, SearchPage, ServerMsg, VoiceMember};
use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMsg;

use crate::config::{self, Prefs};
use crate::media::voice::{self, Voice, VoiceCmd};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// sem chave: tela de entrar
    Login,
    /// verificando a chave / abrindo o WebSocket
    Connecting,
    Online,
    /// caiu: tentando de novo
    Offline,
}

#[derive(Default)]
pub struct Log {
    /// compartilhada com a interface: ler a cada quadro não copia as mensagens
    pub list: Arc<Vec<Message>>,
    pub loading: bool,
    pub complete: bool,
}

pub struct Toast {
    pub at: Instant,
    pub text: String,
    pub error: bool,
}

/// Busca num canal de texto (resultados à direita).
#[derive(Clone)]
pub struct Search {
    pub channel: i64,
    pub q: String,
    pub results: Vec<Message>,
    pub more: bool,
    pub loading: bool,
}

pub struct Store {
    pub phase: Phase,
    pub me: Option<Me>,
    pub login_error: Option<String>,
    pub channels: Vec<Channel>,
    pub people: Vec<Person>,
    pub voice: HashMap<i64, Vec<VoiceMember>>,
    /// canal → (última lida, última do canal)
    pub unread: HashMap<i64, (i64, i64)>,
    pub logs: HashMap<i64, Log>,
    pub current: Option<i64>,
    pub toasts: Vec<Toast>,
    pub version: String,
    /// versão nova do app publicada no servidor
    pub update: Option<String>,
    pub updating: Option<f32>,
    pub search: Option<Search>,
}

impl Store {
    fn new() -> Store {
        Store {
            phase: Phase::Login,
            me: None,
            login_error: None,
            channels: vec![],
            people: vec![],
            voice: HashMap::new(),
            unread: HashMap::new(),
            logs: HashMap::new(),
            current: None,
            toasts: vec![],
            version: String::new(),
            update: None,
            updating: None,
            search: None,
        }
    }

    pub fn person(&self, name: &str) -> Option<&Person> {
        self.people.iter().find(|p| p.name == name)
    }

    /// Poderes valendo (o admin tem todos).
    pub fn powers(&self) -> u32 {
        self.me.as_ref().map(|m| if m.admin { concord_shared::power::ALL } else { m.powers }).unwrap_or(0)
    }

    pub fn can(&self, power: u32) -> bool {
        concord_shared::power::has(self.powers(), power)
    }

    /// O admin, ou quem criou o canal e tem o poder de criar canais.
    pub fn can_manage(&self, c: &Channel) -> bool {
        let me = self.me.as_ref();
        me.is_some_and(|m| m.admin) || (c.created_by.as_deref() == me.map(|m| m.name.as_str()) && self.can(concord_shared::power::CHANNELS))
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toasts.push(Toast { at: Instant::now(), text: text.into(), error });
    }

    pub fn channel(&self, id: i64) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn has_unread(&self, id: i64) -> bool {
        self.unread.get(&id).is_some_and(|(r, l)| l > r)
    }

    fn upsert(&mut self, m: Message) {
        let mine = self.me.as_ref().is_some_and(|me| me.name == m.author);
        let u = self.unread.entry(m.channel).or_insert((0, 0));
        if m.id > u.1 {
            u.1 = m.id;
            if mine {
                u.0 = m.id;
            }
        }
        if let Some(log) = self.logs.get_mut(&m.channel) {
            let list = Arc::make_mut(&mut log.list);
            match list.iter().position(|o| o.id == m.id) {
                Some(i) => list[i] = m,
                None => {
                    list.push(m);
                    list.sort_by_key(|x| x.id);
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct Core {
    pub store: Arc<Mutex<Store>>,
    pub prefs: Arc<Mutex<Prefs>>,
    pub voice: Voice,
    pub server: String,
    pub ctx: egui::Context,
    http: reqwest::Client,
    rt: tokio::runtime::Handle,
    ws_out: mpsc::UnboundedSender<ClientMsg>,
    /// muda a cada entrar/sair: a conexão antiga percebe e para
    generation: Arc<AtomicUsize>,
    /// o jogo aberto agora (reenviado a cada conexão nova)
    pub activity: Arc<Mutex<Option<Activity>>>,
}

/// Arquivo em envio (a interface mostra o progresso).
pub struct Upload {
    pub name: String,
    pub size: u64,
    pub sent: Arc<AtomicU64>,
    pub result: Arc<Mutex<Option<Result<Attachment, String>>>>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct AdminPerson {
    pub name: String,
    #[serde(default)]
    pub display: Option<String>,
    pub admin: bool,
    pub online: bool,
    pub fixed: bool,
    #[serde(default)]
    pub powers: u32,
    pub tokens: Vec<AdminToken>,
}

/// Login criado por quem tem o poder de criar logins.
#[derive(Deserialize, Clone, Debug)]
pub struct Invite {
    pub id: i64,
    pub name: String,
    pub last4: String,
    pub last_used: Option<i64>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct AdminToken {
    pub id: i64,
    pub last4: String,
    pub created_at: i64,
    pub created_by: String,
    pub last_used: Option<i64>,
}

impl Core {
    pub fn start(rt: tokio::runtime::Handle, ctx: egui::Context) -> Core {
        let store = Arc::new(Mutex::new(Store::new()));
        let prefs = Arc::new(Mutex::new(config::load()));
        let (ws_out, ws_rx) = mpsc::unbounded_channel();
        let toast_store = store.clone();
        let toast_ctx = ctx.clone();
        let toast: voice::Toast = Arc::new(move |text, error| {
            toast_store.lock().unwrap().toast(text, error);
            toast_ctx.request_repaint();
        });
        let voice = voice::start(ws_out.clone(), prefs.clone(), ctx.clone(), toast);
        let http = reqwest::Client::builder()
            .user_agent(concat!("Concord-Desktop/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("cliente HTTP");
        let core = Core { store, prefs, voice, server: config::server(), ctx, http, rt, ws_out, generation: Arc::new(AtomicUsize::new(0)), activity: Arc::default() };
        let c = core.clone();
        core.rt.spawn(async move { c.socket_loop(ws_rx).await });
        let key = core.prefs.lock().unwrap().key.clone();
        if !key.is_empty() {
            core.login(key);
        }
        core
    }

    pub fn key(&self) -> String {
        self.prefs.lock().unwrap().key.clone()
    }

    pub fn update_prefs(&self, f: impl FnOnce(&mut Prefs), devices: bool) {
        let snapshot = {
            let mut p = self.prefs.lock().unwrap();
            f(&mut p);
            p.clone()
        };
        config::save(&snapshot);
        self.voice.send(VoiceCmd::PrefsChanged { devices });
    }

    pub fn toast(&self, text: impl Into<String>, error: bool) {
        self.store.lock().unwrap().toast(text, error);
        self.ctx.request_repaint();
    }

    pub fn send_ws(&self, m: ClientMsg) {
        let _ = self.ws_out.send(m);
    }

    pub fn spawn<F>(&self, f: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.rt.spawn(f);
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.server, path)
    }

    async fn call<T: DeserializeOwned>(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<T, String> {
        let mut req = self.http.request(method, self.url(path)).bearer_auth(self.key()).timeout(Duration::from_secs(30));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.map_err(|_| "Sem conexão com o servidor.".to_string())?;
        let status = res.status();
        let bytes = res.bytes().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            let err: Option<ApiError> = serde_json::from_slice(&bytes).ok();
            return Err(err.map(|e| e.message).unwrap_or_else(|| format!("Erro {status}")));
        }
        let data = if bytes.is_empty() { b"null".as_slice() } else { &bytes };
        serde_json::from_slice(data).map_err(|e| e.to_string())
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        self.call(reqwest::Method::GET, path, None).await
    }
    pub async fn post<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T, String> {
        self.call(reqwest::Method::POST, path, Some(body)).await
    }
    pub async fn patch<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T, String> {
        self.call(reqwest::Method::PATCH, path, Some(body)).await
    }
    pub async fn put<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T, String> {
        self.call(reqwest::Method::PUT, path, Some(body)).await
    }
    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        self.call(reqwest::Method::DELETE, path, None).await
    }

    /// Faz uma chamada em segundo plano; erro vira aviso na tela.
    pub fn act(&self, method: &'static str, path: String, body: Option<Value>) {
        let c = self.clone();
        self.spawn(async move {
            let m = match method {
                "POST" => reqwest::Method::POST,
                "PATCH" => reqwest::Method::PATCH,
                "PUT" => reqwest::Method::PUT,
                "DELETE" => reqwest::Method::DELETE,
                _ => reqwest::Method::GET,
            };
            if let Err(e) = c.call::<Value>(m, &path, body).await {
                c.toast(e, true);
            }
        });
    }

    /// Baixa de outro site (sem a chave do Concord).
    pub async fn get_external(&self, url: &str) -> Result<Vec<u8>, String> {
        let res = self.http.get(url).timeout(Duration::from_secs(60)).send().await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Erro {}", res.status()));
        }
        res.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
    }

    pub async fn bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let res = self.http.get(self.url(path)).bearer_auth(self.key()).send().await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Erro {}", res.status()));
        }
        res.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
    }

    // ── entrar / sair ──────────────────────────────────────────────────────────

    pub fn login(&self, key: String) {
        {
            let mut s = self.store.lock().unwrap();
            s.phase = Phase::Connecting;
            s.login_error = None;
        }
        let c = self.clone();
        self.spawn(async move {
            let res = c.http.get(c.url("/api/me")).bearer_auth(key.trim()).timeout(Duration::from_secs(15)).send().await;
            match res {
                Ok(r) if r.status().is_success() => {
                    let me: Option<Me> = r.json().await.ok();
                    c.update_prefs(|p| p.key = key.trim().to_string(), false);
                    let mut s = c.store.lock().unwrap();
                    s.me = me;
                    drop(s);
                    c.generation.fetch_add(1, Ordering::SeqCst);
                    c.check_update();
                }
                Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                    c.update_prefs(|p| p.key.clear(), false);
                    let mut s = c.store.lock().unwrap();
                    s.phase = Phase::Login;
                    s.login_error = Some("Chave inválida ou revogada.".into());
                }
                _ => {
                    // sem internet: tenta de novo daqui a pouco (a chave continua salva)
                    let mut s = c.store.lock().unwrap();
                    if c.key().is_empty() {
                        s.phase = Phase::Login;
                        s.login_error = Some("Sem conexão com o servidor.".into());
                    } else {
                        s.phase = Phase::Offline;
                        drop(s);
                        let c2 = c.clone();
                        let k = key.clone();
                        c.spawn(async move {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            if c2.store.lock().unwrap().phase == Phase::Offline {
                                c2.login(k);
                            }
                        });
                    }
                }
            }
            c.ctx.request_repaint();
        });
    }

    pub fn logout(&self) {
        self.voice.send(VoiceCmd::Leave);
        self.update_prefs(|p| p.key.clear(), false);
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut s = self.store.lock().unwrap();
        *s = Store::new();
        drop(s);
        self.ctx.request_repaint();
    }

    /// Uma conexão WebSocket por vez; reconecta sozinha; para quando a pessoa sai.
    async fn socket_loop(&self, mut out: mpsc::UnboundedReceiver<ClientMsg>) {
        let mut retry = 0u32;
        loop {
            let gen = self.generation.load(Ordering::SeqCst);
            let ready = { self.store.lock().unwrap().me.is_some() } && !self.key().is_empty();
            if !ready {
                while out.try_recv().is_ok() {}
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
            let url = self.server.replacen("http", "ws", 1) + "/api/ws";
            let mut req = match url.into_client_request() {
                Ok(r) => r,
                Err(_) => return,
            };
            if let Ok(v) = format!("Bearer {}", self.key()).parse() {
                req.headers_mut().insert("authorization", v);
            }
            match tokio_tungstenite::connect_async(req).await {
                Ok((ws, _)) => {
                    retry = 0;
                    let (mut sink, mut stream) = ws.split();
                    let mut ping = tokio::time::interval(Duration::from_secs(25));
                    loop {
                        if self.generation.load(Ordering::SeqCst) != gen {
                            let _ = sink.close().await;
                            break;
                        }
                        tokio::select! {
                            m = stream.next() => match m {
                                Some(Ok(WsMsg::Text(t))) => {
                                    if let Ok(msg) = serde_json::from_str::<ServerMsg>(t.as_str()) {
                                        if self.dispatch(msg) { break; }
                                    }
                                }
                                Some(Ok(WsMsg::Close(_))) | None | Some(Err(_)) => break,
                                _ => {}
                            },
                            m = out.recv() => match m {
                                Some(m) => {
                                    let text = serde_json::to_string(&m).unwrap_or_default();
                                    if sink.send(WsMsg::Text(text.into())).await.is_err() { break; }
                                }
                                None => return,
                            },
                            _ = ping.tick() => {
                                let _ = sink.send(WsMsg::Text(r#"{"t":"ping"}"#.into())).await;
                            }
                            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                        }
                    }
                }
                Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status() == 401 => {
                    self.toast("Sua chave foi revogada.", true);
                    self.logout();
                    continue;
                }
                Err(_) => {}
            }
            // caiu
            self.voice.send(VoiceCmd::SocketLost);
            {
                let mut s = self.store.lock().unwrap();
                if s.me.is_some() {
                    s.phase = Phase::Offline;
                }
            }
            self.ctx.request_repaint();
            if self.generation.load(Ordering::SeqCst) != gen {
                continue;
            }
            retry = (retry + 1).min(6);
            tokio::time::sleep(Duration::from_millis(500 * 2u64.pow(retry))).await;
        }
    }

    /// Aplica um aviso do servidor. Devolve true se a conexão deve fechar.
    fn dispatch(&self, msg: ServerMsg) -> bool {
        let mut close = false;
        {
            let mut s = self.store.lock().unwrap();
            match msg {
                ServerMsg::Ready { me, channels, people, voice, unread, version } => {
                    self.voice.send(VoiceCmd::Me(me.name.clone()));
                    s.me = Some(me);
                    crate::ui::faces::sync(&people);
                    s.people = people;
                    // o servidor esquece o jogo quando a conexão cai: avisa de novo
                    if let Some(a) = self.activity.lock().unwrap().clone() {
                        self.send_ws(ClientMsg::Activity { activity: Some(a) });
                    }
                    s.voice = voice.into_iter().map(|v| (v.channel, v.members)).collect();
                    s.unread = unread.into_iter().map(|u| (u.channel, (u.last_read, u.last_message))).collect();
                    s.logs.clear();
                    if s.current.is_none_or(|c| !channels.iter().any(|x| x.id == c)) {
                        s.current = channels.iter().find(|c| c.kind == concord_shared::ChannelKind::Text).or(channels.first()).map(|c| c.id);
                    }
                    s.channels = channels;
                    s.version = version;
                    s.phase = Phase::Online;
                    self.voice.send(VoiceCmd::Ready);
                }
                ServerMsg::Channels { channels } => {
                    if s.current.is_some_and(|c| !channels.iter().any(|x| x.id == c)) {
                        s.current = channels.iter().find(|c| c.kind == concord_shared::ChannelKind::Text).map(|c| c.id);
                    }
                    s.channels = channels;
                }
                ServerMsg::People { people } => {
                    crate::ui::faces::sync(&people);
                    s.people = people;
                }
                ServerMsg::Presence { name, online } => {
                    if let Some(p) = s.people.iter_mut().find(|p| p.name == name) {
                        p.online = online;
                        if !online {
                            p.activity = None;
                        }
                    }
                }
                ServerMsg::Me { me } => s.me = Some(me),
                ServerMsg::Activity { name, activity } => {
                    // o "tocando" do bot marca quando o som da música começou
                    crate::music::bot_activity(&name, activity.as_ref().map(|a| a.name.as_str()));
                    if let Some(p) = s.people.iter_mut().find(|p| p.name == name) {
                        p.activity = activity;
                    }
                }
                ServerMsg::VoiceMove { channel, by } => {
                    s.toast(format!("{} levou você para outro canal de voz.", crate::ui::faces::shown(&by)), false);
                    self.voice.send(VoiceCmd::Join(channel));
                }
                ServerMsg::MessageCreate { message } => {
                    let ch = message.channel;
                    s.upsert(message);
                    if s.current == Some(ch) {
                        drop(s);
                        self.mark_read(ch);
                        self.ctx.request_repaint();
                        return false;
                    }
                }
                ServerMsg::MessageUpdate { message } => s.upsert(message),
                ServerMsg::MessageDelete { channel, id } => {
                    if let Some(l) = s.logs.get_mut(&channel) {
                        Arc::make_mut(&mut l.list).retain(|m| m.id != id);
                    }
                }
                ServerMsg::Voice { channel, members } => {
                    self.voice.send(VoiceCmd::Members { channel, members: members.clone() });
                    if members.is_empty() {
                        s.voice.remove(&channel);
                    } else {
                        s.voice.insert(channel, members);
                    }
                }
                ServerMsg::VoiceJoined { channel } => self.voice.send(VoiceCmd::Joined(channel)),
                ServerMsg::VoiceLeft { reason } => self.voice.send(VoiceCmd::Left(reason)),
                ServerMsg::ScreenStopped { reason } => self.voice.send(VoiceCmd::ScreenStopped(reason)),
                ServerMsg::RtcOffer { sdp, tracks } => self.voice.send(VoiceCmd::Offer { sdp, tracks }),
                ServerMsg::Error { message, .. } => s.toast(message, true),
                ServerMsg::Revoked => {
                    s.toast("Sua chave foi revogada.", true);
                    close = true;
                }
                ServerMsg::Pong => {}
            }
        }
        if close {
            self.logout();
        }
        self.ctx.request_repaint();
        close
    }

    // ── mensagens ──────────────────────────────────────────────────────────────

    pub fn select(&self, channel: i64) {
        let needs = {
            let mut s = self.store.lock().unwrap();
            s.current = Some(channel);
            !s.logs.contains_key(&channel)
        };
        if needs {
            self.load_older(channel);
        }
        self.mark_read(channel);
    }

    pub fn load_older(&self, channel: i64) {
        let before = {
            let mut s = self.store.lock().unwrap();
            let log = s.logs.entry(channel).or_default();
            if log.loading || log.complete {
                return;
            }
            log.loading = true;
            log.list.first().map(|m| m.id)
        };
        let c = self.clone();
        self.spawn(async move {
            let path = match before {
                Some(b) => format!("/api/channels/{channel}/messages?limit=50&before={b}"),
                None => format!("/api/channels/{channel}/messages?limit=50"),
            };
            let res: Result<Vec<Message>, String> = c.get(&path).await;
            let mut s = c.store.lock().unwrap();
            let log = s.logs.entry(channel).or_default();
            log.loading = false;
            match res {
                Ok(page) => {
                    log.complete = page.len() < 50;
                    // página antiga + o que já estava carregado (mensagens novas que chegaram)
                    let mut merged = page;
                    merged.extend(log.list.iter().cloned());
                    merged.sort_by_key(|m| m.id);
                    merged.dedup_by_key(|m| m.id);
                    log.list = Arc::new(merged);
                }
                Err(e) => s.toast(e, true),
            }
            drop(s);
            c.ctx.request_repaint();
        });
    }

    pub fn mark_read(&self, channel: i64) {
        let last = {
            let mut s = self.store.lock().unwrap();
            match s.unread.get_mut(&channel) {
                Some(u) if u.1 > u.0 => {
                    u.0 = u.1;
                    u.1
                }
                _ => return,
            }
        };
        self.act("POST", format!("/api/channels/{channel}/read"), Some(json!({ "id": last })));
    }

    pub fn send_message(&self, channel: i64, content: String, uploads: Vec<Arc<Upload>>) {
        let c = self.clone();
        self.spawn(async move {
            // espera os envios terminarem
            let mut ids = vec![];
            for u in &uploads {
                loop {
                    let r = u.result.lock().unwrap().clone();
                    match r {
                        Some(Ok(a)) => {
                            ids.push(a.id);
                            break;
                        }
                        Some(Err(_)) => break,
                        None => tokio::time::sleep(Duration::from_millis(100)).await,
                    }
                }
            }
            if content.trim().is_empty() && ids.is_empty() {
                return;
            }
            if let Err(e) = c.post::<Message>(&format!("/api/channels/{channel}/messages"), json!({ "content": content, "attachments": ids })).await {
                c.toast(e, true);
            }
        });
    }

    /// Envia um arquivo do disco para o storagebox (via servidor), com progresso.
    pub fn upload_file(&self, channel: i64, path: PathBuf) -> Option<Arc<Upload>> {
        let meta = std::fs::metadata(&path).ok()?;
        let name = path.file_name()?.to_string_lossy().into_owned();
        let up = Arc::new(Upload { name: name.clone(), size: meta.len(), sent: Arc::default(), result: Arc::default() });
        let (c, u) = (self.clone(), up.clone());
        self.spawn(async move {
            let res = async {
                let file = tokio::fs::File::open(&path).await.map_err(|e| e.to_string())?;
                let sent = u.sent.clone();
                let ctx = c.ctx.clone();
                let stream = tokio_util_stream(file, move |n| {
                    sent.fetch_add(n as u64, Ordering::Relaxed);
                    ctx.request_repaint();
                });
                let mime = mime_of(&name);
                let r = c
                    .http
                    .post(c.url(&format!("/api/channels/{channel}/attachments")))
                    .bearer_auth(c.key())
                    .header("x-filename", encode_name(&name))
                    .header("content-type", mime)
                    .header("content-length", meta.len())
                    .body(reqwest::Body::wrap_stream(stream))
                    .send()
                    .await
                    .map_err(|_| "Envio interrompido.".to_string())?;
                let status = r.status();
                let bytes = r.bytes().await.map_err(|e| e.to_string())?;
                if !status.is_success() {
                    let err: Option<ApiError> = serde_json::from_slice(&bytes).ok();
                    return Err(err.map(|e| e.message).unwrap_or_else(|| format!("Erro {status}")));
                }
                let att: Attachment = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                // vídeo: capa a partir do primeiro segundo (o servidor não tem ffmpeg)
                if att.kind == concord_shared::AttachmentKind::Video {
                    if let Some(jpeg) = crate::media::poster::poster(&path) {
                        let _ = c
                            .http
                            .post(c.url(&format!("/api/attachments/{}/thumb", att.id)))
                            .bearer_auth(c.key())
                            .header("content-type", "image/jpeg")
                            .body(jpeg)
                            .send()
                            .await;
                    }
                }
                Ok(att)
            }
            .await;
            if let Err(e) = &res {
                c.toast(format!("{}: {e}", u.name), true);
            }
            *u.result.lock().unwrap() = Some(res);
            c.ctx.request_repaint();
        });
        Some(up)
    }

    /// Envia bytes (imagem colada da área de transferência).
    pub fn upload_bytes(&self, channel: i64, name: String, bytes: Vec<u8>) -> Arc<Upload> {
        let up = Arc::new(Upload { name: name.clone(), size: bytes.len() as u64, sent: Arc::default(), result: Arc::default() });
        let (c, u) = (self.clone(), up.clone());
        self.spawn(async move {
            let res = async {
                let len = bytes.len() as u64;
                let r = c
                    .http
                    .post(c.url(&format!("/api/channels/{channel}/attachments")))
                    .bearer_auth(c.key())
                    .header("x-filename", encode_name(&name))
                    .header("content-type", mime_of(&name))
                    .body(bytes)
                    .send()
                    .await
                    .map_err(|_| "Envio interrompido.".to_string())?;
                u.sent.store(len, Ordering::Relaxed);
                let status = r.status();
                let body = r.bytes().await.map_err(|e| e.to_string())?;
                if !status.is_success() {
                    let err: Option<ApiError> = serde_json::from_slice(&body).ok();
                    return Err(err.map(|e| e.message).unwrap_or_else(|| format!("Erro {status}")));
                }
                serde_json::from_slice::<Attachment>(&body).map_err(|e| e.to_string())
            }
            .await;
            if let Err(e) = &res {
                c.toast(format!("{}: {e}", u.name), true);
            }
            *u.result.lock().unwrap() = Some(res);
            c.ctx.request_repaint();
        });
        up
    }

    /// Baixa um anexo para um arquivo escolhido pela pessoa.
    pub fn download(&self, a: Attachment, target: PathBuf) {
        let c = self.clone();
        self.spawn(async move {
            let res = async {
                let mut r = c.http.get(c.url(&format!("/api/attachments/{}/file", a.id))).bearer_auth(c.key()).send().await.map_err(|e| e.to_string())?;
                if !r.status().is_success() {
                    return Err(format!("Erro {}", r.status()));
                }
                let tmp = target.with_extension("part");
                let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
                use tokio::io::AsyncWriteExt;
                while let Some(chunk) = r.chunk().await.map_err(|e| e.to_string())? {
                    f.write_all(&chunk).await.map_err(|e| e.to_string())?;
                }
                f.flush().await.map_err(|e| e.to_string())?;
                drop(f);
                tokio::fs::rename(&tmp, &target).await.map_err(|e| e.to_string())?;
                Ok::<_, String>(())
            }
            .await;
            match res {
                Ok(()) => c.toast(format!("Salvo: {}", target.display()), false),
                Err(e) => c.toast(format!("Download falhou: {e}"), true),
            }
        });
    }

    /// Abre um vídeo no player: link temporário assinado (6 h), sem expor a chave.
    pub fn play_video(&self, a: Attachment) {
        let c = self.clone();
        self.spawn(async move {
            match c.get::<Value>(&format!("/api/attachments/{}/link", a.id)).await {
                Ok(v) => {
                    if let Some(url) = v.get("url").and_then(|u| u.as_str()) {
                        let _ = open::that(c.url(url));
                    }
                }
                Err(e) => c.toast(e, true),
            }
        });
    }

    // ── busca, perfil, convites ────────────────────────────────────────────────

    /// Busca no canal. `more`: continua de onde parou (resultados mais antigos).
    pub fn search(&self, channel: i64, q: String, more: bool) {
        let q = q.trim().to_string();
        let before = {
            let mut s = self.store.lock().unwrap();
            if q.is_empty() {
                s.search = None;
                return;
            }
            let prev = s.search.take().filter(|x| more && x.channel == channel && x.q == q);
            let before = prev.as_ref().and_then(|x| x.results.last().map(|m| m.id));
            s.search = Some(Search { channel, q: q.clone(), results: prev.map(|x| x.results).unwrap_or_default(), more: false, loading: true });
            before
        };
        let c = self.clone();
        self.spawn(async move {
            let mut path = format!("/api/channels/{channel}/search?q={}", crate::ui::faces::encode(&q));
            if let Some(b) = before {
                path.push_str(&format!("&before={b}"));
            }
            let res: Result<SearchPage, String> = c.get(&path).await;
            let mut s = c.store.lock().unwrap();
            match (&mut s.search, res) {
                (Some(x), Ok(page)) if x.channel == channel && x.q == q => {
                    x.results.extend(page.messages);
                    x.more = page.more;
                    x.loading = false;
                }
                (Some(x), Err(e)) if x.channel == channel && x.q == q => {
                    x.loading = false;
                    s.toast(e, true);
                }
                _ => {}
            }
            drop(s);
            c.ctx.request_repaint();
        });
    }

    pub fn set_display(&self, display: String) {
        let c = self.clone();
        self.spawn(async move {
            match c.patch::<Value>("/api/me", json!({ "display": display.trim() })).await {
                Ok(_) => c.toast("Nome salvo", false),
                Err(e) => c.toast(e, true),
            }
        });
    }

    /// Foto de perfil nova (o servidor recorta e reduz).
    pub fn upload_avatar(&self, path: PathBuf) {
        let c = self.clone();
        self.spawn(async move {
            let res = async {
                let bytes = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let r = c.http.put(c.url("/api/me/avatar")).bearer_auth(c.key()).header("content-type", mime_of(&name)).body(bytes).send().await.map_err(|_| "Sem conexão com o servidor.".to_string())?;
                if r.status().is_success() {
                    return Ok(());
                }
                let status = r.status();
                let err: Option<ApiError> = r.json().await.ok();
                Err(err.map(|e| e.message).unwrap_or_else(|| format!("Erro {status}")))
            }
            .await;
            match res {
                Ok(()) => c.toast("Foto trocada", false),
                Err(e) => c.toast(e, true),
            }
        });
    }

    /// Avisa o servidor do jogo aberto agora (None = nenhum).
    pub fn set_activity(&self, activity: Option<Activity>) {
        *self.activity.lock().unwrap() = activity.clone();
        self.send_ws(ClientMsg::Activity { activity });
    }

    /// Envia o ícone do jogo (PNG) se o servidor ainda não tem. Devolve o hash.
    pub async fn upload_game_icon(&self, png: Vec<u8>) -> Option<String> {
        use sha2::Digest;
        let hash: String = sha2::Sha256::digest(&png)[..8].iter().map(|b| format!("{b:02x}")).collect();
        let r = self.http.put(self.url(&format!("/api/games/icons/{hash}"))).bearer_auth(self.key()).header("content-type", "image/png").body(png).send().await.ok()?;
        r.status().is_success().then_some(hash)
    }

    // ── atualização automática ─────────────────────────────────────────────────

    pub fn check_update(&self) {
        if cfg!(debug_assertions) {
            return;
        }
        let c = self.clone();
        self.spawn(async move {
            if let Ok(latest) = crate::update::latest(&c.http).await {
                if let Some(v) = latest.version {
                    if crate::update::newer(&v, env!("CARGO_PKG_VERSION")) {
                        c.store.lock().unwrap().update = Some(v);
                        c.ctx.request_repaint();
                    }
                }
            }
        });
    }

    pub fn install_update(&self) {
        let c = self.clone();
        self.spawn(async move {
            c.store.lock().unwrap().updating = Some(0.0);
            let progress = {
                let c = c.clone();
                move |f: f32| {
                    c.store.lock().unwrap().updating = Some(f);
                    c.ctx.request_repaint();
                }
            };
            let result = match crate::update::latest(&c.http).await {
                Ok(crate::update::StoreLatest { download: Some(url), sha256: Some(sha), .. }) => {
                    crate::update::install(&c.http, &url, &sha, progress).await
                }
                Ok(_) => Err("nenhuma versão publicada na loja".to_string()),
                Err(e) => Err(e),
            };
            match result {
                Ok(exe) => {
                    crate::music::before_exit();
                    let _ = std::process::Command::new(exe).arg(crate::update::AFTER_UPDATE).spawn();
                    #[cfg(windows)]
                    crate::tray::remove_icon();
                    std::process::exit(0);
                }
                Err(e) => {
                    c.store.lock().unwrap().updating = None;
                    c.toast(format!("Não consegui atualizar: {e}"), true);
                }
            }
        });
    }
}

/// Lê o arquivo em pedaços de 256 KB contando o que já foi enviado.
fn tokio_util_stream(
    file: tokio::fs::File,
    on_chunk: impl Fn(usize) + Send + Sync + 'static,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static {
    use tokio::io::AsyncReadExt;
    let on_chunk = Arc::new(on_chunk);
    futures_util::stream::unfold(file, move |mut file| {
        let on_chunk = on_chunk.clone();
        async move {
            let mut buf = vec![0u8; 256 * 1024];
            match file.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    on_chunk(n);
                    Some((Ok(buf), file))
                }
                Err(e) => Some((Err(e), file)),
            }
        }
    })
}

fn encode_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~ ".contains(&b) {
            out.push(if b == b' ' { '+' } else { b as char });
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out.replace('+', "%20")
}

pub fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}
