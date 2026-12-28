//! What a request dialog and the browse page show and send back.

use bloom_models::requests::{BrowseKind, DiscoveryItem, RequestBackend, RequestDetail, RequestFeatures, RequestMediaType, RequestStatus};

use crate::SeerrOptions;

/// What a title's request can choose, by backend.
#[derive(Clone, Debug, PartialEq)]
pub enum Preparation { Seerr(SeerrOptions), Silo(SiloOptions) }

/// Silo routes requests itself, so only seasons are left to choose.
#[derive(Clone, Debug, PartialEq)]
pub struct SiloOptions {
    /// Without its recommendations.
    pub detail: RequestDetail,
    pub features: RequestFeatures,
}

impl SiloOptions {
    fn covered(&self, covered: bool) -> Vec<i32> {
        if self.detail.item.request_media_type != RequestMediaType::Tv || !self.features.season_requests_supported { return Vec::new(); }
        self.detail.seasons.iter().filter(|season| (season.requested || season.availability == "available") == covered)
            .map(|season| season.season_number).collect()
    }

    /// Seasons still to choose from. Empty when the server takes whole series only.
    pub fn open_seasons(&self) -> Vec<i32> { self.covered(false) }

    /// Seasons the library has or someone requested.
    pub fn covered_seasons(&self) -> Vec<i32> { self.covered(true) }

    pub fn is_requestable(&self) -> bool { self.detail.item.requestable == Some(true) }

    /// Someone else's active request can be followed.
    pub fn can_follow(&self) -> bool {
        self.features.follow_supported && !self.detail.request_state.is_empty() && !self.detail.requested_by_viewer
            && self.detail.item.status != RequestStatus::Available
    }

    /// A title in the library uses the library's watchlist instead.
    pub fn can_watchlist(&self) -> bool { self.features.watchlist_titles_supported && self.detail.item.library_item_id.is_empty() }

    /// Adding the title to the watchlist would also request it.
    pub fn watchlisting_requests(&self) -> bool {
        self.can_watchlist() && self.features.watchlist_requests && !self.detail.in_watchlist && self.is_requestable()
    }

    /// The viewer's own request, while it can still be withdrawn.
    pub fn withdrawable_request(&self) -> Option<&str> {
        let own = self.detail.requested_by_viewer && !self.detail.active_request_id.is_empty();
        (own && matches!(self.detail.request_state.as_str(), "pending" | "approved")).then_some(&self.detail.active_request_id)
    }
}

/// Why Silo takes no request for a title, from [`RequestDetail::not_requestable_reason`].
pub fn not_requestable_text(reason: &str) -> &'static str {
    match reason {
        "already_requested" => "This title has already been requested.",
        "already_available" => "This title is already in the library.",
        _ => "You can't request this title right now.",
    }
}

/// The subtitle a card shows for a status; empty for one it has no words for.
pub fn status_label(status: &RequestStatus) -> &'static str {
    match status.as_str() {
        "pending" => "Pending",
        "approved" => "Approved",
        "processing" => "Processing",
        "partial" => "Partial",
        "available" => "Available",
        "deleted" => "Deleted",
        "declined" => "Declined",
        "cancelled" => "Cancelled",
        "failed" => "Failed",
        _ => "",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRequest {
    pub media_type: RequestMediaType,
    pub tmdb_id: i64,
    /// Series only.
    pub seasons: Seasons,
    /// Silo has no use for it.
    pub seerr: SeerrChoice,
}

impl NewRequest {
    /// Everything missing, on the server's defaults.
    pub fn new(media_type: RequestMediaType, tmdb_id: i64) -> Self {
        Self { media_type, tmdb_id, seasons: Seasons::All, seerr: SeerrChoice::default() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Seasons { #[default] All, Chosen(Vec<i32>) }

impl Seasons {
    /// `None` for all. Specials are never asked for by number.
    pub(crate) fn chosen(&self) -> Option<Vec<i32>> {
        match self { Self::All => None, Self::Chosen(seasons) => Some(seasons.iter().copied().filter(|season| *season > 0).collect()) }
    }
}

/// Where Seerr sends a request. What is left out follows the server's defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeerrChoice {
    pub server_id: Option<i32>,
    pub profile_id: Option<i32>,
    pub root_folder: Option<String>,
    pub is_4k: bool,
    /// `Some` replaces the server's default tags, also when empty.
    pub tags: Option<Vec<i32>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub backend: RequestBackend,
    pub request_id: String,
    /// `pending`, `approved`, or whatever else Silo says; empty when unknown.
    pub state: String,
}

/// Categories of one kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowseGroup { pub kind: BrowseKind, pub title: &'static str, pub items: Vec<BrowseEntry> }

/// A genre, studio or network. Each id browses titles of its type; without one there are none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowseEntry {
    pub kind: BrowseKind,
    pub id: String,
    pub name: String,
    pub logo_url: String,
    pub movie_id: Option<String>,
    pub tv_id: Option<String>,
}

/// Titles the library has show on the library's shelves instead.
pub(crate) fn without_library_titles(mut items: Vec<DiscoveryItem>) -> Vec<DiscoveryItem> {
    items.retain(|item| item.library_item_id.is_empty());
    items
}
