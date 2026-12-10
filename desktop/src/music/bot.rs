//! O bot do Escutify na call, transmitido por este app quando ele é o anfitrião.
//!
//! Uma conexão própria com o Concord (WebSocket + WebRTC), com a chave do bot e separada da
//! conexão da pessoa: o bot entra na call como mais uma pessoa. A música vem do stream do
//! Escutify (WebM/Opus); os pacotes são tirados do arquivo e enviados no ritmo certo (um a cada
//! 20 ms), sem decodificar nem recodificar. O bot fica com o som desligado: não recebe a voz de
//! ninguém (economiza a internet de quem transmite).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use concord_shared::{Activity, ClientMsg, ServerMsg, TrackInfo, TrackKind};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use str0m::format::Codec;
use str0m::media::{Frequency, MediaTime, Mid};
use tokio::sync::mpsc as tmpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMsg;

use super::webm::{Demuxer, Packet};
use super::{Music, State};
use crate::media::session::Session;

/// Sinal de vida para o Escutify (ele passa a transmissão para outro app depois de 10 s sem).
const BEAT: Duration = Duration::from_secs(2);
/// Só o bot na call por 1 min: ele sai (e a fila zera).
const ALONE: Duration = Duration::from_secs(60);
/// Áudio guardado antes de começar a tocar (absorve a variação do download).
const PREBUFFER_PACKETS: usize = 10;

pub struct Claim {
    pub id: String,
    pub session: String,
    pub bot_name: String,
    pub bot_key: String,
}

enum Cmd {
    State(Box<State>),
    Stop(Option<&'static str>),
}

/// O que a thread de envio avisa.
enum Event {
    Answer(String),
    /// o som da música saiu (começo, volta da pausa ou depois de uma queda), a partir de `at_ms`
    Sounding { entry: i64, at_ms: u64 },
    Ended { entry: i64, error: Option<String> },
    Failed,
    /// o Escutify passou a transmissão para outro app
    Lost,
}

pub struct Host {
    pub id: String,
    tx: tmpsc::UnboundedSender<Cmd>,
    alive: Arc<AtomicBool>,
}

impl Host {
    pub fn start(music: Music, claim: Claim, channel: i64) -> Host {
        let (tx, rx) = tmpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let id = claim.id.clone();
        let a = alive.clone();
        let core = music.core().clone();
        core.spawn(async move {
            run(music, claim, channel, rx, a.clone()).await;
            a.store(false, Ordering::SeqCst);
        });
        Host { id, tx, alive }
    }

    pub fn state(&self, st: State) {
        let _ = self.tx.send(Cmd::State(Box::new(st)));
    }

