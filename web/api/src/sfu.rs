//! Mediador de mídia (SFU): recebe a voz e a tela de cada pessoa e repassa para os outros
//! do mesmo canal de voz, sem reconverter nada. Um socket UDP (porta 7880) para todo mundo
//! e, para redes que bloqueiam UDP, TCP na mesma porta (ICE-TCP, quadros RFC 4571).
//!
//! Sinalização: o servidor sempre faz a oferta SDP (pelo WebSocket) e o cliente só responde.
//! O estado desejado de cada pessoa (o que ela envia e o que recebe) é recalculado a cada
//! negociação, então entrar, sair, compartilhar e assistir nunca deixam m-lines órfãs.
//!
//! Regra do str0m seguida à risca: toda mutação de um `Rtc` é seguida de um dreno completo
//! de `poll_output` até `Timeout` antes da próxima mutação no mesmo `Rtc`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use concord_shared::{perm, power, screen_preset, ScreenInfo, ServerMsg, TrackInfo, TrackKind, VoiceMember};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::{Codec, FormatParams};
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaData, MediaKind, Mid};
use str0m::net::{Protocol, Receive, TcpType, Transmit};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::hub::Hub;

/// sem conectar a mídia em 20 s: a porta 7880 provavelmente está bloqueada na rede da pessoa
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
const KEYFRAME_THROTTLE: Duration = Duration::from_millis(300);
/// "Disconnected" do ICE costuma ser passageiro (upload cheio ao abrir a tela, Wi-Fi oscilando):
/// só derruba a chamada se não voltar nesse tempo (o navegador desiste em ~30 s)
const ICE_GRACE: Duration = Duration::from_secs(15);
/// buffer do socket UDP de mídia (o kernel limita a net.core.rmem_max/wmem_max)
const UDP_BUFFER: usize = 8 * 1024 * 1024;
/// pacotes lidos de uma vez antes de voltar ao laço (uma rajada de quadro completo inteira)
const UDP_BATCH: usize = 256;

pub const PT_OPUS: u8 = 111;
pub const PT_H264: u8 = 102;
pub const PT_H264_RTX: u8 = 103;
/// H.264 Constrained Baseline: todo navegador e todo codificador por hardware fazem
pub const H264_PROFILE: u32 = 0x42e01f;

pub enum SfuCmd {
    Join { session: u64, name: String, admin: bool, channel: i64 },
    Leave { session: u64 },
    Answer { session: u64, sdp: String },
    State { session: u64, muted: bool, deafened: bool },
    ScreenStart { session: u64, quality: String, audio: bool },
    ScreenStop { session: u64 },
    Watch { session: u64, user: String },
    Unwatch { session: u64, user: String },
    Moderate { session: u64, name: String, admin: bool, user: String, action: String },
    Move { session: u64, name: String, admin: bool, user: String, channel: i64 },
    /// canais/regras mudaram: reavalia quem pode continuar, falar e compartilhar
    PermsChanged,
}

pub type SfuHandle = mpsc::UnboundedSender<SfuCmd>;

enum NetIn {
    TcpOpen { peer: SocketAddr, tx: mpsc::UnboundedSender<Vec<u8>> },
    TcpData { peer: SocketAddr, data: Vec<u8> },
    TcpClosed { peer: SocketAddr },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TState {
    ToOpen,
    Negotiating(Mid),
    Open(Mid),
    ToStop(Mid),
    NegotiatingStop(Mid),
}

impl TState {
    fn open(self) -> Option<Mid> {
        match self {
            TState::Open(m) => Some(m),
            _ => None,
        }
    }
    /// conta como presente para o estado desejado (aberta ou a caminho)
    fn live(self) -> bool {
        matches!(self, TState::ToOpen | TState::Negotiating(_) | TState::Open(_))
    }
}

/// Mídia que trafega numa m-line. `user` = de quem é a mídia.
#[derive(Debug)]
struct Track {
    user: String,
    kind: TrackKind,
    /// true: o servidor recebe da pessoa; false: o servidor envia para a pessoa
    incoming: bool,
    state: TState,
}

struct Peer {
    session: u64,
    name: String,
    admin: bool,
    channel: i64,
    rtc: Rtc,
    muted: bool,
    deafened: bool,
    server_muted: bool,
    /// um moderador bloqueou a tela
    screen_blocked: bool,
    can_speak: bool,
    screen: Option<ScreenInfo>,
    watching: HashSet<String>,
    tracks: Vec<Track>,
    pending: Option<(SdpPendingOffer, Instant)>,
    joined: Instant,
    connected: bool,
    dead: Option<String>,
    /// desde quando o ICE está "Disconnected" (None = conectado)
    ice_lost: Option<Instant>,
    last_keyframe_request: Option<Instant>,
    /// quadro completo pedido e ainda não enviado (limitado pelo throttle ou tela negociando)
    keyframe_wanted: Option<KeyframeRequestKind>,
}

impl Peer {
    fn track_infos(&self) -> Vec<TrackInfo> {
        self.tracks
            .iter()
            .filter_map(|t| match t.state {
                TState::Negotiating(m) | TState::Open(m) => Some(TrackInfo { mid: m.to_string(), user: t.user.clone(), kind: t.kind }),
                _ => None,
            })
            .collect()
    }

