//! Captura sem a borda amarela onde o Windows não deixa tirá-la da captura moderna (Windows 10):
//!
//! - **Tela:** Desktop Duplication (DXGI), a mesma que o Discord usa. A imagem já vem na placa
//!   de vídeo e é só copiada lá dentro.
//! - **Janela:** Desktop Duplication recortada no lugar da janela enquanto nada estiver na
//!   frente dela (rápido, pega jogo e vídeo); coberta ou minimizada, cai para o `PrintWindow`
//!   (GDI, mais lento, mas só com o conteúdo da própria janela).
//!
//! O cursor não vem na imagem da Desktop Duplication: a forma e a posição vêm à parte e ele é
//! desenhado na CPU, depois que o quadro já foi convertido e lido da placa (`Cursor::draw`).
//! Antes ele era desenhado pelo GDI na textura, o que obrigava a placa a parar a cada quadro.
//!
//! Todos deixam o último quadro em `Shared`, como a captura moderna; a thread de envio não
//! muda nada.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Dwm::DWMWA_CLOAKED;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, MonitorFromWindow, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, GetWindow, GetWindowLongW, GetWindowRect, IsIconic, IsWindow, IsWindowVisible, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, GWL_EXSTYLE, GW_HWNDPREV, HICON,
    ICONINFO, WS_EX_TRANSPARENT,
};

use super::encode::Nv12;
use super::screen::Shared;

/// A saída de vídeo (monitor) e a placa dona dela: a duplicação só funciona num dispositivo
/// criado nessa placa.
pub(super) fn find_output(monitor: isize) -> Option<(IDXGIAdapter1, IDXGIOutput1, RECT)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            let mut j = 0;
            while let Ok(output) = adapter.EnumOutputs(j) {
                if let Ok(desc) = output.GetDesc() {
                    if desc.Monitor == HMONITOR(monitor as *mut _) {
                        return Some((adapter, output.cast().ok()?, desc.DesktopCoordinates));
                    }
                }
                j += 1;
            }
            i += 1;
        }
    }
    None
}

/// Textura BGRA que recebe o quadro.
fn ensure_latest(device: &ID3D11Device, shared: &mut Shared, w: u32, h: u32) -> Option<ID3D11Texture2D> {
    if shared.latest.is_none() || shared.size != (w, h) {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut t)) }.ok()?;
        shared.latest = t;
        shared.size = (w, h);
    }
    shared.latest.clone()
}

/// Cursor atual: (ícone, posição na tela já descontado o ponto quente). Guarda o ponto quente do
/// último cursor visto (ler o ícone a cada quadro custaria duas imagens GDI por vez).
#[derive(Default)]
struct CursorCache {
    handle: isize,
    hotspot: (i32, i32),
}

impl CursorCache {
    fn current(&mut self) -> Option<(HICON, i32, i32)> {
        unsafe {
            let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
            GetCursorInfo(&mut ci).ok()?;
            if ci.flags.0 & CURSOR_SHOWING.0 == 0 || ci.hCursor.is_invalid() {
                return None;
            }
            let icon = HICON(ci.hCursor.0);
            if ci.hCursor.0 as isize != self.handle {
                let mut ii = ICONINFO::default();
                if GetIconInfo(icon, &mut ii).is_ok() {
                    self.hotspot = (ii.xHotspot as i32, ii.yHotspot as i32);
                    if !ii.hbmMask.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
                    }
                    if !ii.hbmColor.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
                    }
                }
                self.handle = ci.hCursor.0 as isize;
            }
            Some((icon, ci.ptScreenPos.x - self.hotspot.0, ci.ptScreenPos.y - self.hotspot.1))
        }
    }

    /// Desenha o cursor em `hdc`, cuja origem fica em `origin` (coordenadas da tela).
    fn draw(&mut self, hdc: HDC, origin: (i32, i32), size: (i32, i32)) {
        let Some((icon, x, y)) = self.current() else { return };
        let (x, y) = (x - origin.0, y - origin.1);
        if x < -64 || y < -64 || x > size.0 || y > size.1 {
            return;
        }
        unsafe {
            let _ = DrawIconEx(hdc, x, y, icon, 0, 0, 0, None, DI_NORMAL);
        }
    }
}


