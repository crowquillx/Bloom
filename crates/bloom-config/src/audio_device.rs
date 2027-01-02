//! Finding the system audio device behind a saved mpv device id, so interface sounds play where
//! mpv does.

/// Index of the device a saved `audio_output_device` means, or `None` for the system default.
/// mpv ids carry a driver prefix (`wasapi/{GUID}`, `pulse/<name>`); the rest is compared loosely,
/// because the two libraries spell the same endpoint differently.
pub fn match_output<S: AsRef<str>>(saved: &str, devices: &[(S, S)]) -> Option<usize> {
    let (_, name) = saved.split_once('/')?;
    let key = normalized(name);
    if key.is_empty() { return None; }
    devices.iter().position(|(id, description)| {
        let id = normalized(id.as_ref());
        (!id.is_empty() && (id.contains(&key) || key.contains(&id))) || normalized(description.as_ref()) == key
    })
}

fn normalized(text: &str) -> String { text.to_lowercase().replace(['{', '}'], "") }

#[cfg(test)]
mod tests {
    use super::match_output;

    #[test]
    fn matches_by_guid_name_or_description() {
        let devices = [("{0.0.0}.{AB-12}", "TV"), ("alsa_output.usb", "Headset")];
        assert_eq!(match_output("wasapi/{ab-12}", &devices), Some(0));
        assert_eq!(match_output("pulse/alsa_output.usb", &devices), Some(1));
        assert_eq!(match_output("pipewire/headset", &devices), Some(1));
        assert_eq!(match_output("pulse/gone", &devices), None);
        assert_eq!(match_output("auto", &devices), None);
        assert_eq!(match_output("wasapi/{}", &devices), None);
    }
}