    fn incoming_kind(&self, mid: Mid) -> Option<TrackKind> {
        self.tracks.iter().find(|t| t.incoming && t.state.open() == Some(mid)).map(|t| t.kind)
    }

    // só m-lines abertas: uma antiga ainda fechando não pode esconder a nova
    fn incoming_mid(&self, kind: TrackKind) -> Option<Mid> {
        self.tracks.iter().filter(|t| t.incoming && t.kind == kind).find_map(|t| t.state.open())
    }

    fn outgoing_mid(&self, user: &str, kind: TrackKind) -> Option<Mid> {
        self.tracks.iter().filter(|t| !t.incoming && t.kind == kind && t.user == user).find_map(|t| t.state.open())
    }

    fn member(&self) -> VoiceMember {
        VoiceMember {
            name: self.name.clone(),
            muted: self.muted,
            deafened: self.deafened,
            server_muted: self.server_muted,
            can_speak: self.can_speak,
            screen: self.screen.clone(),
            screen_blocked: self.screen_blocked,
            watching: {
                let mut w: Vec<String> = self.watching.iter().cloned().collect();
                w.sort();
                w
            },
        }
    }
}

struct Net {
    udp: Arc<UdpSocket>,
    tcp: HashMap<SocketAddr, mpsc::UnboundedSender<Vec<u8>>>,
}

impl Net {
    fn send(&self, t: Transmit) {
        match t.proto {
            Protocol::Udp => {
                // UDP: se o buffer do sistema estiver cheio, o pacote cai (como na rede)
                let _ = self.udp.try_send_to(&t.contents, t.destination);
            }
            Protocol::Tcp => {
                if let Some(tx) = self.tcp.get(&t.destination) {
                    let mut framed = Vec::with_capacity(t.contents.len() + 2);
                    framed.extend_from_slice(&(t.contents.len() as u16).to_be_bytes());
                    framed.extend_from_slice(&t.contents);
                    let _ = tx.send(framed);
                }
            }
            _ => {}
        }
    }
}

/// Dreno completo depois de uma mutação.
fn drain(p: &mut Peer, net: &Net, events: &mut VecDeque<(u64, Event)>) {
    if p.dead.is_some() {
        return;
    }
    loop {
        if !p.rtc.is_alive() {
            p.dead.get_or_insert_with(|| "A conexão de áudio caiu.".into());
            return;
        }
        match p.rtc.poll_output() {
            Ok(Output::Timeout(_)) => return,
            Ok(Output::Transmit(t)) => net.send(t),
            Ok(Output::Event(e)) => events.push_back((p.session, e)),
            Err(e) => {
                warn!("voz de '{}': {e}", p.name);
                p.dead = Some("A conexão de áudio caiu.".into());
                return;
            }
        }
    }
}

/// Envia o pedido de quadro completo pendente, se der; senão continua pendente.
fn send_keyframe(p: &mut Peer, net: &Net, events: &mut VecDeque<(u64, Event)>) {
    let Some(kind) = p.keyframe_wanted.take() else { return };
    // parou de compartilhar: não há mais o que pedir
    if p.screen.is_none() || p.dead.is_some() {
        return;
    }
    let mid = p.incoming_mid(TrackKind::Screen);
    let throttled = p.last_keyframe_request.is_some_and(|t| t.elapsed() < KEYFRAME_THROTTLE);
    let (Some(mid), false) = (mid, throttled) else {
        p.keyframe_wanted = Some(kind);
        return;
    };
    if let Some(mut w) = p.rtc.writer(mid) {
        let _ = w.request_keyframe(None, kind);
        p.last_keyframe_request = Some(Instant::now());
        drain(p, net, events);
    } else {
        p.keyframe_wanted = Some(kind);
    }
}

fn media_kind(k: TrackKind) -> MediaKind {
    match k {
        TrackKind::Screen => MediaKind::Video,
        TrackKind::Voice | TrackKind::ScreenAudio => MediaKind::Audio,
    }
}

/// id de stream (a=msid) só com caracteres válidos: o mesmo para a tela e o som dela
fn stream_id(user: &str, kind: TrackKind) -> String {
    let prefix = if kind == TrackKind::Voice { "v" } else { "s" };
    format!("{prefix}{}", hex::encode(user.as_bytes()))
}

struct Sfu {
    hub: Arc<Hub>,
    net: Net,
    udp_public: SocketAddr,
    tcp_public: SocketAddr,
    peers: Vec<Peer>,
    events: VecDeque<(u64, Event)>,
    dirty: HashSet<i64>,
    /// silenciado/tela bloqueada por moderador: vale até alguém liberar, mesmo saindo e
    /// voltando da voz (senão bastava reconectar para se liberar)
    held: HashMap<String, Held>,
}

#[derive(Default, Clone, Copy)]
struct Held {
    muted: bool,
    screen: bool,
}

pub async fn start(hub: Arc<Hub>, port: u16, public_ip: std::net::IpAddr) -> std::io::Result<SfuHandle> {
    str0m::crypto::from_feature_flags().install_process_default();
    let udp = UdpSocket::bind(("0.0.0.0", port)).await?;
    // o padrão do Linux (208 KB) não cabe um quadro completo de 1080p chegando de rajada:
    // o kernel descartava pacotes, o que pedia outro quadro completo, que descartava de novo
    let sock = socket2::SockRef::from(&udp);
    let _ = sock.set_recv_buffer_size(UDP_BUFFER);
    let _ = sock.set_send_buffer_size(UDP_BUFFER);
    info!(
        "mídia: buffer UDP {} KB recepção / {} KB envio",
        sock.recv_buffer_size().unwrap_or(0) / 1024,
        sock.send_buffer_size().unwrap_or(0) / 1024
    );
    let udp = Arc::new(udp);
    let tcp = TcpListener::bind(("0.0.0.0", port)).await?;
    let public = SocketAddr::new(public_ip, port);
    info!("mídia: UDP e TCP {port} (anunciado como {public})");

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (net_tx, net_rx) = mpsc::unbounded_channel();
    tokio::spawn(accept_tcp(tcp, net_tx));
    let sfu = Sfu {
        hub,
        net: Net { udp: udp.clone(), tcp: HashMap::new() },
        udp_public: public,
        tcp_public: public,
        peers: vec![],
        events: VecDeque::new(),
        dirty: HashSet::new(),
        held: HashMap::new(),
    };
    tokio::spawn(sfu.run(udp, cmd_rx, net_rx));
    Ok(cmd_tx)
}

async fn accept_tcp(listener: TcpListener, tx: mpsc::UnboundedSender<NetIn>) {
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let _ = stream.set_nodelay(true);
        tokio::spawn(tcp_conn(stream, peer, tx.clone()));
    }
}

