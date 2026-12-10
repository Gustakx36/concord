//! Música no Concord pelo Escutify (só no app do Windows).
//!
//! - Busca, fila, acessos e quem transmite ficam no Escutify (`/api/concord/*`): cada pedido
//!   leva a chave do Escutify da conta do Concord e a chave do Concord da pessoa
//!   (`X-Concord-Key`), que o Escutify confere no Concord. A API do Concord não muda.
//! - O bot é um usuário normal do Concord que entra na call. Quem transmite é o app de uma das
//!   pessoas na call (o anfitrião, `bot.rs`): ele repassa o Opus do Escutify, sem reconverter.
//!   Se esse app sair, outro app na mesma call assume e continua do mesmo ponto.
//! - Ouvir é como ouvir qualquer pessoa na call (volume e "silenciar só para mim" de sempre).

pub mod bot;
pub mod webm;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::media::voice::{Status, VoiceCmd};
use crate::net::{Core, Phase};

const SERVER: &str = "https://escutify.cutwise.site";
/// Chave do Escutify da conta "Concord" (vai embutida no app, como o dono pediu).
const KEY: &str = "esc_83tcPbwB3WxwXoENulGUJXYJd_Lmq7rg";

/// Endereço do Escutify. Build de desenvolvimento aceita ESCUTIFY_SERVER.
pub fn server() -> String {
    if cfg!(debug_assertions) {
        if let Ok(s) = std::env::var("ESCUTIFY_SERVER") {
            return s.trim_end_matches('/').to_string();
        }
    }
    SERVER.to_string()
}

pub fn key() -> String {
    if cfg!(debug_assertions) {
        if let Ok(k) = std::env::var("ESCUTIFY_KEY") {
            return k;
        }
    }
    KEY.to_string()
}

// ── o que o Escutify manda ───────────────────────────────────────────────────────

#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Track {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub image_small: Option<String>,
}

impl Track {
    pub fn artist(&self) -> &str {
        self.artist.as_deref().unwrap_or("")
    }

    /// Para o "jogando" do bot e avisos: "Música — Artista".
    pub fn label(&self) -> String {
        match self.artist() {
            "" => self.title.clone(),
            a => format!("{} — {a}", self.title),
        }
    }

    /// O "tocando" do bot no Concord para esta música, igual ao que o servidor guarda.
    pub fn activity_name(&self) -> String {
        let name = format!("♪ {}", self.label());
        name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(80).collect::<String>().trim_end().to_string()
    }
}