    /// `release`: avisa o Escutify por quê (None = outro app já assumiu).
    pub fn stop(&self, release: Option<&'static str>) {
        let _ = self.tx.send(Cmd::Stop(release));
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

/// O que está tocando agora (para o sinal de vida).
#[derive(Default)]
struct Now {
    entry: AtomicI64,
    position_ms: AtomicU64,
}

/// Por que a conexão do bot acabou.
enum Exit {
    /// caiu: conecta de novo
    Reconnect,
    /// para de transmitir; avisa o Escutify com este motivo (None = não avisa)
    Stop(Option<&'static str>),
}

async fn run(music: Music, claim: Claim, mut channel: i64, mut rx: tmpsc::UnboundedReceiver<Cmd>, alive: Arc<AtomicBool>) {
    let core = music.core().clone();
    let (ev_tx, mut ev_rx) = tmpsc::unbounded_channel::<Event>();
    let now = Arc::new(Now::default());
    now.entry.store(-1, Ordering::SeqCst);
    let engine = Engine::spawn(claim.bot_name.clone(), ev_tx.clone(), now.clone());
    let mut playing: Option<i64> = None;
    // o "tocando" da música em `playing` (só vai para o Concord quando o som sai)
    let mut label = String::new();
    let mut paused = false;
    let mut player: Option<tokio::task::JoinHandle<()>> = None;
    let mut activity: Option<Activity> = None;
    // a próxima da fila (começa sozinha quando a atual acaba, sem esperar a volta do Escutify)
    let mut next_up: Option<(i64, super::Track)> = None;
    // canal para onde um moderador levou o bot (o Escutify fica sabendo no próximo sinal)
    let mut moved: Option<i64> = None;
    let mut alone_since: Option<Instant> = None;
    let mut failures = 0u32;
    let mut beat = tokio::time::interval(BEAT);
    let reason: Option<&'static str>;

    'conn: loop {
        let url = core.server.replacen("http", "ws", 1) + "/api/ws";
        let Ok(mut req) = url.into_client_request() else {
            reason = Some("failed");
            break;
        };
        if let Ok(v) = format!("Bearer {}", claim.bot_key).parse() {
            req.headers_mut().insert("authorization", v);
        }
        let ws = match tokio_tungstenite::connect_async(req).await {
            Ok((ws, _)) => ws,
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status() == 401 => {
                core.toast("A chave do bot do Escutify foi revogada. Um admin do Concord precisa criar o bot de novo.", true);
                reason = Some("failed");
                break;
            }
            Err(e) => {
                failures += 1;
                crate::log_line(&format!("música: o bot não conectou ({failures}): {e}"));
                if failures >= 4 {
                    reason = Some("failed");
                    break;
                }
                tokio::time::sleep(Duration::from_secs(failures as u64)).await;
                continue;
            }
        };
        let (mut sink, mut stream) = ws.split();
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        let send = |m: ClientMsg| WsMsg::Text(serde_json::to_string(&m).unwrap_or_default().into());
        let exit = loop {
            tokio::select! {
                m = stream.next() => {
                    let msg = match m {
                        Some(Ok(WsMsg::Text(t))) => serde_json::from_str::<ServerMsg>(t.as_str()).ok(),
                        Some(Ok(WsMsg::Close(_))) | None | Some(Err(_)) => break Exit::Reconnect,
                        _ => None,
                    };
                    let Some(msg) = msg else { continue };
                    match msg {
                        ServerMsg::Ready { .. } => {
                            failures = 0;
                            let _ = sink.send(send(ClientMsg::VoiceJoin { channel })).await;
                        }
                        ServerMsg::VoiceJoined { .. } => {
                            // som desligado: o bot não precisa ouvir ninguém
                            let _ = sink.send(send(ClientMsg::VoiceState { muted: false, deafened: true })).await;
                            let _ = sink.send(send(ClientMsg::Activity { activity: activity.clone() })).await;
                        }
                        ServerMsg::RtcOffer { sdp, tracks } => engine.send(EngineCmd::Offer { sdp, tracks }),
                        ServerMsg::VoiceMove { channel: to, .. } => {
                            channel = to;
                            moved = Some(to);
                            engine.send(EngineCmd::Reset);
                            let _ = sink.send(send(ClientMsg::VoiceJoin { channel })).await;
                        }
                        ServerMsg::VoiceLeft { reason: Some(r) } => {
                            engine.send(EngineCmd::Reset);
                            if r.contains("outro aparelho") {
                                // outro app assumiu o bot
                                break Exit::Stop(None);
                            }
                            if r.contains("desconectou") || r.contains("permissão") {
                                core.toast(format!("O bot do Escutify saiu da call: {r}"), false);
                                break Exit::Stop(Some("kicked"));
                            }
                            // a conexão de áudio caiu: entra de novo
                            tokio::time::sleep(Duration::from_millis(800)).await;
                            let _ = sink.send(send(ClientMsg::VoiceJoin { channel })).await;
                        }
                        ServerMsg::Error { code, message } if code == "forbidden" => {
                            core.toast(format!("Bot do Escutify: {message}"), true);
                            break Exit::Stop(Some("kicked"));
                        }
                        ServerMsg::Revoked => {
                            core.toast("A chave do bot do Escutify foi revogada.", true);
                            break Exit::Stop(Some("failed"));
                        }
                        _ => {}
                    }
                }
                ev = ev_rx.recv() => match ev {
                    Some(Event::Answer(sdp)) => { let _ = sink.send(send(ClientMsg::RtcAnswer { sdp })).await; }
                    Some(Event::Ended { entry, error }) => {
                        if playing == Some(entry) {
                            playing = None;
                            if let Some(p) = player.take() {
                                p.abort();
                            }
                            // a próxima já começa aqui; o Escutify confirma em seguida
                            if let Some((n, t)) = next_up.take() {
                                playing = Some(n);
                                paused = false;
                                engine.send(EngineCmd::Play { entry: n, start_ms: 0 });
                                engine.send(EngineCmd::Pause(false));
                                player = Some(spawn_player(&music, n, t.id.clone(), 0, engine.clone()));
                                // o "tocando" volta quando o som da próxima sair
                                label = t.activity_name();
                                if activity.take().is_some() {
                                    let _ = sink.send(send(ClientMsg::Activity { activity: None })).await;
                                }
                            }
                        }
                        let m = music.clone();
                        let session = claim.session.clone();
                        core.spawn(async move {
                            let body = json!({ "session": session, "entry": entry, "error": error });
                            if let Err(e) = m.call::<Value>(reqwest::Method::POST, "/api/concord/host/ended", Some(body), Duration::from_secs(15)).await {
                                crate::log_line(&format!("música: aviso de fim falhou: {e}"));
                            }
                        });
                    }
                    Some(Event::Sounding { entry, at_ms }) => {
                        if playing == Some(entry) {
                            let a = Activity { name: label.clone(), since: now_ms() - at_ms as i64, icon: None };
                            activity = Some(a.clone());
                            let _ = sink.send(send(ClientMsg::Activity { activity: Some(a) })).await;
                        }
                    }
                    Some(Event::Failed) => {
                        // a conexão de mídia do bot caiu: sai e entra de novo
                        let _ = sink.send(send(ClientMsg::VoiceLeave)).await;
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        let _ = sink.send(send(ClientMsg::VoiceJoin { channel })).await;
                    }
                    Some(Event::Lost) => break Exit::Stop(None),
                    None => break Exit::Stop(None),
                },
                cmd = rx.recv() => match cmd {
                    Some(Cmd::State(st)) => {
                        if st.channel.is_none() {
                            break Exit::Stop(None);
                        }
                        next_up = st.queue.first().map(|e| (e.entry, e.track.clone()));
                        match &st.current {
                            None => {
                                if let Some(p) = player.take() {
                                    p.abort();
                                }
                                if playing.take().is_some() {
                                    engine.send(EngineCmd::Clear);
                                }
                                if activity.take().is_some() {
                                    let _ = sink.send(send(ClientMsg::Activity { activity: None })).await;
                                }
                            }
                            Some(cur) => {
                                if playing != Some(cur.entry) {
                                    if let Some(p) = player.take() {
                                        p.abort();
                                    }
                                    playing = Some(cur.entry);
                                    engine.send(EngineCmd::Play { entry: cur.entry, start_ms: cur.position_ms });
                                    player = Some(spawn_player(&music, cur.entry, cur.track.id.clone(), cur.position_ms, engine.clone()));
                                    // o "tocando" (e o relógio do painel) só começa quando o som sair
                                    label = cur.track.activity_name();
                                    if activity.take().is_some() {
                                        let _ = sink.send(send(ClientMsg::Activity { activity: None })).await;
                                    }
                                    paused = cur.paused;
                                    engine.send(EngineCmd::Pause(paused));
                                    // a próxima da fila já vai sendo baixada no Escutify (troca sem espera)
                                    if let Some(next) = st.queue.first() {
                                        let (m, id) = (music.clone(), next.track.id.clone());
                                        core.spawn(async move {
                                            let path = format!("/api/tracks/{}/prefetch", crate::ui::faces::encode(&id));
                                            let _ = m.call::<Value>(reqwest::Method::POST, &path, None, Duration::from_secs(10)).await;
                                        });
                                    }
                                } else if cur.paused != paused {
                                    paused = cur.paused;
                                    engine.send(EngineCmd::Pause(paused));
                                }
                            }
                        }
                    }
                    Some(Cmd::Stop(r)) => break Exit::Stop(r),
                    None => break Exit::Stop(Some("closing")),
                },
                _ = beat.tick() => {
                    // só o bot na call há 1 min: sai
                    let others = {
                        let s = core.store.lock().unwrap();
                        s.voice.get(&channel).map(|m| m.iter().filter(|m| m.name != claim.bot_name).count()).unwrap_or(0)
                    };
                    if others == 0 {
                        if alone_since.get_or_insert_with(Instant::now).elapsed() >= ALONE {
                            break Exit::Stop(Some("alone"));
                        }
                    } else {
                        alone_since = None;
                    }
                    let entry = now.entry.load(Ordering::SeqCst);
                    let mut body = json!({ "session": claim.session });
                    if entry >= 0 && Some(entry) == playing {
                        body["entry"] = json!(entry);
                        body["position_ms"] = json!(now.position_ms.load(Ordering::SeqCst));
                    }
                    if let Some(c) = moved.take() {
                        body["channel"] = json!(c);
                    }
                    let (m, tx) = (music.clone(), ev_tx.clone());
                    core.spawn(async move {
                        match m.call::<Value>(reqwest::Method::POST, "/api/concord/host/beat", Some(body), Duration::from_secs(8)).await {
                            Ok(_) => {}
                            Err(e) if e.contains("Outro app") => { let _ = tx.send(Event::Lost); }
                            Err(e) => crate::log_line(&format!("música: sinal de vida falhou: {e}")),
                        }
                    });
                }
                _ = ping.tick() => {
                    let _ = sink.send(send(ClientMsg::Ping)).await;
                }
            }
        };
        match exit {
            Exit::Reconnect => {
                engine.send(EngineCmd::Reset);
                if !alive.load(Ordering::SeqCst) {
                    reason = None;
                    break 'conn;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Exit::Stop(r) => {
                let _ = sink.send(send(ClientMsg::Activity { activity: None })).await;
                let _ = sink.send(send(ClientMsg::VoiceLeave)).await;
                let _ = sink.close().await;
                reason = r;
                break 'conn;
            }
        }
    }

    if let Some(p) = player.take() {
        p.abort();
    }
    engine.send(EngineCmd::Stop);
    crate::log_line(&format!("música: este app parou de transmitir o bot ({})", reason.unwrap_or("outro app assumiu")));
    if let Some(r) = reason {
        let body = json!({ "session": claim.session, "reason": r });
        if let Err(e) = music.call::<Value>(reqwest::Method::POST, "/api/concord/host/release", Some(body), Duration::from_secs(8)).await {
            crate::log_line(&format!("música: aviso de saída falhou: {e}"));
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Baixa a música do Escutify (o stream de sempre) e entrega os pacotes à thread de envio,
/// a partir de `start_ms` (o ponto em que outro app parou, ou 0).
fn spawn_player(music: &Music, entry: i64, track: String, start_ms: u64, engine: EngineTx) -> tokio::task::JoinHandle<()> {
    let m = music.clone();
    tokio::spawn(async move {
        let url = format!("{}/api/tracks/{}/stream", super::server(), crate::ui::faces::encode(&track));
        let res = m.http().get(&url).bearer_auth(super::key()).timeout(Duration::from_secs(15 * 60)).send().await;
        let res = match res {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                let status = r.status();
                let body = r.bytes().await.unwrap_or_default();
                engine.send(EngineCmd::End { entry, error: Some(super::error_message(status, &body)) });
                return;
            }
            Err(_) => {
                engine.send(EngineCmd::End { entry, error: Some("Sem conexão com o Escutify.".into()) });
                return;
            }
        };
        if start_ms == 0 {
            // conta como tocada na conta do Concord no Escutify (últimas tocadas, estatística)
            let m2 = m.clone();
            let t = track.clone();
            tokio::spawn(async move {
                let path = format!("/api/tracks/{}/played", crate::ui::faces::encode(&t));
                let _ = m2.call::<Value>(reqwest::Method::POST, &path, Some(json!({})), Duration::from_secs(10)).await;
            });
        }
        let mut demux = Demuxer::new();
        let mut stream = res.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let Ok(bytes) = chunk else {
                engine.send(EngineCmd::End { entry, error: Some("A conexão com o Escutify caiu no meio da música.".into()) });
                return;
            };
            demux.feed(&bytes);
            let batch: Vec<Packet> = std::iter::from_fn(|| demux.next()).filter(|p| p.at_ms + p.samples as u64 / 48 > start_ms).collect();
            if !batch.is_empty() {
                engine.send(EngineCmd::Packets { entry, list: batch });
            }
            if let Some(e) = demux.error.take() {
                engine.send(EngineCmd::End { entry, error: Some(e) });
                return;
            }
        }
        engine.send(EngineCmd::End { entry, error: None });
    })
}

// ── thread de envio: WebRTC do bot + ritmo dos pacotes ─────────────────────────

enum EngineCmd {
    Offer { sdp: String, tracks: Vec<TrackInfo> },
    /// conexão de mídia nova (entrou de novo na voz / outro canal)
    Reset,
    /// começa uma música (os pacotes vêm depois)
    Play { entry: i64, start_ms: u64 },
    Packets { entry: i64, list: Vec<Packet> },
    /// o arquivo acabou (ou falhou): toca o que falta e avisa
    End { entry: i64, error: Option<String> },
    /// nada tocando
    Clear,
    Pause(bool),
    Stop,
}

#[derive(Clone)]
struct EngineTx(mpsc::Sender<EngineCmd>);

impl EngineTx {
    fn send(&self, c: EngineCmd) {
        let _ = self.0.send(c);
    }
}

struct Engine {
    name: String,
    rx: mpsc::Receiver<EngineCmd>,
    events: tmpsc::UnboundedSender<Event>,
    now: Arc<Now>,
    session: Option<Session>,
    tracks: Vec<TrackInfo>,
    entry: Option<i64>,
    queue: VecDeque<Packet>,
    /// o arquivo acabou: Some(erro ou None)
    eos: Option<Option<String>>,
    paused: bool,
    /// quando sai o próximo pacote (None = esperando encher o buffer)
    due: Option<Instant>,
    /// relógio RTP (amostras a 48 kHz), contínuo entre as músicas
    ts: u64,
    epoch: Instant,
}

impl Engine {
    fn spawn(name: String, events: tmpsc::UnboundedSender<Event>, now: Arc<Now>) -> EngineTx {
        let (tx, rx) = mpsc::channel();
        let e = Engine { name, rx, events, now, session: None, tracks: vec![], entry: None, queue: VecDeque::new(), eos: None, paused: false, due: None, ts: 0, epoch: Instant::now() };
        std::thread::Builder::new()
            .name("escutify-bot".into())
            .spawn(move || {
                crate::media::boost_thread();
                e.run();
            })
            .expect("thread do bot");
        EngineTx(tx)
    }

    fn run(mut self) {
        loop {
            let wait = if self.session.is_some() || self.entry.is_some() { Duration::from_millis(2) } else { Duration::from_millis(50) };
            match self.rx.recv_timeout(wait) {
                Ok(c) => {
                    if !self.command(c) {
                        return;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(c) = self.rx.try_recv() {
                if !self.command(c) {
                    return;
                }
            }
            if let Some(s) = &mut self.session {
                s.poll();
                // som desligado: só chegam controles; nada para decodificar
                s.events.clear();
                if s.failed || (!s.connected && s.started.elapsed() > Duration::from_secs(25)) {
                    self.session = None;
                    let _ = self.events.send(Event::Failed);
                }
            }
            self.pump();
        }
    }

    fn command(&mut self, c: EngineCmd) -> bool {
        match c {
            EngineCmd::Offer { sdp, tracks } => {
                self.tracks = tracks;
                let answer = match &mut self.session {
                    Some(s) => s.accept(&sdp),
                    None => Session::new(&sdp).map(|(s, a)| {
                        self.session = Some(s);
                        a
                    }),
                };
                match answer {
                    Ok(a) => {
                        let _ = self.events.send(Event::Answer(a));
                    }
                    Err(e) => {
                        crate::log_line(&format!("música: oferta do bot recusada: {e}"));
                        self.session = None;
                        let _ = self.events.send(Event::Failed);
                    }
                }
            }
            EngineCmd::Reset => {
                self.session = None;
                self.tracks.clear();
            }
            EngineCmd::Play { entry, start_ms } => {
                self.entry = Some(entry);
                self.queue.clear();
                self.eos = None;
                self.due = None;
                self.now.entry.store(entry, Ordering::SeqCst);
                self.now.position_ms.store(start_ms, Ordering::SeqCst);
            }
            EngineCmd::Packets { entry, list } => {
                if self.entry == Some(entry) {
                    self.queue.extend(list);
                }
            }
            EngineCmd::End { entry, error } => {
                if self.entry == Some(entry) {
                    self.eos = Some(error);
                }
            }
            EngineCmd::Clear => {
                self.entry = None;
                self.queue.clear();
                self.eos = None;
                self.due = None;
                self.now.entry.store(-1, Ordering::SeqCst);
            }
            EngineCmd::Pause(p) => {
                self.paused = p;
                if p {
                    self.due = None;
                }
            }
            EngineCmd::Stop => return false,
        }
        true
    }

    fn my_mid(&self) -> Option<Mid> {
        self.tracks.iter().find(|t| t.user == self.name && t.kind == TrackKind::Voice).map(|t| Mid::from(t.mid.as_str()))
    }

    /// Manda os pacotes cujo horário chegou.
    fn pump(&mut self) {
        let Some(entry) = self.entry else { return };
        if self.paused {
            return;
        }
        // a música só anda com o áudio do bot conectado na call (antes disso o som se perderia
        // e a música começaria pela metade)
        let mid = self.my_mid().filter(|_| self.session.as_ref().is_some_and(|s| s.connected));
        if mid.is_none() && !self.queue.is_empty() {
            self.due = None;
            return;
        }
        if self.due.is_none() {
            // começo, volta da pausa ou faltou áudio: espera 200 ms guardados (ou o fim)
            if self.queue.len() < PREBUFFER_PACKETS && self.eos.is_none() {
                return;
            }
            self.due = Some(Instant::now());
            // o relógio RTP acompanha o tempo real (o silêncio no meio conta)
            let wall = self.epoch.elapsed().as_micros() as u64 * 48 / 1000;
            self.ts = self.ts.max(wall);
            if let Some(p) = self.queue.front() {
                let _ = self.events.send(Event::Sounding { entry, at_ms: p.at_ms });
            }
        }
        let now = Instant::now();
        while let Some(due) = self.due {
            if now < due {
                break;
            }
            match self.queue.pop_front() {
                Some(p) => {
                    let samples = p.samples.max(1) as u64;
                    if let (Some(s), Some(mid)) = (&mut self.session, mid) {
                        s.write(mid, Codec::Opus, MediaTime::new(self.ts, Frequency::FORTY_EIGHT_KHZ), p.data);
                    }
                    self.ts += samples;
                    self.due = Some(due + Duration::from_micros(samples * 1000 / 48));
                    self.now.position_ms.store(p.at_ms + samples / 48, Ordering::SeqCst);
                }
                None => {
                    if let Some(error) = self.eos.take() {
                        self.entry = None;
                        self.now.entry.store(-1, Ordering::SeqCst);
                        let _ = self.events.send(Event::Ended { entry, error });
                    }
                    self.due = None;
                    break;
                }
            }
        }
        // o PC travou por um tempo: segue do agora, sem despejar tudo de uma vez
        if let Some(due) = self.due {
            if now > due + Duration::from_millis(200) {
                self.due = Some(now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_waits_for_the_bot_audio() {
        let (events, mut ev) = tmpsc::unbounded_channel();
        let (_tx, rx) = mpsc::channel();
        let now = Arc::new(Now::default());
        let mut e = Engine { name: "Escutify".into(), rx, events, now: now.clone(), session: None, tracks: vec![], entry: None, queue: VecDeque::new(), eos: None, paused: false, due: None, ts: 0, epoch: Instant::now() };
        e.command(EngineCmd::Play { entry: 1, start_ms: 0 });
        e.command(EngineCmd::Packets { entry: 1, list: (0..30).map(|i| Packet { data: vec![0], at_ms: i * 20, samples: 960 }).collect() });
        e.command(EngineCmd::End { entry: 1, error: None });
        std::thread::sleep(Duration::from_millis(60));
        e.pump();
        // sem o áudio do bot na call: nada sai, nada se perde e o tempo não anda
        assert!(ev.try_recv().is_err());
        assert_eq!(e.queue.len(), 30);
        assert_eq!(now.position_ms.load(Ordering::SeqCst), 0);
        assert!(e.due.is_none());

        // música que falhou antes de tocar: avisa o fim mesmo sem conexão
        e.command(EngineCmd::Play { entry: 2, start_ms: 0 });
        e.command(EngineCmd::End { entry: 2, error: Some("falhou".into()) });
        e.pump();
        assert!(matches!(ev.try_recv(), Ok(Event::Ended { entry: 2, error: Some(_) })));
    }
}
