//! Tela de quem estou assistindo: H.264 → NV12 → GPU, numa thread por pessoa.
//!
//! Decodificador: o da Media Foundation (vem com o Windows, usa SIMD e várias threads), em modo
//! de baixa latência: cada quadro que entra sai na hora. Sem ele (Windows "N" sem o pacote de
//! mídia), o OpenH264.
//!
//! O quadro decodificado vai em NV12 (1,5 byte por pixel) para o `VideoSlot`; a interface sobe
//! as duas texturas (Y e UV) e o shader converte para RGB (`ui/video.rs`). Nada de RGBA na CPU.
//!
//! Perdeu pacote (quadro não contíguo) ou o decodificador reclamou: descarta até o próximo
//! quadro completo (IDR) e pede um ao mediador, em vez de mostrar imagem borrada.
//!
//! Buffer de 200 ms (o mesmo `jitterBufferTarget` da web): cada quadro é mostrado no ritmo
//! em que foi capturado, 200 ms depois do caminho mais rápido da rede. Rajadas e pequenos
//! atrasos de rede viram reprodução lisa. Só a tela atrasa; a voz não.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use openh264::formats::YUVSource;

use super::encode::Nv12;

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Último quadro de uma tela, entre o decodificador e a interface ("o mais novo ganha").
#[derive(Default)]
pub struct VideoSlot {
    inner: Mutex<SlotInner>,
    /// quando a interface desenhou esta tela pela última vez (ms)
    shown: AtomicU64,
}

#[derive(Default)]
pub struct SlotInner {
    pub frame: Option<Nv12>,
    /// quadro novo que a GPU ainda não recebeu
    pub fresh: bool,
    pub fps: f32,
}

impl VideoSlot {
    pub fn new() -> Arc<VideoSlot> {
        Arc::new(VideoSlot::default())
    }

    /// Troca o quadro pronto (`back`) pelo antigo, que volta para ser reaproveitado.
    pub(crate) fn publish(&self, back: &mut Option<Nv12>, fps: f32) {
        let mut s = self.inner.lock().unwrap();
        std::mem::swap(&mut s.frame, back);
        s.fresh = true;
        s.fps = fps;
    }

    /// Tamanho e fps, se já chegou algum quadro.
    pub fn info(&self) -> Option<([usize; 2], f32)> {
        let s = self.inner.lock().unwrap();
        s.frame.as_ref().map(|f| ([f.width, f.height], s.fps))
    }

    /// Esquece o último quadro (parou de assistir): ao voltar, não aparece imagem velha.
    pub fn clear(&self) {
        let mut s = self.inner.lock().unwrap();
        s.frame = None;
        s.fresh = false;
        s.fps = 0.0;
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, SlotInner> {
        self.inner.lock().unwrap()
    }

    /// A interface está mostrando esta tela (com ou sem imagem ainda).
    pub fn mark_shown(&self) {
        self.shown.store(now_ms(), Ordering::Relaxed);
    }

    /// A interface desenhou esta tela há pouco: vale redesenhar a cada quadro novo.
    fn visible(&self) -> bool {
        now_ms().saturating_sub(self.shown.load(Ordering::Relaxed)) < 500
    }
}

/// Atraso alvo da tela de quem assiste.
pub const SCREEN_DELAY: Duration = Duration::from_millis(200);

/// Converte o carimbo de tempo do quadro (relógio de quem envia) em "quando mostrar".
///
/// Guarda a menor diferença chegada − carimbo vista (o caminho mais rápido da rede) e mostra
/// cada quadro em carimbo + essa diferença + 200 ms. A diferença sobe devagar (1 ms por
/// segundo) para acompanhar a deriva entre os relógios; carimbo que pula (a pessoa parou e
/// voltou a compartilhar) recomeça a conta.
struct Playout {
    epoch: Instant,
    base: Option<f64>,
    last_ts: f64,
    last_arrival: f64,
}

impl Playout {
    fn new() -> Playout {
        Playout { epoch: Instant::now(), base: None, last_ts: 0.0, last_arrival: 0.0 }
    }