#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
pub struct MeInfo {
    pub name: String,
    /// "listener" | "dj" | "admin"
    pub role: String,
    #[serde(default)]
    pub concord_admin: bool,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct BotInfo {
    pub name: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct HostInfo {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub entry: i64,
    pub track: Track,
    pub by: String,
    #[serde(default)]
    pub at: i64,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Current {
    pub entry: i64,
    pub track: Track,
    pub by: String,
    pub position_ms: u64,
    pub paused: bool,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct PlayError {
    pub text: String,
    #[serde(default)]
    pub title: Option<String>,
    pub at: i64,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
pub struct State {
    pub rev: i64,
    pub me: MeInfo,
    pub bot: Option<BotInfo>,
    pub channel: Option<i64>,
    pub host: Option<HostInfo>,
    pub current: Option<Current>,
    #[serde(default)]
    pub queue: Vec<Entry>,
    #[serde(default)]
    pub error: Option<PlayError>,
}

impl State {
    pub fn can_dj(&self) -> bool {
        matches!(self.me.role.as_str(), "dj" | "admin")
    }
    pub fn is_admin(&self) -> bool {
        self.me.role == "admin"
    }
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Role {
    pub name: String,
    pub role: String,
}

#[derive(Deserialize)]
struct ClaimReply {
    id: String,
    session: String,
    bot: ClaimBot,
}

#[derive(Deserialize)]
struct ClaimBot {
    name: String,
    key: String,
}

// ── o que a interface lê ─────────────────────────────────────────────────────────

#[derive(Default)]
pub struct SearchBox {
    /// o que foi buscado
    pub q: String,
    pub results: Vec<Track>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct MusicUi {
    pub state: Option<State>,
    /// quando o estado chegou (a posição da música anda a partir daqui)
    pub at: Option<Instant>,
    /// o Escutify não respondeu
    pub problem: Option<String>,
    pub search: SearchBox,
    /// papéis dados (só o admin vê)
    pub roles: Option<Vec<Role>>,
    /// criando o bot (admin do Concord)
    pub setting_up: bool,
    /// último erro de música já avisado
    seen_error: i64,
}

impl MusicUi {
    /// Posição da música agora. `bot_activity`: o "tocando" do bot no Concord agora.
    ///
    /// O tempo só anda depois que o som saiu: o app que transmite só põe o "tocando" quando
    /// manda o primeiro pedaço de áudio (antes disso a música está baixando ou o bot ainda está
    /// entrando na call). Conta a partir do que veio por último: o estado ou o começo do som.
    pub fn position_ms(&self, bot_activity: Option<&str>) -> u64 {
        let Some(st) = &self.state else { return 0 };
        let Some(c) = &st.current else { return 0 };
        let mut pos = c.position_ms;
        let name = c.track.activity_name();
        if !c.paused && st.host.is_some() && bot_activity == Some(name.as_str()) {
            let sounded = LIVE.lock().unwrap().as_ref().filter(|(n, _)| *n == name).map(|(_, t)| *t);
            let from = match (self.at, sounded) {
                (Some(a), Some(s)) => Some(a.max(s)),
                (a, s) => a.or(s),
            };
            pos += from.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0);
        }
        match c.track.duration_ms {
            Some(d) if d > 0 => pos.min(d),
            _ => pos,
        }
    }
}

/// Último "tocando" do bot que chegou do Concord e quando chegou (é quando o som começou).
static LIVE: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// O Concord avisou o "jogando" de alguém (chamado pela conexão da pessoa).
pub fn bot_activity(person: &str, activity: Option<&str>) {
    if let Some(a) = activity.filter(|_| is_bot(person)) {
        *LIVE.lock().unwrap() = Some((a.to_string(), Instant::now()));
    }
}

/// Nome do bot no Concord (para as telas mostrarem a nota musical no lugar do "jogando").
static BOT: RwLock<Option<String>> = RwLock::new(None);

pub fn is_bot(name: &str) -> bool {
    BOT.read().unwrap().as_deref() == Some(name)
}

pub fn bot_name() -> Option<String> {
    BOT.read().unwrap().clone()
}

// ── cliente ──────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct Music(Arc<Inner>);

struct Inner {
    core: Core,
    http: reqwest::Client,
    ui: Mutex<MusicUi>,
    host: Mutex<Option<bot::Host>>,
    /// acabei de pôr a primeira música: assumo a transmissão sem esperar os outros
    eager: Mutex<Option<Instant>>,
    claiming: AtomicBool,
}

static MUSIC: OnceLock<Music> = OnceLock::new();

impl Music {
    /// Um por app: começa a acompanhar o estado assim que a pessoa entra no Concord.
    pub fn get(core: &Core) -> Music {
        MUSIC
            .get_or_init(|| {
                let http = reqwest::Client::builder()
                    .user_agent(concat!("Concord-Desktop/", env!("CARGO_PKG_VERSION")))
                    .connect_timeout(Duration::from_secs(10))
                    .build()
                    .expect("cliente HTTP");
                let m = Music(Arc::new(Inner { core: core.clone(), http, ui: Mutex::default(), host: Mutex::default(), eager: Mutex::default(), claiming: AtomicBool::new(false) }));
                let a = m.clone();
                core.spawn(async move { a.sync_loop().await });
                let b = m.clone();
                core.spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        b.reconcile();
                    }
                });
                m
            })
            .clone()
    }

    pub fn core(&self) -> &Core {
        &self.0.core
    }

    pub fn ui(&self) -> std::sync::MutexGuard<'_, MusicUi> {
        self.0.ui.lock().unwrap()
    }

    /// Posição da música agora (não chame com `ui()` travado).
    pub fn position_ms(&self) -> u64 {
        let activity = bot_name().and_then(|b| self.0.core.store.lock().unwrap().people.iter().find(|p| p.name == b).and_then(|p| p.activity.as_ref().map(|a| a.name.clone())));
        self.ui().position_ms(activity.as_deref())
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.0.http
    }

    fn repaint(&self) {
        self.0.core.ctx.request_repaint();
    }

    /// Canal de voz em que estou conectado agora.
    pub fn my_voice_channel(&self) -> Option<i64> {
        let v = self.0.core.voice.ui.lock().unwrap();
        (v.status == Status::Connected).then_some(v.channel).flatten()
    }

    pub(crate) async fn call<T: DeserializeOwned>(&self, method: reqwest::Method, path: &str, body: Option<Value>, timeout: Duration) -> Result<T, String> {
        let mut req = self.0.http.request(method, format!("{}{path}", server())).bearer_auth(key()).header("x-concord-key", self.0.core.key()).timeout(timeout);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.map_err(|e| if e.is_timeout() { "O Escutify demorou para responder.".to_string() } else { "Sem conexão com o Escutify.".to_string() })?;
        let status = res.status();
        let bytes = res.bytes().await.map_err(|_| "Sem conexão com o Escutify.".to_string())?;
        if !status.is_success() {
            return Err(error_message(status, &bytes));
        }
        let data = if bytes.is_empty() { b"null".as_slice() } else { &bytes };
        serde_json::from_slice(data).map_err(|e| format!("Resposta inválida do Escutify: {e}"))
    }

    // ── estado ──

    async fn sync_loop(self) {
        let mut rev: i64 = -1;
        let mut who = String::new();
        let mut wait = 1u64;
        loop {
            let (online, key) = {
                let s = self.0.core.store.lock().unwrap();
                (s.phase == Phase::Online && s.me.is_some(), self.0.core.key())
            };
            if !online || key.is_empty() {
                if key.is_empty() && !who.is_empty() {
                    // saiu do Concord neste app
                    who.clear();
                    rev = -1;
                    self.stop_host(Some("closing"));
                    *self.ui() = MusicUi::default();
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
            if key != who {
                // outra pessoa entrou neste app: começa do zero
                who = key;
                rev = -1;
                *self.ui() = MusicUi::default();
                self.stop_host(None);
            }
            match self.call::<State>(reqwest::Method::GET, &format!("/api/concord/state?since={rev}"), None, Duration::from_secs(40)).await {
                Ok(st) => {
                    wait = 1;
                    rev = st.rev;
                    self.apply(st);
                }
                Err(e) => {
                    self.ui().problem = Some(e);
                    self.repaint();
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    wait = (wait * 2).min(15);
                }
            }
        }
    }

    /// Estado novo (do long-poll ou da resposta de uma ação).
    pub(crate) fn apply(&self, st: State) {
        let toast = {
            let mut ui = self.ui();
            if ui.state.as_ref().is_some_and(|old| old.rev > st.rev) {
                return;
            }
            ui.problem = None;
            let toast = st.error.as_ref().filter(|e| e.at > ui.seen_error).map(|e| {
                ui.seen_error = e.at;
                match &e.title {
                    Some(t) => format!("Não deu para tocar \"{t}\": {}", e.text),
                    None => e.text.clone(),
                }
            });
            // o primeiro estado só marca o erro antigo como visto
            let first = ui.state.is_none();
            ui.state = Some(st.clone());
            ui.at = Some(Instant::now());
            toast.filter(|_| !first)
        };
        if let Some(t) = toast {
            self.0.core.toast(t, true);
        }
        let name = st.bot.as_ref().map(|b| b.name.clone());
        let changed = *BOT.read().unwrap() != name;
        if changed {
            *BOT.write().unwrap() = name.clone();
            // a voz do bot é música: ganha o mesmo buffer do som da tela
            self.0.core.voice.send(VoiceCmd::MusicBot(name));
        }
        self.reconcile();
        self.repaint();
    }

    /// Decide se este app transmite o bot: o anfitrião continua, e quem está na call assume
    /// quando ninguém está transmitindo.
    fn reconcile(&self) {
        let Some(st) = self.ui().state.clone() else { return };
        {
            let mut host = self.0.host.lock().unwrap();
            if let Some(h) = host.as_ref() {
                let still = h.alive() && st.channel.is_some() && st.host.as_ref().is_some_and(|x| x.id == h.id);
                if still {
                    h.state(st);
                    return;
                }
                h.stop(None);
                *host = None;
            }
        }
        let (Some(channel), None, Some(_), Some(_)) = (st.channel, &st.host, &st.bot, &st.current) else { return };
        if self.my_voice_channel() != Some(channel) || self.0.claiming.swap(true, Ordering::SeqCst) {
            return;
        }
        // quem pôs a primeira música assume na hora; os outros esperam um pouco (sem disputa)
        let eager = self.0.eager.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(15));
        let delay = if eager { 0 } else { 400 + (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) % 1600) as u64 };
        let m = self.clone();
        self.0.core.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            m.claim(channel).await;
            m.0.claiming.store(false, Ordering::SeqCst);
        });
    }

