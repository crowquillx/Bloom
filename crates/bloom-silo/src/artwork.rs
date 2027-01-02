//! Fetching Silo artwork: signed URLs that arrive with metadata and run out.

use std::sync::Arc;

use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind, ArtworkRef, ArtworkSources};
use bloom_models::http::ProviderHttpRequest;
use bloom_models::provider::{ArtworkProvider, ProviderRequestContext, ProviderRequestFactory};
use serde_json::{Map, Value};
use url::Url;

use crate::SiloRequestFactory;
use crate::catalog::with_artwork_widths;
use crate::encoding::{has_user_info, is_web, percent_encoded, strict_url};
use crate::json::{self, Wire, identity};
use crate::mapper::artwork::tag;

/// The sessions artwork is fetched with. In a merged space that need not be the live one.
pub trait SiloArtworkSessions: Send + Sync {
    /// The connection's own live or pooled session. `None` for a connection that is unknown, not
    /// a Silo server, or no longer at the address its session was opened with: a reference can
    /// outlive its connection's configuration, and the token must not reach another server.
    fn context(&self, connection_id: &str) -> Option<ProviderRequestContext>;

    /// The body of a retried, bounded read (30 s) in that session; `None` when it fails. A
    /// rejected token may only expire the session that is live.
    fn read(&self, connection_id: &str, request: ProviderHttpRequest) -> Option<Vec<u8>>;
}

/// Finds the URL of an image that lost its own in `sources`, which the adapter fills.
pub struct SiloArtworkProvider<S> {
    sessions: S,
    sources: Arc<ArtworkSources>,
}

impl<S: SiloArtworkSessions> SiloArtworkProvider<S> {
    pub fn new(sessions: S, sources: Arc<ArtworkSources>) -> Self {
        Self { sessions, sources }
    }

    fn request_for(&self, artwork: &ArtworkRef, source: &str) -> Option<ProviderHttpRequest> {
        if !artwork.is_valid() {
            return None;
        }
        let context = self.sessions.context(&artwork.connection_id)?;
        let url = resolve_source(&context.base_url, source)?;
        let mut request = SiloRequestFactory.create_request(&context, url.as_str())?;
        request.headers.insert("Accept", "image/*");
        Some(request)
    }
}

impl<S: SiloArtworkSessions> ArtworkProvider for SiloArtworkProvider<S> {
    fn resolve_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest> {
        self.request_for(artwork, &self.sources.url_of(artwork)?)
    }

    /// Reads the owner again for a newly signed URL of the same image.
    fn refresh_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest> {
        if !artwork.is_valid() {
            return None;
        }
        let endpoint = refresh_endpoint(artwork)?;
        let context = self.sessions.context(&artwork.connection_id)?;
        let request = SiloRequestFactory.create_request(&context, &endpoint)?;
        let body = self.sessions.read(&artwork.connection_id, request)?;
        let source = refreshed_source(&body, artwork).filter(|source| !source.is_empty())?;
        self.sources
            .remember([&artwork.clone().with_source_url(source.as_str())]);
        self.request_for(artwork, &source)
    }
}

/// A source URL is opaque: it may be signed, so it is joined as text, never normalized first.
fn resolve_source(base_url: &str, source: &str) -> Option<Url> {
    let fetchable = |url: &Url| is_web(url) && !has_user_info(url);
    if source.is_empty() {
        return None;
    }
    if let Some(direct) = strict_url(source) {
        return Some(direct).filter(fetchable);
    }
    let mut base = strict_url(base_url.trim()).filter(fetchable)?;
    base.set_query(None);
    base.set_fragment(None);
    let combined = if source.starts_with("//") {
        format!("{}:{source}", base.scheme())
    } else if source.starts_with('/') {
        format!("{}{source}", base.origin().ascii_serialization())
    } else if source.starts_with(['?', '#']) {
        format!("{base}{source}")
    } else {
        let directory = base.as_str().rsplit_once('/')?.0;
        format!("{directory}/{source}")
    };
    strict_url(&combined).filter(fetchable)
}

/// The read whose answer carries the image; `None` where no route can renew it.
fn refresh_endpoint(artwork: &ArtworkRef) -> Option<String> {
    let id = percent_encoded(&artwork.item_id);
    let item = || format!("/api/v2/catalog/items/{id}");
    match (artwork.owner_kind, artwork.kind) {
        (ArtworkOwnerKind::Library, ArtworkKind::Primary) => {
            Some("/api/v2/user/libraries".to_owned())
        }
        (ArtworkOwnerKind::Person, ArtworkKind::Person) => {
            Some(format!("/api/v2/catalog/people/{id}"))
        }
        (ArtworkOwnerKind::Chapter, ArtworkKind::Chapter) => Some(item()),
        (ArtworkOwnerKind::Extra, ArtworkKind::Primary) => Some(with_artwork_widths(&item())),
        (
            ArtworkOwnerKind::MediaItem,
            ArtworkKind::Primary
            | ArtworkKind::Thumb
            | ArtworkKind::Backdrop
            | ArtworkKind::Logo
            | ArtworkKind::Banner
            | ArtworkKind::ClearArt
            | ArtworkKind::Disc,
        ) => Some(with_artwork_widths(&item())),
        // Collections: no route reads one collection. A stale list is read again instead.
        _ => None,
    }
}

