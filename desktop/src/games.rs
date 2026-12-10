//! O que a pessoa está jogando, como o Discord: os processos abertos são conferidos a cada
//! 15 s contra a lista pública de jogos que o Discord detecta (nome do .exe, às vezes com a
//! pasta). A lista é baixada uma vez por semana e fica em %APPDATA%\Concord\jogos.json.
//! O ícone vem do próprio .exe do jogo e vai para o servidor uma vez (o mesmo para todos).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use concord_shared::Activity;
use serde::{Deserialize, Serialize};

use crate::net::Core;

const LIST_URL: &str = "https://discord.com/api/v9/applications/detectable";
const LIST_MAX_AGE_MS: i64 = 7 * 86_400_000;
const SCAN_EVERY: Duration = Duration::from_secs(15);

/// Alguns jogos conhecidos, para funcionar mesmo sem baixar a lista.
const BUILT_IN: &[(&str, &str)] = &[
    ("robloxplayerbeta.exe", "ROBLOX"),
    ("valorant-win64-shipping.exe", "VALORANT"),
    ("league of legends.exe", "League of Legends"),
    ("cs2.exe", "Counter-Strike 2"),
    ("fortniteclient-win64-shipping.exe", "Fortnite"),
    ("gta5.exe", "Grand Theft Auto V"),
    ("minecraft.windows.exe", "Minecraft"),
    ("dota2.exe", "Dota 2"),
    ("r5apex.exe", "Apex Legends"),
    ("overwatch.exe", "Overwatch 2"),
];

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    at: i64,
    /// (padrão do executável, nome do jogo)
    games: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Detectable {
    name: String,
    #[serde(default)]
    executables: Vec<Executable>,
}

#[derive(Deserialize)]
struct Executable {
    name: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    is_launcher: bool,
}

