//! Quem é quem: tokens fixos de admin do .env + acessos gerados pelo admin no app.
//!
//! Os acessos gerados ficam no SQLite só como hash SHA-256: a chave aparece uma única
//! vez, na resposta de quem gerou. Revogar tira do cache na hora.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::db::Db;

pub const TOKEN_PREFIX: &str = "cnc_";
const TOUCH_EVERY: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub admin: bool,
    /// None = token fixo do .env
    pub token_id: Option<i64>,
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub fn new_token() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    format!("{TOKEN_PREFIX}{}", hex::encode(bytes))
}

/// comparação em tempo constante
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub struct Auth {
    admin_tokens: HashMap<String, String>,
    db: Arc<Db>,
    cache: Mutex<HashMap<String, Identity>>,
    touched: Mutex<HashMap<i64, Instant>>,
}

impl Auth {
    pub fn new(admin_tokens: HashMap<String, String>, db: Arc<Db>) -> Self {
        Auth { admin_tokens, db, cache: Mutex::default(), touched: Mutex::default() }
    }

    pub fn resolve(&self, token: &str) -> Option<Identity> {
        let token = token.trim();
        if token.is_empty() || token.len() > 200 {
            return None;
        }
        for (known, name) in &self.admin_tokens {
            if same(token, known) {
                return Some(Identity { name: name.clone(), admin: true, token_id: None });
            }
        }
        let digest = hash_token(token);
        let cached = self.cache.lock().unwrap().get(&digest).cloned();
        let identity = match cached {
            Some(i) => i,
            None => {
                let (id, name) = self.db.find_token(&digest).ok()??;
                // um acesso gerado com o mesmo nome de um admin continua sendo admin
                let admin = self.is_admin_name(&name);
                let i = Identity { name, admin, token_id: Some(id) };
                self.cache.lock().unwrap().insert(digest, i.clone());
                i
            }
        };
        if let Some(id) = identity.token_id {
            let mut touched = self.touched.lock().unwrap();
            if touched.get(&id).is_none_or(|t| t.elapsed() > TOUCH_EVERY) {
                touched.insert(id, Instant::now());
                let _ = self.db.touch_token(id);
            }
        }
        Some(identity)
    }

    pub fn is_admin_name(&self, name: &str) -> bool {
        self.admin_tokens.values().any(|n| n == name)
    }

    pub fn admin_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.admin_tokens.values().cloned().collect();
        v.sort();
        v.dedup();
        v
    }

    /// Gera um acesso: devolve (id, chave). A chave só existe nesta resposta.
    pub fn create(&self, name: &str, created_by: &str) -> crate::db::Result<(i64, String)> {
        let token = new_token();
        let id = self.db.create_token(name, &hash_token(&token), &token[token.len() - 4..], created_by)?;
        Ok((id, token))
    }

    pub fn revoke(&self, token_id: i64) -> crate::db::Result<Option<String>> {
        let name = self.db.revoke_token(token_id)?;
        self.cache.lock().unwrap().retain(|_, i| i.token_id != Some(token_id));
        Ok(name)
    }

    pub fn revoke_all(&self, name: &str) -> crate::db::Result<usize> {
        let n = self.db.revoke_tokens_of(name)?;
        self.cache.lock().unwrap().retain(|_, i| i.name != name || i.token_id.is_none());
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_resolve_revoke() {
        let db = Arc::new(Db::memory().unwrap());
        let mut fixed = HashMap::new();
        fixed.insert("admin-token-0123456789".to_string(), "gustavo".to_string());
        let auth = Auth::new(fixed, db);

        let admin = auth.resolve("admin-token-0123456789").unwrap();
        assert!(admin.admin);
        assert_eq!(admin.name, "gustavo");

        let (id, key) = auth.create("ana", "gustavo").unwrap();
        assert!(key.starts_with(TOKEN_PREFIX));
        let ana = auth.resolve(&key).unwrap();
        assert_eq!(ana, Identity { name: "ana".into(), admin: false, token_id: Some(id) });
        assert!(auth.resolve("cnc_errado").is_none());

        assert_eq!(auth.revoke(id).unwrap().as_deref(), Some("ana"));
        assert!(auth.resolve(&key).is_none(), "revogar corta na hora, mesmo com cache");
    }
}
