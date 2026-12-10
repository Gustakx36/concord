//! Motor de voz e tela do desktop: uma thread que dona da conexão WebRTC, do áudio e da
//! tela. A interface manda comandos (`VoiceCmd`) e lê o estado (`VoiceUi`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use concord_shared::{ClientMsg, ScreenInfo, TrackInfo, TrackKind, VoiceMember};
use str0m::format::Codec;
use str0m::media::{Frequency, MediaTime, Mid};
use str0m::Event;

use super::audio::{Audio, Controls};
use super::decode::{VideoSlot, Viewer};
use super::opus;
use super::quality::Preset;
use super::screen::{EncodedFrame, ScreenShare, Source};
use super::session::Session;
use super::sounds::{self, Sound};
use crate::config::Prefs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Connecting,
    Connected,
}

pub struct VoiceUi {
    pub channel: Option<i64>,
    pub status: Status,
    pub muted: bool,
    pub deafened: bool,
    pub sharing: Option<ScreenInfo>,
    /// codificador em uso na minha tela ("hardware" / "software")
    pub encoder: String,
    pub watching: Vec<String>,
    pub speaking: HashSet<String>,
    pub mic_level: f32,
    /// último quadro da tela de cada pessoa que está compartilhando (a interface desenha os que
    /// estou assistindo)
    pub screens: HashMap<String, Arc<VideoSlot>>,
    pub audio_error: Option<String>,
    /// quadros da minha tela enviados no último segundo
    pub sent_fps: f32,
    /// kbps da minha tela enviados no último segundo e o alvo do controle de banda
    pub sent_kbps: u32,
    pub target_kbps: u32,
}

pub enum VoiceCmd {
    Me(String),
    Join(i64),
    Leave,
    Joined(i64),
    Left(Option<String>),
    Offer { sdp: String, tracks: Vec<TrackInfo> },
    ScreenStopped(Option<String>),
    Members { channel: i64, members: Vec<VoiceMember> },
    SocketLost,
    Ready,
    ToggleMute,
    ToggleDeafen,
    /// ganhos/dispositivos mudaram nas preferências
    PrefsChanged { devices: bool },
    /// `quality`: "720p" ou "1080p" (media::quality)
    StartScreen { source: Source, quality: String, audio: bool },
    StopScreen,
    Watch(String),
    Unwatch(String),
    MicTest(bool),
    Moderate { user: String, action: String },
    /// leva alguém para outro canal de voz
    Move { user: String, channel: i64 },
    /// entra nesse canal assim que a conexão com o servidor ficar pronta (app reaberto)
    RejoinWhenReady(i64),
    /// nome do bot de música (Escutify) no Concord: a voz dele é música e ganha o buffer do som
    /// da tela (200 ms), para não picotar
    MusicBot(Option<String>),
}

#[derive(Clone)]
pub struct Voice {
    tx: mpsc::Sender<VoiceCmd>,
    pub ui: Arc<Mutex<VoiceUi>>,
}

impl Voice {
    pub fn send(&self, cmd: VoiceCmd) {
        let _ = self.tx.send(cmd);
    }
}

pub type WsOut = tokio::sync::mpsc::UnboundedSender<ClientMsg>;
pub type Toast = Arc<dyn Fn(String, bool) + Send + Sync>;