    async fn claim(&self, channel: i64) {
        // ainda vale? (outro app pode ter assumido enquanto eu esperava)
        let ok = self.ui().state.as_ref().is_some_and(|st| st.host.is_none() && st.channel == Some(channel) && st.current.is_some());
        if !ok || self.my_voice_channel() != Some(channel) || self.0.host.lock().unwrap().is_some() {
            return;
        }
        match self.call::<ClaimReply>(reqwest::Method::POST, "/api/concord/host", Some(json!({ "channel": channel })), Duration::from_secs(15)).await {
            Ok(c) => {
                crate::log_line(&format!("música: este app passou a transmitir o bot '{}' no canal {channel}", c.bot.name));
                *self.0.eager.lock().unwrap() = None;
                // até o estado novo chegar, o que tenho já diz que sou eu (o relógio de 1 s não
                // derruba a transmissão que acabou de começar)
                let st = {
                    let mut ui = self.ui();
                    let me = self.0.core.store.lock().unwrap().me.as_ref().map(|m| m.name.clone()).unwrap_or_default();
                    if let Some(st) = &mut ui.state {
                        st.host = Some(HostInfo { id: c.id.clone(), name: me });
                    }
                    ui.state.clone().unwrap_or_default()
                };
                let claim = bot::Claim { id: c.id, session: c.session, bot_name: c.bot.name, bot_key: c.bot.key };
                let host = bot::Host::start(self.clone(), claim, channel);
                host.state(st);
                *self.0.host.lock().unwrap() = Some(host);
            }
            Err(e) => crate::log_line(&format!("música: não assumi a transmissão: {e}")),
        }
    }

