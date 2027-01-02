//! What the player and the theme songs ask the servers for.

use super::Reader;
use bloom_http::{HttpTransport, Redirects, Request, RequestOptions};
use bloom_models::provider::{PlaybackReplan, PlaybackReport, PlaybackReportEvent, PlaybackSessionLoss, TrackPreferenceWrite};
use bloom_models::{Chapter, MediaItem, MediaSegment, NetworkError, NetworkErrorKind, PlaybackDescriptor, PlaybackInfo, Shuffle, ShufflePage, ShuffleScope, TrickplayInfo, TrickplayTileInfo};
use bloom_player::{ApiResult, DescriptorRequest, PlaybackApi, Reachability, ThemeSongApi, ThemeSongs};
use bloom_services::{Library, Playback, ServiceError};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use url::Url;

/// A sheet of seek preview pictures is a few hundred kilobytes.
const MAX_SHEET: u64 = 32 << 20;

pub struct Server {
    reader: Reader,
    transport: HttpTransport,
    /// The connection that plays.
    target: Mutex<String>,
    /// Which connection opened a playback session: its last report is sent after another title,
    /// maybe on another server, started.
    sessions: Mutex<HashMap<String, String>>,
    /// The connection whose theme song is wanted.
    theme: Mutex<String>,
    /// Runs after the server was told that something stopped.
    stopped: Box<dyn Fn() + Send + Sync>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> { mutex.lock().unwrap_or_else(PoisonError::into_inner) }

fn known(error: ServiceError) -> NetworkError {
    let kind = match error {
        ServiceError::Request(error) => return *error,
        ServiceError::SessionChanged => NetworkErrorKind::Canceled,
        ServiceError::Unsupported(_) => NetworkErrorKind::Unsupported,
        ServiceError::InvalidResponse(_) => NetworkErrorKind::InvalidResponse,
        _ => NetworkErrorKind::Unknown,
    };
    NetworkError { user_message: error.user_message().to_owned(), ..NetworkError::transport(kind, "") }
}

impl Server {
    pub fn new(reader: Reader, transport: HttpTransport, stopped: impl Fn() + Send + Sync + 'static) -> Self { Self { reader, transport, target: Mutex::default(), sessions: Mutex::default(), theme: Mutex::default(), stopped: Box::new(stopped) } }

    /// What plays from now on is on this connection.
    pub fn play_on(&self, connection: &str) { connection.clone_into(&mut lock(&self.target)); }
    pub fn sing_on(&self, connection: &str) { connection.clone_into(&mut lock(&self.theme)); }

    fn library(&self) -> ApiResult<Library> { self.reader.library.of(Some(&self.connection_id())).map_err(known) }
    fn playback(&self) -> ApiResult<Playback> { self.reader.playback.of(Some(&self.connection_id())).map_err(known) }
    fn loaded(&self) -> Option<Library> { self.reader.library.loaded(&self.connection_id()) }

    fn opened(&self, descriptor: PlaybackDescriptor, connection: String) -> PlaybackDescriptor {
        let mut sessions = lock(&self.sessions);
        // Reports of titles that long ended do not come any more.
        if sessions.len() > 200 { sessions.clear(); }
        sessions.insert(descriptor.playback_session_id.clone(), connection);
        descriptor
    }

    fn download(&self, url: &Url, max_bytes: u64, options: &RequestOptions, redirects: Redirects) -> ApiResult<Vec<u8>> {
        let answer = self.transport.send(options, Request::get(url.as_str()).redirects(redirects).max_response_bytes(max_bytes)).map_err(NetworkError::from)?;
        if (200..300).contains(&answer.status) { Ok(answer.body) } else { Err(NetworkError::transport(NetworkErrorKind::InvalidResponse, "")) }
    }
}

impl PlaybackApi for Server {
    fn connection_id(&self) -> String { lock(&self.target).clone() }

    fn playback_info(&self, item: &str) -> ApiResult<PlaybackInfo> { self.playback()?.info(item).map_err(known) }
    fn additional_parts(&self, item: &str) -> ApiResult<Vec<MediaItem>> { self.playback()?.additional_parts(item).map_err(known) }

    fn descriptor(&self, request: &DescriptorRequest) -> ApiResult<PlaybackDescriptor> {
        let playback = self.playback()?;
        let descriptor = playback.start(&request.item_id, &request.source, request.selection, &request.play_session_id, &bloom_http::CancelToken::new()).map_err(known)?;
        Ok(self.opened(descriptor, playback.connection_id().to_owned()))
    }

    fn queued_sessions_expire(&self) -> bool { self.reader.playback.loaded(&self.connection_id()).is_some_and(|playback| playback.queued_sessions_expire()) }
    fn can_replan(&self) -> bool { self.reader.playback.loaded(&self.connection_id()).is_some_and(|playback| playback.can_replan()) }

    fn replan(&self, _: &str, session: &str, replan: &PlaybackReplan) -> ApiResult<PlaybackDescriptor> {
        let playback = self.playback()?;
        let descriptor = playback.replan(session, replan).map_err(known)?;
        Ok(self.opened(descriptor, playback.connection_id().to_owned()))
    }

