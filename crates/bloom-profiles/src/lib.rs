//! Spaces: named groups of server connections, browsed one at a time or merged.
//!
//! [`Repository`] stores and edits them, [`Workspace`] switches between them and routes actions to
//! the server that owns an item, and [`MergedCatalog`] reads all servers of a merged space at once.
//! [`CombinedLibrary`] merges the libraries of one server, and [`PosterBadges`] holds the badges
//! each Silo profile chose.

mod badges;
mod catalog;
mod combined;
mod repository;
mod space;
mod sync;
mod workspace;

pub use badges::{BadgeState, PosterBadges};
pub use catalog::{CatalogError, CatalogEvent, MergedCatalog, PersonMatch, Source, SourceState};
pub use combined::{CombinedLibrary, CombinedPage, drop_unsupported, supported_query};
pub use repository::{Repository, RequestContext, SpaceError, SpacesEvent};
pub use space::{
    Member, Space, SpaceMode, account_label, connection_label, deterministic_member_id, deterministic_space_id,
    provider_name, server_label,
};
pub use workspace::{
    ConnectionSummary, MemberSummary, SpaceSummary, Workspace, WorkspaceError, WorkspaceEvent, WorkspaceState,
};
