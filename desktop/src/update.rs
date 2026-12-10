//! Atualização automática pela loja (app.cutwise.site/concord): o app consulta
//! /api/latest?platform=desktop; havendo versão maior, aparece "Atualizar". O .exe novo é
//! baixado PELO PRÓPRIO APP com a chave da loja (por isso não ganha a marca "veio da internet"
//! e o Windows não mostra aviso nenhum), é conferido pelo SHA-256 publicado, troca de lugar com
//! o atual e o app reabre sozinho.

use serde::Deserialize;
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const AFTER_UPDATE: &str = "--after-update";
const STORE: &str = "https://app.cutwise.site/concord";
/// chave de download da loja (arquivo fora do código: desktop/store.key)
const STORE_KEY: &str = include_str!("../store.key");

#[derive(Deserialize, Default)]
pub struct StoreLatest {
    pub version: Option<String>,
    pub sha256: Option<String>,
    pub download: Option<String>,
}

/// Versão mais nova publicada na loja (só versão, hash e endereço: não precisa de chave).
pub async fn latest(http: &reqwest::Client) -> Result<StoreLatest, String> {
    let r = http
        .get(format!("{STORE}/api/latest?platform=desktop"))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("loja respondeu {}", r.status()));
    }
    r.json().await.map_err(|e| e.to_string())
}

/// "1.10.0" > "1.9.3"
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| v.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (mut pa, mut pb) = (parse(a), parse(b));
    let n = pa.len().max(pb.len());
    pa.resize(n, 0);
    pb.resize(n, 0);
    pa > pb
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    exe.with_file_name(name)
}

/// Ao abrir: apaga o .exe antigo da última atualização (e espera o processo antigo sair).
pub fn on_launch() -> bool {
    let after = std::env::args().any(|a| a == AFTER_UPDATE);
    if after {
        std::thread::sleep(Duration::from_millis(1500));
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(sibling(&exe, ".old"));
    }
    after
}

pub async fn install(http: &reqwest::Client, url: &str, sha256: &str, progress: impl Fn(f32)) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (new, part) = (sibling(&exe, ".new"), sibling(&exe, ".new.part"));
    let mut r = http.get(url).header("X-Store-Key", STORE_KEY.trim()).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("servidor respondeu {}", r.status()));
    }
    let total = r.content_length().unwrap_or(0);
    let mut got = 0u64;
    let mut data = Vec::with_capacity(total as usize);
    while let Some(chunk) = r.chunk().await.map_err(|e| e.to_string())? {
        got += chunk.len() as u64;
        data.extend_from_slice(&chunk);
        if total > 0 {
            progress(got as f32 / total as f32);
        }
    }
    // só troca se veio exatamente o arquivo publicado
    let got: String = sha2::Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    if !data.starts_with(b"MZ") || !got.eq_ignore_ascii_case(sha256.trim()) {
        return Err("o arquivo baixado não confere (SHA-256)".into());
    }
    std::fs::write(&part, &data).map_err(|e| e.to_string())?;
    std::fs::rename(&part, &new).map_err(|e| e.to_string())?;
    let old = sibling(&exe, ".old");
    let _ = std::fs::remove_file(&old);
    // o Windows deixa renomear um .exe em uso
    std::fs::rename(&exe, &old).map_err(|e| format!("a pasta do app não aceita escrita: {e}"))?;
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(e.to_string());
    }
    Ok(exe)
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert!(super::newer("1.10.0", "1.9.3"));
        assert!(!super::newer("1.0.0", "1.0.0"));
        assert!(!super::newer("0.9", "1.0.0"));
    }
}