fn cache_path() -> PathBuf {
    crate::config::dir().join("jogos.json")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Lista do Discord → só executáveis do Windows que não são inicializadores (Steam, Epic…).
fn compact(json: &[u8]) -> Option<Vec<(String, String)>> {
    let list: Vec<Detectable> = serde_json::from_slice(json).ok()?;
    let games: Vec<(String, String)> = list
        .into_iter()
        .flat_map(|d| {
            let name = d.name;
            d.executables.into_iter().filter(|e| e.os == "win32" && !e.is_launcher).map(move |e| (e.name.to_lowercase().replace('\\', "/"), name.clone()))
        })
        .collect();
    (games.len() > 100).then_some(games)
}

/// Tabela por nome do arquivo: (padrão completo, nome do jogo).
struct Table(HashMap<String, Vec<(String, String)>>);

impl Table {
    fn new(games: Vec<(String, String)>) -> Table {
        let mut map: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (pattern, name) in BUILT_IN.iter().map(|(p, n)| (p.to_string(), n.to_string())).chain(games) {
            let base = pattern.trim_start_matches('>').rsplit('/').next().unwrap_or("").to_string();
            if !base.is_empty() {
                map.entry(base).or_default().push((pattern, name));
            }
        }
        Table(map)
    }

    fn knows(&self, base: &str) -> bool {
        self.0.contains_key(base)
    }

    /// `path`: caminho completo do processo, minúsculo e com '/'.
    fn game(&self, path: &str) -> Option<&str> {
        let base = path.rsplit('/').next()?;
        for (pattern, name) in self.0.get(base)? {
            let hit = if let Some(exact) = pattern.strip_prefix('>') {
                base == exact
            } else if pattern.contains('/') {
                path.ends_with(&format!("/{pattern}"))
            } else {
                true
            };
            if hit {
                return Some(name);
            }
        }
        None
    }
}

async fn load_table(core: &Core) -> Table {
    let cache: Option<Cache> = std::fs::read(cache_path()).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let fresh = cache.as_ref().is_some_and(|c| now_ms() - c.at < LIST_MAX_AGE_MS && !c.games.is_empty());
    if fresh {
        return Table::new(cache.unwrap().games);
    }
    match core.get_external(LIST_URL).await.ok().and_then(|b| compact(&b)) {
        Some(games) => {
            let c = Cache { at: now_ms(), games };
            if let Ok(b) = serde_json::to_vec(&c) {
                let _ = std::fs::create_dir_all(crate::config::dir());
                let _ = std::fs::write(cache_path(), b);
            }
            Table::new(c.games)
        }
        // sem internet para o Discord: usa a lista antiga (ou só a embutida)
        None => Table::new(cache.map(|c| c.games).unwrap_or_default()),
    }
}

/// Um jogo aberto: nome, caminho do .exe e quando o processo começou.
#[derive(Clone, PartialEq)]
struct Running {
    name: String,
    path: String,
    since: i64,
}

pub fn start(core: Core) {
    let c = core.clone();
    core.spawn(async move {
        // a lista só é baixada se a pessoa entrar (e não atrasa a abertura do app)
        tokio::time::sleep(Duration::from_secs(5)).await;
        let table = Arc::new(load_table(&c).await);
        let mut current: Option<Running> = None;
        let mut icons: HashMap<String, Option<String>> = HashMap::new();
        loop {
            let enabled = c.prefs.lock().unwrap().share_game;
            let found = if enabled {
                let t = table.clone();
                tokio::task::spawn_blocking(move || scan(&t)).await.ok().flatten()
            } else {
                None
            };
            let changed = match (&found, &current) {
                (Some(f), Some(cur)) => f.name != cur.name,
                (None, None) => false,
                _ => true,
            };
            if changed {
                let activity = match &found {
                    Some(f) => {
                        let icon = match icons.get(&f.path) {
                            Some(h) => h.clone(),
                            None => {
                                let path = f.path.clone();
                                let png = tokio::task::spawn_blocking(move || icon_png(&path)).await.ok().flatten();
                                let hash = match png {
                                    Some(p) => c.upload_game_icon(p).await,
                                    None => None,
                                };
                                icons.insert(f.path.clone(), hash.clone());
                                hash
                            }
                        };
                        Some(Activity { name: f.name.clone(), since: f.since, icon })
                    }
                    None => None,
                };
                c.set_activity(activity);
                current = found;
            }
            tokio::time::sleep(SCAN_EVERY).await;
        }
    });
}

/// O jogo aberto mais recente (ou nenhum).
#[cfg(windows)]
fn scan(table: &Table) -> Option<Running> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

    let mine = std::process::id();
    let mut best: Option<Running> = None;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            let base = String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase();
            if e.th32ProcessID != mine && table.knows(&base) {
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID) {
                    let mut buf = [0u16; 1024];
                    let mut size = buf.len() as u32;
                    let path = if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut size).is_ok() {
                        String::from_utf16_lossy(&buf[..size as usize])
                    } else {
                        base.clone()
                    };
                    let norm = path.to_lowercase().replace('\\', "/");
                    if let Some(name) = table.game(&norm) {
                        let (mut created, mut a, mut b, mut c) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                        let since = if GetProcessTimes(h, &mut created, &mut a, &mut b, &mut c).is_ok() {
                            let t = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
                            // FILETIME: 100 ns desde 1601
                            (t / 10_000) as i64 - 11_644_473_600_000
                        } else {
                            now_ms()
                        };
                        if best.as_ref().is_none_or(|b| since > b.since) {
                            best = Some(Running { name: name.to_string(), path, since });
                        }
                    }
                    let _ = CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    best
}

#[cfg(not(windows))]
fn scan(_: &Table) -> Option<Running> {
    None
}

