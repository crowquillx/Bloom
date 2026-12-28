//! The signed update manifest. `docs/updates.md` describes the format.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bloom_config::config::UpdateChannel;
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::Value;

use crate::UpdateError;
use crate::policy::is_allowed_asset_url;

pub(crate) const MAX_ENVELOPE_BYTES: usize = 1024 * 1024;
const MAX_PAYLOAD_BYTES: usize = 768 * 1024;

/// A public key that manifests may be signed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrustedKey { pub id: &'static str, pub key: [u8; 32] }

/// The keys this build trusts. See "Key rotation" in `docs/updates.md` before changing them.
pub const TRUSTED_KEYS: &[TrustedKey] = &[TrustedKey {
    id: "bloom-update-2026-08",
    key: [
        0xde, 0xbd, 0x4c, 0xc0, 0x86, 0x48, 0xf5, 0xf5, 0x34, 0x90, 0xd8, 0xe0, 0xbf, 0x28, 0x5b, 0xd7,
        0xaa, 0x92, 0x85, 0xf6, 0x9a, 0xa4, 0x05, 0x31, 0x7b, 0x9a, 0xa6, 0xef, 0x97, 0xc1, 0x16, 0x96,
    ],
}];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asset {
    pub url: String,
    pub filename: String,
    /// Lowercase hex.
    pub sha256: String,
}

/// What a channel offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub channel: UpdateChannel,
    pub version: String,
    pub build_id: String,
    pub release_tag: String,
    pub published_at: String,
    pub notes: String,
    pub installer: Asset,
    pub portable: Asset,
    /// False holds the release back from everyone.
    pub rollout_enabled: bool,
}

impl Manifest {
    /// The build id, or the publishing time of a manifest without one.
    pub fn build(&self) -> &str { if self.build_id.is_empty() { &self.published_at } else { &self.build_id } }

    /// Names this build in the settings, once the user has dismissed it.
    pub fn marker(&self) -> String { format!("{}:{}:{}", self.channel.as_str(), self.version, self.build()) }

    /// Checks the signature, then reads the signed payload. Nothing else in the envelope counts:
    /// published ones repeat the fields unsigned for clients before 0.8.
    pub fn parse(envelope: &[u8], keys: &[TrustedKey]) -> Result<Self, UpdateError> {
        let payload: Value = serde_json::from_slice(&verify(envelope, keys)?).ok().filter(Value::is_object)
            .ok_or("Signed update manifest payload is not valid JSON.")?;
        let text = |at: &Value, key: &str| at[key].as_str().unwrap_or_default().trim().to_owned();
        let asset = |key: &str| {
            let at = &payload[key];
            Asset { url: text(at, "url"), filename: text(at, "filename"), sha256: text(at, "sha256").to_ascii_lowercase() }
        };
        let channel = match text(&payload, "channel").to_ascii_lowercase().as_str() {
            "stable" => UpdateChannel::Stable,
            "dev" => UpdateChannel::Dev,
            _ => return Err("Update manifest channel is invalid.".into()),
        };
        let manifest = Self {
            channel,
            version: text(&payload, "version"),
            build_id: text(&payload, "build_id"),
            release_tag: text(&payload, "release_tag"),
            published_at: text(&payload, "published_at"),
            notes: text(&payload, "notes"),
            installer: asset("installer"),
            portable: asset("portable"),
            rollout_enabled: payload["rollout"]["enabled"].as_bool().unwrap_or(true),
        };
        let assets = [&manifest.installer, &manifest.portable];
        let is_complete = |asset: &&Asset| !asset.url.is_empty() && !asset.filename.is_empty() && !asset.sha256.is_empty();
        if manifest.version.is_empty() || manifest.published_at.is_empty() || !assets.iter().any(is_complete) {
            return Err("Update manifest is missing required fields.".into());
        }
        let is_checksum = |text: &str| text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        if !assets.iter().all(|asset| is_checksum(&asset.sha256)) { return Err("Update manifest contains an invalid checksum.".into()); }
        if !assets.iter().all(|asset| is_allowed_asset_url(&asset.url, false)) {
            return Err("Update manifest contains an untrusted asset URL.".into());
        }
        Ok(manifest)
    }
}

