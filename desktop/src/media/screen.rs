//! Compartilhar a tela no Windows.
//!
//! Captura, sempre **sem a borda amarela**:
//! - Windows 11: Windows Graphics Capture (a API oficial), com a borda desligada.
//! - Windows 10 (onde essa API exige a borda): Desktop Duplication para telas e para janelas
//!   visíveis (recortada); `PrintWindow` só com a janela coberta (`legacy.rs`).
//!
//! A captura só entrega quadro quando a imagem muda; a thread de envio pega o último quadro a
//! cada 1/fps segundo, mudou ou não: **fps constante**.
//!
//! Conversão: na GPU (D3D11 Video Processor) do BGRA da tela para NV12 já no tamanho final
//! (720p/1080p), então só 3 MB por quadro (1080p) voltam para a memória. A leitura é de um
//! quadro atrás (três texturas em rodízio): a CPU nunca fica esperando a placa terminar, o que
//! travava a tela com a placa ocupada (jogo aberto). Sem Video Processor (driver muito
//! antigo), converte na CPU.
//!
//! Codificação: H.264 por hardware (Media Foundation: NVIDIA/Intel/AMD) e, sem hardware, o
//! OpenH264 em software. Constrained Baseline, sem pular quadros.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{factory, Interface};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE, GW_OWNER,
    WS_EX_TOOLWINDOW,
};

use super::encode::{self, Nv12};
use super::legacy;
use super::loopback::Loopback;
use super::quality::Preset;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Monitor(isize),
    Window(isize),
}

#[derive(Clone, Debug)]
pub struct SourceInfo {
    pub source: Source,
    /// "Tela 1" ou o título da janela
    pub label: String,
    /// "1920×1080 · principal" (só telas)
    pub detail: String,
}

pub struct EncodedFrame {
    /// H.264 Annex B
    pub data: Vec<u8>,
    pub at: Instant,
}

/// Telas e janelas que dá para compartilhar.
pub fn sources() -> Vec<SourceInfo> {
    let mut out = vec![];
    unsafe extern "system" fn monitor(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<(isize, String, bool, i32, i32)>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(h, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let primary = info.monitorInfo.dwFlags & 1 == 1;
            list.push((h.0 as isize, String::new(), primary, r.right - r.left, r.bottom - r.top));
        }
        true.into()
    }
    let mut monitors: Vec<(isize, String, bool, i32, i32)> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(monitor), LPARAM(&mut monitors as *mut _ as isize));
    }
    for (i, (h, _, primary, w, hgt)) in monitors.iter().enumerate() {
        out.push(SourceInfo { source: Source::Monitor(*h), label: format!("Tela {}", i + 1), detail: format!("{w}×{hgt}{}", if *primary { " · principal" } else { "" }) });
    }

    unsafe extern "system" fn window(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<(isize, String)>) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return true.into();
            }
            if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
                return true.into();
            }
            if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
                return true.into();
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            if cloaked != 0 {
                return true.into();
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == std::process::id() {
                return true.into();
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return true.into();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, &mut buf);
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if !title.trim().is_empty() && title != "Program Manager" {
                list.push((hwnd.0 as isize, title));
            }
        }
        true.into()
    }
    let mut windows: Vec<(isize, String)> = vec![];
    unsafe {
        let _ = EnumWindows(Some(window), LPARAM(&mut windows as *mut _ as isize));
    }
    for (h, title) in windows {
        out.push(SourceInfo { source: Source::Window(h), label: title, detail: String::new() });
    }
    out
}

/// Pede ao Windows, uma vez, a captura sem a borda amarela. App fora da loja recebe a
/// permissão na hora, sem pergunta. O pedido roda numa thread própria (MTA): esperar a
/// resposta numa thread STA, como a do motor de voz (o áudio do Windows a deixa assim), trava.
fn request_borderless() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new().name("captura-sem-borda".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Ok(op) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
                let _ = op.join();
            }
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(Duration::from_secs(3));
    });
}

