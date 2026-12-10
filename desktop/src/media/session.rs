//! Conexão WebRTC do desktop com o mediador (str0m como cliente).
//!
//! O servidor faz a oferta; aqui só respondemos. Candidatos: UDP (caminho normal) e TCP
//! ativo para a mesma porta (redes que bloqueiam UDP), com quadros RFC 4571.
//! Regra do str0m: toda mutação do `Rtc` é seguida de um dreno completo de `poll_output`.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use str0m::change::{SdpAnswer, SdpOffer};
use str0m::format::{Codec, FormatParams};
use str0m::media::{Frequency, KeyframeRequestKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive, TcpType};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

pub const PT_OPUS: u8 = 111;
pub const PT_H264: u8 = 102;
pub const PT_H264_RTX: u8 = 103;

struct Tcp {
    stream: TcpStream,
    frames: mpsc::Receiver<Vec<u8>>,
    local: SocketAddr,
    server: SocketAddr,
}

pub struct Session {
    rtc: Rtc,
    udp: UdpSocket,
    server_udp: SocketAddr,
    local_udp: SocketAddr,
    tcp: Option<Tcp>,
    next: Instant,
    pub events: Vec<Event>,
    pub connected: bool,
    pub failed: bool,
    pub started: Instant,
    buf: Vec<u8>,
}

/// Os candidatos do servidor (IP público e porta da mídia) vêm na oferta.
fn server_candidates(sdp: &str) -> (Option<SocketAddr>, Option<SocketAddr>) {
    let (mut udp, mut tcp) = (None, None);
    for line in sdp.lines() {
        let Some(c) = line.strip_prefix("a=candidate:") else { continue };
        let parts: Vec<&str> = c.split_whitespace().collect();
        if parts.len() < 6 {
            continue;
        }
        let addr = format!("{}:{}", parts[4], parts[5]).parse::<SocketAddr>().ok();
        match parts[2].to_ascii_lowercase().as_str() {
            "udp" => udp = udp.or(addr),
            "tcp" => tcp = tcp.or(addr),
            _ => {}
        }
    }
    (udp, tcp)
}

/// Quanto um quadro de vídeo incompleto espera pela retransmissão de um pacote perdido. O
/// padrão do str0m (2 s) congelava a tela a cada perda; passou disso, o quadro cai e o
/// decodificador pede um quadro completo.
const VIDEO_WAIT: Duration = Duration::from_millis(300);

/// Buffers do socket UDP: um quadro completo de 1080p chega de uma vez (centenas de pacotes) e
/// o buffer padrão do Windows (64 KB) transbordava, perdendo justamente esse quadro.
const UDP_RECV_BUFFER: usize = 8 << 20;
const UDP_SEND_BUFFER: usize = 4 << 20;

fn rtc() -> Rtc {
    // estatísticas a cada segundo: a perda que o servidor reporta guia o bitrate da tela
    let mut cfg = RtcConfig::new().clear_codecs().set_reordering_timeout_video(Some(VIDEO_WAIT)).set_stats_interval(Some(Duration::from_secs(1)));
    let codecs = cfg.codec_config();
    codecs.add_config(
        PT_OPUS.into(),
        None,
        Codec::Opus,
        Frequency::FORTY_EIGHT_KHZ,
        Some(2),
        FormatParams { min_p_time: Some(10), use_inband_fec: Some(true), stereo: Some(true), ..Default::default() },
    );
    codecs.add_h264(PT_H264.into(), Some(PT_H264_RTX.into()), true, 0x42e01f);
    cfg.build(Instant::now())
}

impl Session {
    /// Primeira oferta: cria a conexão e devolve a resposta SDP.
    pub fn new(offer_sdp: &str) -> Result<(Session, String), String> {
        let (udp_addr, tcp_addr) = server_candidates(offer_sdp);
        let server_udp = udp_addr.ok_or("a oferta do servidor não tem candidato UDP")?;
        let udp = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
        udp.connect(server_udp).map_err(|e| e.to_string())?;
        udp.set_nonblocking(true).map_err(|e| e.to_string())?;
        let sock = socket2::SockRef::from(&udp);
        let _ = sock.set_recv_buffer_size(UDP_RECV_BUFFER);
        let _ = sock.set_send_buffer_size(UDP_SEND_BUFFER);
        let local_udp = udp.local_addr().map_err(|e| e.to_string())?;

        let mut s = Session {
            rtc: rtc(),
            udp,
            server_udp,
            local_udp,
            tcp: None,
            next: Instant::now(),
            events: vec![],
            connected: false,
            failed: false,
            started: Instant::now(),
            buf: vec![0u8; 2048],
        };
        let c = Candidate::host(local_udp, "udp").map_err(|e| e.to_string())?;
        s.rtc.add_local_candidate(c);
        s.drain();

        // TCP em paralelo: se a rede bloquear UDP, o ICE escolhe este caminho sozinho
        if let Some(server_tcp) = tcp_addr {
            if let Ok(stream) = TcpStream::connect_timeout(&server_tcp, Duration::from_millis(1500)) {
                let _ = stream.set_nodelay(true);
                let _ = socket2::SockRef::from(&stream).set_recv_buffer_size(UDP_RECV_BUFFER);
                if let (Ok(local), Ok(reader)) = (stream.local_addr(), stream.try_clone()) {
                    let (tx, rx) = mpsc::channel();
                    std::thread::Builder::new()
                        .name("rtc-tcp".into())
                        .spawn(move || tcp_reader(reader, tx))
                        .map_err(|e| e.to_string())?;
                    if let Ok(c) = Candidate::builder().tcp().host(local).tcptype(TcpType::Active).build() {
                        s.rtc.add_local_candidate(c);
                        s.drain();
                        s.tcp = Some(Tcp { stream, frames: rx, local, server: server_tcp });
                    }
                }
            }
        }
        let answer = s.accept(offer_sdp)?;
        Ok((s, answer))
    }