    /// `ts`: carimbo do quadro em segundos; `arrival`: quando o primeiro pacote dele chegou.
    fn schedule(&mut self, ts: f64, arrival: Instant) -> Instant {
        let a = arrival.saturating_duration_since(self.epoch).as_secs_f64();
        let offset = a - ts;
        let base = match self.base {
            Some(b) if (ts - self.last_ts).abs() < 3.0 => (b + (a - self.last_arrival).max(0.0) * 0.001).min(offset),
            _ => offset,
        };
        self.base = Some(base);
        self.last_ts = ts;
        self.last_arrival = a;
        self.epoch + Duration::from_secs_f64((ts + base).max(0.0)) + SCREEN_DELAY
    }
}

struct Incoming {
    data: Arc<[u8]>,
    ts: f64,
    arrival: Instant,
}

pub struct Viewer {
    tx: mpsc::SyncSender<Incoming>,
    /// o decodificador perdeu a sequência
    broken: Arc<AtomicBool>,
    /// descartando até chegar um quadro completo
    waiting_key: bool,
}

impl Viewer {
    pub fn start(user: String, slot: Arc<VideoSlot>, ctx: egui::Context) -> Viewer {
        let (tx, rx) = mpsc::sync_channel::<Incoming>(30);
        let broken = Arc::new(AtomicBool::new(false));
        let flag = broken.clone();
        let _ = std::thread::Builder::new().name(format!("tela-{user}")).spawn(move || {
            super::boost_thread();
            let mut dec = Decoder::open();
            let mut back: Option<Nv12> = None;
            let mut frames = 0u32;
            let mut since = Instant::now();
            let mut fps = 0.0;
            let mut errors = 0;
            let mut playout = Playout::new();
            // quadros esperando a hora de aparecer (na ordem de decodificação)
            let mut queue: VecDeque<(Instant, Arc<[u8]>)> = VecDeque::new();
            loop {
                let got = match queue.front() {
                    None => rx.recv().map_err(|_| true),
                    Some((at, _)) => rx.recv_timeout(at.saturating_duration_since(Instant::now())).map_err(|e| e == mpsc::RecvTimeoutError::Disconnected),
                };
                match got {
                    Ok(f) => {
                        let at = playout.schedule(f.ts, f.arrival);
                        queue.push_back((at, f.data));
                    }
                    Err(true) => return,
                    Err(false) => {}
                }
                if queue.len() > 90 {
                    // decodificador 3 s atrás: recomeça do próximo quadro completo
                    queue.clear();
                    flag.store(true, Ordering::Relaxed);
                }
                while queue.front().is_some_and(|(at, _)| *at <= Instant::now()) {
                    let (_, data) = queue.pop_front().unwrap();
                    let out = back.get_or_insert_with(|| Nv12::new(2, 2));
                    match dec.decode(&data, out) {
                        Ok(true) => errors = 0,
                        Ok(false) => continue,
                        Err(()) => {
                            flag.store(true, Ordering::Relaxed);
                            errors += 1;
                            // a Media Foundation falhando direto: passa para o OpenH264
                            if errors >= 3 && dec.is_mf() {
                                dec = Decoder::Soft(Box::new(openh264::decoder::Decoder::new().ok()));
                            }
                            // o que está na fila depende do quadro que falhou
                            while queue.front().is_some_and(|(_, d)| !is_keyframe(d)) {
                                queue.pop_front();
                            }
                            continue;
                        }
                    }
                    frames += 1;
                    let elapsed = since.elapsed().as_secs_f32();
                    if elapsed >= 1.0 {
                        fps = frames as f32 / elapsed;
                        frames = 0;
                        since = Instant::now();
                    }
                    slot.publish(&mut back, fps);
                    if slot.visible() {
                        ctx.request_repaint();
                    }
                }
            }
        });
        Viewer { tx, broken, waiting_key: true }
    }

