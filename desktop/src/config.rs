//! Preferências e chave de acesso, em %APPDATA%\Concord\config.json (só o usuário do Windows lê).

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Endereço do servidor. Build de desenvolvimento aceita CONCORD_SERVER (ex.: http://localhost:8720).
pub fn server() -> String {
    if cfg!(debug_assertions) {
        if let Ok(s) = std::env::var("CONCORD_SERVER") {
            return s.trim_end_matches('/').to_string();
        }
    }
    "https://concord.cutwise.site".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Prefs {
    pub key: String,
    pub mic_id: String,
    pub out_id: String,
    /// 0–2 (0–200%)
    pub mic_gain: f32,
    /// 0–2: volume geral de tudo que se ouve
    pub master_gain: f32,
    /// por pessoa, 0–2
    pub voice_volume: HashMap<String, f32>,
    /// som da tela de cada pessoa, 0–2
    pub screen_volume: HashMap<String, f32>,
    /// voz silenciada só para mim
    pub local_mute: HashMap<String, bool>,
    /// "720p30" ou "1080p30" (media::quality; o antigo "1080p60" vira 1080p30)
    pub quality: String,
    pub screen_audio: bool,
    /// mostrar para os outros o jogo aberto
    pub share_game: bool,
    /// lista de pessoas à direita
    pub members: bool,
    /// painel de música (Escutify) à direita, no lugar da lista de pessoas
    pub music: bool,
    /// perfil de entrada: "isolamento", "estudio" ou "personalizado" (vazio = de antes dos
    /// perfis: isolamento, ou personalizado se a supressão de ruído estava desligada)
    pub input_profile: String,
    /// Personalizado: supressão de ruído (WebRTC + RNNoise)
    pub noise_suppression: bool,
    /// Personalizado: cancelamento de eco
    pub echo_cancel: bool,
    /// Personalizado: ganho automático
    pub auto_gain: bool,
    /// Personalizado: portão de voz (fecha o microfone quando não tem voz)
    pub voice_gate: bool,
    /// sons de entrar/sair, tela, assistir, mutar e desligar o som
    pub sounds: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            key: String::new(),
            mic_id: String::new(),
            out_id: String::new(),
            mic_gain: 1.0,
            master_gain: 1.0,
            voice_volume: HashMap::new(),
            screen_volume: HashMap::new(),
            local_mute: HashMap::new(),
            quality: "1080p30".into(),
            screen_audio: true,
            share_game: true,
            members: true,
            music: false,
            input_profile: String::new(),
            noise_suppression: true,
            echo_cancel: true,
            auto_gain: true,
            voice_gate: true,
            sounds: true,
        }
    }
}

pub const PROFILE_ISOLATION: &str = "isolamento";
pub const PROFILE_STUDIO: &str = "estudio";
pub const PROFILE_CUSTOM: &str = "personalizado";

impl Prefs {
    /// Perfil de entrada em uso.
    pub fn input_profile(&self) -> &str {
        match self.input_profile.as_str() {
            PROFILE_ISOLATION | PROFILE_STUDIO | PROFILE_CUSTOM => &self.input_profile,
            _ if self.noise_suppression => PROFILE_ISOLATION,
            _ => PROFILE_CUSTOM,
        }
    }

    /// O que o perfil liga no microfone.
    pub fn mic_fx(&self) -> crate::media::audio::MicFx {
        use crate::media::audio::MicFx;
        match self.input_profile() {
            PROFILE_ISOLATION => MicFx { noise: true, echo: true, gain: true, gate: true, studio: false },
            PROFILE_STUDIO => MicFx { noise: false, echo: false, gain: false, gate: false, studio: true },
            _ => MicFx { noise: self.noise_suppression, echo: self.echo_cancel, gain: self.auto_gain, gate: self.voice_gate, studio: false },
        }
    }
}

pub fn dir() -> PathBuf {
    // testes automáticos usam outra pasta para não mexer na chave salva da pessoa
    if cfg!(debug_assertions) {
        if let Ok(d) = std::env::var("CONCORD_HOME") {
            return PathBuf::from(d);
        }
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Concord")
}

fn path() -> PathBuf {
    dir().join("config.json")
}

pub fn load() -> Prefs {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(p: &Prefs) {
    let _ = std::fs::create_dir_all(dir());
    if let Ok(json) = serde_json::to_vec_pretty(p) {
        let tmp = path().with_extension("tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(tmp, path());
        }
    }
}
