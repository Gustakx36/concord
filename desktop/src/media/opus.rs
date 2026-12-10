//! libopus oficial (compilado junto, via opus-head-sys): codificador e decodificador.

use std::os::raw::c_int;

use opus_head_sys as ffi;

pub const RATE: u32 = 48_000;
/// 20 ms a 48 kHz
pub const FRAME: usize = 960;

pub struct Encoder {
    ptr: *mut ffi::OpusEncoder,
    channels: usize,
    out: Vec<u8>,
}

// o estado do libopus é usado por uma thread por vez
unsafe impl Send for Encoder {}

impl Encoder {
    /// `voice`: microfone (modo VoIP, 64 kbps); senão som do computador (modo áudio, 128 kbps).
    pub fn new(channels: usize, voice: bool) -> Result<Encoder, String> {
        let mut err: c_int = 0;
        let app = if voice { ffi::OPUS_APPLICATION_VOIP } else { ffi::OPUS_APPLICATION_AUDIO } as c_int;
        let ptr = unsafe { ffi::opus_encoder_create(RATE as i32, channels as c_int, app, &mut err) };
        if ptr.is_null() || err != 0 {
            return Err(format!("opus: erro {err} ao criar o codificador"));
        }
        let bitrate: c_int = if voice { 64_000 } else { 128_000 };
        unsafe {
            ffi::opus_encoder_ctl(ptr, ffi::OPUS_SET_BITRATE_REQUEST as c_int, bitrate);
            ffi::opus_encoder_ctl(ptr, ffi::OPUS_SET_INBAND_FEC_REQUEST as c_int, 1 as c_int);
            ffi::opus_encoder_ctl(ptr, ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST as c_int, 10 as c_int);
            ffi::opus_encoder_ctl(ptr, ffi::OPUS_SET_COMPLEXITY_REQUEST as c_int, 9 as c_int);
            // áudio contínuo: sem DTX
            ffi::opus_encoder_ctl(ptr, ffi::OPUS_SET_DTX_REQUEST as c_int, 0 as c_int);
            if voice {
                ffi::opus_encoder_ctl(ptr, ffi::OPUS_SET_SIGNAL_REQUEST as c_int, ffi::OPUS_SIGNAL_VOICE as c_int);
            }
        }
        Ok(Encoder { ptr, channels, out: vec![0u8; 4000] })
    }

    /// `pcm`: 20 ms (960 amostras por canal, intercaladas).
    pub fn encode(&mut self, pcm: &[f32]) -> Option<Vec<u8>> {
        debug_assert_eq!(pcm.len(), FRAME * self.channels);
        let n = unsafe { ffi::opus_encode_float(self.ptr, pcm.as_ptr(), FRAME as c_int, self.out.as_mut_ptr(), self.out.len() as i32) };
        (n > 0).then(|| self.out[..n as usize].to_vec())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { ffi::opus_encoder_destroy(self.ptr) }
    }
}

pub struct Decoder {
    ptr: *mut ffi::OpusDecoder,
    pcm: Vec<f32>,
}

unsafe impl Send for Decoder {}

impl Decoder {
    /// Sempre estéreo: voz mono vira os dois lados iguais.
    pub fn new() -> Result<Decoder, String> {
        let mut err: c_int = 0;
        let ptr = unsafe { ffi::opus_decoder_create(RATE as i32, 2, &mut err) };
        if ptr.is_null() || err != 0 {
            return Err(format!("opus: erro {err} ao criar o decodificador"));
        }
        Ok(Decoder { ptr, pcm: vec![0.0; 5760 * 2] })
    }

    /// Estéreo intercalado. `None` = pacote perdido (o libopus inventa os 20 ms que faltam).
    pub fn decode(&mut self, packet: Option<&[u8]>) -> &[f32] {
        let (data, len, frames) = match packet {
            Some(p) => (p.as_ptr(), p.len() as i32, 5760),
            None => (std::ptr::null(), 0, FRAME as c_int),
        };
        let n = unsafe { ffi::opus_decode_float(self.ptr, data, len, self.pcm.as_mut_ptr(), frames, 0) };
        if n <= 0 {
            return &[];
        }
        &self.pcm[..n as usize * 2]
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { ffi::opus_decoder_destroy(self.ptr) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut enc = Encoder::new(1, true).unwrap();
        let mut dec = Decoder::new().unwrap();
        let tone: Vec<f32> = (0..FRAME).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3).collect();
        let mut energy = 0.0;
        for _ in 0..10 {
            let pkt = enc.encode(&tone).expect("pacote");
            let pcm = dec.decode(Some(&pkt));
            assert_eq!(pcm.len(), FRAME * 2);
            energy = pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32;
        }
        assert!(energy > 0.01, "o tom passa pelo codec ({energy})");
        assert_eq!(dec.decode(None).len(), FRAME * 2, "perda de pacote vira 20 ms inventados");
    }
}
