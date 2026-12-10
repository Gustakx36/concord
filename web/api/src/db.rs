//! SQLite no disco LOCAL (`/var/lib/concord/concord.db`). SQLite em disco de rede
//! (o storagebox é CIFS) corrompe por causa dos locks, então o banco fica no SSD e é o
//! índice rápido. O registro permanente das mensagens vai para o storagebox (`storage.rs`).
//!
//! As consultas são de microssegundos: rodam direto sob um Mutex.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use concord_shared::{perm, Attachment, AttachmentKind, ChannelKind, Message, Rule};
use rusqlite::{params, Connection, OptionalExtension, Row};

pub type Result<T> = rusqlite::Result<T>;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS tokens (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    hash TEXT NOT NULL UNIQUE,
    last4 TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_used INTEGER,
    revoked_at INTEGER
);
CREATE TABLE IF NOT EXISTS channels (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    position INTEGER NOT NULL,
    everyone INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rules (
    channel INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    person TEXT NOT NULL,
    allow INTEGER NOT NULL,
    deny INTEGER NOT NULL,
    PRIMARY KEY (channel, person)
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    author TEXT NOT NULL,
    content TEXT NOT NULL,
    at INTEGER NOT NULL,
    edited INTEGER
);
CREATE INDEX IF NOT EXISTS messages_channel ON messages(channel, id);
CREATE TABLE IF NOT EXISTS attachments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel INTEGER NOT NULL,
    message INTEGER REFERENCES messages(id) ON DELETE CASCADE,
    uploader TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    mime TEXT NOT NULL,
    size INTEGER NOT NULL,
    width INTEGER,
    height INTEGER,
    path TEXT NOT NULL,
    thumb TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS attachments_message ON attachments(message);
CREATE TABLE IF NOT EXISTS reads (
    person TEXT NOT NULL,
    channel INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    last_read INTEGER NOT NULL,
    PRIMARY KEY (person, channel)
);
CREATE TABLE IF NOT EXISTS profiles (
    person TEXT PRIMARY KEY,
    display TEXT,
    avatar TEXT,
    avatar_at INTEGER,
    powers INTEGER NOT NULL DEFAULT 0
);
"#;

/// Busca no texto das mensagens: índice FTS5 que acompanha a tabela `messages` sozinho
/// (gatilhos). Ignora maiúsculas e acentos ("nao" acha "não").
const SEARCH_SCHEMA: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(content, content='messages', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;
CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.id, old.content);
END;
CREATE TRIGGER IF NOT EXISTS messages_fts_update AFTER UPDATE OF content ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.id, old.content);
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;
"#;

