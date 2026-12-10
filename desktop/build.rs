// Recursos do Concord.exe: ícone, manifesto (sem pedir administrador, DPI por monitor) e a
// ficha de versão completa (empresa, produto, descrição, versão). Executável sem ficha e sem
// manifesto é um dos sinais que o antivírus usa para desconfiar de um programa novo.
fn main() {
    println!("cargo:rerun-if-changed=assets/concord.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("concord.ico");
    let icon_ico = icon();
    std::fs::write(&ico, &icon_ico).unwrap();
    // o mesmo PNG para o ícone da janela (egui)
    std::fs::write(out.join("concord.png"), &icon_ico[22..]).unwrap();

    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    let (a, b, c) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    let packed = (a << 48) | (b << 32) | (c << 16);

    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().unwrap());
    res.set_manifest_file("assets/concord.manifest");
    res.set_version_info(winresource::VersionInfo::FILEVERSION, packed);
    res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    res.set("CompanyName", "Cutwise");
    res.set("ProductName", "Concord");
    res.set("FileDescription", "Concord - chat, voz e tela");
    res.set("InternalName", "concord");
    res.set("OriginalFilename", "Concord.exe");
    res.set("LegalCopyright", "Copyright (c) 2026 Cutwise");
    res.set("FileVersion", version);
    res.set("ProductVersion", version);
    res.set("Comments", "https://concord.cutwise.site");
    res.compile().expect("recursos do Windows");
}

/// Ícone 256x256 desenhado aqui mesmo (PNG dentro de um .ico): quadrado arredondado roxo com um "C".
fn icon() -> Vec<u8> {
    const S: usize = 256;
    let mut rgba = vec![0u8; S * S * 4];
    let (cx, cy) = (S as f32 / 2.0, S as f32 / 2.0);
    for y in 0..S {
        for x in 0..S {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // quadrado arredondado (raio 64)
            let r = 64.0;
            let dx = (fx - cx).abs() - (cx - r);
            let dy = (fy - cy).abs() - (cy - r);
            let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - r;
            let a_bg = (0.5 - outside).clamp(0.0, 1.0);
            let mut px = [124.0, 92.0, 255.0, 255.0 * a_bg];
            // anel do "C" (raio 62, espessura 26), aberto à direita
            let d = ((fx - 120.0).powi(2) + (fy - cy).powi(2)).sqrt();
            let ring = (13.0 - (d - 62.0).abs()).clamp(0.0, 1.0);
            let ang = (fy - cy).atan2(fx - 120.0).abs();
            let open = ((ang - 0.75) * 40.0).clamp(0.0, 1.0);
            // ponto
            let dot = (19.0 - ((fx - 176.0).powi(2) + (fy - cy).powi(2)).sqrt()).clamp(0.0, 1.0);
            let w = (ring * open).max(dot) * a_bg;
            for i in 0..3 {
                px[i] = px[i] * (1.0 - w) + 255.0 * w;
            }
            rgba[(y * S + x) * 4..(y * S + x) * 4 + 4].copy_from_slice(&px.map(|v| v as u8));
        }
    }
    let png = png_encode(&rgba, S as u32, S as u32);
    let mut ico = vec![0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0];
    ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    ico.extend_from_slice(&png);
    ico
}

fn png_encode(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn adler(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &x in data {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    let mut raw = Vec::with_capacity((w as usize * 4 + 1) * h as usize);
    for row in rgba.chunks(w as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    // zlib sem compressão (blocos "stored"): simples e válido
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    z.extend_from_slice(&adler(&raw).to_be_bytes());
    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut chunk = |t: &[u8; 4], d: &[u8]| {
        out.extend_from_slice(&(d.len() as u32).to_be_bytes());
        let mut td = t.to_vec();
        td.extend_from_slice(d);
        out.extend_from_slice(&td);
        out.extend_from_slice(&crc(&td).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}
