//! Qualidades da tela, iguais às da web: só 720p e 1080p, sempre a 30 fps.
//!
//! Bitrate (o que acaba com o pixelado): começa em 80% do máximo, nunca desce de 50% e nunca
//! passa do máximo. Em 1080p: começa em 3,6 Mbps, piso de 2,25 Mbps, teto de 4,5 Mbps.

pub struct Preset {
    /// o que aparece na tela
    pub id: &'static str,
    /// o nome que vai para o servidor (e fica salvo nas preferências)
    pub wire: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// bitrate máximo (bit/s)
    pub max: u32,
}

impl Preset {
    /// bitrate com que a tela começa (80% do máximo)
    pub fn start(&self) -> u32 {
        self.max / 10 * 8
    }

    /// abaixo disto o controle de banda nunca desce (50% do máximo)
    pub fn floor(&self) -> u32 {
        self.max / 2
    }
}

pub const PRESETS: [Preset; 2] = [
    Preset { id: "720p", wire: "720p30", width: 1280, height: 720, fps: 30, max: 2_500_000 },
    Preset { id: "1080p", wire: "1080p30", width: 1920, height: 1080, fps: 30, max: 4_500_000 },
];

/// Aceita o nome do servidor ("720p30"), o rótulo ("720p") e o antigo "1080p60" (vira 1080p30).
pub fn preset(id: &str) -> &'static Preset {
    if id.starts_with("720") {
        &PRESETS[0]
    } else {
        &PRESETS[1]
    }
}

/// Como mostrar a qualidade da tela de alguém. "1080p60" só vem de app antigo.
pub fn label(wire: &str) -> &'static str {
    if wire == "1080p60" {
        "1080p · 60 fps"
    } else {
        preset(wire).id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_bitrates() {
        assert_eq!(preset("720p").wire, "720p30");
        assert_eq!(preset("1080p60").wire, "1080p30", "preferência antiga migra para 1080p30");
        assert_eq!(preset("1080p30").fps, 30);
        assert_eq!(label("1080p60"), "1080p · 60 fps");
        assert_eq!(label("720p30"), "720p");
        let p = preset("1080p");
        assert_eq!((p.start(), p.floor(), p.max), (3_600_000, 2_250_000, 4_500_000));
        let p = preset("720p");
        assert_eq!((p.start(), p.floor(), p.max), (2_000_000, 1_250_000, 2_500_000));
        assert!(PRESETS.iter().all(|p| concord_shared::screen_preset(p.wire) == Some((p.width, p.height, p.fps, p.max))), "igual ao que o servidor conhece");
    }
}