    /// Oferta (primeira ou renegociação) → resposta.
    pub fn accept(&mut self, sdp: &str) -> Result<String, String> {
        let offer = SdpOffer::from_sdp_string(sdp).map_err(|e| format!("oferta inválida: {e}"))?;
        let answer: Result<SdpAnswer, _> = self.rtc.sdp_api().accept_offer(offer);
        self.drain();
        Ok(answer.map_err(|e| format!("oferta recusada: {e}"))?.to_sdp_string())
    }

    fn send(&mut self, proto: Protocol, data: &[u8]) {
        match proto {
            Protocol::Udp => {
                let _ = self.udp.send(data);
            }
            Protocol::Tcp => {
                if let Some(t) = &mut self.tcp {
                    let mut framed = Vec::with_capacity(data.len() + 2);
                    framed.extend_from_slice(&(data.len() as u16).to_be_bytes());
                    framed.extend_from_slice(data);
                    if t.stream.write_all(&framed).is_err() {
                        self.tcp = None;
                    }
                }
            }
            _ => {}
        }
    }

    /// Dreno completo depois de cada mutação.
    fn drain(&mut self) {
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(t)) => {
                    self.next = t;
                    return;
                }
                Ok(Output::Transmit(t)) => {
                    let proto = t.proto;
                    self.send(proto, &t.contents);
                }
                Ok(Output::Event(e)) => {
                    match &e {
                        Event::Connected => self.connected = true,
                        Event::IceConnectionStateChange(IceConnectionState::Disconnected) => self.failed = true,
                        _ => {}
                    }
                    self.events.push(e);
                }
                Err(_) => {
                    self.failed = true;
                    return;
                }
            }
        }
    }

    fn input(&mut self, proto: Protocol, data: &[u8]) {
        let (source, destination) = match (proto, &self.tcp) {
            (Protocol::Tcp, Some(t)) => (t.server, t.local),
            _ => (self.server_udp, self.local_udp),
        };
        let Ok(contents) = data.try_into() else { return };
        let input = Input::Receive(Instant::now(), Receive { proto, source, destination, contents });
        if self.rtc.accepts(&input) && self.rtc.handle_input(input).is_ok() {
            self.drain();
        }
    }

    /// Lê a rede, passa o tempo e junta os eventos em `events`.
    pub fn poll(&mut self) {
        loop {
            let mut buf = std::mem::take(&mut self.buf);
            match self.udp.recv(&mut buf) {
                Ok(n) => {
                    self.input(Protocol::Udp, &buf[..n]);
                    self.buf = buf;
                }
                Err(e) => {
                    self.buf = buf;
                    if e.kind() != ErrorKind::WouldBlock && e.kind() != ErrorKind::ConnectionReset {
                        self.failed = true;
                    }
                    break;
                }
            }
        }
        let frames: Vec<Vec<u8>> = self.tcp.as_ref().map(|t| t.frames.try_iter().collect()).unwrap_or_default();
        for f in frames {
            self.input(Protocol::Tcp, &f);
        }
        let now = Instant::now();
        if now >= self.next {
            if self.rtc.handle_input(Input::Timeout(now)).is_err() {
                self.failed = true;
            }
            self.drain();
        }
        if !self.rtc.is_alive() {
            self.failed = true;
        }
    }

    /// Escreve um quadro (Opus ou H.264 Annex B) na m-line `mid`.
    pub fn write(&mut self, mid: Mid, codec: Codec, time: MediaTime, data: Vec<u8>) -> bool {
        let Some(w) = self.rtc.writer(mid) else { return false };
        let Some(pt) = w.payload_params().find(|p| p.spec().codec == codec).map(|p| p.pt()) else { return false };
        let ok = w.write(pt, Instant::now(), time, data).is_ok();
        self.drain();
        ok
    }

    /// Pede ao mediador um quadro completo da tela que estamos assistindo.
    pub fn request_keyframe(&mut self, mid: Mid) {
        if let Some(mut w) = self.rtc.writer(mid) {
            let _ = w.request_keyframe(None, KeyframeRequestKind::Pli);
            self.drain();
        }
    }

    pub fn path(&self) -> &'static str {
        if self.tcp.is_some() && !self.connected {
            "conectando"
        } else {
            "udp/tcp"
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.rtc.disconnect();
        if let Some(t) = &self.tcp {
            let _ = t.stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn tcp_reader(mut stream: TcpStream, tx: mpsc::Sender<Vec<u8>>) {
    let mut len = [0u8; 2];
    loop {
        if stream.read_exact(&mut len).is_err() {
            return;
        }
        let mut data = vec![0u8; u16::from_be_bytes(len) as usize];
        if stream.read_exact(&mut data).is_err() || tx.send(data).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::server_candidates;

    #[test]
    fn candidates_from_offer() {
        let sdp = "v=0\r\na=candidate:1 1 udp 2130706175 203.0.113.7 7880 typ host\r\na=candidate:2 1 tcp 2105458943 203.0.113.7 7880 typ host tcptype passive\r\n";
        let (u, t) = server_candidates(sdp);
        assert_eq!(u.unwrap().to_string(), "203.0.113.7:7880");
        assert_eq!(t.unwrap().to_string(), "203.0.113.7:7880");
    }
}