pub fn start(ws: WsOut, prefs: Arc<Mutex<Prefs>>, ctx: egui::Context, toast: Toast) -> Voice {
    let ui = Arc::new(Mutex::new(VoiceUi {
        channel: None,
        status: Status::Idle,
        muted: false,
        deafened: false,
        sharing: None,
        encoder: String::new(),
        watching: vec![],
        speaking: HashSet::new(),
        mic_level: 0.0,
        screens: HashMap::new(),
        audio_error: None,
        sent_fps: 0.0,
        sent_kbps: 0,
        target_kbps: 0,
    }));
    let (tx, rx) = mpsc::channel();
    let (mic_tx, mic_rx) = mpsc::channel();
    let (video_tx, video_rx) = mpsc::channel();
    let (sa_tx, sa_rx) = mpsc::channel();
    let p = prefs.lock().unwrap().clone();
    let engine = Engine {
        rx,
        ws,
        prefs,
        ctx,
        ui: ui.clone(),
        toast,
        me: String::new(),
        controls: Controls::new(p.mic_gain, p.master_gain),
        audio: None,
        mic_tx,
        mic_rx,
        video_tx,
        video_rx,
        screen_audio_tx: sa_tx,
        screen_audio_rx: sa_rx,
        session: None,
        tracks: vec![],
        channel: None,
        rejoin: None,
        mic_test: false,
        screen: None,
        viewers: HashMap::new(),
        self_view: None,
        decoders: HashMap::new(),
        muted_before_deafen: false,
        last_spoke: HashMap::new(),
        last_pli: HashMap::new(),
        voice_ts: 0,
        screen_audio_ts: 0,
        video_start: None,
        last_levels: Instant::now(),
        sent: 0,
        sent_bytes: 0,
        sent_since: Instant::now(),
        screen_preset: None,
        screen_bitrate: 0,
        clean_reports: 0,
        music_bot: None,
        roster: None,
        last_sound: Instant::now() - Duration::from_secs(1),
    };
    std::thread::Builder::new()
        .name("voice".into())
        .spawn(move || {
            super::boost_thread();
            engine.run()
        })
        .expect("thread de voz");
    Voice { tx, ui }
}

struct Engine {
    rx: mpsc::Receiver<VoiceCmd>,
    ws: WsOut,
    prefs: Arc<Mutex<Prefs>>,
    ctx: egui::Context,
    ui: Arc<Mutex<VoiceUi>>,
    toast: Toast,
    me: String,
    controls: Arc<Controls>,
    audio: Option<Audio>,
    mic_tx: mpsc::Sender<Vec<u8>>,
    mic_rx: mpsc::Receiver<Vec<u8>>,
    video_tx: mpsc::Sender<EncodedFrame>,
    video_rx: mpsc::Receiver<EncodedFrame>,
    screen_audio_tx: mpsc::Sender<Vec<u8>>,
    screen_audio_rx: mpsc::Receiver<Vec<u8>>,
    session: Option<Session>,
    tracks: Vec<TrackInfo>,
    channel: Option<i64>,
    rejoin: Option<i64>,
    mic_test: bool,
    screen: Option<ScreenShare>,
    viewers: HashMap<String, Viewer>,
    /// minha própria tela, decodificada aqui mesmo (assistir a si mesmo não passa pelo servidor)
    self_view: Option<(Viewer, Option<Instant>)>,
    decoders: HashMap<String, opus::Decoder>,
    muted_before_deafen: bool,
    last_spoke: HashMap<String, Instant>,
    /// último pedido de quadro completo por pessoa (no máximo um a cada 300 ms)
    last_pli: HashMap<String, Instant>,
    voice_ts: u64,
    screen_audio_ts: u64,
    video_start: Option<Instant>,
    last_levels: Instant,
    sent: u32,
    sent_bytes: u64,
    sent_since: Instant,
    /// qualidade da minha tela e o bitrate atual (entre o piso e o teto dela)
    screen_preset: Option<&'static Preset>,
    screen_bitrate: u32,
    /// relatórios seguidos sem perda (para subir o bitrate devagar)
    clean_reports: u32,
    music_bot: Option<String>,
    /// última lista de quem está no meu canal de voz (None até eu aparecer nela): os sons
    /// de entrar/sair/tela/assistir saem da diferença entre ela e a nova
    roster: Option<Vec<VoiceMember>>,
    last_sound: Instant,
}

fn key(user: &str, kind: TrackKind) -> String {
    format!("{user}:{kind:?}")
}

