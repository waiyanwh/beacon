//! Token encryption at rest: XChaCha20-Poly1305 with a 32-byte master key kept
//! outside the database (env BEACON_MASTER_KEY as hex, or data/secret.key).
//! AAD binds each ciphertext to its account row and column, so a value copied
//! to another row will not decrypt.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

#[derive(Clone)]
pub struct Crypto {
    cipher: XChaCha20Poly1305,
}

impl Crypto {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let key = match std::env::var("BEACON_MASTER_KEY").ok().filter(|s| !s.trim().is_empty()) {
            Some(hexkey) => hex::decode(hexkey.trim()).context("BEACON_MASTER_KEY must be 64 hex chars")?,
            None => {
                let path = data_dir.join("secret.key");
                if path.exists() {
                    hex::decode(std::fs::read_to_string(&path)?.trim()).context("bad secret.key")?
                } else {
                    let mut k = [0u8; 32];
                    rand::fill(&mut k);
                    std::fs::write(&path, hex::encode(k))?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
                    }
                    tracing::info!("generated new master key at {}", path.display());
                    k.to_vec()
                }
            }
        };
        anyhow::ensure!(key.len() == 32, "master key must be 32 bytes");
        let cipher = XChaCha20Poly1305::new_from_slice(&key).map_err(|_| anyhow!("bad key length"))?;
        Ok(Crypto { cipher })
    }

    pub fn encrypt(&self, aad: &str, plain: &str) -> Result<Vec<u8>> {
        let mut n = [0u8; 24];
        rand::fill(&mut n);
        let nonce = XNonce::try_from(&n[..]).map_err(|_| anyhow!("nonce"))?;
        let ct = self
            .cipher
            .encrypt(&nonce, Payload { msg: plain.as_bytes(), aad: aad.as_bytes() })
            .map_err(|_| anyhow!("encrypt failed"))?;
        let mut out = n.to_vec();
        out.extend_from_slice(&ct);
        Ok(out)
    }

    pub fn decrypt(&self, aad: &str, blob: &[u8]) -> Result<String> {
        anyhow::ensure!(blob.len() > 24, "ciphertext too short");
        let nonce = XNonce::try_from(&blob[..24]).map_err(|_| anyhow!("nonce"))?;
        let pt = self
            .cipher
            .decrypt(&nonce, Payload { msg: &blob[24..], aad: aad.as_bytes() })
            .map_err(|_| anyhow!("token decrypt failed (wrong master key?)"))?;
        Ok(String::from_utf8(pt)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_aad_binding() {
        let dir = std::env::temp_dir().join(format!("beacon-crypto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = Crypto::load(&dir).unwrap();
        let blob = c.encrypt("1:access", "secret-token").unwrap();
        assert_eq!(c.decrypt("1:access", &blob).unwrap(), "secret-token");
        assert!(c.decrypt("2:access", &blob).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