/// Uma conexão ICE-TCP: quadros com 2 bytes de tamanho (RFC 4571).
async fn tcp_conn(stream: TcpStream, peer: SocketAddr, tx: mpsc::UnboundedSender<NetIn>) {
    let (mut rd, mut wr) = stream.into_split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    if tx.send(NetIn::TcpOpen { peer, tx: out_tx }).is_err() {
        return;
    }
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            if wr.write_all(&frame).await.is_err() {
                break;
            }
        }
    });
    let mut len = [0u8; 2];
    loop {
        if rd.read_exact(&mut len).await.is_err() {
            break;
        }
        let n = u16::from_be_bytes(len) as usize;
        let mut data = vec![0u8; n];
        if rd.read_exact(&mut data).await.is_err() {
            break;
        }
        if tx.send(NetIn::TcpData { peer, data }).is_err() {
            break;
        }
    }
    writer.abort();
    let _ = tx.send(NetIn::TcpClosed { peer });
}

impl Sfu {
    async fn run(mut self, udp: Arc<UdpSocket>, mut cmds: mpsc::UnboundedReceiver<SfuCmd>, mut net: mpsc::UnboundedReceiver<NetIn>) {
        let mut buf = vec![0u8; 2048];
        let mut next_tick = Instant::now();
        loop {
            self.settle();
            let wait = next_tick.saturating_duration_since(Instant::now());
            tokio::select! {
                r = udp.recv_from(&mut buf) => {
                    if let Ok((n, source)) = r {
                        self.input(Protocol::Udp, source, &buf[..n]);
                        // esvazia o que já chegou antes de settle(): numa rajada, cada volta do
                        // laço custava uma passada por todo mundo e o socket enchia
                        for _ in 0..UDP_BATCH {
                            let Ok((n, source)) = udp.try_recv_from(&mut buf) else { break };
                            self.input(Protocol::Udp, source, &buf[..n]);
                        }
                    }
                }
                Some(m) = net.recv() => match m {
                    NetIn::TcpOpen { peer, tx } => { self.net.tcp.insert(peer, tx); }
                    NetIn::TcpData { peer, data } => self.input(Protocol::Tcp, peer, &data),
                    NetIn::TcpClosed { peer } => { self.net.tcp.remove(&peer); }
                },
                Some(cmd) = cmds.recv() => self.command(cmd),
                _ = tokio::time::sleep(wait) => {}
            }
            // o tempo anda para todo mundo a cada ~5 ms (RTCP, retransmissões, consentimento ICE)
            let now = Instant::now();
            if now >= next_tick {
                next_tick = now + Duration::from_millis(5);
                let Sfu { peers, net, events, .. } = &mut self;
                for p in peers.iter_mut().filter(|p| p.dead.is_none()) {
                    if p.rtc.handle_input(Input::Timeout(now)).is_err() {
                        p.dead = Some("A conexão de áudio caiu.".into());
                    }
                    drain(p, net, events);
                    send_keyframe(p, net, events);
                }
                self.check_timeouts(now);
            }
        }
    }

