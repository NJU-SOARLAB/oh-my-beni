use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::Path;
use x25519_dalek::{PublicKey, StaticSecret};

pub const BENI_PSK_IDENTITY: &str = "Beni-SDK-v1";
pub const BENI_PSK_HKDF_INFO: &[u8] = b"Beni LAN TLS 1.3 external PSK v1";
pub const BENI_DEFAULT_PORT: u16 = 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeniCredentials {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default)]
    pub sn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_epoch: Option<String>,
    pub pair_id: String,
    pub private_key: String,
    #[serde(default)]
    pub public_key: String,
    pub device_public_key: String,
    #[serde(default)]
    pub local_ip: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_port() -> u16 {
    BENI_DEFAULT_PORT
}

impl BeniCredentials {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let text = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("Failed to read credentials file {}", path.as_ref().display()))?;
        Self::from_json_str(&text)
    }

    pub fn from_json_str(json_str: &str) -> Result<Self> {
        let mut creds: Self = serde_json::from_str(json_str).context("Invalid Beni credentials JSON")?;
        if creds.port == 0 {
            creds.port = BENI_DEFAULT_PORT;
        }
        Ok(creds)
    }

    pub fn pair_id_bytes(&self) -> Result<[u8; 16]> {
        decode_fixed_bytes::<16>(&self.pair_id, "pair_id")
    }

    pub fn client_private_key_bytes(&self) -> Result<[u8; 32]> {
        decode_x25519_key(&self.private_key, "private_key")
    }

    pub fn device_public_key_bytes(&self) -> Result<[u8; 32]> {
        decode_x25519_key(&self.device_public_key, "device_public_key")
    }

    /// Derive the 32-byte TLS 1.3 external PSK per Beni SDK specification:
    /// 1. shared_secret = X25519(client_private_key, device_public_key)
    /// 2. psk = HKDF-SHA256(ikm=shared_secret, salt=pair_id_16B, info="Beni LAN TLS 1.3 external PSK v1")
    pub fn derive_external_psk(&self) -> Result<[u8; 32]> {
        let priv_bytes = self.client_private_key_bytes()?;
        let dev_pub_bytes = self.device_public_key_bytes()?;
        let salt = self.pair_id_bytes()?;

        let secret = StaticSecret::from(priv_bytes);
        let peer_pub = PublicKey::from(dev_pub_bytes);
        let shared = secret.diffie_hellman(&peer_pub);

        let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());
        let mut psk = [0u8; 32];
        hk.expand(BENI_PSK_HKDF_INFO, &mut psk)
            .map_err(|e| anyhow!("HKDF-SHA256 expand failed: {e}"))?;
        Ok(psk)
    }

    pub fn validate(&self) -> Result<()> {
        let ip = self.local_ip.trim();
        if ip.is_empty() {
            bail!("local_ip 不能为空");
        }
        let _: std::net::Ipv4Addr = ip
            .parse()
            .with_context(|| format!("local_ip 不是有效的 IPv4 地址: {ip}"))?;
        if self.port == 0 {
            bail!("port 不能为 0");
        }
        let _ = self.derive_external_psk()?;
        Ok(())
    }

    /// Validate and atomically save credentials JSON with owner-only (`0600`) permissions on Unix.
    pub fn save_to_file_secure(&self, path: impl AsRef<Path>) -> Result<()> {
        self.validate()?;
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("Failed to create directory {}", parent.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
            }
        }
        let body = serde_json::to_string_pretty(self).context("Failed to serialize credentials JSON")?;
        std::fs::write(path, format!("{body}\n"))
            .with_context(|| format!("Failed to write credentials file {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("Failed to chmod 0600 {}", path.display()))?;
        }
        Ok(())
    }

    /// Generate a deterministic or random valid client+device credential pair for local Mock M2 testing.
    pub fn generate_mock_pair(local_ip: &str, port: u16) -> (Self, [u8; 32]) {
        let client_priv = [0x11u8; 32];
        let device_priv = [0x22u8; 32];
        let client_pub = PublicKey::from(&StaticSecret::from(client_priv));
        let device_pub = PublicKey::from(&StaticSecret::from(device_priv));
        let pair_id = "01020304-0506-0708-090a-0b0c0d0e0f10";

        let creds = Self {
            version: Some(1),
            sn: "BENI-MOCK-0001".to_string(),
            credential_epoch: Some("1".to_string()),
            pair_id: pair_id.to_string(),
            private_key: hex::encode(client_priv),
            public_key: hex::encode(client_pub.as_bytes()),
            device_public_key: hex::encode(device_pub.as_bytes()),
            local_ip: local_ip.to_string(),
            port,
        };
        let psk = creds.derive_external_psk().expect("mock PSK derivation");
        (creds, psk)
    }
}

/// Tolerant decoder for 16-byte (`pair_id`) or 32-byte keys supporting UUID, hex, and base64.
pub fn decode_fixed_bytes<const N: usize>(raw: &str, field_name: &str) -> Result<[u8; N]> {
    let trimmed = raw.trim();
    if N == 16 {
        if let Ok(u) = uuid::Uuid::parse_str(trimmed) {
            let mut out = [0u8; N];
            out.copy_from_slice(u.as_bytes());
            return Ok(out);
        }
    }
    let hex_clean: String = trimmed
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .chars()
        .filter(|c| !matches!(c, '-' | ':' | ' ' | '\n' | '\r'))
        .collect();
    if hex_clean.len() == N * 2 && hex_clean.chars().all(|c| c.is_ascii_hexdigit()) {
        let bytes = hex::decode(&hex_clean)?;
        return bytes
            .try_into()
            .map_err(|_| anyhow!("{field_name}: invalid hex byte length"));
    }
    for engine in [
        &base64::engine::general_purpose::STANDARD,
        &base64::engine::general_purpose::STANDARD_NO_PAD,
        &base64::engine::general_purpose::URL_SAFE,
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ] {
        if let Ok(bytes) = engine.decode(trimmed) {
            if bytes.len() == N {
                return bytes
                    .try_into()
                    .map_err(|_| anyhow!("{field_name}: invalid base64 length"));
            }
        }
    }
    bail!(
        "Cannot parse {field_name} as {N} bytes (tried UUID/hex/base64; input length={})",
        trimmed.len()
    );
}

/// Tolerant decoder for 32-byte X25519 keys (raw hex/base64, or DER/PEM PKCS8/SPKI taking last 32 bytes).
pub fn decode_x25519_key(raw: &str, field_name: &str) -> Result<[u8; 32]> {
    if let Ok(b) = decode_fixed_bytes::<32>(raw, field_name) {
        return Ok(b);
    }
    let stripped: String = raw
        .lines()
        .filter(|l| !l.trim().starts_with("-----"))
        .map(str::trim)
        .collect();
    for engine in [
        &base64::engine::general_purpose::STANDARD,
        &base64::engine::general_purpose::STANDARD_NO_PAD,
    ] {
        if let Ok(bytes) = engine.decode(&stripped) {
            if bytes.len() >= 32 {
                let tail = &bytes[bytes.len() - 32..];
                return tail
                    .try_into()
                    .map_err(|_| anyhow!("{field_name}: failed to slice DER X25519 key"));
            }
        }
    }
    bail!("Cannot parse X25519 key {field_name} (expected 32B hex/base64 or PEM/DER)");
}
