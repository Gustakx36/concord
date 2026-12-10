//! Sessões conectadas (WebSocket), cache de permissões e avisos em tempo real.
//!
//! Cada aviso é serializado uma vez e entregue só a quem tem permissão de ver o canal.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use concord_shared::{perm, power, Activity, Channel, ChannelKind, Me, Person, Rule, ServerMsg, VoiceChannelState, VoiceMember};
use tokio::sync::mpsc;

use crate::auth::Identity;
use crate::db::{ChannelRow, Db, ProfileRow};

#[derive(Clone, Debug)]
pub enum Outbound {
    Text(Arc<str>),
    Close,
}

pub struct SessionHandle {
    pub name: String,
    pub admin: bool,
    pub token_id: Option<i64>,
    pub tx: mpsc::UnboundedSender<Outbound>,
    /// o que o app desta sessão disse que a pessoa está jogando (com a ordem do aviso)
    pub activity: Option<(u64, Activity)>,
}

#[derive(Default, Clone)]
pub struct PermCache {
    pub channels: Vec<ChannelRow>,
    pub rules: HashMap<i64, Vec<Rule>>,
}

impl PermCache {
    pub fn load(db: &Db) -> crate::db::Result<PermCache> {
        let mut rules: HashMap<i64, Vec<Rule>> = HashMap::new();
        for (ch, r) in db.list_rules()? {
            rules.entry(ch).or_default().push(r);
        }
        Ok(PermCache { channels: db.list_channels()?, rules })
    }

    pub fn channel(&self, id: i64) -> Option<&ChannelRow> {
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn effective(&self, name: &str, admin: bool, channel: i64) -> u32 {
        let Some(ch) = self.channel(channel) else { return 0 };
        let rule = self.rules.get(&channel).and_then(|rs| rs.iter().find(|r| r.person == name)).map(|r| (r.allow, r.deny));
        perm::effective(admin, ch.everyone, rule)
    }

    pub fn can(&self, name: &str, admin: bool, channel: i64, bit: u32) -> bool {
        perm::has(self.effective(name, admin, channel), bit)
    }

    /// A lista de canais como a pessoa vê (só os com VIEW). O admin recebe também as regras.
    pub fn channels_for(&self, name: &str, admin: bool) -> Vec<Channel> {
        self.channels
            .iter()
            .filter_map(|c| {
                let perms = self.effective(name, admin, c.id);
                (perms != 0).then(|| Channel {
                    id: c.id,
                    kind: c.kind,
                    name: c.name.clone(),
                    position: c.position,
                    perms,
                    everyone: admin.then_some(c.everyone),
                    rules: admin.then(|| self.rules.get(&c.id).cloned().unwrap_or_default()),
                    created_by: c.created_by.clone(),
                })
            })
            .collect()
    }
}

pub struct Hub {
    sessions: Mutex<HashMap<u64, SessionHandle>>,
    perms: RwLock<PermCache>,
    profiles: RwLock<HashMap<String, ProfileRow>>,
    voice: RwLock<BTreeMap<i64, Vec<VoiceMember>>>,
    next_id: AtomicU64,
}

fn encode(msg: &ServerMsg) -> Arc<str> {
    serde_json::to_string(msg).unwrap_or_default().into()
}

impl Hub {
    pub fn new(perms: PermCache, profiles: HashMap<String, ProfileRow>) -> Arc<Hub> {
        Arc::new(Hub {
            sessions: Mutex::default(),
            perms: RwLock::new(perms),
            profiles: RwLock::new(profiles),
            voice: RwLock::default(),
            next_id: AtomicU64::new(1),
        })
    }

    pub fn reload_profiles(&self, db: &Db) -> crate::db::Result<()> {
        let fresh = db.profiles()?;
        *self.profiles.write().unwrap_or_else(|e| e.into_inner()) = fresh;
        Ok(())
    }

    pub fn profile(&self, name: &str) -> ProfileRow {
        self.profiles.read().unwrap_or_else(|e| e.into_inner()).get(name).cloned().unwrap_or_default()
    }