    /// Entrega um quadro (`ts`: carimbo em segundos; `arrival`: chegada do primeiro pacote).
    /// Devolve true se for preciso pedir um quadro completo ao mediador.
    pub fn feed(&mut self, data: Arc<[u8]>, contiguous: bool, ts: f64, arrival: Instant) -> bool {
        if !contiguous || self.broken.swap(false, Ordering::Relaxed) {
            self.waiting_key = true;
        }
        if self.waiting_key {
            if !is_keyframe(&data) {
                return true;
            }
            self.waiting_key = false;
        }
        if self.tx.try_send(Incoming { data, ts, arrival }).is_err() {
            // decodificador atrasado: o quadro cai e a sequência quebra
            self.waiting_key = true;
            return true;
        }
        false
    }
}

/// O quadro traz um IDR (ou o SPS que vem junto dele)?
pub fn is_keyframe(data: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let kind = data[i + 3] & 0x1f;
            if kind == 5 || kind == 7 {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

enum Decoder {
    #[cfg(windows)]
    Mf(Box<mf::MfDecoder>),
    Soft(Box<Option<openh264::decoder::Decoder>>),
}

impl Decoder {
    fn open() -> Decoder {
        #[cfg(windows)]
        if std::env::var("CONCORD_SW_DECODER").is_err() {
            match mf::MfDecoder::open() {
                Ok(d) => return Decoder::Mf(Box::new(d)),
                Err(e) => eprintln!("tela: sem o decodificador da Media Foundation ({e}); usando OpenH264"),
            }
        }
        Decoder::Soft(Box::new(openh264::decoder::Decoder::new().ok()))
    }

    fn is_mf(&self) -> bool {
        #[cfg(windows)]
        if matches!(self, Decoder::Mf(_)) {
            return true;
        }
        false
    }

    /// Ok(true) = saiu um quadro em `out`.
    fn decode(&mut self, data: &[u8], out: &mut Nv12) -> Result<bool, ()> {
        match self {
            #[cfg(windows)]
            Decoder::Mf(d) => d.decode(data, out),
            Decoder::Soft(d) => {
                let Some(d) = d.as_mut() else { return Err(()) };
                match d.decode(data) {
                    Ok(Some(yuv)) => {
                        let (w, h) = yuv.dimensions();
                        let (sy, su, sv) = yuv.strides();
                        i420_to_nv12(yuv.y(), yuv.u(), yuv.v(), (sy, su, sv), w, h, out);
                        Ok(true)
                    }
                    Ok(None) => Ok(false),
                    Err(_) => Err(()),
                }
            }
        }
    }
}

/// Ajusta o quadro para `w`×`h` (UV com metade, arredondando para cima).
fn reshape(out: &mut Nv12, w: usize, h: usize) {
    let uv_len = w.div_ceil(2) * 2 * h.div_ceil(2);
    out.width = w;
    out.height = h;
    out.y.resize(w * h, 16);
    out.uv.resize(uv_len, 128);
}

fn i420_to_nv12(y: &[u8], u: &[u8], v: &[u8], (sy, su, sv): (usize, usize, usize), w: usize, h: usize, out: &mut Nv12) {
    reshape(out, w, h);
    for row in 0..h {
        out.y[row * w..row * w + w].copy_from_slice(&y[row * sy..row * sy + w]);
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    for row in 0..ch {
        let dst = &mut out.uv[row * cw * 2..row * cw * 2 + cw * 2];
        let (ur, vr) = (&u[row * su..row * su + cw], &v[row * sv..row * sv + cw]);
        for (i, pair) in dst.chunks_exact_mut(2).enumerate() {
            pair[0] = ur[i];
            pair[1] = vr[i];
        }
    }
}

#[cfg(windows)]
mod mf {
    use std::mem::ManuallyDrop;

    use windows::core::Interface;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

    use super::{reshape, Nv12};
    use crate::media::encode::variant_bool;

    /// Onde está a imagem dentro do buffer que o decodificador devolve.
    struct Layout {
        stride: usize,
        coded_h: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
    }

    pub struct MfDecoder {
        t: IMFTransform,
        input_id: u32,
        output_id: u32,
        layout: Option<Layout>,
        out_size: u32,
        sample: Option<(IMFSample, IMFMediaBuffer)>,
        time: i64,
    }

    // os objetos COM ficam só na thread do decodificador
    unsafe impl Send for MfDecoder {}

    fn err(e: windows::core::Error) -> String {
        e.to_string()
    }

    impl MfDecoder {
        pub fn open() -> Result<MfDecoder, String> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(err)?;
                let t: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).map_err(err)?;
                // baixa latência: sem fila de quadros dentro do decodificador
                if let Ok(a) = t.GetAttributes() {
                    let _ = a.SetUINT32(&CODECAPI_AVLowLatencyMode, 1);
                    let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                if let Ok(c) = t.cast::<ICodecAPI>() {
                    let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &variant_bool(true));
                }
                let (mut input_id, mut output_id) = (0u32, 0u32);
                let _ = t.GetStreamIDs(std::slice::from_mut(&mut input_id), std::slice::from_mut(&mut output_id));
                let input = MFCreateMediaType().map_err(err)?;
                input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(err)?;
                input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(err)?;
                input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(err)?;
                t.SetInputType(input_id, &input, 0).map_err(err)?;
                let mut d = MfDecoder { t, input_id, output_id, layout: None, out_size: 0, sample: None, time: 0 };
                d.set_output().map_err(err)?;
                d.t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(err)?;
                d.t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(err)?;
                Ok(d)
            }
        }

        /// Escolhe NV12 na saída e lê onde fica a imagem (tamanho, passo, recorte).
        fn set_output(&mut self) -> windows::core::Result<()> {
            unsafe {
                let mut i = 0;
                loop {
                    let mt = self.t.GetOutputAvailableType(self.output_id, i)?;
                    if mt.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                        self.t.SetOutputType(self.output_id, &mt, 0)?;
                        break;
                    }
                    i += 1;
                }
                let mt = self.t.GetOutputCurrentType(self.output_id)?;
                let size = mt.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                let (cw, ch) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
                let stride = mt.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok().map(|s| s as i32).filter(|s| *s > 0).map(|s| s as usize).unwrap_or(cw);
                let mut area = MFVideoArea::default();
                let bytes = std::slice::from_raw_parts_mut(&mut area as *mut MFVideoArea as *mut u8, std::mem::size_of::<MFVideoArea>());
                let (x, y, w, h) = match mt.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) {
                    Ok(()) => {
                        let (x, y) = (area.OffsetX.value.max(0) as usize, area.OffsetY.value.max(0) as usize);
                        let (w, h) = (area.Area.cx.max(0) as usize, area.Area.cy.max(0) as usize);
                        if w > 0 && h > 0 && x + w <= cw && y + h <= ch {
                            (x, y, w, h)
                        } else {
                            (0, 0, cw, ch)
                        }
                    }
                    Err(_) => (0, 0, cw, ch),
                };
                let info = self.t.GetOutputStreamInfo(self.output_id)?;
                self.out_size = info.cbSize.max((stride * ch * 3 / 2) as u32);
                self.layout = (cw > 0 && ch > 0).then_some(Layout { stride, coded_h: ch, x, y, w, h });
                self.sample = None;
                Ok(())
            }
        }

