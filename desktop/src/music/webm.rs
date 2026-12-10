//! Leitor de WebM/Opus em pedaços (o áudio do Escutify chega pela rede enquanto toca).
//!
//! Só tira os pacotes Opus de dentro do arquivo, sem decodificar: o bot repassa exatamente o
//! que o YouTube entregou. Entende o que o YouTube/yt-dlp gera (tamanhos conhecidos) e também
//! elementos de tamanho desconhecido (transmissões ao vivo).

use std::collections::VecDeque;

/// Um pacote Opus e quando ele toca.
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub data: Vec<u8>,
    /// início, em ms desde o começo da música
    pub at_ms: u64,
    /// duração em amostras a 48 kHz (pelo cabeçalho do próprio pacote)
    pub samples: u32,
}

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIMECODE_SCALE: u32 = 0x2A_D7B1;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const CODEC_ID: u32 = 0x86;
const CLUSTER: u32 = 0x1F43_B675;
const TIMECODE: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;

/// Elementos com filhos: entra neles em vez de pular.
fn is_master(id: u32) -> bool {
    matches!(id, SEGMENT | INFO | TRACKS | TRACK_ENTRY | CLUSTER | BLOCK_GROUP)
}

/// Elementos cujo conteúdo interessa (o resto é pulado sem guardar).
fn is_wanted(id: u32) -> bool {
    matches!(id, TIMECODE_SCALE | TRACK_NUMBER | CODEC_ID | TIMECODE | SIMPLE_BLOCK | BLOCK)
}

/// Número de tamanho variável do EBML: (valor, bytes usados). `keep_marker`: IDs guardam o
/// bit que marca o tamanho; tamanhos não.
fn vint(buf: &[u8], keep_marker: bool) -> Option<(u64, usize)> {
    let first = *buf.first()?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || buf.len() < len {
        return None;
    }
    let mut v = if keep_marker { first as u64 } else { (first as u64) & ((1u64 << (8 - len)) - 1) };
    for b in &buf[1..len] {
        v = (v << 8) | *b as u64;
    }
    Some((v, len))
}

const UNKNOWN: u64 = u64::MAX;

fn size_of(buf: &[u8]) -> Option<(u64, usize)> {
    let (v, n) = vint(buf, false)?;
    // todos os bits 1 = tamanho desconhecido
    let all = (1u64 << (7 * n)) - 1;
    Some((if v == all { UNKNOWN } else { v }, n))
}

fn uint(data: &[u8]) -> u64 {
    data.iter().take(8).fold(0, |v, b| (v << 8) | *b as u64)
}

/// Amostras (48 kHz) de um pacote Opus, pelo TOC (RFC 6716, 3.1).
pub fn opus_samples(packet: &[u8]) -> u32 {
    let Some(&toc) = packet.first() else { return 0 };
    let config = toc >> 3;
    // duração de um quadro, em amostras a 48 kHz
    let frame: u32 = match config {
        0..=11 => [480, 960, 1920, 2880][(config % 4) as usize],
        12..=15 => [480, 960][(config % 2) as usize],
        _ => [120, 240, 480, 960][(config % 4) as usize],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => packet.get(1).map(|b| (b & 0x3f) as u32).unwrap_or(0),
    };
    frame * frames
}

/// Separa os quadros de um Block com "lacing" (vários pacotes num bloco só).
fn unlace(flags: u8, data: &[u8]) -> Option<Vec<&[u8]>> {
    let lacing = (flags >> 1) & 3;
    if lacing == 0 {
        return Some(vec![data]);
    }
    let count = *data.first()? as usize + 1;
    let mut pos = 1;
    let mut sizes = Vec::with_capacity(count);
    match lacing {
        // Xiph: cada tamanho é uma soma de bytes até um < 255
        1 => {
            for _ in 0..count - 1 {
                let mut s = 0usize;
                loop {
                    let b = *data.get(pos)?;
                    pos += 1;
                    s += b as usize;
                    if b != 255 {
                        break;
                    }
                }
                sizes.push(s);
            }
        }
        // tamanho fixo: o resto dividido igualmente
        2 => {
            let each = (data.len() - pos) / count;
            sizes = vec![each; count - 1];
        }
        // EBML: o primeiro tamanho inteiro, os outros como diferença
        _ => {
            let (first, n) = vint(&data[pos..], false)?;
            pos += n;
            sizes.push(first as usize);
            let mut last = first as i64;
            for _ in 1..count - 1 {
                let (raw, n) = vint(&data[pos..], false)?;
                pos += n;
                let bias = (1i64 << (7 * n - 1)) - 1;
                last += raw as i64 - bias;
                if last < 0 {
                    return None;
                }
                sizes.push(last as usize);
            }
        }
    }
    let used: usize = sizes.iter().sum();
    if pos + used > data.len() {
        return None;
    }
    sizes.push(data.len() - pos - used);
    let mut out = Vec::with_capacity(count);
    for s in sizes {
        out.push(&data[pos..pos + s]);
        pos += s;
    }
    Some(out)
}

