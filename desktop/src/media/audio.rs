//! Áudio do desktop (WASAPI via cpal).
//!
//! Microfone → mono 48 kHz → processamento de áudio do WebRTC (sonora: cancelamento de eco
//! AEC3, ganho automático, filtro passa-alta) → supressão de ruído por rede neural (RNNoise)
//! → portão de voz (detecção de voz do RNNoise) → volume do microfone → Opus 20 ms → mediador.
//! O que fica ligado vem do perfil de entrada (`MicFx`): Isolamento de Voz liga tudo, Estúdio
//! manda o microfone puro, Personalizado escolhe cada um.
//!
//! Recebido → um "fonte" por pessoa/tipo (voz, som da tela), cada uma com ganho próprio de
//! 0 a 2 (0–200%) → volume geral → saída. O que sai na caixa de som volta para o AEC como
//! referência, para o eco da voz dos outros não ir de volta para eles.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use sonora::config::{EchoCanceller, GainController2, NoiseSuppression, NoiseSuppressionLevel};
use sonora::{AudioProcessing, Config, StreamConfig};

use super::opus::{self, FRAME};

const RATE: u32 = opus::RATE;
const TEN_MS: usize = 480;
/// quanto juntar antes de começar a tocar uma fonte (absorve a variação da rede)
const PREBUFFER: usize = 960 * 2 * 3; // 60 ms estéreo
/// passou disso, corta o excesso (atraso acumulado)
const MAX_QUEUE: usize = 960 * 2 * 12; // 240 ms estéreo
/// som da tela: 200 ms de buffer, junto com a imagem (a voz não ganha esse atraso)
const SCREEN_PREBUFFER: usize = 960 * 2 * 10; // 200 ms estéreo
const SCREEN_MAX_QUEUE: usize = 960 * 2 * 19; // 380 ms estéreo

/// f32 guardado num AtomicU32
#[derive(Default)]
pub struct AtomicF32(AtomicU32);
impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        AtomicF32(AtomicU32::new(v.to_bits()))
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

/// Controles lidos pelas threads de áudio sem trava.
pub struct Controls {
    pub mic_gain: AtomicF32,
    pub master: AtomicF32,
    pub muted: AtomicBool,
    pub deafened: AtomicBool,
    /// nível do microfone 0–1 (medidor e "falando")
    pub mic_level: AtomicF32,
    /// envia os pacotes Opus (só dentro de uma chamada)
    pub sending: AtomicBool,
    /// perfil de entrada (`MicFx`; vale na hora, sem reabrir o microfone)
    pub fx: AtomicU8,
}

/// Processamento do microfone escolhido no perfil de entrada.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MicFx {
    /// supressão de ruído: WebRTC (ruído constante) + RNNoise (ruído que varia)
    pub noise: bool,
    /// cancelamento de eco
    pub echo: bool,
    /// ganho automático
    pub gain: bool,
    /// portão de voz: fecha o microfone quando não tem voz
    pub gate: bool,
    /// microfone puro (nem o filtro de graves) e Opus em modo música
    pub studio: bool,
}

impl MicFx {
    pub const ISOLATION: MicFx = MicFx { noise: true, echo: true, gain: true, gate: true, studio: false };

    fn bits(self) -> u8 {
        self.noise as u8 | (self.echo as u8) << 1 | (self.gain as u8) << 2 | (self.gate as u8) << 3 | (self.studio as u8) << 4
    }

    fn from_bits(b: u8) -> MicFx {
        MicFx { noise: b & 1 != 0, echo: b & 2 != 0, gain: b & 4 != 0, gate: b & 8 != 0, studio: b & 16 != 0 }
    }
}

impl Controls {
    pub fn new(mic_gain: f32, master: f32) -> Arc<Controls> {
        Arc::new(Controls {
            mic_gain: AtomicF32::new(mic_gain),
            master: AtomicF32::new(master),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            mic_level: AtomicF32::new(0.0),
            sending: AtomicBool::new(false),
            fx: AtomicU8::new(MicFx::ISOLATION.bits()),
        })
    }

    pub fn fx(&self) -> MicFx {
        MicFx::from_bits(self.fx.load(Ordering::Relaxed))
    }

    pub fn set_fx(&self, fx: MicFx) {
        self.fx.store(fx.bits(), Ordering::Relaxed)
    }
}