    fn idx(&self, session: u64) -> Option<usize> {
        self.peers.iter().position(|p| p.session == session)
    }

    fn input(&mut self, proto: Protocol, source: SocketAddr, data: &[u8]) {
        let Ok(contents) = data.try_into() else { return };
        let destination = if proto == Protocol::Udp { self.udp_public } else { self.tcp_public };
        let input = Input::Receive(Instant::now(), Receive { proto, source, destination, contents });
        let Sfu { peers, net, events, .. } = self;
        if let Some(p) = peers.iter_mut().find(|p| p.dead.is_none() && p.rtc.accepts(&input)) {
            if let Err(e) = p.rtc.handle_input(input) {
                debug!("entrada recusada ({}): {e}", p.name);
            }
            drain(p, net, events);
        }
    }

    /// Processa eventos, negocia o que mudou, remove quem caiu e avisa os canais.
    fn settle(&mut self) {
        for _ in 0..8 {
            while let Some((session, ev)) = self.events.pop_front() {
                self.event(session, ev);
            }
            let dead: Vec<(u64, String)> = self.peers.iter().filter_map(|p| p.dead.clone().map(|r| (p.session, r))).collect();
            for (session, reason) in dead {
                self.remove(session, Some(reason));
            }
            for i in 0..self.peers.len() {
                self.negotiate(i);
            }
            if self.events.is_empty() {
                break;
            }
        }
        for channel in std::mem::take(&mut self.dirty) {
            let members: Vec<VoiceMember> = self.peers.iter().filter(|p| p.channel == channel).map(Peer::member).collect();
            self.hub.set_voice(channel, members);
        }
    }

    fn check_timeouts(&mut self, now: Instant) {
        for p in &mut self.peers {
            if p.dead.is_some() {
                continue;
            }
            if !p.connected && now.duration_since(p.joined) > CONNECT_TIMEOUT {
                p.dead = Some(
                    "Não consegui conectar o áudio: a porta 7880 (UDP/TCP) do servidor pode estar bloqueada na sua rede.".into(),
                );
            } else if p.ice_lost.is_some_and(|t| now.duration_since(t) > ICE_GRACE) {
                p.dead = Some("A conexão de áudio caiu.".into());
            } else if p.pending.as_ref().is_some_and(|(_, at)| now.duration_since(*at) > ANSWER_TIMEOUT) {
                p.dead = Some("O aparelho não respondeu à negociação da chamada.".into());
            }
        }
    }

    fn event(&mut self, session: u64, ev: Event) {
        match ev {
            Event::Connected => {
                if let Some(i) = self.idx(session) {
                    self.peers[i].connected = true;
                    info!("voz: '{}' conectou a mídia", self.peers[i].name);
                }
            }
            Event::IceConnectionStateChange(state) => {
                // não derruba na hora: check_timeouts dá ICE_GRACE para a conexão voltar
                if let Some(i) = self.idx(session) {
                    let p = &mut self.peers[i];
                    if matches!(state, IceConnectionState::Disconnected) {
                        if p.ice_lost.is_none() {
                            p.ice_lost = Some(Instant::now());
                            info!("voz: '{}' perdeu a conexão de mídia (aguardando voltar)", p.name);
                        }
                    } else if matches!(state, IceConnectionState::Connected | IceConnectionState::Completed) {
                        if let Some(t) = p.ice_lost.take() {
                            info!("voz: '{}' recuperou a conexão de mídia em {:.1} s", p.name, t.elapsed().as_secs_f32());
                        }
                    }
                }
            }
            Event::MediaData(data) => self.forward(session, data),
            Event::KeyframeRequest(req) => {
                // quem assiste pediu um quadro completo: repassa para quem compartilha
                let Some(i) = self.idx(session) else { return };
                let source = self.peers[i].tracks.iter().find(|t| !t.incoming && t.state.open() == Some(req.mid)).map(|t| t.user.clone());
                if let Some(source) = source {
                    let channel = self.peers[i].channel;
                    self.request_keyframe(&source, channel, req.kind);
                }
            }
            _ => {}
        }
    }

