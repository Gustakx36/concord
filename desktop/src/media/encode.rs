//! Codificadores H.264 da tela (Constrained Baseline, nenhum quadro pulado).
//!
//! 1. Hardware via Media Foundation (o codificador da placa: NVIDIA NVENC, Intel Quick Sync,
//!    AMD AMF), em modo de baixa latência, bitrate constante e sem quadros B.
//! 2. Sem hardware (ou se ele falhar no meio): OpenH264 em software.

use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode, UsageType};
use openh264::formats::YUVBuffer;
use openh264::OpenH264API;
use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};

/// Quadro NV12 (Y cheio + UV intercalado na metade da resolução), sem padding.
pub struct Nv12 {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub uv: Vec<u8>,
}

impl Nv12 {
    pub fn new(width: usize, height: usize) -> Nv12 {
        Nv12 { width, height, y: vec![16; width * height], uv: vec![128; width * height / 2] }
    }
}

pub trait H264: Send {
    /// Codifica o quadro número `index`. Devolve os quadros prontos, cada um com o número do
    /// quadro de entrada que o gerou (o codificador por hardware é assíncrono: pode devolver
    /// zero, um ou dois de uma vez, e cada um precisa sair com o próprio carimbo de tempo).
    /// `None` = falhou.
    fn encode(&mut self, frame: &Nv12, keyframe: bool, index: u64) -> Option<Vec<(Vec<u8>, u64)>>;
    fn name(&self) -> &'static str;
    /// Troca o bitrate (CBR) sem reabrir o codificador.
    fn set_bitrate(&mut self, bps: u32);
}

/// Hardware primeiro; senão software.
pub fn open(_device: &ID3D11Device, width: u32, height: u32, fps: u32, bitrate: u32) -> Option<Box<dyn H264>> {
    // diagnóstico: CONCORD_SW_ENCODER=1 força o OpenH264
    if std::env::var("CONCORD_SW_ENCODER").is_ok_and(|v| v == "1") {
        return open_software(width, height, fps, bitrate);
    }
    match MfEncoder::open(width, height, fps, bitrate) {
        Ok(e) => Some(Box::new(e)),
        Err(e) => {
            eprintln!("tela: sem codificador por hardware ({e}); usando software");
            open_software(width, height, fps, bitrate)
        }
    }
}

pub fn open_software(width: u32, height: u32, fps: u32, bitrate: u32) -> Option<Box<dyn H264>> {
    SoftEncoder::open(width, height, fps, bitrate).ok().map(|e| Box::new(e) as Box<dyn H264>)
}

// ── software: OpenH264 ─────────────────────────────────────────────────────────

struct SoftEncoder {
    enc: Encoder,
    i420: Vec<u8>,
    width: usize,
    height: usize,
}

impl SoftEncoder {
    fn open(width: u32, height: u32, fps: u32, bitrate: u32) -> Result<SoftEncoder, String> {
        let threads = std::thread::available_parallelism().map(|n| n.get().clamp(1, 4) as u16).unwrap_or(2);
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            // fps fixo: o codificador nunca descarta quadro para economizar
            .skip_frames(false)
            .profile(Profile::Baseline)
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 10))
            .num_threads(threads);
        let enc = Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| e.to_string())?;
        let (w, h) = (width as usize, height as usize);
        Ok(SoftEncoder { enc, i420: vec![0; w * h * 3 / 2], width: w, height: h })
    }
}

impl H264 for SoftEncoder {
    fn encode(&mut self, f: &Nv12, keyframe: bool, index: u64) -> Option<Vec<(Vec<u8>, u64)>> {
        let (w, h) = (self.width, self.height);
        if f.width != w || f.height != h {
            return None;
        }
        // NV12 → I420 (separa U e V)
        self.i420[..w * h].copy_from_slice(&f.y);
        let (u, v) = self.i420[w * h..].split_at_mut(w * h / 4);
        for (i, pair) in f.uv.chunks_exact(2).enumerate() {
            u[i] = pair[0];
            v[i] = pair[1];
        }
        let buf = YUVBuffer::from_vec(self.i420.clone(), w, h);
        if keyframe {
            self.enc.force_intra_frame();
        }
        let data = self.enc.encode(&buf).ok()?.to_vec();
        Some(if data.is_empty() { vec![] } else { vec![(data, index)] })
    }