    pub(crate) fn stop_host(&self, release: Option<&'static str>) {
        if let Some(h) = self.0.host.lock().unwrap().take() {
            h.stop(release);
        }
    }

    /// Este app está transmitindo o bot.
    pub fn hosting(&self) -> bool {
        self.0.host.lock().unwrap().as_ref().is_some_and(|h| h.alive())
    }

}

/// O app vai fechar: se ele transmite o bot, avisa o Escutify para outro app assumir na hora
/// (espera no máximo 1,5 s).
pub fn before_exit() {
    let Some(m) = MUSIC.get() else { return };
    let Some(h) = m.0.host.lock().unwrap().take() else { return };
    h.stop(Some("closing"));
    let t = Instant::now();
    while h.alive() && t.elapsed() < Duration::from_millis(1500) {
        std::thread::sleep(Duration::from_millis(30));
    }
}

impl Music {
    // ── ações ──

    /// Chama a API em segundo plano; a resposta é o estado novo. Erro vira aviso.
    fn act(&self, method: reqwest::Method, path: String, body: Option<Value>) {
        let m = self.clone();
        self.0.core.spawn(async move {
            match m.call::<State>(method, &path, body, Duration::from_secs(20)).await {
                Ok(st) => m.apply(st),
                Err(e) => m.0.core.toast(e, true),
            }
        });
    }