    /// Pede um quadro completo a quem compartilha. Se não der agora (throttle ou a tela ainda
    /// negociando), fica pendente e o tick tenta de novo: quem acabou de abrir a tela não pode
    /// ficar esperando um quadro completo que nunca foi pedido.
    fn request_keyframe(&mut self, user: &str, channel: i64, kind: KeyframeRequestKind) {
        let Sfu { peers, net, events, .. } = self;
        let Some(p) = peers.iter_mut().find(|p| p.name == user && p.channel == channel && p.dead.is_none()) else { return };
        if p.keyframe_wanted.is_none() {
            p.keyframe_wanted = Some(kind);
        }
        send_keyframe(p, net, events);
    }

    /// Repassa um quadro (áudio ou vídeo) para todos do canal que devem recebê-lo.
    fn forward(&mut self, session: u64, data: MediaData) {
        let Some(i) = self.idx(session) else { return };
        let p = &self.peers[i];
        let Some(kind) = p.incoming_kind(data.mid) else { return };
        // microfone mudo, silenciado por moderador ou sem permissão de falar: não sai daqui
        if kind == TrackKind::Voice && (p.muted || p.server_muted || !p.can_speak) {
            return;
        }
        let (name, channel) = (p.name.clone(), p.channel);
        if kind == TrackKind::Screen && !data.contiguous {
            // perdeu pacotes que não voltaram: pede um quadro completo
            self.request_keyframe(&name, channel, KeyframeRequestKind::Pli);
        }
        let Sfu { peers, net, events, .. } = self;
        for q in peers.iter_mut() {
            if q.session == session || q.channel != channel || q.dead.is_some() {
                continue;
            }
            // som desligado: não manda áudio (a pessoa não ouviria; economiza a banda dela)
            if q.deafened && kind != TrackKind::Screen {
                continue;
            }
            let Some(mid) = q.outgoing_mid(&name, kind) else { continue };
            let Some(w) = q.rtc.writer(mid) else { continue };
            let Some(pt) = w.match_params(data.params) else { continue };
            if let Err(e) = w.write(pt, data.network_time, data.time, data.data.clone()) {
                warn!("voz de '{}': falha ao repassar: {e}", q.name);
                q.dead = Some("A conexão de áudio caiu.".into());
            }
            drain(q, net, events);
        }
    }

    /// O que a pessoa deve enviar e receber agora: (dono da mídia, tipo, servidor recebe).
    fn desired(&self, i: usize) -> Vec<(String, TrackKind, bool)> {
        let p = &self.peers[i];
        let mut want = vec![(p.name.clone(), TrackKind::Voice, true)];
        if let Some(s) = &p.screen {
            want.push((p.name.clone(), TrackKind::Screen, true));
            if s.audio {
                want.push((p.name.clone(), TrackKind::ScreenAudio, true));
            }
        }
        for o in self.peers.iter().filter(|o| o.session != p.session && o.channel == p.channel && o.dead.is_none()) {
            want.push((o.name.clone(), TrackKind::Voice, false));
            if let Some(s) = &o.screen {
                if p.watching.contains(&o.name) {
                    want.push((o.name.clone(), TrackKind::Screen, false));
                    if s.audio {
                        want.push((o.name.clone(), TrackKind::ScreenAudio, false));
                    }
                }
            }
        }
        want
    }

    fn negotiate(&mut self, i: usize) {
        if self.peers[i].pending.is_some() || self.peers[i].dead.is_some() {
            return;
        }
        let want = self.desired(i);
        let Sfu { peers, net, events, hub, .. } = self;
        let p = &mut peers[i];

        // reconcilia: fecha o que não é mais desejado, abre o que falta. Uma m-line ainda em
        // negociação que deixou de ser desejada é fechada na próxima rodada, depois da resposta.
        let wanted = |t: &Track| want.iter().any(|(u, k, inc)| *u == t.user && *k == t.kind && *inc == t.incoming);
        p.tracks.retain(|t| t.state != TState::ToOpen || wanted(t));
        for t in &mut p.tracks {
            if let TState::Open(m) = t.state {
                if !wanted(t) {
                    t.state = TState::ToStop(m);
                }
            }
        }
        for (user, kind, incoming) in want {
            let present = p.tracks.iter().any(|t| t.user == user && t.kind == kind && t.incoming == incoming && t.state.live());
            if !present {
                p.tracks.push(Track { user, kind, incoming, state: TState::ToOpen });
            }
        }
        if !p.tracks.iter().any(|t| matches!(t.state, TState::ToOpen | TState::ToStop(_))) {
            return;
        }

        let mut api = p.rtc.sdp_api();
        for t in &mut p.tracks {
            match t.state {
                TState::ToOpen => {
                    let dir = if t.incoming { Direction::RecvOnly } else { Direction::SendOnly };
                    let mid = api.add_media(media_kind(t.kind), dir, Some(stream_id(&t.user, t.kind)), None, None);
                    t.state = TState::Negotiating(mid);
                }
                TState::ToStop(m) => {
                    api.stop_media(m);
                    t.state = TState::NegotiatingStop(m);
                }
                _ => {}
            }
        }
        let applied = api.apply();
        drain(p, net, events);
        let Some((offer, pending)) = applied else { return };
        p.pending = Some((pending, Instant::now()));
        hub.send_to(p.session, &ServerMsg::RtcOffer { sdp: offer.to_sdp_string(), tracks: p.track_infos() });
    }

