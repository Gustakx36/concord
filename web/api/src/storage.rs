//! Storagebox (`/mnt/storagebox/Concord`): onde fica tudo que as pessoas enviam.
//!
//! ```text
//! .concord-storage                 marcador de "storagebox montado"
//! anexos/AAAA/MM/<id>.<ext>        imagens, vídeos e arquivos (originais, sem reconverter)
//! anexos/AAAA/MM/<id>.thumb.jpg    miniatura (imagem: o servidor gera; vídeo: capa de quem enviou)
//! mensagens/canais.jsonl           criação/renomeação/remoção de canais
//! mensagens/<canal>/AAAA-MM.jsonl  toda mensagem (criar/editar/apagar): o registro permanente
//! backups/concord-AAAA-MM-DD.db    cópia diária do banco (14 dias)
//! ```
//!
//! O SQLite local é o índice rápido e pode ser refeito a partir de `mensagens/`
//! (`concord-server rebuild`). Se o storagebox cair, o chat continua: as linhas do
//! registro vão para uma fila no disco local e são gravadas quando ele voltar.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use concord_shared::{AttachmentKind, ChannelKind, Message};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::config::Settings;
use crate::db::{now_ms, AttachmentRow, Db};

/// (ano, mês, dia) UTC de um instante em ms.
pub fn civil_date(ms: i64) -> (i64, u32, u32) {
    // Howard Hinnant, "days_from_civil" invertido
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FileRef {
    pub id: i64,
    pub kind: AttachmentKind,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub path: String,
    pub thumb: Option<String>,
    pub uploader: String,
    pub created_at: i64,
}

impl From<&AttachmentRow> for FileRef {
    fn from(a: &AttachmentRow) -> Self {
        FileRef {
            id: a.id,
            kind: a.kind,
            name: a.name.clone(),
            mime: a.mime.clone(),
            size: a.size,
            width: a.width,
            height: a.height,
            path: a.path.clone(),
            thumb: a.thumb.clone(),
            uploader: a.uploader.clone(),
            created_at: a.created_at,
        }
    }
}

/// Uma linha do registro permanente.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum JournalEvent {
    ChannelCreate { id: i64, kind: ChannelKind, name: String, position: i64, at: i64 },
    ChannelRename { id: i64, name: String, at: i64 },
    ChannelDelete { id: i64, at: i64 },
    MessageCreate { message: Message, files: Vec<FileRef> },
    MessageEdit { id: i64, channel: i64, content: String, at: i64 },
    MessageDelete { id: i64, channel: i64, at: i64 },
}

impl JournalEvent {
    /// arquivo (relativo ao storagebox) onde a linha vai
    fn file(&self) -> String {
        let (channel, at) = match self {
            JournalEvent::ChannelCreate { .. } | JournalEvent::ChannelRename { .. } | JournalEvent::ChannelDelete { .. } => {
                return "mensagens/canais.jsonl".into()
            }
            JournalEvent::MessageCreate { message, .. } => (message.channel, message.at),
            JournalEvent::MessageEdit { channel, at, .. } | JournalEvent::MessageDelete { channel, at, .. } => (*channel, *at),
        };
        let (y, m, _) = civil_date(at);
        format!("mensagens/{channel}/{y:04}-{m:02}.jsonl")
    }
}

#[derive(Serialize, Deserialize)]
struct Pending {
    path: String,
    line: String,
}

pub struct Storage {
    root: PathBuf,
    marker: PathBuf,
    staging: PathBuf,
    journal: mpsc::Sender<(String, String)>,
}