    /// Poderes valendo agora (o admin tem todos).
    pub fn powers(&self, name: &str, admin: bool) -> u32 {
        if admin {
            power::ALL
        } else {
            self.profile(name).powers & power::ALL
        }
    }

    pub fn can_power(&self, name: &str, admin: bool, bit: u32) -> bool {
        power::has(self.powers(name, admin), bit)
    }

    pub fn me_of(&self, identity: &Identity) -> Me {
        Me { name: identity.name.clone(), admin: identity.admin, powers: self.powers(&identity.name, identity.admin) }
    }

    /// Avisa cada sessão da pessoa dos próprios dados (poderes mudaram).
    pub fn send_me(&self, name: &str) {
        for h in self.sessions.lock().unwrap().values().filter(|h| h.name == name) {
            let me = Me { name: h.name.clone(), admin: h.admin, powers: self.powers(&h.name, h.admin) };
            let _ = h.tx.send(Outbound::Text(encode(&ServerMsg::Me { me })));
        }
    }

    /// O jogo da pessoa: o do aviso mais recente entre as sessões dela.
    fn activity_in(sessions: &HashMap<u64, SessionHandle>, name: &str) -> Option<Activity> {
        sessions.values().filter(|h| h.name == name).filter_map(|h| h.activity.as_ref()).max_by_key(|(seq, _)| *seq).map(|(_, a)| a.clone())
    }

    /// Guarda o jogo que a sessão avisou. Devolve o novo jogo da pessoa se mudou.
    pub fn set_activity(&self, session: u64, activity: Option<Activity>) -> Option<(String, Option<Activity>)> {
        let mut s = self.sessions.lock().unwrap();
        let name = s.get(&session)?.name.clone();
        let before = Self::activity_in(&s, &name);
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        s.get_mut(&session)?.activity = activity.map(|a| (seq, a));
        let after = Self::activity_in(&s, &name);
        (before != after).then_some((name, after))
    }

    /// Todas as pessoas conhecidas: admins do .env + nomes com acesso ativo, com perfil,
    /// presença e jogo.
    pub fn people(&self, db: &Db, admins: &[String]) -> Vec<Person> {
        let mut names: Vec<String> = admins.to_vec();
        if let Ok(tokens) = db.list_tokens() {
            names.extend(tokens.into_iter().map(|t| t.name));
        }
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        let sessions = self.sessions.lock().unwrap();
        let profiles = self.profiles.read().unwrap_or_else(|e| e.into_inner());
        names
            .into_iter()
            .map(|name| {
                let p = profiles.get(&name);
                Person {
                    online: sessions.values().any(|h| h.name == name),
                    admin: admins.contains(&name),
                    display: p.and_then(|p| p.display.clone()),
                    avatar: p.and_then(|p| p.avatar.as_ref().and(p.avatar_at)),
                    activity: Self::activity_in(&sessions, &name),
                    name,
                }
            })
            .collect()
    }

    pub fn perms(&self) -> std::sync::RwLockReadGuard<'_, PermCache> {
        self.perms.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn reload_perms(&self, db: &Db) -> crate::db::Result<()> {
        let fresh = PermCache::load(db)?;
        *self.perms.write().unwrap_or_else(|e| e.into_inner()) = fresh;
        Ok(())
    }

    /// Registra a sessão. Devolve (id, é a primeira sessão dessa pessoa).
    pub fn register(&self, identity: &Identity, tx: mpsc::UnboundedSender<Outbound>) -> (u64, bool) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut s = self.sessions.lock().unwrap();
        let first = !s.values().any(|h| h.name == identity.name);
        s.insert(id, SessionHandle { name: identity.name.clone(), admin: identity.admin, token_id: identity.token_id, tx, activity: None });
        (id, first)
    }