    fn answer(&mut self, session: u64, sdp: String) {
        let Some(i) = self.idx(session) else { return };
        let mut opened_screens = vec![];
        {
            let Sfu { peers, net, events, .. } = self;
            let p = &mut peers[i];
            let Some((pending, _)) = p.pending.take() else { return };
            let answer = match SdpAnswer::from_sdp_string(&sdp) {
                Ok(a) => a,
                Err(e) => {
                    warn!("voz de '{}': resposta SDP inválida: {e}", p.name);
                    p.dead = Some("Resposta inválida do aparelho.".into());
                    return;
                }
            };
            let res = p.rtc.sdp_api().accept_answer(pending, answer);
            drain(p, net, events);
            if let Err(e) = res {
                warn!("voz de '{}': resposta SDP recusada: {e}", p.name);
                p.dead = Some("Resposta inválida do aparelho.".into());
                return;
            }
            for t in &mut p.tracks {
                if let TState::Negotiating(m) = t.state {
                    t.state = TState::Open(m);
                    if !t.incoming && t.kind == TrackKind::Screen {
                        opened_screens.push(t.user.clone());
                    }
                }
            }
            p.tracks.retain(|t| !matches!(t.state, TState::NegotiatingStop(_)));
        }
        // quem começou a assistir precisa de um quadro completo já
        let channel = self.peers[i].channel;
        for user in opened_screens {
            self.request_keyframe(&user, channel, KeyframeRequestKind::Pli);
        }
    }

    fn new_rtc(&self) -> Rtc {
        let mut cfg = RtcConfig::new().set_ice_lite(true).clear_codecs();
        let codecs = cfg.codec_config();
        codecs.add_config(
            PT_OPUS.into(),
            None,
            Codec::Opus,
            Frequency::FORTY_EIGHT_KHZ,
            Some(2),
            FormatParams { min_p_time: Some(10), use_inband_fec: Some(true), stereo: Some(true), ..Default::default() },
        );
        codecs.add_h264(PT_H264.into(), Some(PT_H264_RTX.into()), true, H264_PROFILE);
        cfg.build(Instant::now())
    }

    fn remove(&mut self, session: u64, reason: Option<String>) {
        let Some(i) = self.idx(session) else { return };
        let mut p = self.peers.remove(i);
        p.rtc.disconnect();
        info!("voz: '{}' saiu do canal {}{}", p.name, p.channel, reason.as_deref().map(|r| format!(" ({r})")).unwrap_or_default());
        self.hub.send_to(session, &ServerMsg::VoiceLeft { reason });
        for q in &mut self.peers {
            q.watching.remove(&p.name);
        }
        self.dirty.insert(p.channel);
    }

    fn reply_error(&self, session: u64, code: &str, message: &str) {
        self.hub.send_to(session, &ServerMsg::Error { code: code.into(), message: message.into() });
    }