/// Tira a borda amarela da sessão. Devolve false onde o Windows não deixa (Windows 10).
fn without_border(session: &GraphicsCaptureSession) -> bool {
    request_borderless();
    session.SetIsBorderRequired(false).is_ok() && session.IsBorderRequired().is_ok_and(|b| !b)
}

pub fn supported() -> bool {
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

/// Objeto COM do Direct3D levado para outra thread. O dispositivo D3D11 é seguro entre
/// threads e o contexto está com a proteção multithread ligada (`create_device`).
struct Com<T>(T);
unsafe impl<T> Send for Com<T> {}

pub(super) struct Shared {
    /// último quadro capturado (BGRA, tamanho da tela/janela)
    pub latest: Option<ID3D11Texture2D>,
    pub size: (u32, u32),
    pub frames: u64,
    /// cursor para desenhar por cima (Desktop Duplication: não vem na imagem)
    pub cursor: Option<legacy::Cursor>,
}
unsafe impl Send for Shared {}

enum Capture {
    /// captura moderna sem borda (Windows 11)
    Modern { session: GraphicsCaptureSession, _pool: Direct3D11CaptureFramePool },
    /// Desktop Duplication ou PrintWindow, numa thread própria (Windows 10)
    Legacy(Option<std::thread::JoinHandle<()>>),
}

pub struct ScreenShare {
    stop: Arc<AtomicBool>,
    keyframe: Arc<AtomicBool>,
    /// bitrate pedido pelo controle de banda (o codificador aplica no próximo quadro)
    bitrate: Arc<AtomicU32>,
    capture: Capture,
    worker: Option<std::thread::JoinHandle<()>>,
    encoder: Arc<Mutex<&'static str>>,
    audio: Option<Loopback>,
}

impl ScreenShare {
    pub fn start(source: Source, preset: &Preset, out: mpsc::Sender<EncodedFrame>, audio: Option<mpsc::Sender<Vec<u8>>>) -> Result<ScreenShare, String> {
        let (max_w, max_h, fps) = (preset.width, preset.height, preset.fps);
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let shared = Arc::new(Mutex::new(Shared { latest: None, size: (0, 0), frames: 0, cursor: None }));
        let stop = Arc::new(AtomicBool::new(false));
        // diagnóstico: CONCORD_CAPTURE=legado força o caminho do Windows 10
        let force_legacy = std::env::var("CONCORD_CAPTURE").is_ok_and(|v| v == "legado");
        let mut modern = None;
        if supported() && !force_legacy {
            let (device, context) = create_device(None).map_err(|e| format!("Direct3D: {e}"))?;
            if let Some(c) = start_modern(&source, &device, &context, &shared)? {
                modern = Some((c, device, context));
            }
        }
        let (capture, device, context) = match modern {
            Some(m) => m,
            None => match &source {
                Source::Monitor(h) => {
                    let (adapter, output, origin) = legacy::find_output(*h).ok_or("não achei essa tela na placa de vídeo")?;
                    let adapter: IDXGIAdapter = adapter.cast().map_err(|e| e.to_string())?;
                    let (device, context) = create_device(Some(&adapter)).map_err(|e| format!("Direct3D: {e}"))?;
                    let (d, c, sh, st) = (device.clone(), context.clone(), shared.clone(), stop.clone());
                    let d3d = Com((d, c, output));
                    let t = std::thread::Builder::new()
                        .name("screen-capture".into())
                        .spawn(move || {
                            let Com((d, c, output)) = d3d;
                            legacy::duplicate_monitor(d, c, output, origin, fps, sh, st)
                        })
                        .map_err(|e| e.to_string())?;
                    (Capture::Legacy(Some(t)), device, context)
                }
                Source::Window(h) => {
                    // a placa da tela onde a janela está (a duplicação só funciona nela)
                    let monitor = unsafe { windows::Win32::Graphics::Gdi::MonitorFromWindow(HWND(*h as *mut _), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST) }.0 as isize;
                    let adapter = legacy::find_output(monitor).map(|(a, _, _)| a);
                    let dxgi: Option<IDXGIAdapter> = adapter.as_ref().and_then(|a| a.cast().ok());
                    let (device, context) = match create_device(dxgi.as_ref()) {
                        Ok(d) => d,
                        Err(_) => create_device(None).map_err(|e| format!("Direct3D: {e}"))?,
                    };
                    let (hwnd, d3d, sh, st) = (*h, Com((device.clone(), context.clone(), adapter)), shared.clone(), stop.clone());
                    let t = std::thread::Builder::new()
                        .name("screen-capture".into())
                        .spawn(move || {
                            let Com((d, c, a)) = d3d;
                            legacy::capture_window(hwnd, fps, d, c, a, sh, st)
                        })
                        .map_err(|e| e.to_string())?;
                    (Capture::Legacy(Some(t)), device, context)
                }
            },
        };

        let keyframe = Arc::new(AtomicBool::new(true));
        let bitrate = Arc::new(AtomicU32::new(preset.start()));
        let encoder = Arc::new(Mutex::new("iniciando"));
        let worker = {
            let (stop, keyframe, encoder, bitrate) = (stop.clone(), keyframe.clone(), encoder.clone(), bitrate.clone());
            let d3d = Com((device, context));
            std::thread::Builder::new()
                .name("screen-encode".into())
                .spawn(move || {
                    super::boost_thread();
                    let Com((device, context)) = d3d;
                    encode_loop(device, context, shared, stop, keyframe, encoder, out, (max_w, max_h, fps), bitrate)
                })
                .map_err(|e| e.to_string())?
        };
        let audio = audio.and_then(|tx| match Loopback::start(tx) {
            Ok(l) => Some(l),
            Err(e) => {
                eprintln!("som do computador: {e}");
                None
            }
        });
        Ok(ScreenShare { stop, keyframe, bitrate, capture, worker: Some(worker), encoder, audio })
    }

    pub fn force_keyframe(&self) {
        self.keyframe.store(true, Ordering::Relaxed);
    }

    pub fn set_bitrate(&self, bps: u32) {
        self.bitrate.store(bps, Ordering::Relaxed);
    }

    pub fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    pub fn encoder_name(&self) -> String {
        // a thread de envio decide o codificador ao abrir; espera um pouco por ele
        for _ in 0..50 {
            let n = *self.encoder.lock().unwrap();
            if n != "iniciando" {
                return n.to_string();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        String::new()
    }
}

/// Captura moderna, só se o Windows deixar tirar a borda amarela. `None` = sem essa opção
/// (Windows 10): quem chamou usa a captura antiga.
fn start_modern(source: &Source, device: &ID3D11Device, context: &ID3D11DeviceContext, shared: &Arc<Mutex<Shared>>) -> Result<Option<Capture>, String> {
    let item = capture_item(source).map_err(|e| format!("não consegui abrir essa tela/janela: {e}"))?;
    let winrt = winrt_device(device).map_err(|e| format!("Direct3D/WinRT: {e}"))?;
    let size = item.Size().map_err(|e| e.to_string())?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size).map_err(|e| e.to_string())?;
    let session = pool.CreateCaptureSession(&item).map_err(|e| e.to_string())?;
    if !without_border(&session) {
        let _ = session.Close();
        let _ = pool.Close();
        return Ok(None);
    }
    let _ = session.SetIsCursorCaptureEnabled(true);
    {
        let (shared, d3d) = (shared.clone(), Com((device.clone(), context.clone(), winrt.clone())));
        let last_size = Mutex::new(size);
        pool.FrameArrived(&windows::Foundation::TypedEventHandler::new(move |sender: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
            let d3d = &d3d; // captura o Com inteiro (não só os campos, que não são Send)
            let (device, context, winrt) = (&d3d.0 .0, &d3d.0 .1, &d3d.0 .2);
            let Some(pool) = sender.as_ref() else { return Ok(()) };
            let frame = pool.TryGetNextFrame()?;
            let content = frame.ContentSize()?;
            let surface = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
            let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { tex.GetDesc(&mut desc) };
            let mut s = shared.lock().unwrap();
            if s.latest.is_none() || s.size != (desc.Width, desc.Height) {
                let mut copy = desc;
                copy.Usage = D3D11_USAGE_DEFAULT;
                copy.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
                copy.CPUAccessFlags = 0;
                copy.MiscFlags = 0;
                let mut t = None;
                unsafe { device.CreateTexture2D(&copy, None, Some(&mut t))? };
                s.latest = t;
                s.size = (desc.Width, desc.Height);
            }
            if let Some(latest) = &s.latest {
                unsafe { context.CopyResource(latest, &tex) };
                s.frames += 1;
            }
            drop(s);
            drop(frame);
            // janela mudou de tamanho: recria o pool para o novo tamanho
            let mut last = last_size.lock().unwrap();
            if content.Width != last.Width || content.Height != last.Height {
                *last = content;
                pool.Recreate(winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content)?;
            }
            Ok(())
        }))
        .map_err(|e| e.to_string())?;
    }
    session.StartCapture().map_err(|e| e.to_string())?;
    Ok(Some(Capture::Modern { session, _pool: pool }))
}

impl Drop for ScreenShare {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        match &mut self.capture {
            Capture::Modern { session, .. } => {
                let _ = session.Close();
            }
            Capture::Legacy(t) => {
                if let Some(t) = t.take() {
                    let _ = t.join();
                }
            }
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// `adapter`: a placa dona do monitor (Desktop Duplication); `None` = a placa padrão.
fn create_device(adapter: Option<&IDXGIAdapter>) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    unsafe {
        D3D11CreateDevice(
            adapter,
            if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE },
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device = device.unwrap();
    let context = context.unwrap();
    // a captura (outra thread) e o envio usam o mesmo contexto
    if let Ok(mt) = context.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
    }
    Ok((device, context))
}

fn winrt_device(device: &ID3D11Device) -> windows::core::Result<IDirect3DDevice> {
    let dxgi: IDXGIDevice = device.cast()?;
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
    inspectable.cast()
}

fn capture_item(source: &Source) -> windows::core::Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe {
        match source {
            Source::Monitor(h) => interop.CreateForMonitor(HMONITOR(*h as *mut _)),
            Source::Window(h) => interop.CreateForWindow(HWND(*h as *mut _)),
        }
    }
}

/// Tamanho de saída: o da tela, reduzido para caber em max_w×max_h, mantendo a proporção (par).
fn fit(src: (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let s = (max.0 as f64 / src.0 as f64).min(max.1 as f64 / src.1 as f64).min(1.0);
    let w = ((src.0 as f64 * s) as u32 & !1).max(2);
    let h = ((src.1 as f64 * s) as u32 & !1).max(2);
    (w, h)
}

/// Texturas de leitura em rodízio: escreve numa enquanto lê a do quadro anterior.
const READBACK: usize = 3;

/// BGRA (tamanho da tela) → NV12 (tamanho de saída), na GPU.
struct GpuConvert {
    vctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    output: ID3D11VideoProcessorOutputView,
    nv12: ID3D11Texture2D,
    staging: Vec<ID3D11Texture2D>,
    next: usize,
    /// cópias a caminho: (textura, cursor daquele quadro)
    pending: std::collections::VecDeque<(usize, Option<legacy::Cursor>)>,
}

impl GpuConvert {
    fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, src: &ID3D11Texture2D, src_size: (u32, u32), out: (u32, u32), fps: u32) -> windows::core::Result<GpuConvert> {
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext = context.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: src_size.0,
            InputHeight: src_size.1,
            OutputFrameRate: rate,
            OutputWidth: out.0,
            OutputHeight: out.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let en = unsafe { vdev.CreateVideoProcessorEnumerator(&desc)? };
        let vp = unsafe { vdev.CreateVideoProcessor(&en, 0)? };
        let tex_desc = |usage, bind: u32, cpu: u32| D3D11_TEXTURE2D_DESC {
            Width: out.0,
            Height: out.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        };
        let mut nv12 = None;
        unsafe { device.CreateTexture2D(&tex_desc(D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0), None, Some(&mut nv12))? };
        let nv12 = nv12.unwrap();
        let mut staging = Vec::with_capacity(READBACK);
        for _ in 0..READBACK {
            let mut t = None;
            unsafe { device.CreateTexture2D(&tex_desc(D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32), None, Some(&mut t))? };
            staging.push(t.unwrap());
        }

        let mut input = None;
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        unsafe { vdev.CreateVideoProcessorInputView(src, &en, &in_desc, Some(&mut input))? };
        let mut output = None;
        let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        unsafe { vdev.CreateVideoProcessorOutputView(&nv12, &en, &out_desc, Some(&mut output))? };
        // sem "auto processing" (nada de realce/redução de ruído do driver)
        unsafe {
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        }
        Ok(GpuConvert { vctx, vp, input: input.unwrap(), output: output.unwrap(), nv12, staging, next: 0, pending: Default::default() })
    }

    /// Converte o quadro atual e lê o do ciclo anterior (que a placa já terminou). Devolve
    /// `Some(cursor daquele quadro)` quando `out` recebeu um quadro; `None` no primeiro ciclo.
    fn convert(&mut self, context: &ID3D11DeviceContext, out: &mut Nv12, cursor: Option<legacy::Cursor>) -> windows::core::Result<Option<Option<legacy::Cursor>>> {
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        };
        let streams = [stream];
        let res = unsafe { self.vctx.VideoProcessorBlt(&self.vp, &self.output, 0, &streams) };
        let [s] = streams;
        drop(std::mem::ManuallyDrop::into_inner(s.pInputSurface));
        res?;
        let k = self.next;
        self.next = (k + 1) % READBACK;
        unsafe { context.CopyResource(&self.staging[k], &self.nv12) };
        self.pending.push_back((k, cursor));
        if self.pending.len() < 2 {
            return Ok(None);
        }
        let (j, c) = self.pending.pop_front().unwrap();
        read_nv12(context, &self.staging[j], out)?;
        Ok(Some(c))
    }
}

