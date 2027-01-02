//! Artwork identity. Silo artwork has no tag of its own, and its signed query changes daily.

use std::fmt::Write;

use bloom_models::airing::Airing;
use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind, ArtworkRef, ArtworkSet};
use bloom_models::collection::MediaCollection;
use bloom_models::extras::Extra;
use bloom_models::library::LibraryView;
use bloom_models::media::MediaItem;
use bloom_models::person::Person;
use bloom_models::playback::Chapter;

use crate::encoding::sha256_hex;
use crate::json::Wire;

/// The artwork's object path names the stored size variant and its content hash, so it keys the
/// image cache: a new variant or replaced artwork is fetched, a new signature is not. Existing
/// caches are keyed by this value.
pub(crate) fn tag(url: &str) -> String {
    let mut tag = sha256_hex(normalized_path(url).as_bytes());
    tag.truncate(16);
    tag
}

/// The URL without query and fragment, in the one spelling the tag is taken of: scheme and host in
/// lower case, unreserved characters bare, every other escape in upper case. Ports and dot segments
/// stay as sent.
fn normalized_path(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let (origin, path) = match url.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let (user_info, host) = authority
                .rsplit_once('@')
                .map_or(("", authority), |(user_info, host)| (user_info, host));
            let mut origin = format!("{}://", scheme.to_ascii_lowercase());
            if authority.contains('@') {
                let _ = write!(origin, "{user_info}@");
            }
            if host.is_ascii() {
                origin.push_str(&host.to_ascii_lowercase());
            } else {
                origin.push_str(&ascii_host(host));
            }
            (origin, path)
        }
        None => (String::new(), url),
    };

    let bytes = path.as_bytes();
    let mut normalized = origin;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        let escaped = (byte == b'%')
            .then(|| path.get(at + 1..at + 3))
            .flatten()
            .filter(|hex| hex.bytes().all(|digit| digit.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        let (value, was_escaped) = escaped.map_or((byte, false), |value| (value, true));
        let unreserved = value.is_ascii_alphanumeric() || b"-._~".contains(&value);
        let bare = unreserved || (!was_escaped && b"/:@!$&'()*+,;=[]".contains(&value));
        if bare {
            normalized.push(value.into());
        } else {
            let _ = write!(normalized, "%{value:02X}");
        }
        at += if was_escaped { 3 } else { 1 };
    }
    normalized
}

fn ascii_host(host: &str) -> String {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|digit| digit.is_ascii_digit()) => {
            (name, format!(":{port}"))
        }
        _ => (host, String::new()),
    };
    match url::Host::parse(name) {
        Ok(host) => format!("{host}{port}"),
        Err(_) => format!("{name}{port}"),
    }
}

/// A reference to the image at a signed URL; `None` when nothing identifies it.
pub(crate) fn image(
    connection_id: &str,
    owner_id: &str,
    kind: ArtworkKind,
    url: &str,
) -> Option<Image> {
    let identified = !url.is_empty() && !connection_id.is_empty() && !owner_id.is_empty();
    identified.then(|| Image {
        artwork: ArtworkRef::new(connection_id, owner_id, kind, tag(url)),
        url: url.to_owned(),
    })
}

/// A reference whose identity may still change, and its URL.
pub(crate) struct Image {
    artwork: ArtworkRef,
    url: String,
}

impl Image {
    pub(crate) fn owned_by(mut self, owner_kind: ArtworkOwnerKind) -> Self {
        self.artwork.owner_kind = owner_kind;
        self
    }

    pub(crate) fn at(mut self, index: usize) -> Self {
        self.artwork.index = i32::try_from(index).unwrap_or(i32::MAX);
        self
    }

    pub(crate) fn finish(self) -> ArtworkRef {
        self.artwork.with_source_url(self.url)
    }
}

/// Lists an image and names it, unless the name is taken.
pub(crate) fn add(
    set: &mut ArtworkSet,
    name: impl FnOnce(&mut ArtworkSet) -> &mut Option<ArtworkRef>,
    image: Option<Image>,
) {
    let Some(artwork) = image.map(Image::finish) else {
        return;
    };
    name(set).get_or_insert_with(|| artwork.clone());
    set.all.push(artwork);
}