    fn command(&mut self, cmd: SfuCmd) {
        match cmd {
            SfuCmd::Join { session, name, admin, channel } => self.join(session, name, admin, channel),
            SfuCmd::Leave { session } => self.remove(session, None),
            SfuCmd::Answer { session, sdp } => self.answer(session, sdp),
            SfuCmd::State { session, muted, deafened } => {
                if let Some(i) = self.idx(session) {
                    let p = &mut self.peers[i];
                    if (p.muted, p.deafened) != (muted, deafened) {
                        p.muted = muted;
                        p.deafened = deafened;
                        self.dirty.insert(p.channel);
                    }
                }
            }
            SfuCmd::ScreenStart { session, quality, audio } => {
                let Some(i) = self.idx(session) else { return };
                let (name, admin, channel) = (self.peers[i].name.clone(), self.peers[i].admin, self.peers[i].channel);
                if !self.hub.perms().can(&name, admin, channel, perm::SCREEN) {
                    self.hub.send_to(session, &ServerMsg::ScreenStopped { reason: Some("Sem permissão para compartilhar a tela neste canal.".into()) });
                    return;
                }
                if screen_preset(&quality).is_none() {
                    return self.reply_error(session, "bad_quality", "Qualidade de tela inválida.");
                }
                if self.peers[i].screen_blocked {
                    self.hub.send_to(session, &ServerMsg::ScreenStopped { reason: Some("Um moderador bloqueou a sua tela.".into()) });
                    return;
                }
                let p = &mut self.peers[i];
                // trocar a qualidade não reabre nada: só muda o aviso
                p.screen = Some(ScreenInfo { quality, audio });
                info!("voz: '{name}' compartilhou a tela");
                self.dirty.insert(channel);
            }
            SfuCmd::ScreenStop { session } => self.stop_screen(session, None),
            SfuCmd::Watch { session, user } => {
                let Some(i) = self.idx(session) else { return };
                let channel = self.peers[i].channel;
                let sharing = self.peers.iter().any(|o| o.name == user && o.channel == channel && o.screen.is_some());
                if !sharing {
                    return self.reply_error(session, "not_sharing", "Essa pessoa não está compartilhando a tela.");
                }
                // a lista de quem assiste vai junto com a da voz (sons de "assistindo" nos apps)
                if self.peers[i].watching.insert(user) {
                    self.dirty.insert(channel);
                }
            }
            SfuCmd::Unwatch { session, user } => {
                if let Some(i) = self.idx(session) {
                    if self.peers[i].watching.remove(&user) {
                        self.dirty.insert(self.peers[i].channel);
                    }
                }
            }
            SfuCmd::Moderate { session, name, admin, user, action } => self.moderate(session, &name, admin, &user, &action),
            SfuCmd::Move { session, name, admin, user, channel } => self.move_member(session, &name, admin, &user, channel),
            SfuCmd::PermsChanged => self.recheck_perms(),
        }
    }

    fn join(&mut self, session: u64, name: String, admin: bool, channel: i64) {
        let perms = self.hub.perms().effective(&name, admin, channel);
        if !self.hub.is_voice_channel(channel) || !perm::has(perms, perm::CONNECT) {
            return self.reply_error(session, "forbidden", "Sem permissão para entrar neste canal de voz.");
        }
        // trocar de canal: a sessão sai do anterior sem aviso de erro
        if let Some(i) = self.idx(session) {
            let old = self.peers.remove(i);
            self.dirty.insert(old.channel);
            for q in &mut self.peers {
                q.watching.remove(&old.name);
            }
        }
        // a mesma pessoa em outro aparelho sai da voz lá
        let others: Vec<u64> = self.peers.iter().filter(|p| p.name == name).map(|p| p.session).collect();
        for s in others {
            self.remove(s, Some("Você entrou na voz por outro aparelho.".into()));
        }

        let rtc = self.new_rtc();
        let held = self.held.get(&name).copied().unwrap_or_default();
        let mut p = Peer {
            session,
            name: name.clone(),
            admin,
            channel,
            rtc,
            muted: false,
            deafened: false,
            server_muted: held.muted,
            screen_blocked: held.screen,
            can_speak: perm::has(perms, perm::SPEAK),
            screen: None,
            watching: HashSet::new(),
            tracks: vec![],
            pending: None,
            joined: Instant::now(),
            connected: false,
            dead: None,
            ice_lost: None,
            last_keyframe_request: None,
            keyframe_wanted: None,
        };
        let udp = Candidate::host(self.udp_public, "udp").expect("candidato UDP");
        p.rtc.add_local_candidate(udp);
        drain(&mut p, &self.net, &mut self.events);
        match Candidate::builder().tcp().host(self.tcp_public).tcptype(TcpType::Passive).build() {
            Ok(tcp) => {
                p.rtc.add_local_candidate(tcp);
                drain(&mut p, &self.net, &mut self.events);
            }
            Err(e) => warn!("candidato TCP: {e}"),
        }
        info!("voz: '{name}' entrou no canal {channel}");
        self.peers.push(p);
        self.hub.send_to(session, &ServerMsg::VoiceJoined { channel });
        self.dirty.insert(channel);
    }

    fn stop_screen(&mut self, session: u64, reason: Option<String>) {
        let Some(i) = self.idx(session) else { return };
        if self.peers[i].screen.take().is_none() {
            return;
        }
        let (name, channel) = (self.peers[i].name.clone(), self.peers[i].channel);
        // quem assistia para de assistir (compartilhar de novo exige clicar de novo)
        for q in &mut self.peers {
            q.watching.remove(&name);
        }
        if reason.is_some() {
            self.hub.send_to(session, &ServerMsg::ScreenStopped { reason });
        }
        info!("voz: '{name}' parou de compartilhar a tela");
        self.dirty.insert(channel);
    }