#[derive(Default)]
pub struct Demuxer {
    buf: Vec<u8>,
    /// bytes de um elemento pulado que ainda vão chegar
    skip: u64,
    timecode_scale: u64,
    cluster_tc: u64,
    /// trilha do Opus (None = ainda não sabemos: aceita a primeira que aparecer)
    track: Option<u64>,
    entry_number: Option<u64>,
    entry_opus: bool,
    out: VecDeque<Packet>,
    pub error: Option<String>,
}

impl Demuxer {
    pub fn new() -> Demuxer {
        Demuxer { timecode_scale: 1_000_000, ..Default::default() }
    }

    /// Mais bytes do arquivo. Os pacotes completos saem em `next()`.
    pub fn feed(&mut self, mut data: &[u8]) {
        if self.error.is_some() {
            return;
        }
        if self.skip > 0 {
            let n = (self.skip.min(data.len() as u64)) as usize;
            self.skip -= n as u64;
            data = &data[n..];
        }
        self.buf.extend_from_slice(data);
        let mut pos = 0;
        loop {
            if self.skip > 0 {
                let n = (self.skip.min((self.buf.len() - pos) as u64)) as usize;
                self.skip -= n as u64;
                pos += n;
                if self.skip > 0 {
                    break;
                }
            }
            let rest = &self.buf[pos..];
            let Some((id, idn)) = vint(rest, true) else {
                if rest.first() == Some(&0) {
                    self.error = Some("arquivo de áudio inválido".into());
                }
                break;
            };
            let Some((size, sn)) = size_of(&rest[idn..]) else { break };
            let head = idn + sn;
            let id = id as u32;
            if id == EBML {
                // cabeçalho do arquivo: pula
                if size == UNKNOWN {
                    self.error = Some("arquivo de áudio inválido".into());
                    break;
                }
                pos += head;
                self.skip = size;
                continue;
            }
            if is_master(id) {
                if id == TRACK_ENTRY {
                    self.entry_number = None;
                    self.entry_opus = false;
                }
                pos += head;
                continue;
            }
            if size == UNKNOWN {
                self.error = Some("arquivo de áudio inválido".into());
                break;
            }
            if !is_wanted(id) {
                pos += head;
                self.skip = size;
                continue;
            }
            let total = head + size as usize;
            if rest.len() < total {
                break;
            }
            let body = rest[head..total].to_vec();
            pos += total;
            self.element(id, &body);
        }
        self.buf.drain(..pos);
    }

    fn element(&mut self, id: u32, body: &[u8]) {
        match id {
            TIMECODE_SCALE => self.timecode_scale = uint(body).max(1),
            TRACK_NUMBER => {
                self.entry_number = Some(uint(body));
                self.pick_track();
            }
            CODEC_ID => {
                self.entry_opus = body.starts_with(b"A_OPUS");
                self.pick_track();
            }
            TIMECODE => self.cluster_tc = uint(body),
            SIMPLE_BLOCK | BLOCK => self.block(body),
            _ => {}
        }
    }

    fn pick_track(&mut self) {
        if let (Some(n), true) = (self.entry_number, self.entry_opus) {
            self.track = Some(n);
        }
    }

    fn block(&mut self, body: &[u8]) {
        let Some((track, n)) = vint(body, false) else { return };
        if self.track.is_some_and(|t| t != track) {
            return;
        }
        self.track.get_or_insert(track);
        if body.len() < n + 3 {
            return;
        }
        let rel = i16::from_be_bytes([body[n], body[n + 1]]) as i64;
        let flags = body[n + 2];
        let Some(frames) = unlace(flags, &body[n + 3..]) else { return };
        let ns = (self.cluster_tc as i64 + rel).max(0) as u64 * self.timecode_scale;
        let mut at_ms = ns / 1_000_000;
        for f in frames {
            if f.is_empty() {
                continue;
            }
            let samples = opus_samples(f);
            self.out.push_back(Packet { data: f.to_vec(), at_ms, samples });
            at_ms += samples as u64 / 48;
        }
    }

    pub fn next(&mut self) -> Option<Packet> {
        self.out.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id_bytes(id: u32) -> Vec<u8> {
        let b = id.to_be_bytes();
        let skip = b.iter().take_while(|x| **x == 0).count();
        b[skip..].to_vec()
    }

    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v = id_bytes(id);
        // tamanho em 8 bytes (como o yt-dlp/ffmpeg costuma gravar)
        let mut size = vec![0x01];
        size.extend_from_slice(&(body.len() as u64).to_be_bytes()[1..]);
        v.extend(size);
        v.extend_from_slice(body);
        v
    }

    fn unknown(id: u32) -> Vec<u8> {
        let mut v = id_bytes(id);
        v.push(0xFF);
        v
    }

    /// Pacote Opus CELT de 20 ms (config 31, código 0) com `n` como conteúdo.
    fn opus(n: u8) -> Vec<u8> {
        vec![(31 << 3) | 0, n, n, n]
    }

    fn simple_block(track: u8, rel: i16, data: &[u8]) -> Vec<u8> {
        let mut body = vec![0x80 | track];
        body.extend_from_slice(&rel.to_be_bytes());
        body.push(0x80);
        body.extend_from_slice(data);
        el(SIMPLE_BLOCK, &body)
    }