fn source_of(wire: &impl Wire, kind: ArtworkKind) -> String {
    match kind {
        ArtworkKind::Primary => wire.first_text(&["poster_url", "still_url"]),
        ArtworkKind::Thumb => wire.first_text(&["thumb_url", "thumbnail_url"]),
        ArtworkKind::Backdrop => wire.owned("backdrop_url"),
        ArtworkKind::Logo => wire.owned("logo_url"),
        ArtworkKind::Chapter => wire.owned("thumbnail_url"),
        ArtworkKind::Person => wire.owned("photo_url"),
        ArtworkKind::Banner => wire.owned("banner_url"),
        ArtworkKind::ClearArt => wire.owned("clearart_url"),
        ArtworkKind::Disc => wire.owned("disc_url"),
        ArtworkKind::Unknown => String::new(),
    }
}

/// Whether the URL still names the image the reference was made for.
fn names_image(url: &str, artwork: &ArtworkRef) -> bool {
    !url.is_empty() && tag(url) == artwork.tag
}

fn unwrapped<'a>(document: &'a Map<String, Value>, key: &str) -> &'a Map<String, Value> {
    match document.object(key) {
        inner if inner.is_empty() => document,
        inner => inner,
    }
}

fn refreshed_source(body: &[u8], artwork: &ArtworkRef) -> Option<String> {
    let document: Value = serde_json::from_slice(body).ok()?;
    if artwork.owner_kind == ArtworkOwnerKind::Library {
        let libraries = match &document {
            Value::Array(libraries) => libraries.as_slice(),
            document if !document.list("libraries").is_empty() => document.list("libraries"),
            document => document.list("items"),
        };
        return libraries
            .iter()
            .find(|library| identity(library.at("id")) == artwork.item_id)
            .map(|library| source_of(library, artwork.kind));
    }

    let document = document.as_object()?;
    let item = unwrapped(document, "item");
    match artwork.owner_kind {
        ArtworkOwnerKind::Library | ArtworkOwnerKind::Collection => None,
        ArtworkOwnerKind::Person => Some(source_of(unwrapped(document, "person"), artwork.kind)),
        ArtworkOwnerKind::Chapter => chapter_source(item, artwork),
        ArtworkOwnerKind::Extra => {
            // The still that is the same image, else the extra at the same position.
            let stills: Vec<&str> = item
                .list("extras")
                .iter()
                .map(|extra| extra.text("still_url"))
                .collect();
            let same = stills.iter().find(|still| names_image(still, artwork));
            let position = usize::try_from(artwork.index).ok()?;
            same.or_else(|| stills.get(position))
                .map(|still| (*still).to_owned())
        }
        ArtworkOwnerKind::MediaItem => {
            // An episode owns its season's poster next to its own, since cards carry no season ID.
            let season_poster = item.text("season_poster_url");
            if artwork.kind == ArtworkKind::Primary && names_image(season_poster, artwork) {
                return Some(season_poster.to_owned());
            }
            if artwork.kind == ArtworkKind::Backdrop {
                return backdrop_source(item, artwork);
            }
            Some(source_of(item, artwork.kind))
        }
    }
}

/// A backdrop past the first is found only as the same image: after a deletion another one holds
/// its position, so one that is gone resolves to nothing and the hero skips it.
fn backdrop_source(item: &Map<String, Value>, artwork: &ArtworkRef) -> Option<String> {
    item.texts("backdrop_urls")
        .into_iter()
        .find(|url| names_image(url, artwork))
        .or_else(|| (artwork.index == 0).then(|| source_of(item, ArtworkKind::Backdrop)))
}

/// Chapter images are tagged with the file they belong to.
fn chapter_source(item: &Map<String, Value>, artwork: &ArtworkRef) -> Option<String> {
    let of_file = |file: &Map<String, Value>| {
        if !artwork.tag.is_empty() && identity(file.at("file_id")) != artwork.tag {
            return None;
        }
        file.list("chapters")
            .iter()
            .enumerate()
            .filter_map(|(position, chapter)| Some((position, chapter.as_object()?)))
            .filter(|(_, chapter)| !chapter.is_empty())
            .find(|(position, chapter)| {
                let index = match chapter.at("index") {
                    index @ Value::Number(_) => json::int32(index).unwrap_or_default(),
                    _ => i32::try_from(*position).unwrap_or(i32::MAX),
                };
                index == artwork.index
            })
            .map(|(_, chapter)| source_of(chapter, ArtworkKind::Chapter))
            .filter(|source| !source.is_empty())
    };
    of_file(item).or_else(|| {
        item.list("versions")
            .iter()
            .filter_map(Value::as_object)
            .find_map(of_file)
    })
}
