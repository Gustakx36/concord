//! Sons curtos da interface, sintetizados na hora (sem arquivos), com o mesmo timbre da web
//! (web/view/src/sounds.ts): entrar/sair da voz, alguém entrar/sair, tela abrir/fechar,
//! alguém assistir a minha tela ou a mesma que eu, mutar/desmutar, desligar/ligar o som.
//!
//! Dentro da chamada o som entra no mixer (passa pelo cancelamento de eco, então não vaza
//! pelo microfone para os outros); fora dela abre a saída de áudio só durante o som.

use std::time::Duration;

use concord_shared::VoiceMember;
use cpal::traits::{DeviceTrait, StreamTrait};

use super::opus::RATE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Join,
    Leave,
    ScreenOn,
    ScreenOff,
    /// alguém começou a assistir a minha tela
    Viewer,
    /// alguém começou a assistir a mesma tela que eu
    CoViewer,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

/// volume geral dos sons (o mesmo da web), multiplicado pelo volume geral do app
const VOLUME: f32 = 0.18;

/// notas (Hz, início em s, duração em s) e o volume relativo de cada som
fn notes(s: Sound) -> (&'static [(f32, f32, f32)], f32) {
    match s {
        Sound::Join => (&[(587.33, 0.0, 0.14), (880.0, 0.09, 0.22)], 1.0),
        Sound::Leave => (&[(880.0, 0.0, 0.14), (587.33, 0.09, 0.22)], 1.0),
        Sound::ScreenOn => (&[(659.25, 0.0, 0.1), (987.77, 0.06, 0.1), (1318.5, 0.12, 0.2)], 1.0),
        Sound::ScreenOff => (&[(1318.5, 0.0, 0.1), (987.77, 0.06, 0.1), (659.25, 0.12, 0.2)], 1.0),
        Sound::Viewer => (&[(783.99, 0.0, 0.12), (1174.66, 0.08, 0.24)], 1.0),
        Sound::CoViewer => (&[(783.99, 0.0, 0.12), (1174.66, 0.08, 0.24)], 0.55),
        Sound::Mute => (&[(698.46, 0.0, 0.08), (523.25, 0.06, 0.16)], 0.9),
        Sound::Unmute => (&[(523.25, 0.0, 0.08), (698.46, 0.06, 0.16)], 0.9),
        Sound::Deafen => (&[(440.0, 0.0, 0.1), (293.66, 0.08, 0.2)], 1.0),
        Sound::Undeafen => (&[(293.66, 0.0, 0.1), (440.0, 0.08, 0.2)], 1.0),
    }
}

/// Estéreo intercalado, 48 kHz, já com o volume do som (sem o volume geral do app).
pub fn render(s: Sound) -> Vec<f32> {
    let (list, vol) = notes(s);
    let rate = RATE as f32;
    let lead = 0.01;
    let len = list.iter().map(|&(_, start, dur)| start + dur).fold(0.0, f32::max) + lead + 0.03;
    let mut mono = vec![0.0f32; (len * rate) as usize];
    // ataque rápido (12 ms) e queda exponencial até 0,001: "plim", sem estalo
    let attack = 0.012;
    for &(freq, start, dur) in list {
        let first = ((lead + start) * rate) as usize;
        let count = (dur * rate) as usize;
        for i in 0..count {
            let Some(out) = mono.get_mut(first + i) else { break };
            let t = i as f32 / rate;
            let env = if t < attack { t / attack } else { 0.001f32.powf((t - attack) / (dur - attack)) };
            *out += (std::f32::consts::TAU * freq * t).sin() * env;
        }
    }
    mono.iter().flat_map(|&x| [x * VOLUME * vol; 2]).collect()
}