/// Texto digitado na busca → consulta FTS5: cada palavra vira um prefixo entre aspas
/// (`"pala"*`), todas obrigatórias. Aspas e operadores digitados não viram sintaxe.
pub fn search_query(text: &str) -> String {
    text.split_whitespace()
        .map(|w| w.chars().filter(|c| *c != '"' && !c.is_control()).collect::<String>())
        .filter(|w| w.chars().any(|c| c.is_alphanumeric()))
        .take(12)
        .map(|w| format!("\"{w}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Debug)]
pub struct TokenRow {
    pub id: i64,
    pub name: String,
    pub last4: String,
    pub created_by: String,
    pub created_at: i64,
    pub last_used: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct ChannelRow {
    pub id: i64,
    pub kind: ChannelKind,
    pub name: String,
    pub position: i64,
    pub everyone: u32,
    pub created_by: Option<String>,
}

/// Perfil que a própria pessoa edita (nome, foto) e os poderes que o admin dá.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileRow {
    pub display: Option<String>,
    /// foto no storagebox (relativo)
    pub avatar: Option<String>,
    /// versão da foto (unix ms de quando foi trocada)
    pub avatar_at: Option<i64>,
    pub powers: u32,
}

#[derive(Clone, Debug)]
pub struct AttachmentRow {
    pub id: i64,
    pub channel: i64,
    pub message: Option<i64>,
    pub uploader: String,
    pub kind: AttachmentKind,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// relativo à pasta do storagebox
    pub path: String,
    pub thumb: Option<String>,
    pub created_at: i64,
}

impl AttachmentRow {
    pub fn public(&self) -> Attachment {
        Attachment {
            id: self.id,
            kind: self.kind,
            name: self.name.clone(),
            mime: self.mime.clone(),
            size: self.size,
            width: self.width,
            height: self.height,
            thumb: self.thumb.is_some(),
        }
    }
}

pub fn kind_str(k: ChannelKind) -> &'static str {
    match k {
        ChannelKind::Text => "text",
        ChannelKind::Voice => "voice",
    }
}

fn parse_kind(s: &str) -> ChannelKind {
    if s == "voice" {
        ChannelKind::Voice
    } else {
        ChannelKind::Text
    }
}

pub fn attachment_kind_str(k: AttachmentKind) -> &'static str {
    match k {
        AttachmentKind::Image => "image",
        AttachmentKind::Video => "video",
        AttachmentKind::File => "file",
    }
}

fn parse_attachment_kind(s: &str) -> AttachmentKind {
    match s {
        "image" => AttachmentKind::Image,
        "video" => AttachmentKind::Video,
        _ => AttachmentKind::File,
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

const ATTACHMENT_COLS: &str = "id, channel, message, uploader, kind, name, mime, size, width, height, path, thumb, created_at";

fn attachment_from_row(r: &Row) -> Result<AttachmentRow> {
    Ok(AttachmentRow {
        id: r.get(0)?,
        channel: r.get(1)?,
        message: r.get(2)?,
        uploader: r.get(3)?,
        kind: parse_attachment_kind(&r.get::<_, String>(4)?),
        name: r.get(5)?,
        mime: r.get(6)?,
        size: r.get::<_, i64>(7)? as u64,
        width: r.get(8)?,
        height: r.get(9)?,
        path: r.get(10)?,
        thumb: r.get(11)?,
        created_at: r.get(12)?,
    })
}

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn memory() -> Result<Db> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Db> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        // colunas que vieram depois da primeira versão
        let has_created_by: bool = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('channels') WHERE name = 'created_by'", [], |r| r.get::<_, i64>(0))? > 0;
        if !has_created_by {
            conn.execute("ALTER TABLE channels ADD COLUMN created_by TEXT", [])?;
        }
        let had_search: bool = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'messages_fts'", [], |r| r.get::<_, i64>(0))? > 0;
        conn.execute_batch(SEARCH_SCHEMA)?;
        if !had_search {
            // banco que já tinha mensagens: indexa tudo uma vez
            conn.execute("INSERT INTO messages_fts(messages_fts) VALUES ('rebuild')", [])?;
        }
        let db = Db { conn: Mutex::new(conn) };
        if db.list_channels()?.is_empty() {
            db.create_channel(ChannelKind::Text, "geral", None)?;
            db.create_channel(ChannelKind::Voice, "Sala", None)?;
        }
        Ok(db)
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ── acessos ────────────────────────────────────────────────────────────────

    pub fn create_token(&self, name: &str, hash: &str, last4: &str, created_by: &str) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO tokens (name, hash, last4, created_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![name, hash, last4, created_by, now_ms()],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn find_token(&self, hash: &str) -> Result<Option<(i64, String)>> {
        self.c()
            .query_row("SELECT id, name FROM tokens WHERE hash = ?1 AND revoked_at IS NULL", [hash], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
    }

    pub fn touch_token(&self, id: i64) -> Result<()> {
        self.c().execute("UPDATE tokens SET last_used = ?1 WHERE id = ?2", params![now_ms(), id])?;
        Ok(())
    }

    pub fn revoke_token(&self, id: i64) -> Result<Option<String>> {
        let c = self.c();
        let name: Option<String> =
            c.query_row("SELECT name FROM tokens WHERE id = ?1 AND revoked_at IS NULL", [id], |r| r.get(0)).optional()?;
        if name.is_some() {
            c.execute("UPDATE tokens SET revoked_at = ?1 WHERE id = ?2", params![now_ms(), id])?;
        }
        Ok(name)
    }

    pub fn revoke_tokens_of(&self, name: &str) -> Result<usize> {
        self.c().execute("UPDATE tokens SET revoked_at = ?1 WHERE name = ?2 AND revoked_at IS NULL", params![now_ms(), name])
    }

    pub fn list_tokens(&self) -> Result<Vec<TokenRow>> {
        self.tokens_where("revoked_at IS NULL", "")
    }

    /// Acessos ativos que uma pessoa criou (quem tem o poder de criar logins vê e revoga os seus).
    pub fn tokens_created_by(&self, creator: &str) -> Result<Vec<TokenRow>> {
        self.tokens_where("revoked_at IS NULL AND created_by = ?1", creator)
    }

    /// Quem criou o acesso (se ainda está ativo).
    pub fn token_creator(&self, id: i64) -> Result<Option<String>> {
        self.c().query_row("SELECT created_by FROM tokens WHERE id = ?1 AND revoked_at IS NULL", [id], |r| r.get(0)).optional()
    }

    /// O nome já é (ou já foi) de alguém: acesso, mesmo revogado, ou perfil. Sem diferenciar
    /// maiúsculas, para ninguém criar "Gustavo" ao lado de "gustavo".
    pub fn name_taken(&self, name: &str) -> Result<bool> {
        let lower = name.to_lowercase();
        let c = self.c();
        let mut st = c.prepare("SELECT name FROM tokens UNION SELECT person FROM profiles")?;
        let names = st.query_map([], |r| r.get::<_, String>(0))?;
        for n in names {
            if n?.to_lowercase() == lower {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn tokens_where(&self, cond: &str, arg: &str) -> Result<Vec<TokenRow>> {
        let c = self.c();
        let mut st = c.prepare(&format!("SELECT id, name, last4, created_by, created_at, last_used FROM tokens WHERE {cond} ORDER BY created_at"))?;
        let map = |r: &Row| {
            Ok(TokenRow {
                id: r.get(0)?,
                name: r.get(1)?,
                last4: r.get(2)?,
                created_by: r.get(3)?,
                created_at: r.get(4)?,
                last_used: r.get(5)?,
            })
        };
        let rows = if cond.contains("?1") { st.query_map([arg], map)?.collect() } else { st.query_map([], map)?.collect() };
        rows
    }

    // ── perfis ─────────────────────────────────────────────────────────────────

    pub fn profiles(&self) -> Result<HashMap<String, ProfileRow>> {
        let c = self.c();
        let mut st = c.prepare("SELECT person, display, avatar, avatar_at, powers FROM profiles")?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, ProfileRow { display: r.get(1)?, avatar: r.get(2)?, avatar_at: r.get(3)?, powers: r.get::<_, i64>(4)? as u32 }))
        })?;
        rows.collect()
    }

    fn ensure_profile(c: &Connection, person: &str) -> Result<()> {
        c.execute("INSERT OR IGNORE INTO profiles (person) VALUES (?1)", [person])?;
        Ok(())
    }

    pub fn set_display(&self, person: &str, display: Option<&str>) -> Result<()> {
        let c = self.c();
        Self::ensure_profile(&c, person)?;
        c.execute("UPDATE profiles SET display = ?1 WHERE person = ?2", params![display, person])?;
        Ok(())
    }

    /// Troca a foto. Devolve o arquivo da foto anterior (para apagar do storagebox).
    pub fn set_avatar(&self, person: &str, avatar: Option<(&str, i64)>) -> Result<Option<String>> {
        let c = self.c();
        Self::ensure_profile(&c, person)?;
        let old: Option<String> = c.query_row("SELECT avatar FROM profiles WHERE person = ?1", [person], |r| r.get(0))?;
        c.execute("UPDATE profiles SET avatar = ?1, avatar_at = ?2 WHERE person = ?3", params![avatar.map(|a| a.0), avatar.map(|a| a.1), person])?;
        Ok(old)
    }

    pub fn set_powers(&self, person: &str, powers: u32) -> Result<()> {
        let c = self.c();
        Self::ensure_profile(&c, person)?;
        c.execute("UPDATE profiles SET powers = ?1 WHERE person = ?2", params![powers as i64, person])?;
        Ok(())
    }

    /// Apaga o perfil (pessoa apagada). Devolve a foto para apagar do storagebox.
    pub fn delete_profile(&self, person: &str) -> Result<Option<String>> {
        let c = self.c();
        let old: Option<String> = c.query_row("SELECT avatar FROM profiles WHERE person = ?1", [person], |r| r.get(0)).optional()?.flatten();
        c.execute("DELETE FROM profiles WHERE person = ?1", [person])?;
        Ok(old)
    }

    // ── canais e permissões ────────────────────────────────────────────────────

    pub fn list_channels(&self) -> Result<Vec<ChannelRow>> {
        let c = self.c();
        let mut st = c.prepare("SELECT id, kind, name, position, everyone, created_by FROM channels ORDER BY position, id")?;
        let rows = st.query_map([], |r| {
            Ok(ChannelRow {
                id: r.get(0)?,
                kind: parse_kind(&r.get::<_, String>(1)?),
                name: r.get(2)?,
                position: r.get(3)?,
                everyone: r.get::<_, i64>(4)? as u32,
                created_by: r.get(5)?,
            })
        })?;
        rows.collect()
    }

    pub fn list_rules(&self) -> Result<Vec<(i64, Rule)>> {
        let c = self.c();
        let mut st = c.prepare("SELECT channel, person, allow, deny FROM rules ORDER BY person")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get(0)?,
                Rule { person: r.get(1)?, allow: r.get::<_, i64>(2)? as u32, deny: r.get::<_, i64>(3)? as u32 },
            ))
        })?;
        rows.collect()
    }

    pub fn create_channel(&self, kind: ChannelKind, name: &str, created_by: Option<&str>) -> Result<i64> {
        let c = self.c();
        let pos: i64 = c.query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM channels", [], |r| r.get(0))?;
        c.execute(
            "INSERT INTO channels (kind, name, position, everyone, created_at, created_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![kind_str(kind), name, pos, perm::DEFAULT as i64, now_ms(), created_by],
        )?;
        Ok(c.last_insert_rowid())
    }

    /// para reconstruir o banco a partir do registro do storagebox
    pub fn restore_channel(&self, id: i64, kind: ChannelKind, name: &str, position: i64) -> Result<()> {
        self.c().execute(
            "INSERT INTO channels (id, kind, name, position, everyone, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, position = excluded.position",
            params![id, kind_str(kind), name, position, perm::DEFAULT as i64, now_ms()],
        )?;
        Ok(())
    }

    pub fn rename_channel(&self, id: i64, name: &str) -> Result<bool> {
        Ok(self.c().execute("UPDATE channels SET name = ?1 WHERE id = ?2", params![name, id])? > 0)
    }

    pub fn set_everyone(&self, id: i64, everyone: u32) -> Result<bool> {
        Ok(self.c().execute("UPDATE channels SET everyone = ?1 WHERE id = ?2", params![everyone as i64, id])? > 0)
    }

    /// Nova ordem: a lista de ids na ordem desejada.
    pub fn reorder_channels(&self, ids: &[i64]) -> Result<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        for (pos, id) in ids.iter().enumerate() {
            tx.execute("UPDATE channels SET position = ?1 WHERE id = ?2", params![pos as i64, id])?;
        }
        tx.commit()
    }

    /// Apaga o canal com as mensagens. Devolve os arquivos (relativos ao storagebox) para apagar.
    pub fn delete_channel(&self, id: i64) -> Result<Option<Vec<String>>> {
        let c = self.c();
        let exists: bool = c.query_row("SELECT COUNT(*) FROM channels WHERE id = ?1", [id], |r| r.get::<_, i64>(0))? > 0;
        if !exists {
            return Ok(None);
        }
        let files = files_where(&c, "channel = ?1", id)?;
        c.execute("DELETE FROM attachments WHERE channel = ?1", [id])?;
        c.execute("DELETE FROM channels WHERE id = ?1", [id])?;
        Ok(Some(files))
    }

    pub fn set_rule(&self, channel: i64, person: &str, allow: u32, deny: u32) -> Result<()> {
        self.c().execute(
            "INSERT INTO rules (channel, person, allow, deny) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(channel, person) DO UPDATE SET allow = excluded.allow, deny = excluded.deny",
            params![channel, person, allow as i64, deny as i64],
        )?;
        Ok(())
    }

    pub fn delete_rule(&self, channel: i64, person: &str) -> Result<bool> {
        Ok(self.c().execute("DELETE FROM rules WHERE channel = ?1 AND person = ?2", params![channel, person])? > 0)
    }

    pub fn delete_rules_of(&self, person: &str) -> Result<()> {
        self.c().execute("DELETE FROM rules WHERE person = ?1", [person])?;
        self.c().execute("DELETE FROM reads WHERE person = ?1", [person])?;
        Ok(())
    }

    // ── mensagens ──────────────────────────────────────────────────────────────

    /// Grava a mensagem e prende os anexos (que precisam ser de quem envia, do mesmo canal e soltos).
    pub fn insert_message(&self, channel: i64, author: &str, content: &str, attachments: &[i64]) -> Result<Message> {
        let mut c = self.c();
        let tx = c.transaction()?;
        let at = now_ms();
        tx.execute("INSERT INTO messages (channel, author, content, at) VALUES (?1, ?2, ?3, ?4)", params![channel, author, content, at])?;
        let id = tx.last_insert_rowid();
        for a in attachments {
            tx.execute(
                "UPDATE attachments SET message = ?1 WHERE id = ?2 AND uploader = ?3 AND channel = ?4 AND message IS NULL",
                params![id, a, author, channel],
            )?;
        }
        tx.commit()?;
        drop(c);
        Ok(self.get_message(id)?.expect("mensagem recém-gravada"))
    }

    /// para reconstruir o banco a partir do registro do storagebox
    pub fn restore_message(&self, m: &Message) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO messages (id, channel, author, content, at, edited) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![m.id, m.channel, m.author, m.content, m.at, m.edited],
        )?;
        Ok(())
    }

    pub fn restore_attachment(&self, a: &AttachmentRow) -> Result<()> {
        self.c().execute(
            &format!("INSERT OR REPLACE INTO attachments ({ATTACHMENT_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"),
            params![
                a.id,
                a.channel,
                a.message,
                a.uploader,
                attachment_kind_str(a.kind),
                a.name,
                a.mime,
                a.size as i64,
                a.width,
                a.height,
                a.path,
                a.thumb,
                a.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_message(&self, id: i64) -> Result<Option<Message>> {
        let c = self.c();
        let m = c
            .query_row("SELECT id, channel, author, content, at, edited FROM messages WHERE id = ?1", [id], message_from_row)
            .optional()?;
        let Some(mut m) = m else { return Ok(None) };
        m.attachments = attachments_of(&c, &[m.id])?.remove(&m.id).unwrap_or_default();
        Ok(Some(m))
    }

    /// Até `limit` mensagens anteriores a `before` (ou as mais recentes), em ordem crescente.
    pub fn list_messages(&self, channel: i64, before: Option<i64>, limit: u32) -> Result<Vec<Message>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, channel, author, content, at, edited FROM messages
             WHERE channel = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
        )?;
        let mut list: Vec<Message> =
            st.query_map(params![channel, before.unwrap_or(i64::MAX), limit], message_from_row)?.collect::<Result<_>>()?;
        list.reverse();
        let ids: Vec<i64> = list.iter().map(|m| m.id).collect();
        let mut atts = attachments_of(&c, &ids)?;
        for m in &mut list {
            m.attachments = atts.remove(&m.id).unwrap_or_default();
        }
        Ok(list)
    }

    /// Busca no canal: as mais novas primeiro, até `limit`, anteriores a `before`. Devolve
    /// também se há mais resultados depois desses.
    pub fn search(&self, channel: i64, text: &str, before: Option<i64>, limit: u32) -> Result<(Vec<Message>, bool)> {
        let q = search_query(text);
        if q.is_empty() {
            return Ok((vec![], false));
        }
        let c = self.c();
        let mut st = c.prepare(
            "SELECT m.id, m.channel, m.author, m.content, m.at, m.edited FROM messages_fts f JOIN messages m ON m.id = f.rowid
             WHERE messages_fts MATCH ?1 AND m.channel = ?2 AND m.id < ?3 ORDER BY m.id DESC LIMIT ?4",
        )?;
        let mut list: Vec<Message> = st.query_map(params![q, channel, before.unwrap_or(i64::MAX), limit + 1], message_from_row)?.collect::<Result<_>>()?;
        let more = list.len() > limit as usize;
        list.truncate(limit as usize);
        let ids: Vec<i64> = list.iter().map(|m| m.id).collect();
        let mut atts = attachments_of(&c, &ids)?;
        for m in &mut list {
            m.attachments = atts.remove(&m.id).unwrap_or_default();
        }
        Ok((list, more))
    }

    /// Refaz o índice da busca (depois de reconstruir o banco do storagebox).
    pub fn rebuild_search(&self) -> Result<()> {
        self.c().execute("INSERT INTO messages_fts(messages_fts) VALUES ('rebuild')", [])?;
        Ok(())
    }

    pub fn update_message(&self, id: i64, content: &str) -> Result<bool> {
        Ok(self.c().execute("UPDATE messages SET content = ?1, edited = ?2 WHERE id = ?3", params![content, now_ms(), id])? > 0)
    }

    /// Apaga a mensagem e devolve os arquivos dos anexos (para apagar do storagebox).
    pub fn delete_message(&self, id: i64) -> Result<Vec<String>> {
        let c = self.c();
        let files = files_where(&c, "message = ?1", id)?;
        c.execute("DELETE FROM messages WHERE id = ?1", [id])?;
        Ok(files)
    }

    pub fn last_message_ids(&self) -> Result<HashMap<i64, i64>> {
        let c = self.c();
        let mut st = c.prepare("SELECT channel, MAX(id) FROM messages GROUP BY channel")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    pub fn reads_of(&self, person: &str) -> Result<HashMap<i64, i64>> {
        let c = self.c();
        let mut st = c.prepare("SELECT channel, last_read FROM reads WHERE person = ?1")?;
        let rows = st.query_map([person], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    pub fn set_read(&self, person: &str, channel: i64, id: i64) -> Result<()> {
        self.c().execute(
            "INSERT INTO reads (person, channel, last_read) VALUES (?1, ?2, ?3)
             ON CONFLICT(person, channel) DO UPDATE SET last_read = MAX(last_read, excluded.last_read)",
            params![person, channel, id],
        )?;
        Ok(())
    }

    // ── anexos ─────────────────────────────────────────────────────────────────

    pub fn insert_attachment(&self, a: &AttachmentRow) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO attachments (channel, message, uploader, kind, name, mime, size, width, height, path, thumb, created_at)
             VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                a.channel,
                a.uploader,
                attachment_kind_str(a.kind),
                a.name,
                a.mime,
                a.size as i64,
                a.width,
                a.height,
                a.path,
                a.thumb,
                a.created_at
            ],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn get_attachment(&self, id: i64) -> Result<Option<AttachmentRow>> {
        self.c()
            .query_row(&format!("SELECT {ATTACHMENT_COLS} FROM attachments WHERE id = ?1"), [id], attachment_from_row)
            .optional()
    }

    pub fn set_attachment_files(&self, id: i64, path: &str, thumb: Option<&str>) -> Result<()> {
        self.c().execute("UPDATE attachments SET path = ?1, thumb = ?2 WHERE id = ?3", params![path, thumb, id])?;
        Ok(())
    }

    pub fn set_attachment_size(&self, id: i64, width: u32, height: u32) -> Result<()> {
        self.c().execute("UPDATE attachments SET width = ?1, height = ?2 WHERE id = ?3", params![width, height, id])?;
        Ok(())
    }

    pub fn delete_attachment(&self, id: i64) -> Result<()> {
        self.c().execute("DELETE FROM attachments WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn set_attachment_thumb(&self, id: i64, thumb: &str) -> Result<()> {
        self.c().execute("UPDATE attachments SET thumb = ?1 WHERE id = ?2", params![thumb, id])?;
        Ok(())
    }

    /// Envios que nunca viraram mensagem (a pessoa desistiu): apagados depois de um dia.
    pub fn take_orphan_attachments(&self, older_than: i64) -> Result<Vec<String>> {
        let c = self.c();
        let files = {
            let mut st = c.prepare("SELECT path, thumb FROM attachments WHERE message IS NULL AND created_at < ?1")?;
            let rows = st.query_map([older_than], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
            let mut out = vec![];
            for row in rows {
                let (p, t) = row?;
                out.push(p);
                out.extend(t);
            }
            out
        };
        c.execute("DELETE FROM attachments WHERE message IS NULL AND created_at < ?1", [older_than])?;
        Ok(files)
    }

    /// Cópia consistente do banco (para o backup diário).
    pub fn vacuum_into(&self, path: &Path) -> Result<()> {
        let _ = std::fs::remove_file(path);
        self.c().execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        Ok(())
    }

    /// Para reconstruir: limpa mensagens e anexos.
    pub fn clear_messages(&self) -> Result<()> {
        self.c().execute_batch("DELETE FROM attachments; DELETE FROM messages;")
    }
}

fn message_from_row(r: &Row) -> Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        channel: r.get(1)?,
        author: r.get(2)?,
        content: r.get(3)?,
        at: r.get(4)?,
        edited: r.get(5)?,
        attachments: vec![],
    })
}

fn attachments_of(c: &Connection, ids: &[i64]) -> Result<HashMap<i64, Vec<Attachment>>> {
    let mut out: HashMap<i64, Vec<Attachment>> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let list = ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let mut st = c.prepare(&format!("SELECT {ATTACHMENT_COLS} FROM attachments WHERE message IN ({list}) ORDER BY id"))?;
    for row in st.query_map([], attachment_from_row)? {
        let a = row?;
        if let Some(m) = a.message {
            out.entry(m).or_default().push(a.public());
        }
    }
    Ok(out)
}

fn files_where(c: &Connection, cond: &str, id: i64) -> Result<Vec<String>> {
    let mut st = c.prepare(&format!("SELECT path, thumb FROM attachments WHERE {cond}"))?;
    let rows = st.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
    let mut out = vec![];
    for row in rows {
        let (p, t) = row?;
        out.push(p);
        out.extend(t);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn att(db: &Db, channel: i64, who: &str) -> i64 {
        db.insert_attachment(&AttachmentRow {
            id: 0,
            channel,
            message: None,
            uploader: who.into(),
            kind: AttachmentKind::Image,
            name: "a.png".into(),
            mime: "image/png".into(),
            size: 10,
            width: Some(2),
            height: Some(2),
            path: format!("anexos/x/{who}.png"),
            thumb: Some(format!("anexos/x/{who}.thumb.jpg")),
            created_at: now_ms(),
        })
        .unwrap()
    }

    #[test]
    fn channels_messages_and_attachments() {
        let db = Db::memory().unwrap();
        let chans = db.list_channels().unwrap();
        assert_eq!(chans.len(), 2, "canais iniciais");
        let text = chans[0].id;

        let a = att(&db, text, "ana");
        let b = att(&db, text, "bia");
        // o anexo da bia não pode ser preso numa mensagem da ana
        let m = db.insert_message(text, "ana", "oi", &[a, b]).unwrap();
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].id, a);

        for i in 0..5 {
            db.insert_message(text, "ana", &format!("m{i}"), &[]).unwrap();
        }
        let page = db.list_messages(text, None, 3).unwrap();
        assert_eq!(page.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(), ["m2", "m3", "m4"]);
        let older = db.list_messages(text, Some(page[0].id), 10).unwrap();
        assert_eq!(older.len(), 3);
        assert_eq!(older[0].attachments.len(), 1);

        let files = db.delete_message(m.id).unwrap();
        assert_eq!(files.len(), 2, "arquivo + miniatura");
        assert!(db.get_attachment(a).unwrap().is_none());

        // o anexo solto da bia vira órfão
        assert_eq!(db.take_orphan_attachments(now_ms() + 1).unwrap().len(), 2);
        assert!(db.get_attachment(b).unwrap().is_none());
    }

    #[test]
    fn rules_and_reads() {
        let db = Db::memory().unwrap();
        let ch = db.create_channel(ChannelKind::Voice, "privado", Some("ana")).unwrap();
        assert_eq!(db.list_channels().unwrap().iter().find(|c| c.id == ch).unwrap().created_by.as_deref(), Some("ana"));
        db.set_everyone(ch, 0).unwrap();
        db.set_rule(ch, "ana", perm::VIEW | perm::CONNECT, 0).unwrap();
        db.set_rule(ch, "ana", perm::VIEW | perm::CONNECT | perm::SPEAK, 0).unwrap();
        let rules = db.list_rules().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].1.allow, perm::VIEW | perm::CONNECT | perm::SPEAK);
        db.set_read("ana", ch, 10).unwrap();
        db.set_read("ana", ch, 5).unwrap();
        assert_eq!(db.reads_of("ana").unwrap().get(&ch), Some(&10));
        let files = db.delete_channel(ch).unwrap().unwrap();
        assert!(files.is_empty());
        assert!(db.list_rules().unwrap().is_empty());
    }

    #[test]
    fn search_ignores_case_and_accents() {
        let db = Db::memory().unwrap();
        let text = db.list_channels().unwrap()[0].id;
        let other = db.create_channel(ChannelKind::Text, "outro", None).unwrap();
        let a = db.insert_message(text, "ana", "Não sei onde está a reunião", &[]).unwrap();
        db.insert_message(text, "bia", "bom dia", &[]).unwrap();
        db.insert_message(other, "bia", "nao sei", &[]).unwrap();
        let (r, more) = db.search(text, "nao REUNI", None, 10).unwrap();
        assert_eq!(r.iter().map(|m| m.id).collect::<Vec<_>>(), [a.id], "prefixo, sem acento e só no canal");
        assert!(!more);
        // editar e apagar mantêm o índice certo
        db.update_message(a.id, "mudou tudo").unwrap();
        assert!(db.search(text, "reuniao", None, 10).unwrap().0.is_empty());
        assert_eq!(db.search(text, "mudou", None, 10).unwrap().0.len(), 1);
        db.delete_message(a.id).unwrap();
        assert!(db.search(text, "mudou", None, 10).unwrap().0.is_empty());
        // aspas e operadores digitados não quebram a consulta
        assert!(db.search(text, "\"bom\" OR NEAR(", None, 10).is_ok());
        assert!(db.search(text, "   ", None, 10).unwrap().0.is_empty());
        // paginação
        for i in 0..5 {
            db.insert_message(text, "ana", &format!("pagina {i}"), &[]).unwrap();
        }
        let (first, more) = db.search(text, "pagina", None, 3).unwrap();
        assert!(more);
        let (rest, more) = db.search(text, "pagina", Some(first[2].id), 3).unwrap();
        assert_eq!((first.len(), rest.len(), more), (3, 2, false));
    }

    #[test]
    fn profiles_and_names() {
        let db = Db::memory().unwrap();
        db.create_token("Ana", "h1", "0001", "gustavo").unwrap();
        assert!(db.name_taken("ana").unwrap(), "sem diferenciar maiúsculas");
        assert!(!db.name_taken("bia").unwrap());
        db.set_display("Ana", Some("Aninha")).unwrap();
        db.set_powers("Ana", 5).unwrap();
        assert_eq!(db.set_avatar("Ana", Some(("perfis/a.jpg", 10))).unwrap(), None);
        assert_eq!(db.set_avatar("Ana", Some(("perfis/b.jpg", 11))).unwrap().as_deref(), Some("perfis/a.jpg"));
        let p = db.profiles().unwrap().remove("Ana").unwrap();
        assert_eq!(p, ProfileRow { display: Some("Aninha".into()), avatar: Some("perfis/b.jpg".into()), avatar_at: Some(11), powers: 5 });
        assert_eq!(db.tokens_created_by("gustavo").unwrap().len(), 1);
        assert_eq!(db.delete_profile("Ana").unwrap().as_deref(), Some("perfis/b.jpg"));
        assert!(db.profiles().unwrap().is_empty());
    }
}