struct Source {
    /// estéreo intercalado, 48 kHz
    queue: VecDeque<f32>,
    /// quanto juntar antes de tocar e o máximo antes de cortar (amostras)
    prebuffer: usize,
    max: usize,
    gain: f32,
    playing: bool,
    level: f32,
    /// quando chegou o último pacote (parou de chegar = nível zero: pausa do bot de música)
    at: std::time::Instant,
}

/// Mixer: as fontes recebidas e o volume de cada uma.
#[derive(Default)]
pub struct Mixer {
    sources: Mutex<HashMap<String, Source>>,
    /// mono do que saiu na caixa de som (referência do AEC)
    render: Mutex<VecDeque<f32>>,
    /// sons da interface (estéreo): tocam mesmo com o som desligado, no volume geral
    sfx: Mutex<VecDeque<f32>>,
}

impl Mixer {
    /// `screen`: som da tela (buffer de 200 ms); senão, voz (60 ms).
    pub fn push(&self, key: &str, stereo: &[f32], gain: f32, screen: bool) {
        let mut sum = 0.0;
        for s in stereo {
            sum += s * s;
        }
        let level = (sum / stereo.len().max(1) as f32).sqrt();
        let mut map = self.sources.lock().unwrap();
        let (prebuffer, max) = if screen { (SCREEN_PREBUFFER, SCREEN_MAX_QUEUE) } else { (PREBUFFER, MAX_QUEUE) };
        let src = map.entry(key.to_string()).or_insert_with(|| Source { queue: VecDeque::new(), prebuffer, max, gain, playing: false, level: 0.0, at: std::time::Instant::now() });
        src.queue.extend(stereo.iter().copied());
        if src.queue.len() > src.max {
            let excess = src.queue.len() - src.prebuffer;
            src.queue.drain(..excess - excess % 2);
        }
        src.level = level;
        src.at = std::time::Instant::now();
    }

    pub fn set_gain(&self, key: &str, gain: f32) {
        if let Some(s) = self.sources.lock().unwrap().get_mut(key) {
            s.gain = gain;
        }
    }

    /// Toca um som da interface (estéreo, 48 kHz), somando com o que ainda estiver tocando.
    pub fn play_sfx(&self, stereo: &[f32]) {
        let mut q = self.sfx.lock().unwrap();
        let n = q.len().min(stereo.len());
        for (a, b) in q.iter_mut().zip(&stereo[..n]) {
            *a += *b;
        }
        q.extend(stereo[n..].iter().copied());
    }

    pub fn remove(&self, key: &str) {
        self.sources.lock().unwrap().remove(key);
    }

    pub fn clear(&self) {
        self.sources.lock().unwrap().clear();
        self.render.lock().unwrap().clear();
    }

    /// Nível (RMS) do último pacote recebido de cada fonte (zero se parou de chegar).
    pub fn levels(&self) -> Vec<(String, f32)> {
        self.sources.lock().unwrap().iter().map(|(k, s)| (k.clone(), if s.at.elapsed() > std::time::Duration::from_millis(300) { 0.0 } else { s.level })).collect()
    }

    /// Enche o buffer da placa de som (`channels` canais intercalados).
    /// `master`: volume do que se ouve (zero com o som desligado); `sfx_gain`: volume dos sons
    /// da interface (o geral, mesmo com o som desligado).
    fn fill(&self, out: &mut [f32], channels: usize, master: f32, sfx_gain: f32) {
        out.fill(0.0);
        let frames = out.len() / channels;
        {
            let mut map = self.sources.lock().unwrap();
            for src in map.values_mut() {
                if !src.playing {
                    if src.queue.len() < src.prebuffer {
                        continue;
                    }
                    src.playing = true;
                }
                let g = src.gain * master;
                for f in 0..frames {
                    let (Some(l), Some(r)) = (src.queue.pop_front(), src.queue.pop_front()) else {
                        // acabou: espera encher de novo antes de voltar (evita picotar)
                        src.playing = false;
                        break;
                    };
                    if channels == 1 {
                        out[f] += (l + r) * 0.5 * g;
                    } else {
                        out[f * channels] += l * g;
                        out[f * channels + 1] += r * g;
                    }
                }
            }
        }
        {
            let mut sfx = self.sfx.lock().unwrap();
            for f in 0..frames {
                let (Some(l), Some(r)) = (sfx.pop_front(), sfx.pop_front()) else { break };
                if channels == 1 {
                    out[f] += (l + r) * 0.5 * sfx_gain;
                } else {
                    out[f * channels] += l * sfx_gain;
                    out[f * channels + 1] += r * sfx_gain;
                }
            }
        }
        // limita suavemente (várias pessoas falando juntas não estouram)
        for s in out.iter_mut() {
            *s = s.tanh();
        }
        let mut render = self.render.lock().unwrap();
        for f in 0..frames {
            let mono = if channels == 1 { out[f] } else { (out[f * channels] + out[f * channels + 1]) * 0.5 };
            render.push_back(mono);
        }
        let cap = RATE as usize / 5;
        if render.len() > cap {
            let n = render.len() - cap;
            render.drain(..n);
        }
    }
}