impl Engine {
    fn run(mut self) {
        loop {
            let wait = if self.session.is_some() { Duration::from_millis(2) } else { Duration::from_millis(50) };
            match self.rx.recv_timeout(wait) {
                Ok(cmd) => self.command(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(cmd) = self.rx.try_recv() {
                self.command(cmd);
            }
            self.pump();
            if self.last_levels.elapsed() >= Duration::from_millis(100) {
                self.last_levels = Instant::now();
                self.levels();
            }
        }
    }

    fn ui(&self) -> std::sync::MutexGuard<'_, VoiceUi> {
        self.ui.lock().unwrap()
    }

    fn repaint(&self) {
        self.ctx.request_repaint();
    }

    fn send_ws(&self, m: ClientMsg) {
        let _ = self.ws.send(m);
    }

    fn mine(&self, kind: TrackKind) -> Option<Mid> {
        self.tracks.iter().find(|t| t.user == self.me && t.kind == kind).map(|t| Mid::from(t.mid.as_str()))
    }

    /// Envia o que o microfone/tela produziram e processa o que chegou.
    fn pump(&mut self) {
        let mic: Vec<Vec<u8>> = self.mic_rx.try_iter().collect();
        let video: Vec<EncodedFrame> = self.video_rx.try_iter().collect();
        let screen_audio: Vec<Vec<u8>> = self.screen_audio_rx.try_iter().collect();
        if self.session.is_none() {
            return;
        }
        let (voice_mid, screen_mid, sa_mid) = (self.mine(TrackKind::Voice), self.mine(TrackKind::Screen), self.mine(TrackKind::ScreenAudio));
        let s = self.session.as_mut().unwrap();
        for pkt in mic {
            if let Some(mid) = voice_mid {
                s.write(mid, Codec::Opus, MediaTime::new(self.voice_ts, Frequency::FORTY_EIGHT_KHZ), pkt);
            }
            self.voice_ts += opus::FRAME as u64;
        }
        for pkt in screen_audio {
            if let Some(mid) = sa_mid {
                s.write(mid, Codec::Opus, MediaTime::new(self.screen_audio_ts, Frequency::FORTY_EIGHT_KHZ), pkt);
            }
            self.screen_audio_ts += opus::FRAME as u64;
        }
        for f in video {
            if let Some((v, start)) = &mut self.self_view {
                let t0 = *start.get_or_insert(f.at);
                if v.feed(Arc::from(f.data.as_slice()), true, f.at.duration_since(t0).as_secs_f64(), f.at) {
                    if let Some(sc) = &self.screen {
                        sc.force_keyframe();
                    }
                }
            }
            if let Some(mid) = screen_mid {
                let start = *self.video_start.get_or_insert(f.at);
                let ts = f.at.duration_since(start).as_micros() as u64 * 9 / 100;
                self.sent_bytes += f.data.len() as u64;
                s.write(mid, Codec::H264, MediaTime::new(ts, Frequency::NINETY_KHZ), f.data);
                self.sent += 1;
            }
        }
        if self.sent_since.elapsed() >= Duration::from_secs(1) {
            let secs = self.sent_since.elapsed().as_secs_f32();
            let fps = self.sent as f32 / secs;
            let kbps = (self.sent_bytes as f32 * 8.0 / 1000.0 / secs) as u32;
            self.sent = 0;
            self.sent_bytes = 0;
            self.sent_since = Instant::now();
            let mut ui = self.ui.lock().unwrap();
            ui.sent_fps = fps;
            ui.sent_kbps = kbps;
            ui.target_kbps = self.screen_bitrate / 1000;
        }
        s.poll();
        let events = std::mem::take(&mut s.events);
        let (connected, failed) = (s.connected, s.failed);
        let started = s.started;
        for e in events {
            self.event(e);
        }
        if connected && self.ui().status != Status::Connected {
            self.ui().status = Status::Connected;
            self.repaint();
        }
        if failed || (!connected && started.elapsed() > Duration::from_secs(25)) {
            let ch = self.channel;
            (self.toast)("A conexão de áudio caiu. Reconectando…".into(), true);
            self.send_ws(ClientMsg::VoiceLeave);
            self.teardown();
            if let Some(ch) = ch {
                self.join(ch);
            }
        }
    }

    fn gain_for(&self, user: &str, kind: TrackKind) -> f32 {
        let p = self.prefs.lock().unwrap();
        match kind {
            TrackKind::Voice if p.local_mute.get(user).copied().unwrap_or(false) => 0.0,
            TrackKind::Voice => p.voice_volume.get(user).copied().unwrap_or(1.0),
            _ => p.screen_volume.get(user).copied().unwrap_or(1.0),
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::MediaData(data) => {
                let mid = data.mid.to_string();
                let Some(info) = self.tracks.iter().find(|t| t.mid == mid).cloned() else { return };
                if info.user == self.me {
                    return;
                }
                match info.kind {
                    TrackKind::Voice | TrackKind::ScreenAudio => {
                        let gain = self.gain_for(&info.user, info.kind);
                        let dec = match self.decoders.entry(mid) {
                            std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                            std::collections::hash_map::Entry::Vacant(v) => match opus::Decoder::new() {
                                Ok(d) => v.insert(d),
                                Err(_) => return,
                            },
                        };
                        let pcm = dec.decode(Some(&data.data));
                        let buffered = info.kind == TrackKind::ScreenAudio || self.music_bot.as_deref() == Some(info.user.as_str());
                        if let Some(a) = &self.audio {
                            a.mixer.push(&key(&info.user, info.kind), pcm, gain, buffered);
                        }
                    }
                    TrackKind::Screen => {
                        let Some(v) = self.viewers.get_mut(&info.user) else { return };
                        // perdeu pacote ou o decodificador perdeu a sequência: pede um quadro completo
                        if v.feed(data.data, data.contiguous, data.time.as_seconds(), data.network_time) {
                            let due = self.last_pli.get(&info.user).is_none_or(|t| t.elapsed() >= Duration::from_millis(300));
                            if let (true, Some(s)) = (due, &mut self.session) {
                                s.request_keyframe(data.mid);
                                self.last_pli.insert(info.user.clone(), Instant::now());
                            }
                        }
                    }
                }
            }
            Event::KeyframeRequest(_) => {
                if let Some(s) = &self.screen {
                    s.force_keyframe();
                }
            }
            Event::MediaEgressStats(st) => {
                if let Some(loss) = st.loss {
                    if Some(st.mid) == self.mine(TrackKind::Screen) {
                        self.adapt_bitrate(loss);
                    }
                }
            }
            _ => {}
        }
    }

    /// Controle de banda da minha tela, pela perda que o servidor reporta a cada segundo:
    /// perdeu pacote, desce; vários segundos limpos, sobe devagar. Nunca abaixo do piso (50%
    /// do máximo: abaixo disso a tela pixela) nem acima do máximo da qualidade.
    fn adapt_bitrate(&mut self, loss: f32) {
        let (Some(share), Some(p)) = (&self.screen, self.screen_preset) else { return };
        let cur = self.screen_bitrate as f32;
        let next = if loss > 0.10 {
            self.clean_reports = 0;
            cur * 0.80
        } else if loss > 0.02 {
            self.clean_reports = 0;
            cur * 0.92
        } else {
            self.clean_reports += 1;
            if self.clean_reports >= 3 {
                cur * 1.06
            } else {
                cur
            }
        };
        let next = (next as u32).clamp(p.floor(), p.max);
        if next != self.screen_bitrate {
            self.screen_bitrate = next;
            share.set_bitrate(next);
        }
    }

    /// Quem está falando (a cada 100 ms) e o medidor do microfone.
    fn levels(&mut self) {
        let now = Instant::now();
        let mic = self.controls.mic_level.get();
        if mic > 0.012 && !self.me.is_empty() {
            self.last_spoke.insert(self.me.clone(), now);
        }
        if let Some(a) = &self.audio {
            for (k, level) in a.mixer.levels() {
                if let Some(user) = k.strip_suffix(":Voice") {
                    if level > 0.008 {
                        self.last_spoke.insert(user.to_string(), now);
                    }
                }
            }
        }
        let speaking: HashSet<String> = self.last_spoke.iter().filter(|(_, t)| now.duration_since(**t) < Duration::from_millis(350)).map(|(n, _)| n.clone()).collect();
        let mut ui = self.ui.lock().unwrap();
        // o medidor do microfone só aparece nos Ajustes (teste do microfone)
        let changed = ui.speaking != speaking || (self.mic_test && (ui.mic_level - mic).abs() > 0.02);
        ui.speaking = speaking;
        ui.mic_level = mic;
        drop(ui);
        if changed {
            self.repaint();
        }
    }

    fn ensure_audio(&mut self) {
        if self.audio.is_some() {
            return;
        }
        let p = self.prefs.lock().unwrap().clone();
        self.controls.mic_gain.set(p.mic_gain);
        self.controls.master.set(p.master_gain);
        self.controls.set_fx(p.mic_fx());
        let a = Audio::start(&p.mic_id, &p.out_id, self.controls.clone(), self.mic_tx.clone());
        if let Some(e) = &a.error {
            (self.toast)(format!("Áudio: {e}"), true);
        }
        self.ui().audio_error = a.error.clone();
        self.audio = Some(a);
    }

    /// Toca um som da interface (se ligados nos ajustes). Na chamada vai pelo mixer; fora
    /// dela, abre a saída só para o som.
    fn sound(&mut self, s: Sound) {
        let (on, out_id, master) = {
            let p = self.prefs.lock().unwrap();
            (p.sounds, p.out_id.clone(), p.master_gain)
        };
        // várias mudanças juntas (ex.: entrar num canal cheio) tocam um som só
        if !on || self.last_sound.elapsed() < Duration::from_millis(150) {
            return;
        }
        self.last_sound = Instant::now();
        let samples = sounds::render(s);
        match &self.audio {
            Some(a) => a.mixer.play_sfx(&samples),
            None => sounds::play_alone(&out_id, samples, master),
        }
    }

    /// Mutar/desligar o som: toca o som certo pela mudança.
    fn toggle_sound(&mut self, before: (bool, bool)) {
        let after = {
            let ui = self.ui();
            (ui.muted, ui.deafened)
        };
        if let Some(s) = sounds::toggle_sound(before, after) {
            self.sound(s);
        }
    }

    fn release_audio(&mut self) {
        if self.channel.is_none() && !self.mic_test {
            self.audio = None;
            self.controls.mic_level.set(0.0);
        }
    }

    fn join(&mut self, channel: i64) {
        if self.channel == Some(channel) && self.ui().status != Status::Idle {
            return;
        }
        self.teardown_session();
        self.ensure_audio();
        self.roster = None;
        self.channel = Some(channel);
        self.rejoin = Some(channel);
        {
            let mut ui = self.ui();
            ui.channel = Some(channel);
            ui.status = Status::Connecting;
            ui.sharing = None;
            ui.watching.clear();
        }
        self.send_ws(ClientMsg::VoiceJoin { channel });
        self.repaint();
    }

    /// Para de mostrar a minha própria tela.
    fn stop_self_view(&mut self) {
        if self.self_view.take().is_some() {
            let me = self.me.clone();
            let mut ui = self.ui();
            ui.watching.retain(|u| *u != me);
            if let Some(slot) = ui.screens.remove(&me) {
                slot.clear();
            }
        }
    }

    fn teardown_session(&mut self) {
        self.stop_self_view();
        self.session = None;
        self.tracks.clear();
        self.decoders.clear();
        self.viewers.clear();
        self.screen = None;
        self.video_start = None;
        self.controls.sending.store(false, Ordering::Relaxed);
        if let Some(a) = &self.audio {
            a.mixer.clear();
        }
    }

    fn teardown(&mut self) {
        let was_in = self.roster.take().is_some();
        self.teardown_session();
        self.channel = None;
        self.release_audio();
        if was_in {
            self.sound(Sound::Leave);
        }
        {
            let mut ui = self.ui();
            ui.channel = None;
            ui.status = Status::Idle;
            ui.sharing = None;
            ui.watching.clear();
            ui.screens.clear();
            ui.speaking.clear();
        }
        self.repaint();
    }

    fn send_state(&self) {
        if self.channel.is_some() {
            let ui = self.ui();
            self.send_ws(ClientMsg::VoiceState { muted: ui.muted, deafened: ui.deafened });
        }
    }

    fn apply_mute(&self) {
        let ui = self.ui();
        self.controls.muted.store(ui.muted, Ordering::Relaxed);
        self.controls.deafened.store(ui.deafened, Ordering::Relaxed);
    }

    fn apply_gains(&self) {
        let Some(a) = &self.audio else { return };
        for t in &self.tracks {
            if t.user != self.me && t.kind != TrackKind::Screen {
                a.mixer.set_gain(&key(&t.user, t.kind), self.gain_for(&t.user, t.kind));
            }
        }
    }

    fn offer(&mut self, sdp: String, tracks: Vec<TrackInfo>) {
        if self.channel.is_none() {
            return;
        }
        self.tracks = tracks;
        let answer = match &mut self.session {
            Some(s) => s.accept(&sdp),
            None => match Session::new(&sdp) {
                Ok((s, answer)) => {
                    self.session = Some(s);
                    Ok(answer)
                }
                Err(e) => Err(e),
            },
        };
        match answer {
            Ok(sdp) => {
                self.send_ws(ClientMsg::RtcAnswer { sdp });
                self.controls.sending.store(true, Ordering::Relaxed);
            }
            Err(e) => {
                (self.toast)(format!("Falha na chamada: {e}"), true);
                self.send_ws(ClientMsg::VoiceLeave);
                self.teardown();
                return;
            }
        }
        // quem saiu da chamada / parou a tela: some do mixer e dos decodificadores
        let live: HashSet<String> = self.tracks.iter().map(|t| t.mid.clone()).collect();
        self.decoders.retain(|mid, _| live.contains(mid));
        if let Some(a) = &self.audio {
            for (k, _) in a.mixer.levels() {
                let still = self.tracks.iter().any(|t| key(&t.user, t.kind) == k);
                if !still {
                    a.mixer.remove(&k);
                }
            }
        }
        let screens: HashSet<String> = self.tracks.iter().filter(|t| t.kind == TrackKind::Screen && t.user != self.me).map(|t| t.user.clone()).collect();
        self.viewers.retain(|u, _| screens.contains(u));
        self.last_pli.retain(|u, _| screens.contains(u));
        let mut ui = self.ui.lock().unwrap();
        let me = self.me.clone();
        let own = self.self_view.is_some();
        ui.screens.retain(|u, _| screens.contains(u) || (own && *u == me));
        for user in screens {
            if !self.viewers.contains_key(&user) {
                let slot = VideoSlot::new();
                ui.screens.insert(user.clone(), slot.clone());
                self.viewers.insert(user.clone(), Viewer::start(user, slot, self.ctx.clone()));
            }
        }
        drop(ui);
        self.apply_gains();
    }

    fn command(&mut self, cmd: VoiceCmd) {
        match cmd {
            VoiceCmd::Me(name) => self.me = name,
            VoiceCmd::MusicBot(name) => self.music_bot = name,
            VoiceCmd::Join(ch) => self.join(ch),
            VoiceCmd::Leave => {
                self.rejoin = None;
                self.send_ws(ClientMsg::VoiceLeave);
                self.teardown();
            }
            VoiceCmd::Joined(ch) => {
                self.ui().channel = Some(ch);
                self.send_state();
            }
            VoiceCmd::Left(reason) => {
                self.rejoin = None;
                self.teardown();
                if let Some(r) = reason {
                    (self.toast)(r, true);
                }
            }
            VoiceCmd::Offer { sdp, tracks } => self.offer(sdp, tracks),
            VoiceCmd::ScreenStopped(reason) => {
                self.stop_self_view();
                self.screen = None;
                self.ui().sharing = None;
                if let Some(r) = reason {
                    (self.toast)(r, true);
                }
                self.repaint();
            }
            VoiceCmd::Members { channel, members } => {
                if Some(channel) == self.channel {
                    let watching = self.ui().watching.clone();
                    if let Some(s) = sounds::roster_sound(&self.me, self.roster.as_deref(), &members, &watching) {
                        self.sound(s);
                    }
                    if self.roster.is_some() || members.iter().any(|m| m.name == self.me) {
                        self.roster = Some(members.clone());
                    }
                    let sharing: HashSet<&str> = members.iter().filter(|m| m.screen.is_some()).map(|m| m.name.as_str()).collect();
                    self.ui().watching.retain(|u| sharing.contains(u.as_str()));
                }
            }
            VoiceCmd::SocketLost => {
                if self.channel.is_some() {
                    let ch = self.rejoin;
                    self.teardown();
                    self.rejoin = ch;
                }
            }
            VoiceCmd::Ready => {
                if let Some(ch) = self.rejoin.take() {
                    self.join(ch);
                }
            }
            VoiceCmd::ToggleMute => {
                let mut ui = self.ui();
                let before = (ui.muted, ui.deafened);
                ui.muted = !ui.muted;
                if !ui.muted && ui.deafened {
                    ui.deafened = false;
                }
                drop(ui);
                self.apply_mute();
                self.send_state();
                self.toggle_sound(before);
                self.repaint();
            }
            VoiceCmd::ToggleDeafen => {
                let mut ui = self.ui.lock().unwrap();
                let before = (ui.muted, ui.deafened);
                ui.deafened = !ui.deafened;
                if ui.deafened {
                    self.muted_before_deafen = ui.muted;
                    ui.muted = true;
                } else {
                    ui.muted = self.muted_before_deafen;
                }
                drop(ui);
                self.apply_mute();
                self.send_state();
                self.toggle_sound(before);
                self.repaint();
            }
            VoiceCmd::PrefsChanged { devices } => {
                let p = self.prefs.lock().unwrap().clone();
                self.controls.mic_gain.set(p.mic_gain);
                self.controls.master.set(p.master_gain);
                self.controls.set_fx(p.mic_fx());
                self.apply_gains();
                if devices && self.audio.is_some() {
                    self.audio = None;
                    self.ensure_audio();
                }
            }
            VoiceCmd::StartScreen { source, quality, audio } => {
                if self.channel.is_none() {
                    return;
                }
                self.stop_self_view();
                self.screen = None;
                let preset = super::quality::preset(&quality);
                let sa = audio.then(|| self.screen_audio_tx.clone());
                match ScreenShare::start(source, preset, self.video_tx.clone(), sa) {
                    Ok(share) => {
                        let has_audio = share.has_audio();
                        let quality = preset.wire.to_string();
                        let mut ui = self.ui();
                        ui.encoder = share.encoder_name().to_string();
                        ui.sharing = Some(ScreenInfo { quality: quality.clone(), audio: has_audio });
                        drop(ui);
                        self.screen = Some(share);
                        self.screen_preset = Some(preset);
                        self.screen_bitrate = preset.start();
                        self.clean_reports = 0;
                        self.video_start = None;
                        self.send_ws(ClientMsg::ScreenStart { quality, audio: has_audio });
                    }
                    Err(e) => (self.toast)(format!("Não consegui compartilhar a tela: {e}"), true),
                }
                self.repaint();
            }
            VoiceCmd::StopScreen => {
                self.stop_self_view();
                self.screen = None;
                self.ui().sharing = None;
                self.send_ws(ClientMsg::ScreenStop);
                self.repaint();
            }
            VoiceCmd::Watch(user) if user == self.me => {
                // a própria tela: decodifica aqui o que sai do codificador (o que os outros veem)
                let Some(sc) = &self.screen else { return };
                sc.force_keyframe();
                let slot = VideoSlot::new();
                let mut ui = self.ui();
                ui.screens.insert(user.clone(), slot.clone());
                if !ui.watching.contains(&user) {
                    ui.watching.push(user.clone());
                }
                drop(ui);
                self.self_view = Some((Viewer::start(user, slot, self.ctx.clone()), None));
                self.repaint();
            }
            VoiceCmd::Unwatch(user) if user == self.me => {
                self.stop_self_view();
                self.repaint();
            }
            VoiceCmd::Watch(user) => {
                let mut ui = self.ui();
                if !ui.watching.contains(&user) {
                    ui.watching.push(user.clone());
                }
                drop(ui);
                self.send_ws(ClientMsg::Watch { user });
                self.repaint();
            }
            VoiceCmd::Unwatch(user) => {
                let mut ui = self.ui();
                ui.watching.retain(|u| *u != user);
                if let Some(slot) = ui.screens.get(&user) {
                    slot.clear();
                }
                drop(ui);
                self.send_ws(ClientMsg::Unwatch { user });
                self.repaint();
            }
            VoiceCmd::MicTest(on) => {
                self.mic_test = on;
                if on {
                    self.ensure_audio();
                } else {
                    self.release_audio();
                }
            }
            VoiceCmd::Moderate { user, action } => self.send_ws(ClientMsg::Moderate { user, action }),
            VoiceCmd::Move { user, channel } => self.send_ws(ClientMsg::Move { user, channel }),
            VoiceCmd::RejoinWhenReady(ch) => {
                if self.channel.is_none() {
                    self.rejoin = Some(ch);
                }
            }
        }
    }
}