/// Ícone do .exe em PNG (64×64 quando o .exe tem; senão o tamanho que tiver).
#[cfg(windows)]
fn icon_png(path: &str) -> Option<Vec<u8>> {
    use windows::core::HSTRING;
    use windows::Win32::Graphics::Gdi::{DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ};
    use windows::Win32::UI::Shell::SHDefExtractIconW;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

    unsafe {
        let mut large = HICON::default();
        SHDefExtractIconW(&HSTRING::from(path), 0, 0, Some(&mut large), None, 64).ok().ok()?;
        if large.is_invalid() {
            return None;
        }
        let mut ii = ICONINFO::default();
        let got = GetIconInfo(large, &mut ii).is_ok();
        let _ = DestroyIcon(large);
        if !got {
            return None;
        }
        let result = (|| {
            if ii.hbmColor.is_invalid() {
                return None;
            }
            let mut bm = BITMAP::default();
            if GetObjectW(HGDIOBJ(ii.hbmColor.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut _)) == 0 {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            if w <= 0 || h <= 0 || w > 256 || h > 256 {
                return None;
            }
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                ..Default::default()
            };
            let dc = GetDC(None);
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            let rows = GetDIBits(dc, ii.hbmColor, 0, h as u32, Some(bgra.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
            let mut mask = vec![0u8; (w * h * 4) as usize];
            let mask_rows = if bgra.chunks(4).all(|p| p[3] == 0) { GetDIBits(dc, ii.hbmMask, 0, h as u32, Some(mask.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS) } else { 0 };
            ReleaseDC(None, dc);
            if rows == 0 {
                return None;
            }
            let mut rgba = image::RgbaImage::new(w as u32, h as u32);
            for (i, px) in rgba.pixels_mut().enumerate() {
                let b = &bgra[i * 4..i * 4 + 4];
                // ícone antigo sem transparência: a máscara diz o que é fundo
                let a = if mask_rows > 0 { if mask[i * 4] == 0 { 255 } else { 0 } } else { b[3] };
                *px = image::Rgba([b[2], b[1], b[0], a]);
            }
            let mut out = std::io::Cursor::new(Vec::new());
            rgba.write_to(&mut out, image::ImageFormat::Png).ok()?;
            Some(out.into_inner())
        })();
        let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
        let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        result
    }
}

#[cfg(not(windows))]
fn icon_png(_: &str) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_like_discord() {
        let t = Table::new(vec![
            ("metro 2033 redux/metro.exe".into(), "Metro 2033 Redux".into()),
            (">hl2.exe".into(), "Half-Life 2".into()),
            ("terraria.exe".into(), "Terraria".into()),
        ]);
        assert_eq!(t.game("c:/jogos/steam/steamapps/common/metro 2033 redux/metro.exe"), Some("Metro 2033 Redux"));
        assert_eq!(t.game("c:/outra/metro.exe"), None, "pasta errada");
        assert_eq!(t.game("d:/games/hl2/hl2.exe"), Some("Half-Life 2"));
        assert_eq!(t.game("c:/x/terraria.exe"), Some("Terraria"));
        assert_eq!(t.game("c:/users/a/appdata/local/roblox/versions/v1/robloxplayerbeta.exe"), Some("ROBLOX"), "lista embutida");
        assert!(t.knows("terraria.exe") && !t.knows("notepad.exe"));
    }

    #[test]
    fn compacts_discord_list() {
        let json = br#"[{"name":"ROBLOX","executables":[{"name":"RobloxPlayerBeta.exe","os":"win32","is_launcher":false},{"name":"roblox.app","os":"darwin"}]},
            {"name":"Steam","executables":[{"name":"steam.exe","os":"win32","is_launcher":true}]}]"#;
        assert!(compact(json).is_none(), "lista pequena demais é recusada (resposta errada)");
        let many: Vec<String> = (0..120).map(|i| format!(r#"{{"name":"J{i}","executables":[{{"name":"Pasta\\J{i}.EXE","os":"win32"}}]}}"#)).collect();
        let games = compact(format!("[{}]", many.join(",")).as_bytes()).unwrap();
        assert_eq!(games[0], ("pasta/j0.exe".to_string(), "J0".to_string()));
    }

    #[cfg(windows)]
    #[test]
    fn icon_from_exe() {
        let exe = std::env::var("WINDIR").map(|w| format!("{w}\\explorer.exe")).unwrap();
        let png = icon_png(&exe).expect("ícone do explorer");
        let img = image::load_from_memory(&png).unwrap();
        assert!(img.width() >= 32 && img.width() <= 256);
    }
}
