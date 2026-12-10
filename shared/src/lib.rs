//! Protocolo do Concord: o que trafega entre o servidor e os clientes (web e desktop).
//!
//! - REST em `/api/*` (JSON) para tudo que muda estado: mensagens, anexos, canais, acessos.
//! - WebSocket em `/api/ws` para os avisos do servidor (mensagens novas, presença, voz) e
//!   para a sinalização da chamada (o servidor sempre faz a oferta SDP, o cliente só responde).
//! - Mídia (voz e tela) por WebRTC, direto no binário: UDP 7880 e, se a rede bloquear UDP, TCP 7880.
//!
//! O cliente web tem os mesmos tipos em `web/src/types.ts`.

use serde::{Deserialize, Serialize};

/// Permissões por canal (bits). O admin tem todas em todos os canais.
///
/// A permissão efetiva de uma pessoa num canal é: o que o canal libera para **todos**,
/// tirando o que a regra da pessoa **nega** e somando o que a regra dela **permite**.
/// Sem `VIEW` a pessoa não vê o canal e nenhuma outra permissão vale.
pub mod perm {
    /// ver o canal, ler o histórico, ver quem está na voz
    pub const VIEW: u32 = 1 << 0;
    /// mandar mensagem
    pub const SEND: u32 = 1 << 1;
    /// enviar imagem, vídeo ou arquivo
    pub const ATTACH: u32 = 1 << 2;
    /// entrar no canal de voz
    pub const CONNECT: u32 = 1 << 3;
    /// falar no canal de voz
    pub const SPEAK: u32 = 1 << 4;
    /// compartilhar a tela no canal de voz
    pub const SCREEN: u32 = 1 << 5;
    /// apagar mensagens dos outros; silenciar para todos e desconectar pessoas da voz
    pub const MODERATE: u32 = 1 << 6;

    pub const ALL: u32 = VIEW | SEND | ATTACH | CONNECT | SPEAK | SCREEN | MODERATE;
    /// canal novo: todo mundo vê, escreve, envia arquivos, entra, fala e compartilha tela
    pub const DEFAULT: u32 = VIEW | SEND | ATTACH | CONNECT | SPEAK | SCREEN;

    /// Nome de cada bit, na ordem em que as telas mostram.
    pub const NAMES: [(u32, &str); 7] = [
        (VIEW, "Ver o canal"),
        (SEND, "Mandar mensagens"),
        (ATTACH, "Enviar arquivos"),
        (CONNECT, "Entrar na voz"),
        (SPEAK, "Falar"),
        (SCREEN, "Compartilhar tela"),
        (MODERATE, "Moderar"),
    ];

    pub fn effective(admin: bool, everyone: u32, rule: Option<(u32, u32)>) -> u32 {
        if admin {
            return ALL;
        }
        let mut p = everyone & ALL;
        if let Some((allow, deny)) = rule {
            p = (p & !deny) | (allow & ALL);
        }
        if p & VIEW == 0 {
            0
        } else {
            p
        }
    }

    pub fn has(perms: u32, bit: u32) -> bool {
        perms & bit == bit
    }
}

/// Poderes por pessoa, no servidor todo (não por canal). O admin tem todos; os outros só os
/// que o admin liberar no painel de Acessos (padrão: nenhum).
pub mod power {
    /// criar canais de texto e de voz (e renomear/apagar os que a própria pessoa criou)
    pub const CHANNELS: u32 = 1 << 0;
    /// mover pessoas entre canais de voz e desconectar da voz
    pub const MOVE: u32 = 1 << 1;
    /// silenciar a voz e bloquear a tela de outras pessoas, para todos
    pub const MUTE: u32 = 1 << 2;
    /// criar acessos (logins) para pessoas novas
    pub const INVITE: u32 = 1 << 3;

    pub const ALL: u32 = CHANNELS | MOVE | MUTE | INVITE;

    /// Nome de cada poder, na ordem em que as telas mostram.
    pub const NAMES: [(u32, &str); 4] = [(CHANNELS, "Criar canais"), (MOVE, "Mover pessoas"), (MUTE, "Silenciar voz e tela"), (INVITE, "Criar logins")];