    pub fn add(&self, track: &Track) {
        let channel = self.my_voice_channel();
        let idle = self.ui().state.as_ref().is_none_or(|s| s.channel.is_none());
        if idle {
            if channel.is_none() {
                self.0.core.toast("Entre num canal de voz para tocar.", true);
                return;
            }
            *self.0.eager.lock().unwrap() = Some(Instant::now());
        }
        let m = self.clone();
        let (id, title) = (track.id.clone(), track.title.clone());
        self.0.core.spawn(async move {
            match m.call::<State>(reqwest::Method::POST, "/api/concord/queue", Some(json!({ "track_id": id, "channel": channel })), Duration::from_secs(20)).await {
                Ok(st) => {
                    let playing_now = st.current.as_ref().is_some_and(|c| c.track.id == id) && st.queue.is_empty();
                    m.apply(st);
                    if !playing_now {
                        m.0.core.toast(format!("\"{title}\" entrou na fila"), false);
                    }
                }
                Err(e) => m.0.core.toast(e, true),
            }
        });
    }

    pub fn move_entry(&self, entry: i64, index: usize) {
        // a fila muda na tela na hora; o servidor confirma
        {
            let mut ui = self.ui();
            if let Some(st) = &mut ui.state {
                if let Some(at) = st.queue.iter().position(|e| e.entry == entry) {
                    let e = st.queue.remove(at);
                    let to = index.min(st.queue.len());
                    st.queue.insert(to, e);
                }
            }
        }
        self.act(reqwest::Method::POST, "/api/concord/queue/move".into(), Some(json!({ "entry": entry, "index": index })));
    }

    pub fn remove(&self, entry: i64) {
        self.act(reqwest::Method::DELETE, format!("/api/concord/queue/{entry}"), None);
    }

    /// "pause" | "resume" | "skip"
    pub fn control(&self, action: &str) {
        self.act(reqwest::Method::POST, "/api/concord/control".into(), Some(json!({ "action": action })));
    }

    /// Tira o bot da call e zera a fila (admin do Escutify).
    pub fn stop(&self) {
        self.act(reqwest::Method::POST, "/api/concord/stop".into(), None);
    }

    /// Traz o bot para o meu canal de voz (admin do Escutify).
    pub fn bring_here(&self) {
        let Some(ch) = self.my_voice_channel() else {
            self.0.core.toast("Entre num canal de voz primeiro.", true);
            return;
        };
        *self.0.eager.lock().unwrap() = Some(Instant::now());
        self.act(reqwest::Method::POST, "/api/concord/channel".into(), Some(json!({ "channel": ch })));
    }

    pub fn search(&self, q: String) {
        let q = q.trim().to_string();
        if q.chars().count() < 2 {
            return;
        }
        {
            let mut ui = self.ui();
            ui.search = SearchBox { q: q.clone(), results: vec![], loading: true, error: None };
        }
        let m = self.clone();
        self.0.core.spawn(async move {
            let path = format!("/api/catalog/search?q={}", crate::ui::faces::encode(&q));
            let res = m.call::<Vec<Track>>(reqwest::Method::GET, &path, None, Duration::from_secs(60)).await;
            let mut ui = m.ui();
            if ui.search.q != q {
                return;
            }
            ui.search.loading = false;
            match res {
                Ok(list) => ui.search.results = list,
                Err(e) => ui.search.error = Some(e),
            }
            drop(ui);
            m.repaint();
        });
    }

    pub fn clear_search(&self) {
        self.ui().search = SearchBox::default();
    }

    pub fn load_roles(&self) {
        let m = self.clone();
        self.0.core.spawn(async move {
            match m.call::<Vec<Role>>(reqwest::Method::GET, "/api/concord/roles", None, Duration::from_secs(15)).await {
                Ok(list) => m.ui().roles = Some(list),
                Err(e) => m.0.core.toast(e, true),
            }
            m.repaint();
        });
    }

    /// "listener" | "dj" | "admin"
    pub fn set_role(&self, person: &str, role: &'static str) {
        {
            let mut ui = self.ui();
            if let Some(list) = &mut ui.roles {
                list.retain(|r| r.name != person);
                if role != "listener" {
                    list.push(Role { name: person.to_string(), role: role.to_string() });
                }
            }
        }
        let m = self.clone();
        let path = format!("/api/concord/roles/{}", crate::ui::faces::encode(person));
        self.0.core.spawn(async move {
            if let Err(e) = m.call::<Value>(reqwest::Method::PUT, &path, Some(json!({ "role": role })), Duration::from_secs(15)).await {
                m.0.core.toast(e, true);
            }
            m.load_roles();
        });
    }