/// Forma do cursor (RGBA) e quais pixels invertem o que está embaixo (cursor de texto).
pub(crate) struct CursorShape {
    w: usize,
    h: usize,
    rgba: Vec<[u8; 4]>,
    invert: Vec<bool>,
}

/// Cursor para desenhar no quadro: canto de cima da forma, em pixels da imagem capturada.
#[derive(Clone)]
pub(crate) struct Cursor {
    pub x: i32,
    pub y: i32,
    pub shape: Arc<CursorShape>,
}

impl CursorShape {
    /// A forma que a Desktop Duplication entrega (`GetFramePointerShape`).
    fn from_dxgi(info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, buf: &[u8]) -> Option<CursorShape> {
        let (w, pitch) = (info.Width as usize, info.Pitch as usize);
        let kind = info.Type as i32;
        let h = if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 { info.Height as usize / 2 } else { info.Height as usize };
        if w == 0 || h == 0 || w > 256 || h > 256 {
            return None;
        }
        let mut rgba = vec![[0u8; 4]; w * h];
        let mut invert = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 {
                    // máscara AND em cima, XOR embaixo, 1 bit por pixel
                    let bit = |row: usize| buf.get(row * pitch + x / 8).is_some_and(|b| b & (0x80 >> (x % 8)) != 0);
                    match (bit(y), bit(y + h)) {
                        (false, false) => rgba[i] = [0, 0, 0, 255],
                        (false, true) => rgba[i] = [255, 255, 255, 255],
                        (true, true) => invert[i] = true,
                        (true, false) => {}
                    }
                } else {
                    let Some(p) = buf.get(y * pitch + x * 4..y * pitch + x * 4 + 4) else { continue };
                    if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 {
                        rgba[i] = [p[2], p[1], p[0], p[3]];
                    } else if p[3] == 0 {
                        // cor mascarada: alfa 0 = pixel opaco, 0xFF = XOR com a tela
                        rgba[i] = [p[2], p[1], p[0], 255];
                    } else if p[0] | p[1] | p[2] != 0 {
                        invert[i] = true;
                    }
                }
            }
        }
        Some(CursorShape { w, h, rgba, invert })
    }
}

