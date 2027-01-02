use bloom_models::provider::ProviderRequestContext;

/// How this installation introduces itself to servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub client_version: String,
    pub device_id: String,
    pub name: String,
    pub platform: String,
}

impl DeviceInfo {
    /// This machine, with the ID the settings keep.
    pub fn system(client_version: impl Into<String>, device_id: impl Into<String>) -> Self {
        let name = gethostname::gethostname().to_string_lossy().into_owned();
        Self {
            client_version: client_version.into(),
            device_id: device_id.into(),
            name: if name.is_empty() { "Bloom Device".into() } else { name },
            platform: platform(),
        }
    }

    pub(crate) fn context(&self, base_url: &str) -> ProviderRequestContext {
        ProviderRequestContext {
            base_url: base_url.to_owned(),
            client_name: "Bloom".into(),
            client_version: self.client_version.clone(),
            device_id: self.device_id.clone(),
            device_name: self.name.clone(),
            device_platform: self.platform.clone(),
            ..ProviderRequestContext::default()
        }
    }
}

/// The distribution on Linux, as Qt named it, else the operating system.
fn platform() -> String {
    let release = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/etc/os-release").unwrap_or_default()
    } else {
        String::new()
    };
    distribution(&release).unwrap_or(std::env::consts::OS).to_owned()
}

fn distribution(os_release: &str) -> Option<&str> {
    let id = os_release.lines().find_map(|line| line.strip_prefix("ID="))?.trim().trim_matches(['"', '\'']);
    (!id.is_empty()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::distribution;

    #[test]
    fn the_platform_is_the_distribution() {
        assert_eq!(distribution("NAME=\"Arch Linux\"\nID=arch\nBUILD_ID=rolling\n"), Some("arch"));
        assert_eq!(distribution("VERSION_ID=\"15\"\nID=\"opensuse-leap\""), Some("opensuse-leap"));
        assert_eq!(distribution("ID=\n"), None);
        assert_eq!(distribution(""), None);
    }
}