        fn output_sample(&mut self) -> Result<(IMFSample, IMFMediaBuffer), ()> {
            if self.sample.is_none() {
                unsafe {
                    let s = MFCreateSample().map_err(|_| ())?;
                    let b = MFCreateMemoryBuffer(self.out_size.max(1)).map_err(|_| ())?;
                    s.AddBuffer(&b).map_err(|_| ())?;
                    self.sample = Some((s, b));
                }
            }
            Ok(self.sample.clone().unwrap())
        }

        pub fn decode(&mut self, data: &[u8], out: &mut Nv12) -> Result<bool, ()> {
            let input = unsafe {
                let s = MFCreateSample().map_err(|_| ())?;
                let b = MFCreateMemoryBuffer(data.len() as u32).map_err(|_| ())?;
                let mut ptr = std::ptr::null_mut();
                b.Lock(&mut ptr, None, None).map_err(|_| ())?;
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
                b.Unlock().map_err(|_| ())?;
                b.SetCurrentLength(data.len() as u32).map_err(|_| ())?;
                s.AddBuffer(&b).map_err(|_| ())?;
                s.SetSampleTime(self.time).map_err(|_| ())?;
                s.SetSampleDuration(166_667).map_err(|_| ())?;
                self.time += 166_667;
                s
            };
            let mut got = false;
            match unsafe { self.t.ProcessInput(self.input_id, &input, 0) } {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    // ainda tem saída pendente: tira e tenta de novo
                    got |= self.drain(out)?;
                    unsafe { self.t.ProcessInput(self.input_id, &input, 0) }.map_err(|_| ())?;
                }
                Err(_) => return Err(()),
            }
            got |= self.drain(out)?;
            Ok(got)
        }

        fn drain(&mut self, out: &mut Nv12) -> Result<bool, ()> {
            let mut got = false;
            for _ in 0..8 {
                let (sample, buffer) = self.output_sample()?;
                let _ = unsafe { buffer.SetCurrentLength(0) };
                let mut buffers = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: self.output_id, pSample: ManuallyDrop::new(Some(sample)), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
                let mut status = 0u32;
                let res = unsafe { self.t.ProcessOutput(0, &mut buffers, &mut status) };
                let [b] = buffers;
                drop(ManuallyDrop::into_inner(b.pSample));
                drop(ManuallyDrop::into_inner(b.pEvents));
                match res {
                    Ok(()) => {
                        self.copy(&buffer, out)?;
                        got = true;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(got),
                    // primeiro quadro ou mudou a resolução: renegocia a saída
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.set_output().map_err(|_| ())?,
                    Err(_) => return Err(()),
                }
            }
            Ok(got)
        }

        fn copy(&self, buffer: &IMFMediaBuffer, out: &mut Nv12) -> Result<(), ()> {
            let Some(l) = &self.layout else { return Err(()) };
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            unsafe { buffer.Lock(&mut ptr, None, Some(&mut len)) }.map_err(|_| ())?;
            let data = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
            let ok = l.stride * l.coded_h * 3 / 2 <= data.len();
            if ok {
                reshape(out, l.w, l.h);
                for row in 0..l.h {
                    let src = (l.y + row) * l.stride + l.x;
                    out.y[row * l.w..row * l.w + l.w].copy_from_slice(&data[src..src + l.w]);
                }
                let uv = l.stride * l.coded_h;
                let row_bytes = l.w.div_ceil(2) * 2;
                for row in 0..l.h.div_ceil(2) {
                    let src = uv + (l.y / 2 + row) * l.stride + (l.x & !1);
                    let end = (src + row_bytes).min(data.len());
                    out.uv[row * row_bytes..row * row_bytes + (end - src)].copy_from_slice(&data[src..end]);
                }
            }
            unsafe {
                let _ = buffer.Unlock();
            }
            if ok {
                Ok(())
            } else {
                Err(())
            }
        }
    }

    impl Drop for MfDecoder {
        fn drop(&mut self) {
            unsafe {
                let _ = self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.t.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::encode;

    /// Quadro de teste com degradê e uma faixa que anda (para os quadros não serem iguais).
    fn pattern(f: &mut Nv12, i: usize) {
        let w = f.width;
        for (j, p) in f.y.iter_mut().enumerate() {
            let (x, y) = (j % w, j / w);
            *p = (16 + (x + y + i * 9) % 200) as u8;
        }
        for (j, p) in f.uv.iter_mut().enumerate() {
            *p = if j % 2 == 0 { 100 } else { 160 };
        }
    }

    fn roundtrip(decoder: &mut Decoder, w: usize, h: usize) {
        let mut enc = encode::open_software(w as u32, h as u32, 60, 6_000_000).expect("OpenH264");
        let mut src = Nv12::new(w, h);
        let mut out = Nv12::new(2, 2);
        let mut decoded = 0;
        for i in 0..20 {
            pattern(&mut src, i);
            for (data, _) in enc.encode(&src, i == 0, i as u64).expect("quadro") {
                if i == 0 {
                    assert!(is_keyframe(&data), "o primeiro quadro é completo");
                }
                if decoder.decode(&data, &mut out).expect("decodificar") {
                    decoded += 1;
                    assert_eq!((out.width, out.height), (w, h), "tamanho recortado certo");
                    // a imagem que sai é a que entrou (com a perda do codificador)
                    let diff: u64 = out.y.iter().zip(&src.y).map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64).sum();
                    assert!(diff / (w * h) as u64 <= 6, "luma parecida (diferença média {})", diff / (w * h) as u64);
                    let mean = |k: usize, want: i32| out.uv.iter().skip(k).step_by(2).map(|c| (*c as i32 - want).unsigned_abs() as u64).sum::<u64>() / (out.uv.len() / 2) as u64;
                    assert!(mean(0, 100) <= 3 && mean(1, 160) <= 3, "cor parecida (U {} V {})", mean(0, 100), mean(1, 160));
                }
            }
        }
        assert!(decoded >= 18, "baixa latência: um quadro por entrada ({decoded}/20)");
    }

    #[test]
    fn openh264_decodes_1080p() {
        roundtrip(&mut Decoder::Soft(Box::new(openh264::decoder::Decoder::new().ok())), 1920, 1080);
    }

    #[cfg(windows)]
    #[test]
    fn media_foundation_decodes_1080p_and_odd_sizes() {
        let mut d = Decoder::Mf(Box::new(mf::MfDecoder::open().expect("Media Foundation")));
        roundtrip(&mut d, 1920, 1080);
        // troca de resolução no meio (janela redimensionada)
        roundtrip(&mut d, 1280, 720);
    }

    /// Tempo por quadro 1080p: `cargo test --release decode_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn decode_speed() {
        let (w, h) = (1920, 1080);
        let mut enc = encode::open_software(w as u32, h as u32, 60, 8_000_000).unwrap();
        let mut src = Nv12::new(w, h);
        let mut frames = vec![];
        for i in 0..180 {
            pattern(&mut src, i);
            frames.extend(enc.encode(&src, i == 0, i as u64).unwrap().into_iter().map(|(d, _)| d));
        }
        let run = |name: &str, mut d: Decoder| {
            let mut out = Nv12::new(2, 2);
            let t = std::time::Instant::now();
            for f in &frames {
                d.decode(f, &mut out).unwrap();
            }
            println!("{name}: {:.2} ms por quadro 1080p", t.elapsed().as_secs_f64() * 1000.0 / frames.len() as f64);
        };
        // o caminho antigo inteiro: OpenH264 + RGBA na CPU + imagem do egui (a textura nova
        // por quadro, na GPU, nem entra na conta)
        {
            let mut d = openh264::decoder::Decoder::new().unwrap();
            let mut rgba = vec![];
            let t = std::time::Instant::now();
            for f in &frames {
                if let Ok(Some(yuv)) = d.decode(f) {
                    let (w, h) = yuv.dimensions();
                    rgba.resize(w * h * 4, 0);
                    yuv.write_rgba8(&mut rgba);
                    std::hint::black_box(egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba));
                }
            }
            println!("caminho antigo (OpenH264 + RGBA + imagem): {:.2} ms por quadro 1080p", t.elapsed().as_secs_f64() * 1000.0 / frames.len() as f64);
        }
        run("OpenH264 só NV12", Decoder::Soft(Box::new(openh264::decoder::Decoder::new().ok())));
        #[cfg(windows)]
        run("Media Foundation (agora)", Decoder::Mf(Box::new(mf::MfDecoder::open().unwrap())));
    }

    #[test]
    fn playout_smooths_bursts_and_waits_200ms() {
        let mut p = Playout::new();
        let t0 = p.epoch + Duration::from_millis(500);
        // 30 fps capturados; a rede entrega em rajadas de 3 quadros a cada 100 ms
        let shown: Vec<Instant> = (0..30)
            .map(|i| {
                let ts = 10.0 + i as f64 / 30.0;
                let arrival = t0 + Duration::from_millis((i / 3) as u64 * 100 + 100);
                p.schedule(ts, arrival)
            })
            .collect();
        // o primeiro aparece 200 ms depois de chegar; depois que a primeira rajada ensina o
        // caminho mais rápido, um a cada 33 ms, sem rajada
        assert_eq!(shown[0], t0 + Duration::from_millis(100) + SCREEN_DELAY);
        for w in shown[2..].windows(2) {
            let gap = w[1].duration_since(w[0]).as_secs_f64();
            assert!((gap - 1.0 / 30.0).abs() < 0.002, "intervalo {gap}");
        }
        // nenhum quadro é mostrado antes de chegar
        for (i, s) in shown.iter().enumerate() {
            assert!(*s >= t0 + Duration::from_millis((i / 3) as u64 * 100 + 100));
        }
        // a pessoa parou e voltou a compartilhar: o carimbo recomeça e a conta também
        let again = p.schedule(0.0, t0 + Duration::from_secs(5));
        assert_eq!(again, t0 + Duration::from_secs(5) + SCREEN_DELAY);
    }

    #[test]
    fn keyframe_detection() {
        assert!(is_keyframe(&[0, 0, 0, 1, 0x67, 1, 2]));
        assert!(is_keyframe(&[0, 0, 1, 0x65, 1]));
        assert!(!is_keyframe(&[0, 0, 0, 1, 0x41, 1, 2]));
    }
}