impl Cursor {
    /// Desenha no quadro NV12 já reduzido: `src` é o tamanho da imagem capturada.
    pub fn draw(&self, out: &mut Nv12, src: (u32, u32)) {
        let (ow, oh) = (out.width, out.height);
        if src.0 == 0 || src.1 == 0 || ow < 2 || oh < 2 {
            return;
        }
        let (sx, sy) = (ow as f32 / src.0 as f32, oh as f32 / src.1 as f32);
        let s = &self.shape;
        let x0 = ((self.x as f32 * sx).floor() as i32).max(0);
        let y0 = ((self.y as f32 * sy).floor() as i32).max(0);
        let x1 = (((self.x + s.w as i32) as f32 * sx).ceil() as i32).min(ow as i32);
        let y1 = (((self.y + s.h as i32) as f32 * sy).ceil() as i32).min(oh as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        // pixel do cursor que cai em (ox, oy) do quadro
        let at = |ox: i32, oy: i32| -> Option<usize> {
            let cx = ((ox as f32 + 0.5) / sx) as i32 - self.x;
            let cy = ((oy as f32 + 0.5) / sy) as i32 - self.y;
            (cx >= 0 && cy >= 0 && (cx as usize) < s.w && (cy as usize) < s.h).then(|| cy as usize * s.w + cx as usize)
        };
        // BT.601 limitado, o mesmo da conversão da tela
        let yuv = |p: [u8; 4]| {
            let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
            (16.0 + 0.257 * r + 0.504 * g + 0.098 * b, 128.0 - 0.148 * r - 0.291 * g + 0.439 * b, 128.0 + 0.439 * r - 0.368 * g - 0.071 * b)
        };
        for oy in y0..y1 {
            for ox in x0..x1 {
                let Some(i) = at(ox, oy) else { continue };
                let o = oy as usize * ow + ox as usize;
                if s.invert[i] {
                    out.y[o] = 251u8.saturating_sub(out.y[o]).max(16);
                    continue;
                }
                let a = s.rgba[i][3] as f32 / 255.0;
                if a > 0.0 {
                    let (yy, _, _) = yuv(s.rgba[i]);
                    out.y[o] = (out.y[o] as f32 * (1.0 - a) + yy * a) as u8;
                }
            }
        }
        // cor: um valor para cada bloco 2×2
        for by in (y0 & !1..y1).step_by(2) {
            for bx in (x0 & !1..x1).step_by(2) {
                let Some(i) = at(bx + 1, by + 1).or_else(|| at(bx, by)) else { continue };
                let o = (by as usize / 2) * ow + (bx as usize & !1);
                if o + 1 >= out.uv.len() {
                    continue;
                }
                if s.invert[i] {
                    out.uv[o] = 255 - out.uv[o];
                    out.uv[o + 1] = 255 - out.uv[o + 1];
                    continue;
                }
                let a = s.rgba[i][3] as f32 / 255.0;
                if a > 0.0 {
                    let (_, u, v) = yuv(s.rgba[i]);
                    out.uv[o] = (out.uv[o] as f32 * (1.0 - a) + u * a) as u8;
                    out.uv[o + 1] = (out.uv[o + 1] as f32 * (1.0 - a) + v * a) as u8;
                }
            }
        }
    }
}

/// O cursor como a Desktop Duplication conta: posição (canto de cima da forma, relativo à
/// tela duplicada), se aparece e a forma atual.
#[derive(Default)]
struct Pointer {
    pos: (i32, i32),
    visible: bool,
    shape: Option<Arc<CursorShape>>,
    buf: Vec<u8>,
}

impl Pointer {
    fn update(&mut self, dup: &IDXGIOutputDuplication, info: &DXGI_OUTDUPL_FRAME_INFO) {
        if info.LastMouseUpdateTime != 0 {
            self.visible = info.PointerPosition.Visible.as_bool();
            self.pos = (info.PointerPosition.Position.x, info.PointerPosition.Position.y);
        }
        if info.PointerShapeBufferSize > 0 {
            self.buf.resize(info.PointerShapeBufferSize as usize, 0);
            let mut required = 0u32;
            let mut shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let ok = unsafe { dup.GetFramePointerShape(self.buf.len() as u32, self.buf.as_mut_ptr() as *mut _, &mut required, &mut shape) }.is_ok();
            if ok {
                if let Some(s) = CursorShape::from_dxgi(&shape, &self.buf) {
                    self.shape = Some(Arc::new(s));
                }
            }
        }
    }

    /// O cursor relativo a um recorte que começa em `origin` (coordenadas da tela duplicada).
    fn relative_to(&self, origin: (i32, i32)) -> Option<Cursor> {
        let shape = self.shape.clone().filter(|_| self.visible)?;
        Some(Cursor { x: self.pos.0 - origin.0, y: self.pos.1 - origin.1, shape })
    }
}

/// Uma duplicação de tela com a cópia mais recente dela na placa.
struct Dup {
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
    pointer: Pointer,
}

impl Dup {
    fn new(output: IDXGIOutput1) -> Dup {
        Dup { output, dup: None, pointer: Pointer::default() }
    }

    /// Espera até `wait_ms` por uma atualização da tela. Chegando, `on_frame` recebe a textura
    /// (válida só durante a chamada). Devolve false se a duplicação caiu (tenta de novo depois).
    fn next(&mut self, device: &ID3D11Device, wait_ms: u32, on_frame: impl FnOnce(&ID3D11Texture2D, (u32, u32), &Pointer)) -> bool {
        if self.dup.is_none() {
            match unsafe { self.output.DuplicateOutput(device) } {
                Ok(d) => self.dup = Some(d),
                Err(_) => {
                    // tela de bloqueio/UAC ou troca de resolução: tenta de novo
                    std::thread::sleep(Duration::from_millis(wait_ms.min(250) as u64));
                    return false;
                }
            }
        }
        let d = self.dup.clone().unwrap();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        // sem esperar dentro da chamada: ela segura o dispositivo Direct3D enquanto espera, e a
        // thread que converte e codifica (o mesmo dispositivo) ficava parada junto. A espera é
        // um sono curto aqui fora.
        match unsafe { d.AcquireNextFrame(0, &mut info, &mut res) } {
            Ok(()) => {
                self.pointer.update(&d, &info);
                // a imagem vem sempre (inclusive a primeira, com a tela parada): a cópia é
                // dentro da placa e não custa nada para a CPU
                if let Some(src) = res.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe { src.GetDesc(&mut desc) };
                    if desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM {
                        on_frame(&src, (desc.Width, desc.Height), &self.pointer);
                    }
                }
                let _ = unsafe { d.ReleaseFrame() };
                true
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(wait_ms.clamp(1, 4) as u64));
                true
            }
            Err(_) => {
                self.dup = None;
                false
            }
        }
    }
}

