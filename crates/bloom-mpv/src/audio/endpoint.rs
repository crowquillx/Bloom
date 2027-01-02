//! What an endpoint takes. Only WASAPI can be asked; elsewhere nothing is claimed.

use bloom_models::AudioOutputCapabilities;

/// Asks the driver behind an mpv device name. Blocks for as long as the driver does.
pub fn probe_endpoint(device: &str) -> AudioOutputCapabilities {
    let device = Some(device.trim()).filter(|device| !device.is_empty()).unwrap_or("auto");
    #[cfg(windows)]
    if device.eq_ignore_ascii_case("auto") || wasapi_id(device).is_some() { return super::wasapi::probe(device); }
    AudioOutputCapabilities { device: device.to_owned(), endpoint_id: device.to_owned(), ..Default::default() }
}

/// The endpoint part of `wasapi/<endpoint>`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn wasapi_id(device: &str) -> Option<&str> {
    const PREFIX: &str = "wasapi/";
    let prefix = device.get(..PREFIX.len())?;
    prefix.eq_ignore_ascii_case(PREFIX).then(|| device[PREFIX.len()..].trim())
}

/// mpv may name an endpoint by its GUID alone, while Windows uses `{0.0.0.00000000}.{GUID}`. Only
/// a complete token that occurs exactly once counts.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn id_matches(requested: &str, endpoint: &str) -> bool {
    if requested.eq_ignore_ascii_case(endpoint) { return true; }
    let (requested, endpoint) = (requested.to_lowercase(), endpoint.to_lowercase());
    let Some(body) = requested.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')) else { return false };
    if !body.contains(['-', '.']) { return false; }
    let once = |token: &str| match endpoint.matches(token).count() { 0 => None, count => Some(count == 1) };
    once(&requested).or_else(|| once(body)).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "{2f0b2b3e-9c4f-4d53-a4bd-9e1f3a0c1d2e}";

    #[test]
    fn endpoint_ids() {
        let full = format!("{{0.0.0.00000000}}.{GUID}");
        assert!(id_matches(&full, &full.to_uppercase()) && id_matches(GUID, &full) && id_matches(&GUID.to_uppercase(), &full));
        assert!(!id_matches(&GUID[1..20], &full), "a part of the GUID is not enough");
        assert!(!id_matches("{speakers}", "{speakers}.x"));
        assert!(!id_matches(GUID, &format!("{GUID}.{GUID}")), "ambiguous");
        assert!(!id_matches("{0.0.0.00000001}", &full));
        assert_eq!(wasapi_id("WASAPI/ {x} "), Some("{x}"));
        assert_eq!((wasapi_id("wasapi"), wasapi_id("openal/x"), wasapi_id("ausgänge")), (None, None, None));
    }

    #[cfg(not(windows))]
    #[test]
    fn nothing_is_claimed_without_wasapi() {
        let found = probe_endpoint(" pipewire/dac ");
        assert_eq!((found.device.as_str(), found.endpoint_id.as_str(), found.evidence.as_str()), ("pipewire/dac", "pipewire/dac", "unknown"));
        assert!(found.endpoint_available && found.passthrough_codecs.is_empty() && found.pcm_layouts.is_empty());
        assert_eq!(probe_endpoint("").device, "auto");
    }
}
