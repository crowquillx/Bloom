use std::net::IpAddr;

use bloom_models::provider::ProviderKind;
use url::Url;


/// A server that someone on the network says exists. Every field is that sender's claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanServerAdvert {
    pub provider: ProviderKind,
    pub server_id: String,
    /// Shown when the server itself reports no name.
    pub name: String,
    /// Candidate base URLs, most preferred first.
    pub urls: Vec<Url>,
    /// Who made the claim: the DNS-SD host name, or the address a Jellyfin reply came from. The
    /// URLs of one origin are one server; the same id from another origin is listed separately.
    pub origin: String,
    /// Where the datagram came from. One sender can only queue so many candidates.
    pub sender: Option<IpAddr>,
}

impl LanServerAdvert {
    /// Tells apart adverts worth reporting; repeats of one are not.
    pub(crate) fn signature(&self) -> String {
        let urls: String = self.urls.iter().map(|url| format!("\n{url}")).collect();
        format!("{}\n{}{urls}", self.origin, self.server_id)
    }
}

/// What a server says about itself in its public identity read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerIdentity { pub server_id: String, pub server_name: String }

/// `url` without the slash that ends its path.
pub(crate) fn base_url(url: &Url) -> &str { url.as_str().trim_end_matches('/') }