impl Storage {
    pub fn start(settings: &Settings) -> std::io::Result<Storage> {
        let staging = settings.staging_dir();
        fs::create_dir_all(&staging)?;
        // uploads interrompidos de uma execução anterior
        for entry in fs::read_dir(&staging)?.flatten() {
            let _ = fs::remove_file(entry.path());
        }
        let (tx, rx) = mpsc::channel();
        let writer = JournalWriter {
            root: settings.storage_dir.clone(),
            marker: settings.storage_marker(),
            pending: settings.data_dir.join("storage-pending.jsonl"),
        };
        std::thread::Builder::new().name("journal".into()).spawn(move || writer.run(rx))?;
        Ok(Storage { root: settings.storage_dir.clone(), marker: settings.storage_marker(), staging, journal: tx })
    }

    pub fn online(&self) -> bool {
        self.marker.is_file()
    }

    pub fn abs(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn staging_file(&self, name: &str) -> PathBuf {
        self.staging.join(name)
    }

    pub fn log(&self, event: JournalEvent) {
        match serde_json::to_string(&event) {
            Ok(line) => {
                let _ = self.journal.send((event.file(), line));
            }
            Err(e) => warn!("registro: não deu para serializar: {e}"),
        }
    }

    /// Caminho relativo de um anexo novo: anexos/AAAA/MM/<id>.<ext>
    pub fn attachment_rel(id: i64, ext: &str, at: i64) -> String {
        let (y, m, _) = civil_date(at);
        if ext.is_empty() {
            format!("anexos/{y:04}/{m:02}/{id}")
        } else {
            format!("anexos/{y:04}/{m:02}/{id}.{ext}")
        }
    }

    /// Foto de perfil: perfis/<hash do nome>-<versão>.jpg (o nome pode ter qualquer caractere)
    pub fn avatar_rel(person: &str, at: i64) -> String {
        use sha2::Digest;
        let h = hex::encode(&sha2::Sha256::digest(person.as_bytes())[..6]);
        format!("perfis/{h}-{at}.jpg")
    }

    /// Ícone de jogo: jogos/<hash>.png (o mesmo ícone serve para todo mundo)
    pub fn game_icon_rel(hash: &str) -> String {
        format!("jogos/{hash}.png")
    }

    /// Copia um arquivo do disco local para o storagebox de forma atômica
    /// (cópia num .tmp e rename: ninguém lê um arquivo pela metade).
    pub async fn put(&self, local: &Path, rel: &str) -> std::io::Result<()> {
        if !self.online() {
            return Err(std::io::Error::other("storagebox fora do ar"));
        }
        let target = self.abs(rel);
        if let Some(dir) = target.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let tmp = target.with_extension("part");
        tokio::fs::copy(local, &tmp).await?;
        tokio::fs::rename(&tmp, &target).await?;
        Ok(())
    }

    pub async fn put_bytes(&self, bytes: &[u8], rel: &str) -> std::io::Result<()> {
        if !self.online() {
            return Err(std::io::Error::other("storagebox fora do ar"));
        }
        let target = self.abs(rel);
        if let Some(dir) = target.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let tmp = target.with_extension("part");
        tokio::fs::write(&tmp, bytes).await?;
        tokio::fs::rename(&tmp, &target).await?;
        Ok(())
    }

    pub async fn delete(&self, rels: Vec<String>) {
        for rel in rels {
            if rel.contains("..") {
                continue;
            }
            if let Err(e) = tokio::fs::remove_file(self.abs(&rel)).await {
                if e.kind() != std::io::ErrorKind::NotFound {
                    warn!("não apaguei {rel}: {e}");
                }
            }
        }
    }
}

struct JournalWriter {
    root: PathBuf,
    marker: PathBuf,
    pending: PathBuf,
}

impl JournalWriter {
    fn run(self, rx: mpsc::Receiver<(String, String)>) {
        loop {
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok((path, line)) => self.write(path, line),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            self.flush_pending();
        }
    }

    fn append(&self, rel: &str, line: &str) -> std::io::Result<()> {
        if !self.marker.is_file() {
            return Err(std::io::Error::other("storagebox fora do ar"));
        }
        let target = self.root.join(rel);
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut f = OpenOptions::new().create(true).append(true).open(target)?;
        f.write_all(format!("{line}\n").as_bytes())?;
        f.flush()
    }

