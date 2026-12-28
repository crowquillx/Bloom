//! Turning the URLs of an answer into ones mpv and the image loader can open.

use bloom_models::provider::PlaybackProviderContext;
use url::Url;

use crate::encoding::{has_user_info, is_web, percent_decoded, percent_encoded, same_origin};

fn is_fetchable(url: &Url) -> bool {
    is_web(url) && !has_user_info(url)
}

/// An absolute URL, or one relative to the server's origin; `None` for anything but plain HTTP.
/// Relative URLs of an answer start at the origin, not at a sub path the server is reached under.
pub(crate) fn absolute(server_url: &Url, wire: &str) -> Option<Url> {
    let wire = wire.trim();
    if wire.is_empty() {
        return None;
    }
    let url = match Url::parse(wire) {
        Ok(url) => url,
        Err(url::ParseError::RelativeUrlWithoutBase) if is_fetchable(server_url) => {
            let mut origin = server_url.clone();
            origin.set_path("/");
            origin.set_query(None);
            origin.set_fragment(None);
            origin.join(wire).ok()?
        }
        Err(_) => return None,
    };
    is_fetchable(&url).then_some(url)
}

pub(crate) fn is_on_server(context: &PlaybackProviderContext, url: &Url) -> bool {
    same_origin(&context.server_url, url)
}

pub(crate) fn query_item(url: &Url, name: &str) -> Option<String> {
    url.query()?.split('&').find_map(|item| {
        let (key, value) = item.split_once('=').unwrap_or((item, ""));
        (percent_decoded(key) == name).then(|| percent_decoded(value))
    })
}

/// The URL mpv opens. On the server's own origin it carries the account token, the contract's
/// fallback for consumers that send no headers: the signed `st` value rebuilds a stream but
/// authorizes nobody. The token never goes to another origin.
pub(crate) fn authorized(context: &PlaybackProviderContext, wire: &str) -> Option<Url> {
    let mut url = absolute(&context.server_url, wire)?;
    if !is_on_server(context, &url) {
        return Some(url);
    }
    if context.access_token.is_empty() {
        return None;
    }
    if query_item(&url, "token").is_none() {
        let token = format!("token={}", percent_encoded(context.access_token.expose()));
        let query = match url.query() {
            Some(query) if !query.is_empty() => format!("{query}&{token}"),
            _ => token,
        };
        url.set_query(Some(&query));
        url.set_fragment(None);
    }
    Some(url)
}