    pub fn has(powers: u32, bit: u32) -> bool {
        powers & bit == bit
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Me {
    pub name: String,
    pub admin: bool,
    /// poderes (`power::*`); o admin recebe todos
    #[serde(default)]
    pub powers: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Text,
    Voice,
}

/// Regra de uma pessoa num canal: bits permitidos e bits negados (o resto herda de "todos").
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Rule {
    pub person: String,
    pub allow: u32,
    pub deny: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Channel {
    pub id: i64,
    pub kind: ChannelKind,
    pub name: String,
    pub position: i64,
    /// permissões efetivas de quem recebe a lista
    pub perms: u32,
    /// só para o admin: o que vale para todos e as regras por pessoa
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub everyone: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<Rule>>,
    /// quem criou (quem tem o poder de criar canais pode renomear/apagar os próprios)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
}

/// O que a pessoa está jogando (o app do Windows detecta e avisa).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Activity {
    /// nome do jogo
    pub name: String,
    /// quando começou (unix ms)
    pub since: i64,
    /// ícone do jogo: `/api/games/icons/{icon}`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Person {
    /// identificador fixo (o nome do acesso); mensagens, regras e voz usam ele
    pub name: String,
    pub online: bool,
    #[serde(default)]
    pub admin: bool,
    /// nome que a própria pessoa escolheu (None = mostra `name`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// versão da foto de perfil (None = sem foto): `/api/people/{name}/avatar?v={avatar}`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
}

impl Person {
    /// O nome que aparece na tela.
    pub fn shown(&self) -> &str {
        self.display.as_deref().filter(|d| !d.is_empty()).unwrap_or(&self.name)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Image,
    Video,
    File,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Attachment {
    pub id: i64,
    pub kind: AttachmentKind,
    pub name: String,
    pub mime: String,
    pub size: u64,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// existe miniatura (imagem: gerada pelo servidor; vídeo: capa enviada por quem mandou)
    #[serde(default)]
    pub thumb: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Message {
    pub id: i64,
    pub channel: i64,
    pub author: String,
    pub content: String,
    /// unix ms
    pub at: i64,
    #[serde(default)]
    pub edited: Option<i64>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ScreenInfo {
    /// "720p30" | "1080p30" | "1080p60"
    pub quality: String,
    /// a tela vai com o som do computador
    pub audio: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VoiceMember {
    pub name: String,
    /// a própria pessoa mutou o microfone
    pub muted: bool,
    /// a própria pessoa desligou o som
    pub deafened: bool,
    /// um moderador silenciou para todos
    pub server_muted: bool,
    /// tem permissão de falar neste canal
    pub can_speak: bool,
    #[serde(default)]
    pub screen: Option<ScreenInfo>,
    /// um moderador bloqueou a tela da pessoa (não consegue compartilhar)
    #[serde(default)]
    pub screen_blocked: bool,
    /// de quem a pessoa está assistindo a tela (em ordem alfabética)
    #[serde(default)]
    pub watching: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VoiceChannelState {
    pub channel: i64,
    pub members: Vec<VoiceMember>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Unread {
    pub channel: i64,
    /// última mensagem que a pessoa leu (0 = nenhuma)
    pub last_read: i64,
    /// última mensagem do canal (0 = canal vazio)
    pub last_message: i64,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// microfone
    Voice,
    /// vídeo da tela
    Screen,
    /// som do computador junto com a tela
    ScreenAudio,
}

/// Qual m-line da oferta é de quem. `user` igual ao próprio nome = o servidor quer
/// RECEBER essa mídia do cliente (o cliente liga o microfone/tela nela).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrackInfo {
    pub mid: String,
    pub user: String,
    pub kind: TrackKind,
}

/// Servidor → cliente (WebSocket).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerMsg {
    Ready {
        me: Me,
        channels: Vec<Channel>,
        people: Vec<Person>,
        voice: Vec<VoiceChannelState>,
        unread: Vec<Unread>,
        /// versão do servidor
        version: String,
    },
    Channels {
        channels: Vec<Channel>,
    },
    People {
        people: Vec<Person>,
    },
    /// os próprios dados mudaram (poderes dados/tirados pelo admin)
    Me {
        me: Me,
    },
    /// o que a pessoa está jogando mudou (None = parou)
    Activity {
        name: String,
        #[serde(default)]
        activity: Option<Activity>,
    },
    Presence {
        name: String,
        online: bool,
    },
    MessageCreate {
        message: Message,
    },
    MessageUpdate {
        message: Message,
    },
    MessageDelete {
        channel: i64,
        id: i64,
    },
    /// quem está num canal de voz (lista completa a cada mudança)
    Voice {
        channel: i64,
        members: Vec<VoiceMember>,
    },
    /// o servidor aceitou a entrada na voz
    VoiceJoined {
        channel: i64,
    },
    /// a pessoa saiu da voz (pedido dela, moderação, permissão retirada, outro aparelho, falha)
    VoiceLeft {
        #[serde(default)]
        reason: Option<String>,
    },
    /// alguém moveu a pessoa para outro canal de voz: o cliente entra nele (vem logo depois
    /// de um `VoiceLeft` sem motivo; cliente antigo só sai da voz)
    VoiceMove {
        channel: i64,
        /// quem moveu
        by: String,
    },
    /// a tela que a pessoa compartilhava foi parada pelo servidor
    ScreenStopped {
        #[serde(default)]
        reason: Option<String>,
    },
    RtcOffer {
        sdp: String,
        tracks: Vec<TrackInfo>,
    },
    Error {
        code: String,
        message: String,
    },
    /// a chave foi revogada: o cliente volta para a tela de entrar
    Revoked,
    Pong,
}

/// Cliente → servidor (WebSocket).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMsg {
    VoiceJoin {
        channel: i64,
    },
    VoiceLeave,
    RtcAnswer {
        sdp: String,
    },
    VoiceState {
        muted: bool,
        deafened: bool,
    },
    ScreenStart {
        quality: String,
        audio: bool,
    },
    ScreenStop,
    Watch {
        user: String,
    },
    Unwatch {
        user: String,
    },
    /// "mute" | "unmute" | "screen_block" | "screen_unblock" | "disconnect": precisa do poder
    /// (`power::MUTE` / `power::MOVE`) ou de MODERATE no canal de voz da pessoa
    Moderate {
        user: String,
        action: String,
    },
    /// leva a pessoa para outro canal de voz (`power::MOVE` ou MODERATE nos dois canais)
    Move {
        user: String,
        channel: i64,
    },
    /// o que estou jogando (só o app do Windows detecta); None = nada
    Activity {
        #[serde(default)]
        activity: Option<Activity>,
    },
    Ping,
}

/// Qualidades fixas da tela: (largura, altura, fps, bitrate máximo em bit/s).
pub fn screen_preset(quality: &str) -> Option<(u32, u32, u32, u32)> {
    match quality {
        "720p30" => Some((1280, 720, 30, 2_500_000)),
        "1080p30" => Some((1920, 1080, 30, 4_500_000)),
        "1080p60" => Some((1920, 1080, 60, 8_000_000)),
        _ => None,
    }
}

pub const SCREEN_QUALITIES: [&str; 3] = ["720p30", "1080p30", "1080p60"];

/// Resposta de `/api/app/latest`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AppLatest {
    pub version: Option<String>,
    pub file: Option<String>,
    pub download: Option<String>,
}

/// Resposta da busca no canal (`/api/channels/{id}/search`): as mais novas primeiro.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SearchPage {
    pub messages: Vec<Message>,
    /// há resultados mais antigos (pedir de novo com `before` = id do último)
    pub more: bool,
}

/// Erro padrão da API: `{"code": "...", "message": "..."}`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::perm::*;
    use super::*;

    #[test]
    fn effective_permissions() {
        assert_eq!(effective(true, 0, None), ALL);
        assert_eq!(effective(false, DEFAULT, None), DEFAULT);
        // regra nega falar
        assert_eq!(effective(false, DEFAULT, Some((0, SPEAK))), DEFAULT & !SPEAK);
        // canal fechado para todos, aberto para a pessoa
        assert_eq!(effective(false, 0, Some((VIEW | SEND, 0))), VIEW | SEND);
        // sem VIEW nada vale
        assert_eq!(effective(false, DEFAULT, Some((0, VIEW))), 0);
        // permitir vence o negar do "todos"
        assert_eq!(effective(false, VIEW, Some((MODERATE, 0))), VIEW | MODERATE);
    }

    #[test]
    fn messages_roundtrip() {
        let m = ServerMsg::VoiceLeft { reason: Some("x".into()) };
        let s = serde_json::to_string(&m).unwrap();
        assert_eq!(s, r#"{"t":"voice_left","reason":"x"}"#);
        let c: ClientMsg = serde_json::from_str(r#"{"t":"voice_join","channel":3}"#).unwrap();
        assert_eq!(c, ClientMsg::VoiceJoin { channel: 3 });
        let c: ClientMsg = serde_json::from_str(r#"{"t":"voice_leave"}"#).unwrap();
        assert_eq!(c, ClientMsg::VoiceLeave);
        // campos novos são opcionais: o que vem de um servidor/app antigo continua valendo
        let p: Person = serde_json::from_str(r#"{"name":"ana","online":true}"#).unwrap();
        assert_eq!(p.shown(), "ana");
        let me: Me = serde_json::from_str(r#"{"name":"ana","admin":false}"#).unwrap();
        assert_eq!(me.powers, 0);
        let c: ClientMsg = serde_json::from_str(r#"{"t":"activity","activity":null}"#).unwrap();
        assert_eq!(c, ClientMsg::Activity { activity: None });
    }
}
