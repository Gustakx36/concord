//! Foto de perfil e nome escolhido de cada pessoa, para qualquer tela desenhar a pessoa sem
//! precisar receber o estado inteiro. A rede atualiza a lista (`sync`) e as fotos são
//! baixadas uma vez por versão, fora da interface.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, RwLock};

use concord_shared::Person;

use crate::net::Core;

enum Photo {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

/// nome do acesso → (nome escolhido, versão da foto)
type People = HashMap<String, (Option<String>, Option<i64>)>;

#[derive(Default)]
struct Faces {
    people: RwLock<People>,
    photos: Mutex<HashMap<(String, i64), Photo>>,
    core: Mutex<Option<Core>>,
}

static FACES: OnceLock<Faces> = OnceLock::new();

fn faces() -> &'static Faces {
    FACES.get_or_init(Faces::default)
}

/// Liga as fotos à conexão (para baixar com a chave da pessoa).
pub fn init(core: &Core) {
    *faces().core.lock().unwrap() = Some(core.clone());
}

/// Lista de pessoas nova do servidor.
pub fn sync(people: &[Person]) {
    let map = people.iter().map(|p| (p.name.clone(), (p.display.clone().filter(|d| !d.is_empty()), p.avatar))).collect();
    *faces().people.write().unwrap() = map;
}

/// O nome que aparece: o escolhido pela pessoa ou o do acesso.
pub fn shown(name: &str) -> String {
    faces().people.read().unwrap().get(name).and_then(|(d, _)| d.clone()).unwrap_or_else(|| name.to_string())
}

/// Foto da pessoa, se tiver (começa a baixar na primeira vez que alguém pede).
pub fn photo(name: &str) -> Option<egui::TextureId> {
    let f = faces();
    let version = f.people.read().unwrap().get(name).and_then(|(_, v)| *v)?;
    let key = (name.to_string(), version);
    let mut photos = f.photos.lock().unwrap();
    match photos.get(&key) {
        Some(Photo::Ready(t)) => return Some(t.id()),
        Some(_) => return None,
        None => {}
    }
    let core = f.core.lock().unwrap().clone()?;
    photos.insert(key.clone(), Photo::Loading);
    drop(photos);
    let path = format!("/api/people/{}/avatar?v={version}", encode(name));
    let c = core.clone();
    core.spawn(async move {
        let bytes = c.bytes(&path).await.ok();
        let decoded = match bytes {
            Some(b) => tokio::task::spawn_blocking(move || {
                image::load_from_memory(&b).ok().map(|img| {
                    let rgba = img.thumbnail(160, 160).to_rgba8();
                    egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba)
                })
            })
            .await
            .ok()
            .flatten(),
            None => None,
        };
        let state = match decoded {
            Some(img) => Photo::Ready(c.ctx.load_texture(format!("foto-{}-{}", key.0, key.1), img, egui::TextureOptions::LINEAR)),
            None => Photo::Failed,
        };
        faces().photos.lock().unwrap().insert(key, state);
        c.ctx.request_repaint();
    });
    None
}

/// Nome de pessoa num caminho da API.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