/// Qual som tocar quando chega a lista nova de quem está no meu canal de voz (um só, mesmo
/// que várias coisas tenham mudado). `prev` = None: ainda não tinha a lista desde que entrei.
/// `watching` = de quem eu estou assistindo a tela.
pub fn roster_sound(me: &str, prev: Option<&[VoiceMember]>, next: &[VoiceMember], watching: &[String]) -> Option<Sound> {
    let Some(prev) = prev else {
        // a primeira lista em que eu apareço: acabei de entrar
        return next.iter().any(|m| m.name == me).then_some(Sound::Join);
    };
    let before = |name: &str| prev.iter().find(|m| m.name == name);
    if next.iter().any(|m| before(&m.name).is_none()) {
        return Some(Sound::Join);
    }
    if prev.iter().any(|m| !next.iter().any(|n| n.name == m.name)) {
        return Some(Sound::Leave);
    }
    if next.iter().any(|m| m.screen.is_some() && before(&m.name).is_some_and(|b| b.screen.is_none())) {
        return Some(Sound::ScreenOn);
    }
    if next.iter().any(|m| m.screen.is_none() && before(&m.name).is_some_and(|b| b.screen.is_some())) {
        return Some(Sound::ScreenOff);
    }
    // alguém (não eu) passou a assistir `user` agora
    let started = |user: &str| {
        next.iter().any(|m| m.name != me && m.watching.iter().any(|w| w == user) && before(&m.name).is_some_and(|b| !b.watching.iter().any(|w| w == user)))
    };
    let sharing = next.iter().any(|m| m.name == me && m.screen.is_some());
    if sharing && started(me) {
        return Some(Sound::Viewer);
    }
    if watching.iter().any(|u| u != me && started(u)) {
        return Some(Sound::CoViewer);
    }
    None
}

/// Som de mutar/desmutar ou desligar/ligar o som, pelo estado antes e depois do clique.
pub fn toggle_sound(before: (bool, bool), after: (bool, bool)) -> Option<Sound> {
    let ((m0, d0), (m1, d1)) = (before, after);
    if d0 != d1 {
        Some(if d1 { Sound::Deafen } else { Sound::Undeafen })
    } else if m0 != m1 {
        Some(if m1 { Sound::Mute } else { Sound::Unmute })
    } else {
        None
    }
}