/// Tela inteira pela Desktop Duplication, até `stop`. Cada atualização da tela é copiada
/// direto para o quadro compartilhado (cópia dentro da placa, sem sincronizar com a CPU); a
/// thread de envio pega o último a cada 1/fps segundo.
pub(super) fn duplicate_monitor(device: ID3D11Device, context: ID3D11DeviceContext, output: IDXGIOutput1, _origin: RECT, _fps: u32, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    super::boost_thread();
    let mut dup = Dup::new(output);
    while !stop.load(Ordering::Relaxed) {
        dup.next(&device, 100, |src, (w, h), _| {
            let mut s = shared.lock().unwrap();
            if let Some(latest) = ensure_latest(&device, &mut s, w, h) {
                unsafe { context.CopyResource(&latest, src) };
                s.frames += 1;
            }
        });
        // o cursor anda sem a tela mudar: atualiza sempre
        shared.lock().unwrap().cursor = dup.pointer.relative_to((0, 0));
    }
}

/// Retângulo visível da janela (sem a borda invisível de redimensionar), na tela.
fn visible_rect(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            GetWindowRect(hwnd, &mut r).ok()?;
        }
    }
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

fn intersects(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Alguma janela de verdade está na frente desta (sobreposições transparentes que não pegam
/// clique, como as dos jogos e da placa de vídeo, não contam).
fn covered(hwnd: HWND, rect: &RECT) -> bool {
    unsafe {
        let mut h = GetWindow(hwnd, GW_HWNDPREV).unwrap_or_default();
        let mut guard = 0;
        while !h.is_invalid() && guard < 512 {
            guard += 1;
            if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 == 0 {
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
                if cloaked == 0 {
                    if let Some(r) = visible_rect(h) {
                        if intersects(&r, rect) {
                            return true;
                        }
                    }
                }
            }
            h = GetWindow(h, GW_HWNDPREV).unwrap_or_default();
        }
    }
    false
}

/// Uma janela, até `stop` (ou a janela fechar). Visível: recorte da Desktop Duplication da
/// tela onde ela está (mesma placa do `device`). Coberta, minimizada ou em tela de outra
/// placa: `PrintWindow`.
pub(super) fn capture_window(hwnd: isize, fps: u32, device: ID3D11Device, context: ID3D11DeviceContext, adapter: Option<IDXGIAdapter1>, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    super::boost_thread();
    let hwnd = HWND(hwnd as *mut _);
    let period = Duration::from_secs_f64(1.0 / fps.max(1) as f64);
    let mut next = Instant::now();
    let mut dup: Option<(isize, Dup, RECT)> = None;
    let mut printer = Printer::default();
    while !stop.load(Ordering::Relaxed) {
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return;
            }
            // minimizada: fica o último quadro
            if IsIconic(hwnd).as_bool() {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        }
        let Some(rect) = visible_rect(hwnd) else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        // a tela onde a janela está, se for da mesma placa do dispositivo
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        if dup.as_ref().is_none_or(|(m, _, _)| *m != monitor) {
            dup = find_output(monitor).filter(|(a, _, _)| adapter.as_ref().is_some_and(|mine| unsafe { mine.GetDesc1() }.ok().map(|d| d.AdapterLuid) == unsafe { a.GetDesc1() }.ok().map(|d| d.AdapterLuid))).map(|(_, o, r)| (monitor, Dup::new(o), r));
        }
        let fast = dup.is_some() && !covered(hwnd, &rect);
        if fast {
            let (_, d, out_rect) = dup.as_mut().unwrap();
            let out_rect = *out_rect;
            let size = ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32);
            // parte da janela que está nesta tela, nas coordenadas da tela duplicada
            let left = rect.left.max(out_rect.left);
            let top = rect.top.max(out_rect.top);
            let right = rect.right.min(out_rect.right);
            let bottom = rect.bottom.min(out_rect.bottom);
            let wait = next.saturating_duration_since(Instant::now()).as_millis().clamp(1, 100) as u32;
            d.next(&device, wait, |src, _, _| {
                if right <= left || bottom <= top {
                    return;
                }
                let region = D3D11_BOX { left: (left - out_rect.left) as u32, top: (top - out_rect.top) as u32, front: 0, right: (right - out_rect.left) as u32, bottom: (bottom - out_rect.top) as u32, back: 1 };
                let mut s = shared.lock().unwrap();
                if let Some(latest) = ensure_latest(&device, &mut s, size.0, size.1) {
                    unsafe { context.CopySubresourceRegion(&latest, 0, (left - rect.left) as u32, (top - rect.top) as u32, 0, src, 0, Some(&region)) };
                    s.frames += 1;
                }
            });
            shared.lock().unwrap().cursor = d.pointer.relative_to((rect.left - out_rect.left, rect.top - out_rect.top));
            next = (next + period).max(Instant::now());
        } else {
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            }
            next = (next + period).max(Instant::now());
            // o PrintWindow já desenha o cursor na imagem
            shared.lock().unwrap().cursor = None;
            printer.capture(hwnd, &device, &context, &shared);
        }
    }
}

