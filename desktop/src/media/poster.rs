//! Capa de um vídeo enviado no chat: o quadro de ~1 s, lido pelo Media Foundation do Windows
//! (o servidor não tem ffmpeg; a web faz o mesmo com <video> + canvas).

use std::path::Path;

use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VT_I8;

const FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC; // MF_SOURCE_READER_FIRST_VIDEO_STREAM

/// JPEG (lado maior ≤ 960 px) ou None se o Windows não souber ler esse vídeo.
pub fn poster(path: &Path) -> Option<Vec<u8>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).ok()?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2).ok()?;
        let attrs = attrs?;
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).ok()?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs).ok()?;
        let ty = MFCreateMediaType().ok()?;
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
        ty.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).ok()?;
        reader.SetCurrentMediaType(FIRST_VIDEO_STREAM, None, &ty).ok()?;
        let current = reader.GetCurrentMediaType(FIRST_VIDEO_STREAM).ok()?;
        let size = current.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
        let (w, h) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
        if w == 0 || h == 0 {
            return None;
        }
        let pos = std::mem::ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 { vt: VT_I8, Anonymous: PROPVARIANT_0_0_0 { hVal: 10_000_000 }, ..Default::default() }),
            },
        });
        let _ = reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &*pos);
        for _ in 0..30 {
            let mut flags = 0u32;
            let mut sample = None;
            reader.ReadSample(FIRST_VIDEO_STREAM, 0, None, Some(&mut flags), None, Some(&mut sample)).ok()?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return None;
            }
            let Some(sample) = sample else { continue };
            let buf = sample.ConvertToContiguousBuffer().ok()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut len)).ok()?;
            let bytes = std::slice::from_raw_parts(ptr, len as usize);
            let stride = (len as usize / h).max(w * 4);
            let mut rgb = image::RgbImage::new(w as u32, h as u32);
            for y in 0..h {
                let row = &bytes[y * stride..(y * stride + w * 4).min(bytes.len())];
                for (x, px) in row.chunks_exact(4).enumerate() {
                    rgb.put_pixel(x as u32, y as u32, image::Rgb([px[2], px[1], px[0]]));
                }
            }
            let _ = buf.Unlock();
            let scaled = image::DynamicImage::ImageRgb8(rgb).thumbnail(960, 960).to_rgb8();
            let mut out = std::io::Cursor::new(Vec::new());
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&scaled).ok()?;
            return Some(out.into_inner());
        }
        None
    }
}