    fn name(&self) -> &'static str {
        "software (OpenH264)"
    }

    fn set_bitrate(&mut self, bps: u32) {
        // ENCODER_OPTION_BITRATE com SBitrateInfo { iLayer: SPATIAL_LAYER_ALL, iBitrate }
        #[repr(C)]
        struct BitrateInfo {
            layer: i32,
            bitrate: i32,
        }
        const ENCODER_OPTION_BITRATE: i32 = 5;
        const SPATIAL_LAYER_ALL: i32 = 4;
        let mut info = BitrateInfo { layer: SPATIAL_LAYER_ALL, bitrate: bps as i32 };
        unsafe {
            self.enc.raw_api().set_option(ENCODER_OPTION_BITRATE as _, &mut info as *mut BitrateInfo as *mut std::ffi::c_void);
        }
    }
}

// ── hardware: Media Foundation ─────────────────────────────────────────────────

pub(crate) fn variant_u32(v: u32) -> VARIANT {
    let mut var = VARIANT::default();
    unsafe {
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = v;
    }
    var
}

pub(crate) fn variant_bool(v: bool) -> VARIANT {
    let mut var = VARIANT::default();
    unsafe {
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = windows::Win32::Foundation::VARIANT_BOOL(if v { -1 } else { 0 });
    }
    var
}

struct MfEncoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    input_id: u32,
    output_id: u32,
    provides_samples: bool,
    output_size: u32,
    need_input: u32,
    index: u64,
    fps: u32,
    width: usize,
    height: usize,
    name: &'static str,
}

// os objetos COM são usados só pela thread de envio da tela
unsafe impl Send for MfEncoder {}

