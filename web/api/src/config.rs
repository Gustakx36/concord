//! Configuração lida do ambiente (`/etc/concord/concord.env` no servidor).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Settings {
    /// token fixo → nome (admins)
    pub admin_tokens: HashMap<String, String>,
    /// disco LOCAL: SQLite, uploads em andamento, fila do storagebox
    pub data_dir: PathBuf,
    /// storagebox: anexos, registro permanente das mensagens, backups
    pub storage_dir: PathBuf,
    /// pasta com as versões do app desktop (concord1.0.0.exe / .zip)
    pub releases_dir: PathBuf,
    pub http_addr: SocketAddr,
    /// porta da mídia (UDP e TCP)
    pub media_port: u16,
    /// IP público anunciado aos clientes para a mídia
    pub public_ip: IpAddr,
    /// endereço público do site (para o install.ps1)
    pub public_url: String,
    pub max_upload: u64,
    /// hora (UTC) do backup diário do banco
    pub backup_hour: u32,
}

fn env(name: &str) -> Option<String> {
    std::env::var(format!("CONCORD_{name}")).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// "nome:token,nome:token" → token → nome
pub fn parse_tokens(raw: &str) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, token) = item.split_once(':').ok_or_else(|| format!("token sem nome: use nome:token ({item:.4}…)"))?;
        let (name, token) = (name.trim(), token.trim());
        if name.is_empty() || token.len() < 16 {
            return Err(format!("token de '{name}' inválido (mínimo 16 caracteres)"));
        }
        out.insert(token.to_string(), name.to_string());
    }
    Ok(out)
}

impl Settings {
    pub fn from_env() -> Result<Self, String> {
        let admin_tokens = parse_tokens(&env("ADMIN_TOKENS").unwrap_or_default())?;
        if admin_tokens.is_empty() {
            return Err("defina CONCORD_ADMIN_TOKENS=nome:token".into());
        }
        let media_port = env("MEDIA_PORT").map(|p| p.parse().map_err(|_| "CONCORD_MEDIA_PORT inválida")).transpose()?.unwrap_or(7880);
        let public_ip = match env("PUBLIC_IP") {
            Some(ip) => ip.parse().map_err(|_| format!("CONCORD_PUBLIC_IP inválido: {ip}"))?,
            None => detect_local_ip(),
        };
        let http_addr = env("HTTP_ADDR").unwrap_or_else(|| "0.0.0.0:8720".into());
        Ok(Settings {
            admin_tokens,
            data_dir: env("DATA_DIR").unwrap_or_else(|| "/var/lib/concord".into()).into(),
            storage_dir: env("STORAGE_DIR").unwrap_or_else(|| "/mnt/storagebox/Concord".into()).into(),
            releases_dir: env("RELEASES_DIR").unwrap_or_else(|| "/mnt/appliance".into()).into(),
            http_addr: http_addr.parse().map_err(|_| format!("CONCORD_HTTP_ADDR inválido: {http_addr}"))?,
            media_port,
            public_ip,
            public_url: env("PUBLIC_URL").unwrap_or_else(|| "https://concord.cutwise.site".into()).trim_end_matches('/').to_string(),
            max_upload: env("MAX_UPLOAD_MB").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1024) * 1024 * 1024,
            backup_hour: env("BACKUP_HOUR").and_then(|v| v.parse().ok()).filter(|h| *h < 24).unwrap_or(4),
        })
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("concord.db")
    }
    pub fn staging_dir(&self) -> PathBuf {
        self.data_dir.join("staging")
    }
    /// Só existe com o storagebox montado: sem ele a pasta vazia do ponto de montagem
    /// não tem este arquivo, e nada é gravado (evita encher o SSD do servidor).
    pub fn storage_marker(&self) -> PathBuf {
        self.storage_dir.join(".concord-storage")
    }
    pub fn storage_online(&self) -> bool {
        self.storage_marker().is_file()
    }
}

/// Sem CONCORD_PUBLIC_IP (desenvolvimento): o IP da placa de rede que sai para a internet.
/// Navegadores recusam 127.0.0.1 como candidato WebRTC, por isso não serve.
fn detect_local_ip() -> IpAddr {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .map(|a| a.ip())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let t = parse_tokens("gustavo:0123456789abcdef0123, ana:fedcba9876543210ffff").unwrap();
        assert_eq!(t.get("0123456789abcdef0123").map(String::as_str), Some("gustavo"));
        assert_eq!(t.len(), 2);
        assert!(parse_tokens("semnome").is_err());
        assert!(parse_tokens("x:curto").is_err());
    }
}