/// The payload of a schema 2 envelope, if one of `keys` signed it.
pub fn verify(envelope: &[u8], keys: &[TrustedKey]) -> Result<Vec<u8>, UpdateError> {
    if envelope.is_empty() || envelope.len() > MAX_ENVELOPE_BYTES { return Err("Update manifest exceeds the allowed size.".into()); }
    let root: Value = serde_json::from_slice(envelope).ok().filter(Value::is_object)
        .ok_or("Update manifest envelope is not valid JSON.")?;
    if root["schema"].as_f64() != Some(2.0) { return Err("Update manifest schema is not supported.".into()); }
    let id = root["key_id"].as_str().unwrap_or_default().trim();
    let trusted = keys.iter().find(|key| key.id == id).ok_or("Update manifest was signed by an unknown key.")?;
    let decode = |key: &str| STANDARD.decode(root[key].as_str().unwrap_or_default()).ok();
    let signed = decode("payload").filter(|payload| !payload.is_empty() && payload.len() <= MAX_PAYLOAD_BYTES)
        .zip(decode("signature").and_then(|signature| Signature::from_slice(&signature).ok()));
    let (payload, signature) = signed.ok_or("Update manifest signature envelope is invalid.")?;
    VerifyingKey::from_bytes(&trusted.key).and_then(|key| key.verify_strict(&payload, &signature))
        .map_err(|_| "Update manifest signature verification failed.")?;
    Ok(payload)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    fn signing_key() -> SigningKey { SigningKey::from_bytes(&std::array::from_fn(|index| index as u8 + 1)) }

    pub fn test_keys() -> &'static [TrustedKey] {
        Box::leak(Box::new([TrustedKey { id: "test-key", key: signing_key().verifying_key().to_bytes() }]))
    }

    pub fn manifest(channel: UpdateChannel, version: &str) -> Manifest {
        let asset = |name: &str, digit: &str| Asset {
            url: format!("https://github.com/crowquillx/Bloom/releases/download/v99.99.99/{name}"),
            filename: name.into(), sha256: digit.repeat(64),
        };
        Manifest {
            channel, version: version.into(), build_id: "build-2".into(), release_tag: format!("v{version}"),
            published_at: "2026-03-27T00:00:00Z".into(), notes: "Notes".into(),
            installer: asset("Bloom-Setup.exe", "a"), portable: asset("Bloom-Windows.zip", "b"), rollout_enabled: true,
        }
    }

    pub fn to_json(manifest: &Manifest) -> Value {
        let asset = |asset: &Asset| json!({ "url": asset.url, "filename": asset.filename, "sha256": asset.sha256 });
        json!({
            "channel": manifest.channel.as_str(), "version": manifest.version, "build_id": manifest.build_id,
            "release_tag": manifest.release_tag, "published_at": manifest.published_at, "notes": manifest.notes,
            "installer": asset(&manifest.installer), "portable": asset(&manifest.portable),
        })
    }

    pub fn envelope(payload: &Value) -> Value {
        let payload = payload.to_string();
        let signature = signing_key().sign(payload.as_bytes());
        json!({ "schema": 2, "key_id": "test-key", "payload": STANDARD.encode(payload), "signature": STANDARD.encode(signature.to_bytes()) })
    }

    fn parse(envelope: &Value) -> Result<Manifest, String> {
        Manifest::parse(envelope.to_string().as_bytes(), test_keys()).map_err(|error| error.to_string())
    }

    fn stable() -> Manifest { manifest(UpdateChannel::Stable, "99.99.99") }

    #[test]
    fn a_signed_manifest_is_read() {
        assert_eq!(parse(&envelope(&to_json(&stable()))), Ok(stable()));
        let mut held_back = to_json(&stable());
        held_back["rollout"] = json!({ "enabled": false, "minimum_supported_version": "0.1" });
        held_back["installer"]["sha256"] = "C".repeat(64).into();
        let read = parse(&envelope(&held_back)).unwrap();
        assert_eq!((read.rollout_enabled, read.installer.sha256), (false, "c".repeat(64)));
    }

    #[test]
    fn the_embedded_key_is_the_released_one() {
        let hex: String = TRUSTED_KEYS[0].key.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!((TRUSTED_KEYS.len(), TRUSTED_KEYS[0].id), (1, "bloom-update-2026-08"));
        assert_eq!(hex, "debd4cc08648f5f53490d8e0bf285bd7aa9285f69aa405317b9aa6ef97c11696");
        assert!(VerifyingKey::from_bytes(&TRUSTED_KEYS[0].key).is_ok_and(|key| !key.is_weak()));
    }

    #[test]
    fn the_verifier_accepts_the_rfc_8032_vector() {
        fn bytes<const N: usize>(hex: &str) -> [u8; N] {
            std::array::from_fn(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap())
        }
        let key = VerifyingKey::from_bytes(&bytes("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")).unwrap();
        let signature = Signature::from_bytes(&bytes(concat!(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155",
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        )));
        assert!(key.verify_strict(b"", &signature).is_ok());
        assert!(key.verify_strict(b"x", &signature).is_err());
    }

    #[test]
    fn unsigned_tampered_and_foreign_envelopes_are_refused() {
        let error = |bytes: &[u8]| Manifest::parse(bytes, test_keys()).unwrap_err().to_string();
        assert_eq!(error(br#"{"channel":"stable""#), "Update manifest envelope is not valid JSON.");
        assert_eq!(error(b""), "Update manifest exceeds the allowed size.");
        assert_eq!(error(&vec![b' '; MAX_ENVELOPE_BYTES + 1]), "Update manifest exceeds the allowed size.");
        // The plain manifest of schema 1.
        assert_eq!(parse(&to_json(&stable())).unwrap_err(), "Update manifest schema is not supported.");

        let signed = envelope(&to_json(&stable()));
        let with = |key: &str, value: Value| { let mut changed = signed.clone(); changed[key] = value; parse(&changed).unwrap_err() };
        let payload = to_json(&stable()).to_string().replace("99.99.99", "98.98.98");
        assert_eq!(with("payload", STANDARD.encode(payload).into()), "Update manifest signature verification failed.");
        assert_eq!(with("signature", STANDARD.encode([0; 64]).into()), "Update manifest signature verification failed.");
        assert_eq!(with("key_id", "retired-key".into()), "Update manifest was signed by an unknown key.");
        assert_eq!(with("schema", 1.into()), "Update manifest schema is not supported.");
        for (key, value) in [("payload", "%%%"), ("payload", ""), ("signature", "c2hvcnQ=")] {
            assert_eq!(with(key, value.into()), "Update manifest signature envelope is invalid.");
        }
        // One byte over the payload limit already exceeds the envelope's in base64.
        assert_eq!(with("payload", STANDARD.encode(vec![b' '; MAX_PAYLOAD_BYTES + 1]).into()), "Update manifest exceeds the allowed size.");
    }

    #[test]
    fn a_signed_payload_is_still_checked() {
        let with = |path: &str, value: Value| {
            let mut payload = to_json(&stable());
            *payload.pointer_mut(path).unwrap() = value;
            parse(&envelope(&payload)).unwrap_err()
        };
        assert_eq!(with("/installer/url", "https://evil.example/Bloom-Setup.exe".into()), "Update manifest contains an untrusted asset URL.");
        assert_eq!(with("/portable/url", "https://github.com/a/b/releases/download/x.zip".into()), "Update manifest contains an untrusted asset URL.");
        assert_eq!(with("/portable/sha256", "abc".into()), "Update manifest contains an invalid checksum.");
        assert_eq!(with("/channel", "beta".into()), "Update manifest channel is invalid.");
        assert_eq!(with("/version", " ".into()), "Update manifest is missing required fields.");
        assert_eq!(parse(&envelope(&json!([]))).unwrap_err(), "Signed update manifest payload is not valid JSON.");
    }

    #[test]
    fn unsigned_fields_beside_the_payload_are_ignored() {
        let mut published = envelope(&to_json(&stable()));
        let mut tampered = manifest(UpdateChannel::Stable, "100.0.0");
        tampered.installer.sha256 = "e".repeat(64);
        for (key, value) in to_json(&tampered).as_object().unwrap() { published[key.as_str()] = value.clone(); }
        assert_eq!(parse(&published), Ok(stable()));
    }
}