impl MfEncoder {
    fn open(width: u32, height: u32, fps: u32, bitrate: u32) -> Result<MfEncoder, String> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|e| e.to_string())?;
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        unsafe {
            MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), Some(&output), &mut list, &mut count)
                .map_err(|e| e.to_string())?;
        }
        if count == 0 || list.is_null() {
            return Err("nenhum codificador H.264 por hardware".into());
        }
        let activates: Vec<IMFActivate> = unsafe { std::slice::from_raw_parts(list, count as usize) }.iter().flatten().cloned().collect();
        unsafe { CoTaskMemFree(Some(list as *const _)) };
        let mut last = String::new();
        for a in activates {
            match unsafe { Self::try_open(&a, width, height, fps, bitrate) } {
                Ok(e) => return Ok(e),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    unsafe fn try_open(a: &IMFActivate, width: u32, height: u32, fps: u32, bitrate: u32) -> Result<MfEncoder, String> {
        let e = |e: windows::core::Error| e.to_string();
        let mut name_ptr = PWSTR::null();
        let mut len = 0u32;
        let vendor = if unsafe { a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name_ptr, &mut len) }.is_ok() {
            let n = unsafe { name_ptr.to_string() }.unwrap_or_default().to_lowercase();
            unsafe { CoTaskMemFree(Some(name_ptr.0 as *const _)) };
            n
        } else {
            String::new()
        };
        let name: &'static str = if vendor.contains("nvidia") {
            "hardware (NVIDIA NVENC)"
        } else if vendor.contains("intel") || vendor.contains("quick sync") {
            "hardware (Intel Quick Sync)"
        } else if vendor.contains("amd") || vendor.contains("amf") {
            "hardware (AMD)"
        } else {
            "hardware"
        };
        let transform: IMFTransform = unsafe { a.ActivateObject() }.map_err(e)?;
        let attrs = unsafe { transform.GetAttributes() }.map_err(e)?;
        // codificador de hardware é assíncrono: precisa destravar
        unsafe {
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(e)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
        }
        let (mut input_id, mut output_id) = (0u32, 0u32);
        unsafe {
            let _ = transform.GetStreamIDs(std::slice::from_mut(&mut input_id), std::slice::from_mut(&mut output_id));
        }

        let size = ((width as u64) << 32) | height as u64;
        let rate = ((fps as u64) << 32) | 1;
        let out_type = unsafe { MFCreateMediaType() }.map_err(e)?;
        unsafe {
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(e)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(e)?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate).map_err(e)?;
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, size).map_err(e)?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, rate).map_err(e)?;
            out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(e)?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(e)?;
            out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32).map_err(e)?;
            transform.SetOutputType(output_id, &out_type, 0).map_err(e)?;
        }
        let in_type = unsafe { MFCreateMediaType() }.map_err(e)?;
        unsafe {
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(e)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(e)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, size).map_err(e)?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, rate).map_err(e)?;
            in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(e)?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(e)?;
            transform.SetInputType(input_id, &in_type, 0).map_err(e)?;
        }
        let codec: Option<ICodecAPI> = transform.cast().ok();
        if let Some(c) = &codec {
            let set = |g: &GUID, v: VARIANT| unsafe {
                let _ = c.SetValue(g, &v);
            };
            set(&CODECAPI_AVEncCommonRateControlMode, variant_u32(eAVEncCommonRateControlMode_CBR.0 as u32));
            set(&CODECAPI_AVEncCommonMeanBitRate, variant_u32(bitrate));
            set(&CODECAPI_AVLowLatencyMode, variant_bool(true));
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, variant_u32(0));
            set(&CODECAPI_AVEncMPVGOPSize, variant_u32(fps * 10));
        }
        let info = unsafe { transform.GetOutputStreamInfo(output_id) }.map_err(e)?;
        let provides_samples = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
        let events: IMFMediaEventGenerator = transform.cast().map_err(e)?;
        unsafe {
            transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0).map_err(e)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(e)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(e)?;
        }
        Ok(MfEncoder {
            transform,
            events,
            codec,
            input_id,
            output_id,
            provides_samples,
            output_size: info.cbSize.max(width * height),
            need_input: 0,
            index: 0,
            fps,
            width: width as usize,
            height: height as usize,
            name,
        })
    }

    /// Lê os eventos pendentes: crédito de entrada e saídas prontas.
    fn poll_events(&mut self, out: &mut Vec<(Vec<u8>, u64)>) -> Result<(), ()> {
        loop {
            let ev = match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => ev,
                Err(err) if err.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(_) => return Err(()),
            };
            let kind = unsafe { ev.GetType() }.map_err(|_| ())?;
            if kind == METransformNeedInput.0 as u32 {
                self.need_input += 1;
            } else if kind == METransformHaveOutput.0 as u32 {
                self.take_output(out)?;
            }
        }
    }

    fn take_output(&mut self, out: &mut Vec<(Vec<u8>, u64)>) -> Result<(), ()> {
        let sample = if self.provides_samples {
            None
        } else {
            let s = unsafe { MFCreateSample() }.map_err(|_| ())?;
            let b = unsafe { MFCreateMemoryBuffer(self.output_size) }.map_err(|_| ())?;
            unsafe { s.AddBuffer(&b) }.map_err(|_| ())?;
            Some(s)
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: self.output_id, pSample: std::mem::ManuallyDrop::new(sample), dwStatus: 0, pEvents: std::mem::ManuallyDrop::new(None) }];
        let mut status = 0u32;
        let res = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
        let [b] = buffers;
        let sample = std::mem::ManuallyDrop::into_inner(b.pSample);
        drop(std::mem::ManuallyDrop::into_inner(b.pEvents));
        if res.is_err() {
            return Ok(()); // MF_E_TRANSFORM_NEED_MORE_INPUT e afins: só não havia saída
        }
        let Some(sample) = sample else { return Ok(()) };
        let dur = 10_000_000 / self.fps as i64;
        let index = unsafe { sample.GetSampleTime() }.map(|t| ((t + dur / 2) / dur).max(0) as u64).unwrap_or(self.index.saturating_sub(1));
        let buf = unsafe { sample.ConvertToContiguousBuffer() }.map_err(|_| ())?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        unsafe { buf.Lock(&mut ptr, None, Some(&mut len)) }.map_err(|_| ())?;
        out.push((unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec(), index));
        unsafe {
            let _ = buf.Unlock();
        }
        Ok(())
    }
}

