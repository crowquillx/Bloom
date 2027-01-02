//! URLs mpv opens by itself. It cannot send Bloom's authorization header, so each carries `ApiKey`,
//! the only query credential current servers accept.

use bloom_models::provider::PlaybackProviderContext;
use url::Url;

use crate::mapper::without_query_credentials;
use crate::query::{Query, pct};

/// An absolute web address as it is, or a path on the server, whether or not it repeats the server's
/// base path. mpv would open anything else as well, a file of this computer included.
pub(super) fn resolve(server: &Url, target: &str) -> Option<Url> {
    if let Ok(url) = Url::parse(target) {
        return matches!(url.scheme(), "http" | "https").then_some(url);
    }
    let base = server.path().trim_end_matches('/');
    let path = format!("/{}", target.trim_start_matches('/'));
    let has_base = target.starts_with('/')
        && path
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'));
    server
        .join(&if has_base {
            path
        } else {
            format!("{base}{path}")
        })
        .ok()
}

/// The authorized URL of a subtitle file. A token already in the query is replaced by the current
/// one, and the rest of the query stays byte for byte. Another origin never gets the token.
pub(super) fn subtitle(context: &PlaybackProviderContext, target: &str) -> Option<Url> {
    let mut url = resolve(&context.server_url, target)?;
    if url.origin() != context.server_url.origin() || context.access_token.is_empty() {
        return Some(url);
    }
    url.set_fragment(None);
    let bare = without_query_credentials(url.as_str());
    let separator = if bare.contains('?') { '&' } else { '?' };
    Url::parse(&format!(
        "{bare}{separator}ApiKey={}",
        pct(context.access_token.expose())
    ))
    .ok()
}

pub(super) fn trickplay_tile(
    context: &PlaybackProviderContext,
    item_id: &str,
    width: i32,
    tile: i32,
) -> Option<Url> {
    if item_id.is_empty() || width <= 0 || tile < 0 {
        return None;
    }
    let mut query = Query::default();
    if !context.access_token.is_empty() {
        query.add("ApiKey", pct(context.access_token.expose()));
    }
    resolve(
        &context.server_url,
        &query.on(&format!(
            "/Videos/{}/Trickplay/{width}/{tile}.jpg",
            pct(item_id)
        )),
    )
}