    /// Tira a sessão. Devolve (nome, era a última sessão dessa pessoa, o jogo dela mudou
    /// para este valor).
    pub fn unregister(&self, id: u64) -> Option<(String, bool, Option<Option<Activity>>)> {
        let mut s = self.sessions.lock().unwrap();
        let before = Self::activity_in(&s, &s.get(&id)?.name.clone());
        let h = s.remove(&id)?;
        let last = !s.values().any(|o| o.name == h.name);
        let after = Self::activity_in(&s, &h.name);
        let changed = (before != after).then_some(after);
        Some((h.name, last, changed))
    }

    pub fn send_to(&self, session: u64, msg: &ServerMsg) {
        if let Some(h) = self.sessions.lock().unwrap().get(&session) {
            let _ = h.tx.send(Outbound::Text(encode(msg)));
        }
    }

    pub fn broadcast_all(&self, msg: &ServerMsg) {
        let text = encode(msg);
        for h in self.sessions.lock().unwrap().values() {
            let _ = h.tx.send(Outbound::Text(text.clone()));
        }
    }

    /// Para quem tem VIEW no canal.
    pub fn broadcast_channel(&self, channel: i64, msg: &ServerMsg) {
        let text = encode(msg);
        let perms = self.perms();
        for h in self.sessions.lock().unwrap().values() {
            if perms.can(&h.name, h.admin, channel, perm::VIEW) {
                let _ = h.tx.send(Outbound::Text(text.clone()));
            }
        }
    }

    /// Cada sessão recebe a própria lista de canais (permissões mudam o que cada um vê).
    pub fn send_channels(&self) {
        let perms = self.perms();
        for h in self.sessions.lock().unwrap().values() {
            let msg = ServerMsg::Channels { channels: perms.channels_for(&h.name, h.admin) };
            let _ = h.tx.send(Outbound::Text(encode(&msg)));
        }
        drop(perms);
        // quem perdeu VIEW de um canal de voz deixa de ver quem está nele; quem ganhou passa a ver
        let voice: Vec<(i64, Vec<VoiceMember>)> = self.voice.read().unwrap().iter().map(|(k, v)| (*k, v.clone())).collect();
        let perms = self.perms();
        for h in self.sessions.lock().unwrap().values() {
            for (channel, members) in &voice {
                let members = if perms.can(&h.name, h.admin, *channel, perm::VIEW) { members.clone() } else { vec![] };
                let _ = h.tx.send(Outbound::Text(encode(&ServerMsg::Voice { channel: *channel, members })));
            }
        }
    }

    /// Fecha todas as sessões de uma pessoa (chave revogada / pessoa apagada).
    pub fn close_person(&self, name: &str) {
        let text = encode(&ServerMsg::Revoked);
        for h in self.sessions.lock().unwrap().values().filter(|h| h.name == name) {
            let _ = h.tx.send(Outbound::Text(text.clone()));
            let _ = h.tx.send(Outbound::Close);
        }
    }

    pub fn close_token(&self, token_id: i64) {
        let text = encode(&ServerMsg::Revoked);
        for h in self.sessions.lock().unwrap().values().filter(|h| h.token_id == Some(token_id)) {
            let _ = h.tx.send(Outbound::Text(text.clone()));
            let _ = h.tx.send(Outbound::Close);
        }
    }

    // ── estado da voz (o mediador atualiza, o Ready lê) ────────────────────────

    pub fn set_voice(&self, channel: i64, members: Vec<VoiceMember>) {
        {
            let mut v = self.voice.write().unwrap();
            if members.is_empty() {
                v.remove(&channel);
            } else {
                v.insert(channel, members.clone());
            }
        }
        self.broadcast_channel(channel, &ServerMsg::Voice { channel, members });
    }

    pub fn voice_for(&self, name: &str, admin: bool) -> Vec<VoiceChannelState> {
        let perms = self.perms();
        self.voice
            .read()
            .unwrap()
            .iter()
            .filter(|(ch, _)| perms.can(name, admin, **ch, perm::VIEW))
            .map(|(ch, m)| VoiceChannelState { channel: *ch, members: m.clone() })
            .collect()
    }

    pub fn is_voice_channel(&self, channel: i64) -> bool {
        self.perms().channel(channel).is_some_and(|c| c.kind == ChannelKind::Voice)
    }
}