impl H264 for MfEncoder {
    fn encode(&mut self, f: &Nv12, keyframe: bool, index: u64) -> Option<Vec<(Vec<u8>, u64)>> {
        if f.width != self.width || f.height != self.height {
            return None;
        }
        self.index = index;
        let mut out = vec![];
        self.poll_events(&mut out).ok()?;
        // espera o codificador pedir entrada (até 100 ms; se não pedir, está travado)
        let mut waited = 0;
        while self.need_input == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
            waited += 1;
            self.poll_events(&mut out).ok()?;
            if waited > 100 {
                return None;
            }
        }
        if keyframe {
            if let Some(c) = &self.codec {
                unsafe {
                    let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1));
                }
            }
        }
        let len = (f.y.len() + f.uv.len()) as u32;
        let sample = unsafe { MFCreateSample() }.ok()?;
        let buffer = unsafe { MFCreateMemoryBuffer(len) }.ok()?;
        unsafe {
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None).ok()?;
            std::ptr::copy_nonoverlapping(f.y.as_ptr(), ptr, f.y.len());
            std::ptr::copy_nonoverlapping(f.uv.as_ptr(), ptr.add(f.y.len()), f.uv.len());
            buffer.Unlock().ok()?;
            buffer.SetCurrentLength(len).ok()?;
            sample.AddBuffer(&buffer).ok()?;
            let dur = 10_000_000 / self.fps as i64;
            sample.SetSampleTime(index as i64 * dur).ok()?;
            sample.SetSampleDuration(dur).ok()?;
        }
        unsafe { self.transform.ProcessInput(self.input_id, &sample, 0) }.ok()?;
        self.need_input -= 1;
        // dá até ~8 ms para a saída deste quadro sair já nesta chamada (latência menor)
        for _ in 0..8 {
            if !out.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            self.poll_events(&mut out).ok()?;
        }
        Some(out)
    }

    fn name(&self) -> &'static str {
        self.name
    }

    fn set_bitrate(&mut self, bps: u32) {
        if let Some(c) = &self.codec {
            unsafe {
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &variant_u32(bps));
            }
        }
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

// ── conversão na CPU (sem Video Processor) ─────────────────────────────────────