/// A card's or detail's own images.
pub(crate) fn of_item(
    wire: &impl Wire,
    connection_id: &str,
    item_id: &str,
    series_id: &str,
) -> ArtworkSet {
    let mut set = ArtworkSet::default();
    let picture = |owner: &str, kind, key| image(connection_id, owner, kind, wire.text(key));

    let has_poster = !wire.text("poster_url").is_empty();
    let primary = if has_poster {
        "poster_url"
    } else {
        "still_url"
    };
    add(
        &mut set,
        |set| &mut set.primary,
        picture(item_id, ArtworkKind::Primary, primary),
    );

    // Episode cards may carry their series' and season's artwork. The series owns its art, so a
    // refresh reads it there. The season poster stays owned by the episode, because cards carry no
    // season ID. A card's backdrop is usually the episode still, and the series backdrop then takes
    // its place. Continue Watching and Next Up cards already carry the season or series backdrop.
    let own_backdrop = || picture(item_id, ArtworkKind::Backdrop, "backdrop_url");
    let series_backdrop = || picture(series_id, ArtworkKind::Backdrop, "series_backdrop_url");
    let series_first = !wire.text("series_backdrop_url").is_empty()
        && (wire.text("backdrop_url").is_empty() || wire.flag("backdrop_is_episode_still"));
    let backdrops = if series_first {
        [series_backdrop(), own_backdrop()]
    } else {
        [own_backdrop(), series_backdrop()]
    };
    for backdrop in backdrops {
        add(&mut set, |set| &mut set.backdrop, backdrop);
    }
    add(
        &mut set,
        |set| &mut set.logo,
        picture(item_id, ArtworkKind::Logo, "logo_url"),
    );
    add(
        &mut set,
        |set| &mut set.series_primary,
        picture(series_id, ArtworkKind::Primary, "series_poster_url"),
    );
    add(
        &mut set,
        |set| &mut set.parent_primary,
        picture(item_id, ArtworkKind::Primary, "season_poster_url"),
    );

    let hashes = &mut set.thumbhashes;
    hashes.poster = wire.first_text(&["poster_thumbhash", "still_thumbhash"]);
    hashes.backdrop = wire.owned(if series_first {
        "series_backdrop_thumbhash"
    } else {
        "backdrop_thumbhash"
    });
    hashes.series_poster = wire.owned("series_poster_thumbhash");
    hashes.season_poster = wire.owned("season_poster_thumbhash");
    hashes.series_backdrop = wire.owned("series_backdrop_thumbhash");

    let expiry = &mut set.expires_at;
    expiry.primary = wire.owned(if has_poster {
        "poster_url_expires_at"
    } else {
        "still_url_expires_at"
    });
    if !series_first {
        expiry.backdrop = wire.owned("backdrop_url_expires_at");
    }
    expiry.logo = wire.owned("logo_url_expires_at");
    set
}

/// The further images of a movie or series detail, on servers that report `extended_item_artwork`.
/// `backdrop_urls` lists every backdrop in display order with `backdrop_url` first. Each one is a
/// reference at its position, so a hero can cycle through them and a refresh finds it again.
pub(crate) fn add_extended(
    set: &mut ArtworkSet,
    wire: &impl Wire,
    connection_id: &str,
    item_id: &str,
) {
    let main_tag = set
        .backdrop
        .as_ref()
        .map(|backdrop| backdrop.tag.clone())
        .unwrap_or_default();
    for (position, url) in wire.list("backdrop_urls").iter().enumerate() {
        let url = url.as_str().unwrap_or_default();
        if url.is_empty() || tag(url) == main_tag {
            continue;
        }
        let backdrop = image(connection_id, item_id, ArtworkKind::Backdrop, url);
        add(
            set,
            |set| &mut set.backdrop,
            backdrop.map(|image| image.at(position)),
        );
    }
    let picture = |kind, key| image(connection_id, item_id, kind, wire.text(key));
    add(
        set,
        |set| &mut set.thumb,
        picture(ArtworkKind::Thumb, "thumb_url"),
    );
    add(
        set,
        |set| &mut set.banner,
        picture(ArtworkKind::Banner, "banner_url"),
    );
    add(
        set,
        |set| &mut set.clear_art,
        picture(ArtworkKind::ClearArt, "clearart_url"),
    );
    add(
        set,
        |set| &mut set.disc,
        picture(ArtworkKind::Disc, "disc_url"),
    );
    set.thumbhashes.thumb = wire.owned("thumb_thumbhash");
    set.thumbhashes.banner = wire.owned("banner_thumbhash");
}

/// What carries signed images. [`crate::SiloProviderAdapter`] remembers them.
pub(crate) trait Pictured {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>);
}

impl<T: Pictured> Pictured for Option<T> {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        self.iter().for_each(|entry| entry.pictures(out));
    }
}

impl<T: Pictured> Pictured for Vec<T> {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        self.iter().for_each(|entry| entry.pictures(out));
    }
}

/// Every named reference is also in `all`.
impl Pictured for ArtworkSet {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        out.extend(&self.all);
    }
}

impl Pictured for Person {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        out.extend(&self.artwork);
    }
}

impl Pictured for Chapter {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        out.extend(&self.artwork);
    }
}

impl Pictured for LibraryView {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        self.artwork.pictures(out);
    }
}

impl Pictured for MediaCollection {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        self.artwork.pictures(out);
    }
}

impl Pictured for Extra {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        self.artwork.pictures(out);
    }
}

impl Pictured for Airing {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        self.artwork.pictures(out);
    }
}

impl Pictured for MediaItem {
    fn pictures<'a>(&'a self, out: &mut Vec<&'a ArtworkRef>) {
        self.artwork.pictures(out);
        self.people.pictures(out);
        self.next_airing.pictures(out);
        let parts = self
            .playback_variants
            .iter()
            .flat_map(|variant| &variant.parts);
        let files = self
            .versions
            .iter()
            .chain(parts.flat_map(|part| &part.versions));
        files.for_each(|file| file.chapters.pictures(out));
    }
}