    fn file(unknown_sizes: bool) -> Vec<u8> {
        let mut out = el(EBML, &el(0x4282, b"webm"));
        let info = el(INFO, &el(TIMECODE_SCALE, &[0x0F, 0x42, 0x40]));
        // trilha 1 é vídeo (descartada), trilha 2 é o Opus
        let tracks = el(TRACKS, &[el(TRACK_ENTRY, &[el(TRACK_NUMBER, &[1]), el(CODEC_ID, b"V_VP9")].concat()), el(TRACK_ENTRY, &[el(TRACK_NUMBER, &[2]), el(CODEC_ID, b"A_OPUS")].concat())].concat());
        let mut clusters = vec![];
        for c in 0..3u64 {
            let mut body = el(TIMECODE, &[(c * 100) as u8]);
            body.extend(simple_block(1, 0, b"video"));
            for k in 0..5i16 {
                body.extend(simple_block(2, k * 20, &opus((c * 5) as u8 + k as u8)));
            }
            if unknown_sizes {
                clusters.extend(unknown(CLUSTER));
                clusters.extend(body);
            } else {
                clusters.extend(el(CLUSTER, &body));
            }
        }
        let seg_body = [el(0x114D_9B74, b"seekhead"), info, tracks, clusters, el(0x1C53_BB6B, b"cues")].concat();
        if unknown_sizes {
            out.extend(unknown(SEGMENT));
            out.extend(seg_body);
        } else {
            out.extend(el(SEGMENT, &seg_body));
        }
        out
    }

    fn all(d: &mut Demuxer) -> Vec<Packet> {
        std::iter::from_fn(|| d.next()).collect()
    }

    #[test]
    fn packets_in_order_any_chunking() {
        for unknown_sizes in [false, true] {
            let f = file(unknown_sizes);
            for chunk in [1, 3, 7, 64, f.len()] {
                let mut d = Demuxer::new();
                let mut got = vec![];
                for part in f.chunks(chunk) {
                    d.feed(part);
                    got.extend(all(&mut d));
                }
                assert!(d.error.is_none());
                assert_eq!(got.len(), 15, "pedaços de {chunk}");
                for (i, p) in got.iter().enumerate() {
                    assert_eq!(p.data[1], i as u8);
                    assert_eq!(p.samples, 960);
                    assert_eq!(p.at_ms, (i / 5) as u64 * 100 + (i % 5) as u64 * 20);
                }
            }
        }
    }

    #[test]
    fn opus_durations() {
        assert_eq!(opus_samples(&[(31 << 3) | 0]), 960); // CELT 20 ms
        assert_eq!(opus_samples(&[(30 << 3) | 1]), 960); // CELT 10 ms × 2
        assert_eq!(opus_samples(&[(1 << 3) | 3, 3]), 2880); // SILK 20 ms × 3
        assert_eq!(opus_samples(&[(3 << 3) | 0]), 2880); // SILK 60 ms
        assert_eq!(opus_samples(&[(16 << 3) | 0]), 120); // CELT 2,5 ms
        assert_eq!(opus_samples(&[]), 0);
    }

    #[test]
    fn lacing() {
        // Xiph: 3 quadros de 2, 300 e 1 bytes
        let mut data = vec![2u8, 2, 255, 45];
        data.extend([1u8; 2]);
        data.extend([2u8; 300]);
        data.extend([3u8; 1]);
        let f = unlace(0x02, &data).unwrap();
        assert_eq!(f.iter().map(|x| x.len()).collect::<Vec<_>>(), vec![2, 300, 1]);
        // fixo: 2 quadros de 3
        let f = unlace(0x04, &[1, 9, 9, 9, 8, 8, 8]).unwrap();
        assert_eq!(f, vec![&[9u8, 9, 9][..], &[8u8, 8, 8][..]]);
        // EBML: 3 quadros de 4, 5 (+1) e o resto (2)
        let mut data = vec![2u8, 0x84, 0xBF + 1];
        data.extend([1u8; 4]);
        data.extend([2u8; 5]);
        data.extend([3u8; 2]);
        let f = unlace(0x06, &data).unwrap();
        assert_eq!(f.iter().map(|x| x.len()).collect::<Vec<_>>(), vec![4, 5, 2]);
    }

    /// Um arquivo de verdade do Escutify (se existir na máquina): CONCORD_WEBM=caminho.
    #[test]
    fn real_file() {
        let Ok(path) = std::env::var("CONCORD_WEBM") else { return };
        let bytes = std::fs::read(path).unwrap();
        let mut d = Demuxer::new();
        let mut got = vec![];
        for part in bytes.chunks(4096) {
            d.feed(part);
            got.extend(all(&mut d));
        }
        assert!(d.error.is_none());
        let last = got.last().unwrap();
        let total: u64 = got.iter().map(|p| p.samples as u64).sum();
        println!("{} pacotes, {} ms (último em {} ms)", got.len(), total / 48, last.at_ms);
        assert!(got.len() > 1000);
        assert!((total / 48).abs_diff(last.at_ms + last.samples as u64 / 48) < 100);
    }
}