/// BGRA (com `pitch`) → NV12 no tamanho de `out`, média de 2×2 por pixel, BT.601 limitado
/// (o mesmo que o Video Processor da GPU usa por padrão).
pub fn bgra_to_nv12_scaled(src: &[u8], pitch: usize, sw: usize, sh: usize, out: &mut Nv12) {
    let (w, h) = (out.width, out.height);
    let px = |x: usize, y: usize| -> (i32, i32, i32) {
        let i = y.min(sh - 1) * pitch + x.min(sw - 1) * 4;
        (src[i + 2] as i32, src[i + 1] as i32, src[i] as i32)
    };
    let sample = |ox: usize, oy: usize| -> (i32, i32, i32) {
        let sx = ox * sw / w;
        let sy = oy * sh / h;
        let (a, b, c, d) = (px(sx, sy), px(sx + 1, sy), px(sx, sy + 1), px(sx + 1, sy + 1));
        ((a.0 + b.0 + c.0 + d.0) >> 2, (a.1 + b.1 + c.1 + d.1) >> 2, (a.2 + b.2 + c.2 + d.2) >> 2)
    };
    for oy in (0..h).step_by(2) {
        for ox in (0..w).step_by(2) {
            let mut sr = 0;
            let mut sg = 0;
            let mut sb = 0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (r, g, b) = sample(ox + dx, oy + dy);
                out.y[(oy + dy) * w + ox + dx] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                sr += r;
                sg += g;
                sb += b;
            }
            let (r, g, b) = (sr >> 2, sg >> 2, sb >> 2);
            let i = (oy / 2) * w + ox;
            out.uv[i] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            out.uv[i + 1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_encoder_makes_keyframes() {
        let mut enc = open_software(640, 360, 30, 1_000_000).expect("OpenH264");
        let mut f = Nv12::new(640, 360);
        let mut total = 0;
        for i in 0..30 {
            f.y.iter_mut().enumerate().for_each(|(j, p)| *p = ((j + i * 7) % 220) as u8 + 16);
            let out = enc.encode(&f, i == 0, i as u64).expect("quadro");
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].1, i as u64, "cada quadro sai com o número da entrada");
            let data = &out[0].0;
            if i == 0 {
                assert!(data.starts_with(&[0, 0, 0, 1]), "Annex B com código de início");
            }
            total += data.len();
        }
        assert!(total > 1000);
        // o decodificador do lado de quem assiste entende o que sai daqui
        let mut dec = openh264::decoder::Decoder::new().unwrap();
        let first = enc.encode(&f, true, 30).unwrap();
        assert!(dec.decode(&first[0].0).unwrap().is_some());
    }

    #[test]
    fn bitrate_changes_while_encoding() {
        // os mesmos quadros (ondas em movimento com textura) em codificadores a 400 kbps; na
        // metade, um deles passa para 3 Mbps sem reabrir
        let (mut fixed, mut changed) = (open_software(640, 360, 30, 400_000).unwrap(), open_software(640, 360, 30, 400_000).unwrap());
        let mut high = open_software(640, 360, 30, 3_000_000).unwrap();
        let mut c = 0;
        let mut f = Nv12::new(640, 360);
        let mut seed = 1u32;
        let (mut a, mut b) = (0, 0);
        for i in 0..120u64 {
            let t = i as f32;
            for (j, p) in f.y.iter_mut().enumerate() {
                let (x, y) = ((j % 640) as f32, (j / 640) as f32);
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let wave = 60.0 * (x * 0.07 + t * 0.37).sin() * (y * 0.05 - t * 0.23).cos();
                *p = (128.0 + wave + (seed >> 29) as f32) as u8;
            }
            if i == 60 {
                changed.set_bitrate(3_000_000);
            }
            let size = |out: Vec<(Vec<u8>, u64)>| out.iter().map(|(d, _)| d.len()).sum::<usize>();
            let (x, y) = (size(fixed.encode(&f, i == 0, i).unwrap()), size(changed.encode(&f, i == 0, i).unwrap()));
            let z = size(high.encode(&f, i == 0, i).unwrap());
            if i >= 70 {
                a += x;
                b += y;
                c += z;
            }
        }
        // depois da troca, sai o mesmo que um codificador aberto direto em 3 Mbps
        assert!(b > a && b.abs_diff(c) * 20 < c, "o bitrate novo vale sem reabrir (400k: {a}, trocado: {b}, aberto em 3M: {c})");
    }

    #[test]
    fn cpu_conversion_white_and_black() {
        let (sw, sh) = (8, 4);
        let mut src = vec![255u8; sw * sh * 4];
        for px in src.chunks_mut(4).take(sw * sh / 2) {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        }
        let mut out = Nv12::new(4, 2);
        bgra_to_nv12_scaled(&src, sw * 4, sw, sh, &mut out);
        assert_eq!(out.y[0], 16, "preto");
        assert_eq!(out.y[4], 235, "branco");
        assert_eq!(out.uv[0], 128);
    }
}