/// DIB de 32 bits (de cima para baixo) que o `PrintWindow` desenha.
struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    size: (i32, i32),
}

impl Dib {
    fn new(size: (i32, i32)) -> Option<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.0,
                    biHeight: -size.1,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            SelectObject(dc, HGDIOBJ(bitmap.0));
            Some(Dib { dc, bitmap, bits: bits as *mut u8, size })
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
        }
    }
}

/// `PrintWindow` da janela num DIB e de lá para o quadro compartilhado.
#[derive(Default)]
struct Printer {
    dib: Option<Dib>,
    cursor: CursorCache,
}

impl Printer {
    fn capture(&mut self, hwnd: HWND, device: &ID3D11Device, context: &ID3D11DeviceContext, shared: &Arc<Mutex<Shared>>) {
        unsafe {
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr).is_err() {
                return;
            }
            let size = (wr.right - wr.left, wr.bottom - wr.top);
            if size.0 <= 0 || size.1 <= 0 {
                return;
            }
            if self.dib.as_ref().is_none_or(|d| d.size != size) {
                self.dib = Dib::new(size);
            }
            let Some(d) = &self.dib else { return };
            // PW_RENDERFULLCONTENT: pega também o que a janela desenha pela GPU
            let _ = PrintWindow(hwnd, d.dc, PRINT_WINDOW_FLAGS(2));
            self.cursor.draw(d.dc, (wr.left, wr.top), size);
            GdiFlush().ok().ok();
            // só a parte visível (sem a borda invisível de redimensionar do Windows 10/11)
            let vis = visible_rect(hwnd).unwrap_or(wr);
            let x = (vis.left - wr.left).clamp(0, size.0 - 1);
            let y = (vis.top - wr.top).clamp(0, size.1 - 1);
            let w = (vis.right - vis.left).clamp(1, size.0 - x);
            let h = (vis.bottom - vis.top).clamp(1, size.1 - y);
            let mut s = shared.lock().unwrap();
            if let Some(latest) = ensure_latest(device, &mut s, w as u32, h as u32) {
                let src = d.bits.add(((y * size.0 + x) * 4) as usize);
                context.UpdateSubresource(&latest, 0, None, src as *const _, (size.0 * 4) as u32, 0);
                s.frames += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::screen::{self, Source};

    fn device(adapter: Option<&IDXGIAdapter>) -> (ID3D11Device, ID3D11DeviceContext) {
        let mut device = None;
        let mut context = None;
        unsafe {
            match adapter {
                Some(a) => D3D11CreateDevice(a, windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN, Default::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)),
                None => D3D11CreateDevice(None, windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE, Default::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)),
            }
            .unwrap();
        }
        let context: ID3D11DeviceContext = context.unwrap();
        if let Ok(mt) = context.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        (device.unwrap(), context)
    }