    fn write(&self, path: String, line: String) {
        // com fila pendente, a linha nova entra no fim dela (mantém a ordem)
        if !self.pending.exists() && self.append(&path, &line).is_ok() {
            return;
        }
        let item = serde_json::to_string(&Pending { path, line }).unwrap_or_default();
        let res = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.pending)
            .and_then(|mut f| f.write_all(format!("{item}\n").as_bytes()));
        match res {
            Ok(()) => warn!("storagebox indisponível: mensagem guardada na fila local"),
            Err(e) => warn!("registro perdido (nem storagebox nem disco local): {e}"),
        }
    }

    fn flush_pending(&self) {
        if !self.pending.exists() || !self.marker.is_file() {
            return;
        }
        let Ok(file) = fs::File::open(&self.pending) else { return };
        let items: Vec<String> = BufReader::new(file).lines().map_while(Result::ok).collect();
        let mut done = 0;
        for raw in &items {
            let Ok(p) = serde_json::from_str::<Pending>(raw) else {
                done += 1;
                continue;
            };
            if self.append(&p.path, &p.line).is_err() {
                break;
            }
            done += 1;
        }
        if done == items.len() {
            let _ = fs::remove_file(&self.pending);
            info!("fila do storagebox gravada ({done} linhas)");
        } else if done > 0 {
            let rest = items[done..].join("\n") + "\n";
            let tmp = self.pending.with_extension("tmp");
            if fs::write(&tmp, rest).is_ok() {
                let _ = fs::rename(&tmp, &self.pending);
            }
        }
    }
}

/// Miniatura JPEG (lado maior ≤ 480 px) e dimensões da imagem original.
pub fn make_thumbnail(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    thumbnail_of(image::ImageReader::open(path).ok()?.with_guessed_format().ok()?)
}

/// A mesma miniatura a partir de bytes (capa de vídeo enviada por quem mandou o vídeo).
pub fn thumbnail_from_bytes(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    thumbnail_of(image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?)
}

/// Foto de perfil: recorte quadrado do centro, 256×256, JPEG. Transparência vira o fundo
/// escuro da interface (a foto aparece sempre num círculo).
pub fn avatar_from_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let side = img.width().min(img.height());
    if side == 0 {
        return None;
    }
    let square = img.crop_imm((img.width() - side) / 2, (img.height() - side) / 2, side, side);
    let small = square.resize_exact(256, 256, image::imageops::FilterType::CatmullRom).to_rgba8();
    let bg = [0x1d_u32, 0x1e, 0x23];
    let mut rgb = image::RgbImage::new(256, 256);
    for (dst, src) in rgb.pixels_mut().zip(small.pixels()) {
        let a = src[3] as u32;
        for i in 0..3 {
            dst[i] = ((src[i] as u32 * a + bg[i] * (255 - a)) / 255) as u8;
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&rgb).ok()?;
    Some(out.into_inner())
}

/// Ícone de jogo enviado pelo app do Windows: PNG de até 256×256 que decodifica.
pub fn valid_game_icon(bytes: &[u8]) -> bool {
    let Ok(reader) = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png).into_dimensions() else { return false };
    let (w, h) = reader;
    w > 0 && h > 0 && w <= 256 && h <= 256 && image::load_from_memory_with_format(bytes, image::ImageFormat::Png).is_ok()
}

fn thumbnail_of<R: std::io::BufRead + std::io::Seek>(mut reader: image::ImageReader<R>) -> Option<(Vec<u8>, u32, u32)> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let (w, h) = (img.width(), img.height());
    let thumb = img.thumbnail(480, 480).to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&thumb).ok()?;
    Some((out.into_inner(), w, h))
}