    /// Admin do Concord: cria o login "Escutify" no Concord, guarda a chave no Escutify e põe
    /// a foto do bot.
    pub fn setup_bot(&self) {
        if std::mem::replace(&mut self.ui().setting_up, true) {
            return;
        }
        self.repaint();
        let m = self.clone();
        self.0.core.spawn(async move {
            let res = async {
                let made: Value = m.0.core.post("/api/admin/tokens", json!({ "name": "Escutify" })).await?;
                let token = made["token"].as_str().ok_or("O Concord não devolveu a chave.")?.to_string();
                m.call::<Value>(reqwest::Method::PUT, "/api/concord/bot", Some(json!({ "key": token })), Duration::from_secs(20)).await?;
                // foto do bot (com a chave dele: cada um troca a própria foto)
                let photo = include_bytes!("../../assets/escutify.png").to_vec();
                let _ = m.0.http.put(format!("{}/api/me/avatar", m.0.core.server)).bearer_auth(&token).header("content-type", "image/png").body(photo).timeout(Duration::from_secs(30)).send().await;
                Ok::<(), String>(())
            }
            .await;
            m.ui().setting_up = false;
            match res {
                Ok(()) => m.0.core.toast("Bot do Escutify pronto.", false),
                Err(e) => m.0.core.toast(e, true),
            }
            m.repaint();
        });
    }
}

/// Mensagem de erro do Escutify ({"detail": {"code", "message"}}).
pub(crate) fn error_message(status: reqwest::StatusCode, body: &[u8]) -> String {
    let v: Option<Value> = serde_json::from_slice(body).ok();
    if let Some(m) = v.as_ref().and_then(|v| v["detail"]["message"].as_str()) {
        return m.to_string();
    }
    match status.as_u16() {
        401 => "O Escutify recusou o acesso.".into(),
        502..=504 => "O Escutify está fora do ar.".into(),
        _ => format!("Erro {status} no Escutify."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_from_escutify() {
        let raw = r#"{"rev":4,"me":{"name":"ana","role":"dj","concord_admin":false},"bot":{"name":"Escutify"},"channel":7,
            "host":{"id":"ab12","name":"gustavo"},
            "current":{"entry":1,"track":{"id":"yt_x","title":"Numb","artist":"Linkin Park","duration_ms":188000,"image":null,"image_small":"https://i/x"},"by":"ana","at":1,"position_ms":42000,"paused":false},
            "queue":[{"entry":2,"track":{"id":"yt_y","title":"Faint","artist":null,"duration_ms":null},"by":"bia","at":2}],
            "error":null}"#;
        let st: State = serde_json::from_str(raw).unwrap();
        assert!(st.can_dj() && !st.is_admin());
        assert_eq!(st.current.as_ref().unwrap().track.label(), "Numb — Linkin Park");
        assert_eq!(st.queue[0].track.label(), "Faint");
        let name = st.current.as_ref().unwrap().track.activity_name();
        assert_eq!(name, "♪ Numb — Linkin Park");
        let ui = MusicUi { state: Some(st), at: Some(Instant::now() - Duration::from_millis(1500)), ..Default::default() };
        // o som ainda não saiu: o tempo fica parado
        assert_eq!(ui.position_ms(None), 42_000);
        assert_eq!(ui.position_ms(Some("♪ Outra")), 42_000);
        // tocando desde antes do estado chegar: conta desde o estado
        let p = ui.position_ms(Some(&name));
        assert!((43_400..44_000).contains(&p), "{p}");
        // o som começou depois do estado: conta desde o começo do som
        *LIVE.lock().unwrap() = Some((name.clone(), Instant::now() - Duration::from_millis(300)));
        let p = ui.position_ms(Some(&name));
        assert!((42_250..42_800).contains(&p), "{p}");
    }

    #[test]
    fn escutify_errors() {
        let body = br#"{"detail":{"code":"forbidden","message":"Sem acesso."}}"#;
        assert_eq!(error_message(reqwest::StatusCode::FORBIDDEN, body), "Sem acesso.");
        assert_eq!(error_message(reqwest::StatusCode::BAD_GATEWAY, b"<html>"), "O Escutify está fora do ar.");
    }
}