    fn report(&self, report: &PlaybackReport) -> PlaybackSessionLoss {
        let connection = lock(&self.sessions).get(&report.playback_session_id).cloned().unwrap_or_else(|| self.connection_id());
        let loss = self.reader.playback.of(Some(&connection)).map_or(PlaybackSessionLoss::None, |playback| playback.tell(report.clone()));
        if report.event == PlaybackReportEvent::Stop { (self.stopped)(); }
        loss
    }

    fn chapters(&self, item: &str) -> ApiResult<Vec<Chapter>> { self.library()?.chapters(item).map_err(known) }
    fn media_segments(&self, item: &str, source: &str, early: &dyn Fn(Vec<MediaSegment>)) -> ApiResult<Vec<MediaSegment>> { Ok(self.playback()?.media_segments(item, source, |known| early(known.to_vec()))) }
    fn trickplay_info(&self, item: &str, source: &str) -> ApiResult<TrickplayInfo> { Ok(self.playback()?.trickplay(item, source)) }

    fn trickplay_tile(&self, item: &str, _: &str, info: &TrickplayTileInfo, tile: u32) -> ApiResult<Vec<u8>> {
        let url = self.playback()?.trickplay_tile_url(item, info.width, i32::try_from(tile).unwrap_or(i32::MAX)).ok_or_else(|| NetworkError::transport(NetworkErrorKind::Unsupported, ""))?;
        self.download(&url, MAX_SHEET, &RequestOptions::idempotent().attempt_timeout(Duration::from_secs(10)), Redirects::Follow)
    }

    fn track_preference_identity(&self) -> Option<String> {
        self.reader.auth.config().use_server_track_preferences().then_some(())?;
        self.reader.playback.loaded(&self.connection_id()).map(|playback| playback.identity())
    }
    fn write_track_preference(&self, write: &TrackPreferenceWrite) -> ApiResult<()> { self.playback()?.save_track_preference(write); Ok(()) }

    fn library_of(&self, item: &str) -> ApiResult<String> { self.library()?.library_of(item).map_err(known) }

    fn item(&self, item: &str) -> ApiResult<MediaItem> {
        let library = self.library()?;
        library.forget_item(item);
        library.detail(item).map_err(known)?.changed().map(|read| read.item).ok_or_else(|| NetworkError::transport(NetworkErrorKind::InvalidResponse, ""))
    }
    fn seasons(&self, series: &str) -> ApiResult<Vec<MediaItem>> { Ok(self.library()?.seasons(series, false).map_err(known)?.changed().unwrap_or_default().items) }
    fn episodes(&self, season: &str) -> ApiResult<Vec<MediaItem>> { Ok(self.library()?.season_episodes(season, false).map_err(known)?.changed().unwrap_or_default().items) }
    fn next_episode(&self, series: &str, after: &str) -> ApiResult<Option<MediaItem>> { self.library()?.next_unplayed_episode(series, Some(after)).map_err(known) }

    fn ping(&self) -> Reachability {
        match self.reader.auth.ping(Some(&self.connection_id())) {
            Ok(()) => Reachability::Reachable,
            Err(ServiceError::NotSignedIn | ServiceError::UnknownConnection | ServiceError::SessionChanged) => Reachability::SessionExpired,
            Err(error) => match error.http_status() { Some(401 | 403) => Reachability::SessionExpired, Some(status) if status < 500 => Reachability::Reachable, _ => Reachability::Unreachable },
        }
    }

    fn can_shuffle(&self, scope: &ShuffleScope) -> bool { self.loaded().is_some_and(|library| library.supports_shuffle(scope.kind)) }
    fn has_server_shuffle(&self) -> bool { self.loaded().is_some_and(|library| library.has_server_shuffle()) }
    fn create_shuffle(&self, scope: &ShuffleScope) -> ApiResult<Shuffle> { self.library()?.create_shuffle(scope).map_err(known) }
    fn read_shuffle(&self, id: &str) -> ApiResult<Shuffle> { self.library()?.shuffle(id).map_err(known) }
    fn advance_shuffle(&self, id: &str, current: &str) -> ApiResult<Shuffle> { self.library()?.advance_shuffle(id, current).map_err(known) }
    fn skip_shuffle_item(&self, id: &str, next: &str) -> ApiResult<Shuffle> { self.library()?.skip_shuffle_item(id, next).map_err(known) }
    fn delete_shuffle(&self, id: &str) -> ApiResult<()> { self.library()?.delete_shuffle(id).map_err(known) }
    fn shuffle_page(&self, scope: &ShuffleScope, count: usize) -> ApiResult<ShufflePage> { self.library()?.shuffle_items(scope, i32::try_from(count).unwrap_or(i32::MAX)).map_err(known) }
}

impl ThemeSongApi for Server {
    fn theme_songs(&self, series: &str) -> ApiResult<ThemeSongs> {
        let connection = lock(&self.theme).clone();
        let songs = self.reader.library.of(Some(&connection)).and_then(|library| library.theme_songs(series)).map_err(known)?;
        Ok(ThemeSongs { urls: songs.urls.iter().filter_map(|url| Url::parse(url.expose()).ok()).collect(), single_use: songs.single_use })
    }

    fn download_theme(&self, url: &Url, max_bytes: usize, deadline: Duration) -> ApiResult<Vec<u8>> {
        // The address works once, so it is neither asked for again nor sent elsewhere.
        self.download(url, max_bytes as u64, &RequestOptions::default().attempt_timeout(deadline), Redirects::Manual)
    }
}