/// Cópia diária do banco: primeiro no disco local (VACUUM INTO), depois para o storagebox.
pub fn backup(db: &Db, settings: &Settings) -> Result<PathBuf, String> {
    if !settings.storage_online() {
        return Err("storagebox fora do ar: backup cancelado".into());
    }
    let dir = settings.storage_dir.join("backups");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let local = settings.data_dir.join("backup.tmp.db");
    db.vacuum_into(&local).map_err(|e| e.to_string())?;
    let (y, m, d) = civil_date(now_ms());
    let target = dir.join(format!("concord-{y:04}-{m:02}-{d:02}.db"));
    let partial = target.with_extension("db.part");
    fs::copy(&local, &partial).map_err(|e| e.to_string())?;
    fs::rename(&partial, &target).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&local);
    let mut old: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("concord-") && n.ends_with(".db")))
        .collect();
    old.sort();
    let keep = 14;
    if old.len() > keep {
        for p in &old[..old.len() - keep] {
            let _ = fs::remove_file(p);
        }
    }
    Ok(target)
}

/// Refaz mensagens e anexos do banco a partir de `mensagens/` no storagebox.
pub fn rebuild(db: &Db, settings: &Settings) -> Result<(usize, usize), String> {
    if !settings.storage_online() {
        return Err(format!("storagebox não montado ({} não existe)", settings.storage_marker().display()));
    }
    let base = settings.storage_dir.join("mensagens");
    let read_lines = |p: &Path| -> Vec<JournalEvent> {
        let Ok(f) = fs::File::open(p) else { return vec![] };
        BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str(&l).ok()).collect()
    };

    db.clear_messages().map_err(|e| e.to_string())?;
    let mut deleted_channels = vec![];
    for ev in read_lines(&base.join("canais.jsonl")) {
        match ev {
            JournalEvent::ChannelCreate { id, kind, name, position, .. } => {
                db.restore_channel(id, kind, &name, position).map_err(|e| e.to_string())?
            }
            JournalEvent::ChannelRename { id, name, .. } => {
                db.rename_channel(id, &name).map_err(|e| e.to_string())?;
            }
            JournalEvent::ChannelDelete { id, .. } => deleted_channels.push(id),
            _ => {}
        }
    }

    let mut messages = 0usize;
    let mut files = 0usize;
    let mut dirs: Vec<PathBuf> = fs::read_dir(&base).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for dir in dirs {
        let mut months: Vec<PathBuf> = fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).collect();
        months.sort();
        for month in months {
            for ev in read_lines(&month) {
                match ev {
                    JournalEvent::MessageCreate { message, files: refs } => {
                        if db.restore_message(&message).is_err() {
                            continue; // canal não existe mais
                        }
                        messages += 1;
                        for f in refs {
                            let row = AttachmentRow {
                                id: f.id,
                                channel: message.channel,
                                message: Some(message.id),
                                uploader: f.uploader,
                                kind: f.kind,
                                name: f.name,
                                mime: f.mime,
                                size: f.size,
                                width: f.width,
                                height: f.height,
                                path: f.path,
                                thumb: f.thumb,
                                created_at: f.created_at,
                            };
                            if db.restore_attachment(&row).is_ok() {
                                files += 1;
                            }
                        }
                    }
                    JournalEvent::MessageEdit { id, content, .. } => {
                        let _ = db.update_message(id, &content);
                    }
                    JournalEvent::MessageDelete { id, .. } => {
                        if db.delete_message(id).is_ok() {
                            messages = messages.saturating_sub(1);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    for id in deleted_channels {
        let _ = db.delete_channel(id);
    }
    db.rebuild_search().map_err(|e| e.to_string())?;
    Ok((messages, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        // 2026-10-29T12:00:00Z
        assert_eq!(civil_date(1_793_275_200_000), (2026, 10, 29));
        // 2024-02-29 (bissexto)
        assert_eq!(civil_date(1_709_164_800_000), (2024, 2, 29));
        assert_eq!(Storage::attachment_rel(7, "png", 1_793_275_200_000), "anexos/2026/10/7.png");
    }
}