/// Fora da chamada (sem o áudio aberto): abre a saída escolhida só durante o som.
pub fn play_alone(out_id: &str, samples: Vec<f32>, gain: f32) {
    let id = out_id.to_string();
    let _ = std::thread::Builder::new().name("som".into()).spawn(move || {
        let Some(device) = super::audio::find_device(false, &id) else { return };
        let Ok(def) = device.default_output_config() else { return };
        let channels = def.channels().clamp(1, 8) as usize;
        let config = cpal::StreamConfig { channels: channels as u16, sample_rate: RATE, buffer_size: cpal::BufferSize::Default };
        let duration = Duration::from_secs_f32(samples.len() as f32 / 2.0 / RATE as f32);
        let mut pos = 0usize;
        let stream = device.build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _| {
                data.fill(0.0);
                for frame in data.chunks_mut(channels) {
                    let (l, r) = (samples.get(pos).copied().unwrap_or(0.0), samples.get(pos + 1).copied().unwrap_or(0.0));
                    pos += 2;
                    if channels == 1 {
                        frame[0] = (l + r) * 0.5 * gain;
                    } else {
                        frame[0] = l * gain;
                        frame[1] = r * gain;
                    }
                }
            },
            |e| eprintln!("som: {e}"),
            None,
        );
        let Ok(stream) = stream else { return };
        if stream.play().is_ok() {
            std::thread::sleep(duration + Duration::from_millis(150));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use concord_shared::ScreenInfo;

    fn m(name: &str) -> VoiceMember {
        VoiceMember { name: name.into(), muted: false, deafened: false, server_muted: false, can_speak: true, screen: None, screen_blocked: false, watching: vec![] }
    }
    fn tela(mut v: VoiceMember) -> VoiceMember {
        v.screen = Some(ScreenInfo { quality: "1080p30".into(), audio: false });
        v
    }
    fn vendo(mut v: VoiceMember, quem: &str) -> VoiceMember {
        v.watching.push(quem.into());
        v
    }

    #[test]
    fn entrar_e_sair() {
        // lista antes de eu aparecer nela: nada; a primeira com o meu nome: entrei
        assert_eq!(roster_sound("eu", None, &[m("ana")], &[]), None);
        assert_eq!(roster_sound("eu", None, &[m("ana"), m("eu")], &[]), Some(Sound::Join));
        let antes = [m("ana"), m("eu")];
        assert_eq!(roster_sound("eu", Some(&antes), &[m("ana"), m("eu"), m("bia")], &[]), Some(Sound::Join));
        assert_eq!(roster_sound("eu", Some(&antes), &[m("eu")], &[]), Some(Sound::Leave));
        assert_eq!(roster_sound("eu", Some(&antes), &antes, &[]), None);
    }

    #[test]
    fn tela_abrir_e_fechar() {
        let antes = [m("ana"), m("eu")];
        let depois = [tela(m("ana")), m("eu")];
        assert_eq!(roster_sound("eu", Some(&antes), &depois, &[]), Some(Sound::ScreenOn));
        assert_eq!(roster_sound("eu", Some(&depois), &antes, &[]), Some(Sound::ScreenOff));
    }

    #[test]
    fn alguem_assistindo_a_minha_tela() {
        let antes = [m("ana"), tela(m("eu"))];
        let depois = [vendo(m("ana"), "eu"), tela(m("eu"))];
        assert_eq!(roster_sound("eu", Some(&antes), &depois, &[]), Some(Sound::Viewer));
        // parar de assistir não toca nada
        assert_eq!(roster_sound("eu", Some(&depois), &antes, &[]), None);
        // sem eu estar compartilhando, não é "a minha tela"
        assert_eq!(roster_sound("eu", Some(&[m("ana"), m("eu")]), &[vendo(m("ana"), "eu"), m("eu")], &[]), None);
    }

    #[test]
    fn alguem_assistindo_a_mesma_tela() {
        let antes = [tela(m("ana")), m("bia"), vendo(m("eu"), "ana")];
        let depois = [tela(m("ana")), vendo(m("bia"), "ana"), vendo(m("eu"), "ana")];
        let eu_vejo = ["ana".to_string()];
        assert_eq!(roster_sound("eu", Some(&antes), &depois, &eu_vejo), Some(Sound::CoViewer));
        // eu não estou vendo a da ana: nada
        assert_eq!(roster_sound("eu", Some(&antes), &depois, &[]), None);
        // eu mesmo começar a assistir não toca
        let antes2 = [tela(m("ana")), m("eu")];
        let depois2 = [tela(m("ana")), vendo(m("eu"), "ana")];
        assert_eq!(roster_sound("eu", Some(&antes2), &depois2, &eu_vejo), None);
    }

    #[test]
    fn mutar_e_desligar() {
        assert_eq!(toggle_sound((false, false), (true, false)), Some(Sound::Mute));
        assert_eq!(toggle_sound((true, false), (false, false)), Some(Sound::Unmute));
        assert_eq!(toggle_sound((false, false), (true, true)), Some(Sound::Deafen));
        assert_eq!(toggle_sound((true, true), (false, false)), Some(Sound::Undeafen));
        // desmutar com o som desligado também liga o som: toca o de ligar o som
        assert_eq!(toggle_sound((true, true), (false, false)), Some(Sound::Undeafen));
    }

    #[test]
    fn sons_sem_estourar() {
        for s in [Sound::Join, Sound::Leave, Sound::ScreenOn, Sound::ScreenOff, Sound::Viewer, Sound::CoViewer, Sound::Mute, Sound::Unmute, Sound::Deafen, Sound::Undeafen] {
            let v = render(s);
            let peak = v.iter().fold(0.0f32, |a, x| a.max(x.abs()));
            assert!(v.len() > 1000 && v.len() % 2 == 0, "{s:?}");
            assert!(peak > 0.05 && peak < 0.5, "{s:?}: pico {peak}");
        }
    }
}