fn read_nv12(context: &ID3D11DeviceContext, staging: &ID3D11Texture2D, out: &mut Nv12) -> windows::core::Result<()> {
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))? };
    let (w, h) = (out.width, out.height);
    let pitch = map.RowPitch as usize;
    let base = map.pData as *const u8;
    unsafe {
        for y in 0..h {
            std::ptr::copy_nonoverlapping(base.add(y * pitch), out.y.as_mut_ptr().add(y * w), w);
        }
        let uv = base.add(pitch * h);
        for y in 0..h / 2 {
            std::ptr::copy_nonoverlapping(uv.add(y * pitch), out.uv.as_mut_ptr().add(y * w), w);
        }
        context.Unmap(staging, 0);
    }
    Ok(())
}

/// Sem Video Processor: copia o BGRA para a CPU, reduz e converte aqui.
struct CpuConvert {
    staging: ID3D11Texture2D,
    src: (u32, u32),
}

impl CpuConvert {
    fn new(device: &ID3D11Device, src: (u32, u32)) -> windows::core::Result<CpuConvert> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: src.0,
            Height: src.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut t))? };
        Ok(CpuConvert { staging: t.unwrap(), src })
    }

    fn convert(&self, context: &ID3D11DeviceContext, latest: &ID3D11Texture2D, out: &mut Nv12) -> windows::core::Result<()> {
        unsafe { context.CopyResource(&self.staging, latest) };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))? };
        let pitch = map.RowPitch as usize;
        let src = unsafe { std::slice::from_raw_parts(map.pData as *const u8, pitch * self.src.1 as usize) };
        encode::bgra_to_nv12_scaled(src, pitch, self.src.0 as usize, self.src.1 as usize, out);
        unsafe { context.Unmap(&self.staging, 0) };
        Ok(())
    }
}

