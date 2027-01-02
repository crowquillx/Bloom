//! Wire JSON to canonical models.

mod items;
mod people;
mod segments;
mod server;
mod streams;

pub(crate) use items::{airings, chapters, collections, extras, item, libraries};
pub(crate) use people::person;
pub(crate) use segments::{intro_skipper, media_segments, trickplay};
pub(crate) use server::{library_id_from_ancestors, remote_sessions, server_identity};
pub(crate) use streams::{playback_info, without_query_credentials};