pub struct Devices {
    pub inputs: Vec<(String, String)>,
    pub outputs: Vec<(String, String)>,
}

/// (id, nome) dos microfones e saídas.
pub fn devices() -> Devices {
    let host = cpal::default_host();
    let list = |iter: Result<Box<dyn Iterator<Item = cpal::Device>>, cpal::Error>| -> Vec<(String, String)> {
        iter.map(|it| {
            it.filter_map(|d| {
                let id = d.id().ok()?.to_string();
                let name = d.description().ok().map(|n| n.name().to_string()).unwrap_or_else(|| id.clone());
                Some((id, name))
            })
            .collect()
        })
        .unwrap_or_default()
    };
    Devices {
        inputs: list(host.input_devices().map(|i| Box::new(i) as Box<dyn Iterator<Item = cpal::Device>>)),
        outputs: list(host.output_devices().map(|i| Box::new(i) as Box<dyn Iterator<Item = cpal::Device>>)),
    }
}

pub(super) fn find_device(input: bool, id: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if !id.is_empty() {
        if let Ok(parsed) = id.parse::<cpal::DeviceId>() {
            if let Some(d) = host.device_by_id(&parsed) {
                return Some(d);
            }
        }
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

/// Áudio ligado (microfone + saída). Os streams vivem enquanto este valor existir.
pub struct Audio {
    _input: Option<cpal::Stream>,
    _output: Option<cpal::Stream>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    pub mixer: Arc<Mixer>,
    pub error: Option<String>,
}

impl Audio {
    /// `packets`: para onde vão os pacotes Opus do microfone (20 ms cada).
    pub fn start(mic_id: &str, out_id: &str, controls: Arc<Controls>, packets: mpsc::Sender<Vec<u8>>) -> Audio {
        let mixer = Arc::new(Mixer::default());
        let capture: Arc<Mutex<VecDeque<f32>>> = Arc::default();
        let mut errors = vec![];

        let output = match open_output(out_id, mixer.clone(), controls.clone()) {
            Ok(s) => Some(s),
            Err(e) => {
                errors.push(format!("saída de áudio: {e}"));
                None
            }
        };
        let input = match open_input(mic_id, capture.clone()) {
            Ok(s) => Some(s),
            Err(e) => {
                errors.push(format!("microfone: {e}"));
                None
            }
        };

        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stop, mixer, capture) = (stop.clone(), mixer.clone(), capture.clone());
            std::thread::Builder::new()
                .name("audio-proc".into())
                .spawn(move || process(stop, mixer, capture, controls, packets))
                .ok()
        };
        Audio { _input: input, _output: output, stop, worker, mixer, error: (!errors.is_empty()).then(|| errors.join(" · ")) }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn open_output(id: &str, mixer: Arc<Mixer>, controls: Arc<Controls>) -> Result<cpal::Stream, String> {
    let device = find_device(false, id).ok_or("nenhuma saída de áudio")?;
    let def = device.default_output_config().map_err(|e| e.to_string())?;
    let channels = def.channels().clamp(1, 8) as usize;
    // a saída do WASAPI converte qualquer taxa: pedimos 48 kHz direto
    let config = cpal::StreamConfig { channels: channels as u16, sample_rate: RATE, buffer_size: cpal::BufferSize::Default };
    let mut scratch: Vec<f32> = vec![];
    let stream = device
        .build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _| {
                let sfx_gain = controls.master.get();
                let master = if controls.deafened.load(Ordering::Relaxed) { 0.0 } else { sfx_gain };
                if channels <= 2 {
                    mixer.fill(data, channels, master, sfx_gain);
                } else {
                    // 5.1/7.1: mistura em estéreo e copia para frente esquerda/direita
                    let frames = data.len() / channels;
                    scratch.resize(frames * 2, 0.0);
                    mixer.fill(&mut scratch, 2, master, sfx_gain);
                    data.fill(0.0);
                    for f in 0..frames {
                        data[f * channels] = scratch[f * 2];
                        data[f * channels + 1] = scratch[f * 2 + 1];
                    }
                }
            },
            |e| eprintln!("saída de áudio: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Converte a taxa do microfone para 48 kHz (interpolação linear; quase todo microfone no
/// Windows já roda a 48 kHz e aí isto não faz nada).
struct Resampler {
    ratio: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    fn push(&mut self, input: &[f32], out: &mut VecDeque<f32>) {
        if (self.ratio - 1.0).abs() < 1e-9 {
            out.extend(input.iter().copied());
            return;
        }
        for &s in input {
            while self.pos <= 1.0 {
                out.push_back(self.last + (s - self.last) * self.pos as f32);
                self.pos += self.ratio;
            }
            self.pos -= 1.0;
            self.last = s;
        }
    }
}

fn open_input(id: &str, capture: Arc<Mutex<VecDeque<f32>>>) -> Result<cpal::Stream, String> {
    let device = find_device(true, id).ok_or("nenhum microfone encontrado")?;
    let def = device.default_input_config().map_err(|e| e.to_string())?;
    let channels = def.channels().max(1) as usize;
    let rate = def.sample_rate();
    let config = def.config();
    let mut rs = Resampler { ratio: rate as f64 / RATE as f64, pos: 0.0, last: 0.0 };
    let mut mono: Vec<f32> = vec![];
    let mut push = move |frames: &mut dyn Iterator<Item = f32>| {
        mono.clear();
        let mut acc = 0.0;
        for (i, s) in frames.enumerate() {
            acc += s;
            if (i + 1) % channels == 0 {
                mono.push(acc / channels as f32);
                acc = 0.0;
            }
        }
        let mut q = capture.lock().unwrap();
        rs.push(&mono, &mut q);
        let cap = RATE as usize / 2;
        if q.len() > cap {
            let n = q.len() - cap;
            q.drain(..n);
        }
    };
    let err = |e: cpal::Error| eprintln!("microfone: {e}");
    let stream = match def.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(config, move |d: &[f32], _| push(&mut d.iter().copied()), err, None),
        cpal::SampleFormat::I16 => {
            device.build_input_stream::<i16, _, _>(config, move |d: &[i16], _| push(&mut d.iter().map(|s| *s as f32 / 32768.0)), err, None)
        }
        cpal::SampleFormat::I32 => {
            device.build_input_stream::<i32, _, _>(config, move |d: &[i32], _| push(&mut d.iter().map(|s| *s as f32 / 2147483648.0)), err, None)
        }
        cpal::SampleFormat::U16 => device.build_input_stream::<u16, _, _>(
            config,
            move |d: &[u16], _| push(&mut d.iter().map(|s| (*s as f32 - 32768.0) / 32768.0)),
            err,
            None,
        ),
        other => return Err(format!("formato de microfone não suportado: {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// A cada 10 ms: referência da saída → AEC; microfone → AEC/ruído/ganho → Opus a cada 20 ms.
/// Processamento do WebRTC no microfone, conforme o perfil: cancelamento de eco, controle de
/// ganho, filtro de graves (fora do Estúdio) e a supressão do WebRTC (boa no ruído constante:
/// ventilador, chiado). O ruído que varia (teclado, rua) fica com o RNNoise, depois (`process`).
fn apm_config(fx: MicFx) -> Config {
    Config {
        echo_canceller: fx.echo.then(EchoCanceller::default),
        noise_suppression: fx.noise.then(|| NoiseSuppression { level: NoiseSuppressionLevel::High, ..Default::default() }),
        gain_controller2: fx.gain.then(|| GainController2 { adaptive_digital: Some(Default::default()), ..Default::default() }),
        high_pass_filter: (!fx.studio).then(Default::default),
        ..Default::default()
    }
}

/// Supressão de ruído por rede neural (RNNoise, da Xiph/Mozilla): tira teclado, ventilador,
/// rua e barulho de fundo, não só o chiado constante. Quadros de 10 ms a 48 kHz, o mesmo do
/// resto do processamento; trabalha na escala de 16 bits.
struct Denoise {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    input: Vec<f32>,
    output: Vec<f32>,
}

impl Denoise {
    fn new() -> Denoise {
        Denoise { state: nnnoiseless::DenoiseState::new(), input: vec![0.0; TEN_MS], output: vec![0.0; TEN_MS] }
    }

    /// Limpa o quadro (`clean`) ou só mede, e devolve a chance de ter voz (0–1). A saída limpa
    /// sai 10 ms atrasada; a chance de voz é a do quadro que acabou de entrar.
    fn run(&mut self, frame: &mut [f32], clean: bool) -> f32 {
        for (i, s) in self.input.iter_mut().zip(frame.iter()) {
            *i = s * 32767.0;
        }
        let vad = self.state.process_frame(&mut self.output, &self.input);
        if clean {
            for (s, o) in frame.iter_mut().zip(self.output.iter()) {
                *s = (o / 32767.0).clamp(-1.0, 1.0);
            }
        }
        vad
    }
}

/// Portão de voz: abre quando o RNNoise acha voz e segura aberto um pouco depois (não corta o
/// fim das palavras); fecha com fade. Respiração, teclado e barulho entre as falas não saem.
struct Gate {
    /// quadros de 10 ms que ainda faltam para começar a fechar
    hold: u32,
    /// seguidos com chance média de voz (um estalo sozinho não abre)
    maybe: u32,
    gain: f32,
}

impl Gate {
    /// voz com certeza: abre no mesmo quadro
    const SURE: f32 = 0.85;
    /// voz provável: abre no segundo quadro seguido
    const LIKELY: f32 = 0.5;
    /// continua aberto 300 ms depois da última voz
    const HOLD: u32 = 30;
    /// abrir: 5 ms; fechar: 120 ms
    const ATTACK: f32 = 1.0 / 240.0;
    const RELEASE: f32 = 1.0 / 5760.0;

    fn new() -> Gate {
        Gate { hold: 0, maybe: 0, gain: 0.0 }
    }

    fn open(&self) -> bool {
        self.hold > 0
    }

    /// `vad`: chance de voz do quadro; aplica o ganho do portão em `frame` (rampa sem estalo).
    fn run(&mut self, vad: f32, frame: &mut [f32]) {
        self.maybe = if vad >= Self::LIKELY { self.maybe + 1 } else { 0 };
        if vad >= Self::SURE || self.maybe >= 2 {
            self.hold = Self::HOLD;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }
        let target = if self.open() { 1.0 } else { 0.0 };
        for s in frame.iter_mut() {
            self.gain = if target > self.gain { (self.gain + Self::ATTACK).min(target) } else { (self.gain - Self::RELEASE).max(target) };
            *s *= self.gain;
        }
    }
}

/// O processamento do microfone a cada 10 ms, conforme o perfil (o mesmo no app e nos testes).
struct MicChain {
    fx: MicFx,
    apm: AudioProcessing,
    // criados quando o perfil pede (começam limpos a cada vez)
    denoise: Option<Denoise>,
    gate: Option<Gate>,
    far_out: Vec<f32>,
    /// portão sem a supressão: o quadro anterior (o RNNoise só mede, e a medida vem 10 ms
    /// adiantada em relação ao que sai com a supressão; aqui fica igual)
    delay: Vec<f32>,
    clean: Vec<f32>,
}

impl MicChain {
    fn new(fx: MicFx) -> MicChain {
        let stream = StreamConfig::new(RATE, 1);
        let apm = AudioProcessing::builder().config(apm_config(fx)).capture_config(stream).render_config(stream).build();
        MicChain { fx, apm, denoise: None, gate: None, far_out: vec![0.0; TEN_MS], delay: vec![0.0; TEN_MS], clean: vec![0.0; TEN_MS] }
    }

    /// Trocaram o perfil nos ajustes: vale no próximo quadro.
    fn set_fx(&mut self, fx: MicFx) {
        if fx == self.fx {
            return;
        }
        self.fx = fx;
        self.apm.apply_config(apm_config(fx));
        if !fx.noise && !fx.gate {
            self.denoise = None;
        }
        if !fx.gate {
            self.gate = None;
        }
    }

    /// `mic`: 10 ms do microfone; `far`: o que saiu na caixa de som no mesmo tempo (eco).
    fn run(&mut self, mic: &[f32], far: &[f32]) -> &mut [f32] {
        let fx = self.fx;
        if fx.studio {
            self.clean.copy_from_slice(mic);
            return &mut self.clean;
        }
        let _ = self.apm.process_render_f32(&[far], &mut [&mut self.far_out]);
        let _ = self.apm.set_stream_delay_ms(40);
        if self.apm.process_capture_f32(&[mic], &mut [&mut self.clean]).is_err() {
            self.clean.copy_from_slice(mic);
        }
        // supressão de ruído por rede neural; o portão usa a detecção de voz dela
        if fx.noise || fx.gate {
            let denoise = self.denoise.get_or_insert_with(Denoise::new);
            let vad = denoise.run(&mut self.clean, fx.noise);
            if !fx.noise {
                std::mem::swap(&mut self.clean, &mut self.delay);
            }
            if fx.gate {
                self.gate.get_or_insert_with(Gate::new).run(vad, &mut self.clean);
            }
        }
        &mut self.clean
    }
}

fn process(stop: Arc<AtomicBool>, mixer: Arc<Mixer>, capture: Arc<Mutex<VecDeque<f32>>>, controls: Arc<Controls>, packets: mpsc::Sender<Vec<u8>>) {
    let mut chain = MicChain::new(controls.fx());
    let Ok(mut encoder) = opus::Encoder::new(1, !chain.fx.studio) else { return };

    let mut mic = vec![0.0f32; TEN_MS];
    let mut far = vec![0.0f32; TEN_MS];
    let mut frame: Vec<f32> = Vec::with_capacity(FRAME);
    let mut level = 0.0f32;

    while !stop.load(Ordering::Relaxed) {
        let ready = {
            let mut q = capture.lock().unwrap();
            if q.len() >= TEN_MS {
                for s in mic.iter_mut() {
                    *s = q.pop_front().unwrap_or(0.0);
                }
                true
            } else {
                false
            }
        };
        if !ready {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        {
            let mut r = mixer.render.lock().unwrap();
            for s in far.iter_mut() {
                *s = r.pop_front().unwrap_or(0.0);
            }
        }
        // trocaram o perfil nos ajustes: vale na hora (Estúdio troca o Opus para modo música)
        let fx = controls.fx();
        if fx.studio != chain.fx.studio {
            if let Ok(e) = opus::Encoder::new(1, !fx.studio) {
                encoder = e;
            }
        }
        chain.set_fx(fx);
        let clean = chain.run(&mic, &far);

        let gain = controls.mic_gain.get();
        let muted = controls.muted.load(Ordering::Relaxed) || controls.deafened.load(Ordering::Relaxed);
        let mut sum = 0.0;
        for s in clean.iter_mut() {
            *s = (*s * gain).clamp(-1.0, 1.0);
            sum += *s * *s;
        }
        let rms = (sum / TEN_MS as f32).sqrt();
        level = if muted { 0.0 } else { rms.max(level * 0.85) };
        controls.mic_level.set(level);

        // mudo: manda silêncio (o servidor também descarta a voz de quem está mudo)
        if muted {
            frame.extend(std::iter::repeat_n(0.0, TEN_MS));
        } else {
            frame.extend_from_slice(clean);
        }
        if frame.len() >= FRAME {
            if controls.sending.load(Ordering::Relaxed) {
                if let Some(pkt) = encoder.encode(&frame[..FRAME]) {
                    let _ = packets.send(pkt);
                }
            }
            frame.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    }

    /// Passa 3 s pela supressão ligada (WebRTC + RNNoise, como no app) e devolve quantos dB
    /// o sinal perdeu no último 1 s. Também mede o custo por quadro.
    fn through(signal: impl Fn(usize) -> f32) -> f32 {
        let stream = StreamConfig::new(RATE, 1);
        let cfg = Config { noise_suppression: Some(NoiseSuppression { level: NoiseSuppressionLevel::High, ..Default::default() }), ..Default::default() };
        let mut apm = AudioProcessing::builder().config(cfg).capture_config(stream).render_config(stream).build();
        let mut d = Denoise::new();
        let mut out = vec![0.0f32; TEN_MS];
        let (mut before, mut after) = (0.0f32, 0.0f32);
        let t = std::time::Instant::now();
        for f in 0..300 {
            let frame: Vec<f32> = (0..TEN_MS).map(|i| signal(f * TEN_MS + i)).collect();
            apm.process_capture_f32(&[&frame], &mut [&mut out]).unwrap();
            d.run(&mut out, true);
            if f >= 200 {
                before += frame.iter().map(|x| x * x).sum::<f32>();
                after += out.iter().map(|x| x * x).sum::<f32>();
            }
        }
        println!("  {:?} por quadro de 10 ms", t.elapsed() / 300);
        10.0 * (before / after.max(1e-12)).log10()
    }

    /// Ruído de fundo cai bastante; uma "voz" (harmônicos de 140 Hz com sílabas) passa.
    #[test]
    fn noise_suppression_cuts_noise_keeps_voice() {
        let noise = {
            let seed = std::cell::Cell::new(777u32);
            move |_: usize| {
                let mut s = seed.get();
                let v = lcg(&mut s) * 0.02;
                seed.set(s);
                v
            }
        };
        let noise_db = through(noise);
        let voice = |n: usize| {
            let t = n as f32 / RATE as f32;
            let syllable = (0.5 + 0.5 * (t * 2.0 * std::f32::consts::PI * 3.0).sin()).powi(2);
            let f0 = 140.0 + 20.0 * (t * 1.3).sin();
            (1..12).map(|k| (t * 2.0 * std::f32::consts::PI * f0 * k as f32).sin() / k as f32).sum::<f32>() * 0.12 * syllable
        };
        let voice_db = through(voice);
        println!("ruído: -{noise_db:.1} dB · voz: -{voice_db:.1} dB");
        assert!(noise_db > 15.0, "tira o ruído de fundo ({noise_db:.1} dB)");
        assert!(voice_db < 6.0, "não come a voz ({voice_db:.1} dB)");
    }

    /// Portão com a chance de voz simulada: um estalo não abre; voz abre na hora, segura 300 ms
    /// depois da última voz e fecha com fade.
    #[test]
    fn voice_gate_opens_holds_and_closes() {
        let mut g = Gate::new();
        let mut run = |vad: f32| {
            let mut f = vec![1.0f32; TEN_MS];
            g.run(vad, &mut f);
            f
        };
        for _ in 0..50 {
            assert!(run(0.1).iter().all(|s| *s == 0.0), "ruído não passa");
        }
        // voz provável num quadro só (estalo): não abre
        assert_eq!(run(0.6)[TEN_MS - 1], 0.0);
        assert_eq!(run(0.1)[TEN_MS - 1], 0.0);
        // voz: abre no mesmo quadro, com rampa de 5 ms
        let f = run(0.95);
        assert!(f[0] > 0.0 && f[0] < 0.1 && f[TEN_MS - 1] == 1.0);
        for _ in 0..20 {
            assert!(run(0.95).iter().all(|s| *s == 1.0));
        }
        // a voz acabou: aberto ainda por 300 ms (o fim da palavra sai inteiro)
        for i in 0..29 {
            assert!(run(0.05).iter().all(|s| *s == 1.0), "quadro {i} depois da voz");
        }
        // fade de 120 ms até fechar
        let mut last = 1.0;
        for _ in 0..12 {
            let end = run(0.05)[TEN_MS - 1];
            assert!(end < last);
            last = end;
        }
        assert!(run(0.05).iter().all(|s| *s == 0.0), "fechou");
        // voz provável em dois quadros seguidos abre
        assert_eq!(run(0.6)[TEN_MS - 1], 0.0);
        assert_eq!(run(0.6)[TEN_MS - 1], 1.0);
    }

    /// Estúdio: o microfone sai do jeito que entrou.
    #[test]
    fn studio_is_untouched() {
        let mut chain = MicChain::new(MicFx { noise: false, echo: false, gain: false, gate: false, studio: true });
        let mut seed = 5u32;
        for _ in 0..20 {
            let mic: Vec<f32> = (0..TEN_MS).map(|_| lcg(&mut seed) * 0.3).collect();
            assert_eq!(chain.run(&mic, &[0.0; TEN_MS]), &mic[..]);
        }
    }

    /// WAV mono 48 kHz de 16 bits.
    fn read_wav(path: &str) -> Vec<f32> {
        let b = std::fs::read(path).expect("WAV");
        let mut i = 12;
        while i + 8 <= b.len() {
            let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
            if &b[i..i + 4] == b"data" {
                return b[i + 8..(i + 8 + len).min(b.len())].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
            }
            i += 8 + len + len % 2;
        }
        panic!("WAV sem dados");
    }

    /// Passa pelo perfil e devolve a saída inteira.
    fn chain_out(fx: MicFx, input: &[f32]) -> Vec<f32> {
        let mut chain = MicChain::new(fx);
        let far = [0.0f32; TEN_MS];
        input.chunks_exact(TEN_MS).flat_map(|f| chain.run(f, &far).to_vec()).collect()
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|s| s * s).sum::<f32>()
    }

    /// Fala de verdade (CONCORD_FALA_WAV: mono 48 kHz 16 bits, ex.: a voz do Windows) com
    /// ventilador e teclado por baixo. Com o portão: sem voz não sai nada; com voz, não come as
    /// palavras nem o fim delas (comparado com o mesmo perfil sem o portão).
    #[test]
    #[ignore]
    fn voice_gate_real_speech() {
        let speech = read_wav(&std::env::var("CONCORD_FALA_WAV").expect("CONCORD_FALA_WAV"));
        let pad = RATE as usize;
        let n = (pad * 2 + speech.len()) / TEN_MS * TEN_MS;
        let mut seed = 99u32;
        let mut lp = 0.0f32;
        let mut click = 0.0f32;
        let input: Vec<f32> = (0..n)
            .map(|i| {
                // ventilador: ruído grave constante
                lp += 0.05 * (lcg(&mut seed) - lp);
                // teclado: uma tecla a cada 170 ms, estalo curto
                if i % 8160 == 0 {
                    click = 0.25;
                }
                click *= 0.993;
                let key = click * lcg(&mut seed) * 2.0;
                let voice = if i >= pad && i - pad < speech.len() { speech[i - pad] * 0.6 } else { 0.0 };
                voice + lp * 0.08 + key
            })
            .collect();
        let speaking: Vec<bool> = (0..n / TEN_MS).map(|f| (f * TEN_MS..(f + 1) * TEN_MS).any(|i| i >= pad && i - pad < speech.len() && speech[i - pad].abs() > 0.02)).collect();

        for (name, fx) in [("isolamento", MicFx::ISOLATION), ("portão sem supressão", MicFx { noise: false, ..MicFx::ISOLATION })] {
            let gated = chain_out(fx, &input);
            let mut open = chain_out(MicFx { gate: false, ..fx }, &input);
            if !fx.noise {
                // o portão sem a supressão sai 10 ms depois (alinhado com a medida de voz)
                open.splice(0..0, std::iter::repeat_n(0.0, TEN_MS));
            }
            let frames = n / TEN_MS;
            let (mut lost, mut kept, mut cut, mut voiced, mut leak, mut quiet) = (0.0, 0.0, 0, 0, 0, 0);
            for f in 0..frames {
                let r = f * TEN_MS..(f + 1) * TEN_MS;
                let (g, o) = (energy(&gated[r.clone()]), energy(&open[r]));
                // voz (com 10 ms de folga: a saída sai 10 ms depois)
                let voice = speaking[f] || (f > 0 && speaking[f - 1]);
                if voice {
                    voiced += 1;
                    kept += g;
                    lost += o;
                    if g < o * 0.25 {
                        cut += 1;
                    }
                } else if !speaking[f.saturating_sub(45)..=f].iter().any(|s| *s) && f > 50 {
                    // sem voz há mais de 450 ms (300 ms segurando + 120 ms de fade)
                    quiet += 1;
                    if g > 0.0 {
                        leak += 1;
                    }
                }
            }
            let voice_db = 10.0 * (lost / kept.max(1e-12f32)).log10();
            println!("{name}: voz -{voice_db:.2} dB, {cut}/{voiced} quadros de voz cortados; {leak}/{quiet} quadros sem voz vazaram");
            assert!(voice_db < 0.5, "{name}: o portão come a voz ({voice_db:.2} dB)");
            assert!((cut as f32) < voiced as f32 * 0.02, "{name}: cortou {cut} de {voiced} quadros de voz");
            assert!((leak as f32) < quiet as f32 * 0.1, "{name}: {leak} de {quiet} quadros sem voz passaram");
        }
    }
}