enum Convert {
    Gpu(GpuConvert),
    Cpu(CpuConvert),
}

#[allow(clippy::too_many_arguments)]
fn encode_loop(
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    keyframe: Arc<AtomicBool>,
    encoder_name: Arc<Mutex<&'static str>>,
    out: mpsc::Sender<EncodedFrame>,
    (max_w, max_h, fps): (u32, u32, u32),
    target: Arc<AtomicU32>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let period = Duration::from_secs_f64(1.0 / fps as f64);
    let mut next = Instant::now();
    let mut pipeline: Option<((u32, u32), Convert, Box<dyn encode::H264>, Nv12)> = None;
    let mut first_name = true;
    let mut frame_index: u64 = 0;
    let mut bitrate = target.load(Ordering::Relaxed);
    let mut captured: std::collections::VecDeque<(u64, Instant)> = std::collections::VecDeque::new();
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
        next += period;
        if next + period < Instant::now() {
            // a máquina travou: retoma o ritmo sem disparar quadros em rajada
            next = Instant::now() + period;
        }
        let (latest, size, cursor) = {
            let s = shared.lock().unwrap();
            (s.latest.clone(), s.size, s.cursor.clone())
        };
        let Some(latest) = latest else { continue };

        // primeira vez ou tela/janela mudou de tamanho: recria conversão e codificador
        if pipeline.as_ref().is_none_or(|p| p.0 != size) {
            let out_size = fit(size, (max_w, max_h));
            let convert = match GpuConvert::new(&device, &context, &latest, size, out_size, fps) {
                Ok(g) => Convert::Gpu(g),
                Err(_) => match CpuConvert::new(&device, size) {
                    Ok(c) => Convert::Cpu(c),
                    Err(e) => {
                        eprintln!("tela: conversão: {e}");
                        return;
                    }
                },
            };
            bitrate = target.load(Ordering::Relaxed);
            let Some(enc) = encode::open(&device, out_size.0, out_size.1, fps, bitrate) else {
                eprintln!("tela: nenhum codificador H.264 disponível");
                *encoder_name.lock().unwrap() = "nenhum";
                return;
            };
            if first_name {
                *encoder_name.lock().unwrap() = enc.name();
                first_name = false;
            }
            pipeline = Some((size, convert, enc, Nv12::new(out_size.0 as usize, out_size.1 as usize)));
            keyframe.store(true, Ordering::Relaxed);
        }
        let (_, convert, enc, nv12) = pipeline.as_mut().unwrap();
        // o controle de banda mudou o bitrate: aplica sem reabrir o codificador
        let wanted = target.load(Ordering::Relaxed);
        if wanted != bitrate {
            bitrate = wanted;
            enc.set_bitrate(bitrate);
        }
        // a GpuConvert prende a textura de entrada: se a captura recriou a textura, recria
        let ready = match convert {
            Convert::Gpu(g) => {
                let same = unsafe { g.input.GetResource() }.ok().and_then(|r| r.cast::<ID3D11Texture2D>().ok()).is_some_and(|t| t == latest);
                if !same {
                    pipeline = None;
                    continue;
                }
                g.convert(&context, nv12, cursor).ok().flatten()
            }
            Convert::Cpu(c) => c.convert(&context, &latest, nv12).ok().map(|_| cursor),
        };
        // primeiro ciclo (nada lido ainda) ou falha: espera o próximo
        let Some(cursor) = ready else { continue };
        if let Some(c) = cursor {
            c.draw(nv12, size);
        }
        let force = keyframe.swap(false, Ordering::Relaxed);
        let index = frame_index;
        frame_index += 1;
        captured.push_back((index, now));
        while captured.len() > 120 {
            captured.pop_front();
        }
        match enc.encode(nv12, force, index) {
            Some(list) => {
                // cada quadro codificado sai separado, com a hora em que a tela foi capturada
                for (data, i) in list {
                    if data.is_empty() {
                        continue;
                    }
                    let at = captured.iter().find(|(n, _)| *n == i).map(|(_, t)| *t).unwrap_or(now);
                    captured.retain(|(n, _)| *n > i);
                    if out.send(EncodedFrame { data, at }).is_err() {
                        return;
                    }
                }
            }
            None => {
                // codificador por hardware falhou no meio: cai para o software
                eprintln!("tela: o codificador {} falhou; usando software", enc.name());
                if let Some(sw) = encode::open_software(nv12.width as u32, nv12.height as u32, fps, bitrate) {
                    *enc = sw;
                    *encoder_name.lock().unwrap() = "software (OpenH264)";
                    keyframe.store(true, Ordering::Relaxed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compartilhamento completo (captura + conversão + codificador) numa thread como a do
    /// motor de voz: tem que sair quadro codificado, a 30 fps.
    fn share_frames(force_legacy: bool) -> (usize, Duration) {
        if force_legacy {
            std::env::set_var("CONCORD_CAPTURE", "legado");
        }
        let h = std::thread::spawn(|| {
            let Some(src) = sources().into_iter().find(|s| matches!(s.source, Source::Monitor(_))) else { return (0, Duration::ZERO) };
            let (tx, rx) = mpsc::channel();
            let t = Instant::now();
            let share = ScreenShare::start(src.source, crate::media::quality::preset("1080p30"), tx, None).expect("compartilhar");
            let started = t.elapsed();
            let t = Instant::now();
            let mut n = 0;
            while t.elapsed() < Duration::from_secs(4) {
                if rx.recv_timeout(Duration::from_millis(100)).is_ok() {
                    n += 1;
                }
            }
            drop(share);
            (n, started)
        });
        let r = h.join().unwrap();
        std::env::remove_var("CONCORD_CAPTURE");
        r
    }

    /// Medida de fps, sensível à carga da máquina: rodar sozinho, à mão
    /// (`cargo test --release share_sends -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn share_sends_30fps_both_paths() {
        let _one = crate::media::CAPTURE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let (legacy, t2) = share_frames(true);
        let (modern, t1) = share_frames(false);
        println!("moderna: {modern} quadros em 4 s (abriu em {t1:?}) · antiga: {legacy} quadros em 4 s (abriu em {t2:?})");
        // 4 s a 30 fps = 120 quadros; folga para a partida e para os outros testes rodando junto
        assert!(modern >= 100 && legacy >= 80, "30 fps nos dois caminhos");
    }

    /// Cria a sessão de captura da tela principal (sem começar a capturar, então nada aparece
    /// na tela) e confere que o Windows aceitou tirar a borda.
    #[test]
    fn capture_without_yellow_border() {
        let _one = crate::media::CAPTURE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let Some(monitor) = sources().into_iter().find(|s| matches!(s.source, Source::Monitor(_))) else { return };
        let (device, _) = create_device(None).unwrap();
        let item = capture_item(&monitor.source).unwrap();
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_device(&device).unwrap(), DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, item.Size().unwrap()).unwrap();
        let session = pool.CreateCaptureSession(&item).unwrap();
        let has_option = session.IsBorderRequired().is_ok();
        let ok = without_border(&session);
        println!("opção de borda no Windows: {has_option}; sem borda: {ok}");
        // Windows 10 sem a opção: a borda continua (e o compartilhamento funciona igual)
        assert!(ok || !has_option);
        let _ = session.Close();
    }

    #[test]
    fn output_size() {
        assert_eq!(fit((2560, 1440), (1920, 1080)), (1920, 1080));
        assert_eq!(fit((3840, 2160), (1280, 720)), (1280, 720));
        assert_eq!(fit((1366, 768), (1920, 1080)), (1366, 768));
        assert_eq!(fit((3440, 1440), (1920, 1080)), (1920, 802));
        assert_eq!(fit((1001, 601), (1920, 1080)), (1000, 600));
    }
}