    /// Pode moderar alguém neste canal: o admin; quem tem MODERATE no canal; ou quem tem o
    /// poder (`power::MUTE` para voz/tela, `power::MOVE` para desconectar/mover) e vê o canal.
    fn may(&self, name: &str, admin: bool, channel: i64, power_bit: u32) -> bool {
        let eff = self.hub.perms().effective(name, admin, channel);
        admin || perm::has(eff, perm::MODERATE) || (perm::has(eff, perm::VIEW) && self.hub.can_power(name, admin, power_bit))
    }

    fn hold(&mut self, user: &str, f: impl FnOnce(&mut Held)) {
        let h = self.held.entry(user.to_string()).or_default();
        f(h);
        if !h.muted && !h.screen {
            self.held.remove(user);
        }
    }

    fn moderate(&mut self, session: u64, name: &str, admin: bool, user: &str, action: &str) {
        let Some(t) = self.peers.iter().position(|p| p.name == user) else {
            return self.reply_error(session, "not_in_voice", "Essa pessoa não está na voz.");
        };
        let channel = self.peers[t].channel;
        let bit = if action == "disconnect" { power::MOVE } else { power::MUTE };
        if (self.peers[t].admin && !admin) || !self.may(name, admin, channel, bit) {
            return self.reply_error(session, "forbidden", "Sem permissão para fazer isso com essa pessoa.");
        }
        match action {
            "mute" | "unmute" => {
                let on = action == "mute";
                self.peers[t].server_muted = on;
                self.hold(user, |h| h.muted = on);
                info!("voz: '{name}' {} a voz de '{user}'", if on { "silenciou" } else { "liberou" });
                self.dirty.insert(channel);
            }
            "screen_block" | "screen_unblock" => {
                let on = action == "screen_block";
                self.peers[t].screen_blocked = on;
                self.hold(user, |h| h.screen = on);
                info!("voz: '{name}' {} a tela de '{user}'", if on { "bloqueou" } else { "liberou" });
                if on {
                    let target = self.peers[t].session;
                    self.stop_screen(target, Some(format!("{name} bloqueou a sua tela.")));
                }
                self.dirty.insert(channel);
            }
            "disconnect" => {
                let target = self.peers[t].session;
                self.remove(target, Some(format!("{name} desconectou você da voz.")));
            }
            _ => self.reply_error(session, "bad_action", "Ação desconhecida."),
        }
    }

    /// Leva a pessoa para outro canal de voz. O servidor tira ela do canal atual e o app dela
    /// entra no novo (`VoiceMove`): conexão nova, como se ela mesma tivesse clicado.
    fn move_member(&mut self, session: u64, name: &str, admin: bool, user: &str, to: i64) {
        let Some(t) = self.peers.iter().position(|p| p.name == user && p.dead.is_none()) else {
            return self.reply_error(session, "not_in_voice", "Essa pessoa não está na voz.");
        };
        let from = self.peers[t].channel;
        if from == to {
            return;
        }
        if !self.hub.is_voice_channel(to) {
            return self.reply_error(session, "not_found", "Canal de voz não encontrado.");
        }
        let target_admin = self.peers[t].admin;
        if (target_admin && !admin) || !self.may(name, admin, from, power::MOVE) || !self.may(name, admin, to, power::MOVE) {
            return self.reply_error(session, "forbidden", "Sem permissão para mover essa pessoa.");
        }
        if !self.hub.perms().can(user, target_admin, to, perm::CONNECT) {
            return self.reply_error(session, "forbidden", "Essa pessoa não tem permissão para entrar nesse canal.");
        }
        let target = self.peers[t].session;
        info!("voz: '{name}' moveu '{user}' do canal {from} para o {to}");
        self.remove(target, None);
        self.hub.send_to(target, &ServerMsg::VoiceMove { channel: to, by: name.to_string() });
    }

    fn recheck_perms(&mut self) {
        let mut kick = vec![];
        let mut stop = vec![];
        {
            let perms = self.hub.perms();
            for p in &mut self.peers {
                let eff = perms.effective(&p.name, p.admin, p.channel);
                if !perm::has(eff, perm::CONNECT) {
                    kick.push(p.session);
                    continue;
                }
                let can_speak = perm::has(eff, perm::SPEAK);
                if p.can_speak != can_speak {
                    p.can_speak = can_speak;
                    self.dirty.insert(p.channel);
                }
                if p.screen.is_some() && !perm::has(eff, perm::SCREEN) {
                    stop.push(p.session);
                }
            }
        }
        for s in kick {
            self.remove(s, Some("Você perdeu a permissão de entrar neste canal de voz.".into()));
        }
        for s in stop {
            self.stop_screen(s, Some("Você perdeu a permissão de compartilhar a tela neste canal.".into()));
        }
    }
}