    /// Espera o primeiro quadro (até 3 s) e devolve o tamanho dele.
    fn first_frame(shared: &Arc<Mutex<Shared>>) -> Option<(u32, u32)> {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) {
            let s = shared.lock().unwrap();
            if s.frames > 0 {
                return Some(s.size);
            }
            drop(s);
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[test]
    fn monitor_by_desktop_duplication() {
        let _one = crate::media::CAPTURE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let Some(Source::Monitor(h)) = screen::sources().into_iter().map(|s| s.source).find(|s| matches!(s, Source::Monitor(_))) else { return };
        let (adapter, output, rect) = find_output(h).expect("a tela está numa placa de vídeo");
        let (d, c) = device(Some(&adapter.cast().unwrap()));
        let shared = Arc::new(Mutex::new(Shared { latest: None, size: (0, 0), frames: 0, cursor: None }));
        let stop = Arc::new(AtomicBool::new(false));
        let (sh, st) = (shared.clone(), stop.clone());
        let t = std::thread::spawn(move || duplicate_monitor(d, c, output, rect, 30, sh, st));
        let size = first_frame(&shared);
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        assert_eq!(size, Some(((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32)), "quadro do tamanho da tela");
    }

    #[test]
    fn window_by_print_window() {
        let _one = crate::media::CAPTURE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let Some(Source::Window(h)) = screen::sources().into_iter().map(|s| s.source).find(|s| matches!(s, Source::Window(_))) else { return };
        let (d, c) = device(None);
        let shared = Arc::new(Mutex::new(Shared { latest: None, size: (0, 0), frames: 0, cursor: None }));
        let stop = Arc::new(AtomicBool::new(false));
        let (sh, st) = (shared.clone(), stop.clone());
        let t = std::thread::spawn(move || capture_window(h, 30, d, c, None, sh, st));
        let size = first_frame(&shared);
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        assert!(size.is_some_and(|(w, h)| w > 0 && h > 0), "quadro da janela: {size:?}");
    }

    /// Janela em primeiro plano pela Desktop Duplication recortada: quadros no tamanho da
    /// parte visível da janela, a ~30 por segundo.
    #[test]
    fn foreground_window_by_duplication() {
        let _one = crate::media::CAPTURE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let Some(rect) = visible_rect(hwnd) else { return };
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        let Some((adapter, _, _)) = find_output(monitor) else { return };
        let (d, c) = device(Some(&adapter.cast().unwrap()));
        let shared = Arc::new(Mutex::new(Shared { latest: None, size: (0, 0), frames: 0, cursor: None }));
        let stop = Arc::new(AtomicBool::new(false));
        let (sh, st) = (shared.clone(), stop.clone());
        let h = hwnd.0 as isize;
        let t = std::thread::spawn(move || capture_window(h, 30, d, c, Some(adapter), sh, st));
        let size = first_frame(&shared);
        std::thread::sleep(Duration::from_secs(1));
        let frames = shared.lock().unwrap().frames;
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        println!("janela em primeiro plano: {size:?}, {frames} atualizações em ~1 s, coberta: {}", covered(hwnd, &rect));
        assert_eq!(size, Some(((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32)), "quadro do tamanho da parte visível");
    }

    #[test]
    fn cursor_draws_into_nv12() {
        let shape = Arc::new(CursorShape { w: 4, h: 4, rgba: vec![[255, 255, 255, 255]; 16], invert: vec![false; 16] });
        let mut out = Nv12::new(8, 8);
        Cursor { x: 2, y: 2, shape }.draw(&mut out, (8, 8));
        assert_eq!(out.y[0], 16, "fora do cursor não muda");
        assert!(out.y[2 * 8 + 2] > 200, "cursor branco clareia o Y");
        let inv = Arc::new(CursorShape { w: 2, h: 2, rgba: vec![[0, 0, 0, 0]; 4], invert: vec![true; 4] });
        let mut out = Nv12::new(4, 4);
        Cursor { x: 0, y: 0, shape: inv }.draw(&mut out, (4, 4));
        assert!(out.y[0] > 200, "cursor de texto inverte o preto");
    }
}
