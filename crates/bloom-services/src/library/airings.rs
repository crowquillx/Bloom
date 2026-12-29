//! Episodes to air: the Upcoming page, and the next airing on a series' page.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_config::logging::category::LIBRARY;
use bloom_models::Airing;
use bloom_models::jiff::civil::Date;
use bloom_models::jiff::tz::TimeZone;
use bloom_models::jiff::{Timestamp, ToSpan, Zoned};
use bloom_models::provider::{CatalogMetadata, ProviderCapability, ProviderCatalogOperation as Operation};

use super::{Library, LibraryService};
use crate::error::{Result, ServiceError};
use crate::memo::Memo;
use crate::sync::lock;

/// Today and this many days after it.
const WINDOW_DAYS: i32 = 30;
const PAGE_SIZE: i32 = 200;
const MAX_PAGES: i32 = 5;
const CALENDAR_LIFETIME: Duration = Duration::from_secs(12 * 60);
const MAX_CALENDARS: usize = 8;
/// One airing in the window is enough to offer the calendar.
const PROBE_PAGE_SIZE: i32 = 20;
const PROBE_LIFETIME: Duration = Duration::from_secs(4 * 60 * 60);
const PROBE_RETRY: Duration = Duration::from_secs(10 * 60);

/// Whether the server lists episodes to air at all, kept while it is asked again.
#[derive(Default)]
pub(super) struct Probe(Mutex<Option<bool>>);

#[derive(Default)]
pub(super) struct Calendars {
    /// By day and zone.
    read: Mutex<HashMap<String, Arc<Memo<Calendar>>>>,
    /// When the probe is repeated.
    probe_due: Mutex<Option<Duration>>,
    probing: Mutex<()>,
}

#[derive(Clone)]
struct Calendar {
    read_at: Duration,
    airings: Arc<[Airing]>,
}

/// The Upcoming page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpcomingAirings {
    /// Soonest first.
    pub airings: Vec<Airing>,
    /// The provider has filters to choose from.
    pub filterable: bool,
}

struct Window<'a> {
    start: Date,
    filter: &'a str,
    page_size: i32,
    /// Enough once an airing in the window was found.
    any: bool,
}

impl Library {
    /// Whether the Upcoming page has something to show. A Jellyfin server lists episodes to air
    /// only when it is set up to, so this is false until [`Self::probe_airings`] found one.
    pub fn supports_upcoming_airings(&self) -> bool {
        self.supports(ProviderCapability::AiringCalendar)
            && (!self.session.adapter().airing_calendar_needs_probe()
                || lock(&self.account.airing_probe.0).unwrap_or(false))
    }

    /// Finds out whether the server lists episodes to air, unless it answered lately.
    pub fn probe_airings(&self) {
        if !self.supports(ProviderCapability::AiringCalendar) || !self.session.adapter().airing_calendar_needs_probe() {
            return;
        }
        let calendars = &self.cache.calendars;
        let _probing = lock(&calendars.probing);
        if lock(&calendars.probe_due).is_some_and(|due| self.now() < due) {
            return;
        }
        let window = Window { start: Zoned::now().date(), filter: "", page_size: PROBE_PAGE_SIZE, any: true };
        let answer = self.read_airings(&window);
        if matches!(answer, Err(ServiceError::SessionChanged)) {
            return;
        }
        // A failed probe keeps the last answer and is repeated sooner.
        let again = if answer.is_ok() { PROBE_LIFETIME } else { PROBE_RETRY };
        *lock(&calendars.probe_due) = Some(self.now() + again);
        self.service.schedule_probe(again);
        if let Ok(answer) = answer {
            let zone = TimeZone::system();
            let found = answer.airings.iter().any(|airing| window.holds(airing, &zone));
            let before = lock(&self.account.airing_probe.0).replace(found);
            if before != Some(found) {
                self.support_changed();
            }
        }
    }

    /// The next episode of a series to air within 30 days. Every page shares one calendar read.
    pub fn next_airing(&self, series_id: &str) -> Result<Option<Airing>> {
        self.probe_airings();
        if series_id.is_empty() || !self.supports_upcoming_airings() {
            return Ok(None);
        }
        let now = Zoned::now();
        let start = now.date();
        let key = format!("{start}\n{}", viewer_zone(&now).0);
        let calendar = {
            let mut read = lock(&self.cache.calendars.read);
            if read.len() >= MAX_CALENDARS && !read.contains_key(&key) {
                read.clear();
            }
            read.entry(key).or_default().clone()
        };
        let calendar = calendar.get_or_read(
            |calendar| self.now() < calendar.read_at + CALENDAR_LIFETIME,
            || {
                // Every title, whatever the Upcoming page is filtered by.
                let window = Window { start, filter: "", page_size: PAGE_SIZE, any: false };
                let airings = self.read_airings(&window)?.airings.into();
                Ok::<_, ServiceError>(Calendar { read_at: self.now(), airings })
            },
        )?;
        Ok(next_airing_for(&calendar.airings, series_id, &now, Some(WINDOW_DAYS)).cloned())
    }

    /// Today's airings and those of the next 30 days. `filter` is one of the provider's presets,
    /// or empty.
    pub fn upcoming_airings(&self, filter: &str) -> Result<UpcomingAirings> {
        self.probe_airings();
        if !self.supports_upcoming_airings() {
            return Err(ServiceError::Unsupported("This server has no airing calendar.".into()));
        }
        self.read_airings(&Window { start: Zoned::now().date(), filter, page_size: PAGE_SIZE, any: false })
    }

    fn read_airings(&self, window: &Window) -> Result<UpcomingAirings> {
        let now = Zoned::now();
        let (mut zone, mut may_fall_back) = viewer_zone(&now);
        let mut found = UpcomingAirings::default();
        let mut start_index = 0;
        for page in 1.. {
            let read_page = |time_zone_id: &str| {
                self.read(Operation::UpcomingAirings {
                    start: window.start,
                    time_zone_id: time_zone_id.to_owned(),
                    filter: window.filter.to_owned(),
                    start_index,
                    limit: window.page_size,
                })
            };
            let response = match read_page(&zone) {
                Err(error)
                    if may_fall_back
                        && error.network().is_some_and(|error| self.session.adapter().rejects_time_zone(error)) =>
                {
                    // The server's zone list is older than the viewer's: name their offset.
                    may_fall_back = false;
                    zone = offset_time_zone_id(&now).ok_or(error)?;
                    read_page(&zone)
                }
                answer => answer,
            }?;
            let airings = self.session.adapter().map_airings(&response.raw_items, self.connection_id());
            let (filterable, paged) = match response.metadata {
                CatalogMetadata::UpcomingAirings { filterable, paged } => (filterable, paged),
                _ => (false, false),
            };
            found.filterable = filterable;
            let read = super::items::count(&response.raw_items);
            // Soonest first, so a page that ends after the window is the last one needed.
            let past_window = airings
                .last()
                .and_then(|airing| local_day(airing, now.time_zone()))
                .is_some_and(|day| day > window.last_day());
            let enough = window.any && airings.iter().any(|airing| window.holds(airing, now.time_zone()));
            found.airings.extend(airings);
            if !paged || read < window.page_size || past_window || enough {
                break;
            }
            if page == MAX_PAGES {
                log::warn!(target: LIBRARY, "Left out airings after the first {MAX_PAGES} pages");
                break;
            }
            start_index += read;
        }
        Ok(found)
    }
}

impl LibraryService {
    /// Probes the active connection in the background.
    pub(super) fn probe_active_airings(&self) {
        let weak = Arc::downgrade(&self.0);
        self.0.auth.executor().spawn(move || {
            if let Some(library) = Self::upgrade(&weak).and_then(|service| service.active().ok()) {
                library.probe_airings();
            }
        });
    }

    fn schedule_probe(&self, after: Duration) {
        let weak = Arc::downgrade(&self.0);
        let timer = self.0.auth.timers().after(after, move || {
            if let Some(service) = Self::upgrade(&weak) {
                service.probe_active_airings();
            }
        });
        *lock(&self.0.probe_timer) = Some(timer);
    }
}

impl Window<'_> {
    fn last_day(&self) -> Date {
        self.start.saturating_add(WINDOW_DAYS.days())
    }

    fn holds(&self, airing: &Airing, zone: &TimeZone) -> bool {
        local_day(airing, zone).is_some_and(|day| self.start <= day && day <= self.last_day())
    }
}

/// The viewer's zone as servers name zones, and whether to retry with their offset when the server
/// does not know it. Days are reckoned in it.
fn viewer_zone(now: &Zoned) -> (String, bool) {
    match now.time_zone().iana_name().filter(|name| is_iana_name(name)) {
        Some(name) => (name.to_owned(), true),
        None => (offset_time_zone_id(now).unwrap_or_default(), false),
    }
}

/// The Etc zone of the viewer's whole-hour offset now. The names invert the sign: UTC-5 is
/// `Etc/GMT+5`. `None` for an offset off the hour, which no Etc zone names.
fn offset_time_zone_id(now: &Zoned) -> Option<String> {
    let offset = now.offset().seconds();
    let hours = offset / 3600;
    match hours {
        _ if offset % 3600 != 0 => None,
        0 => Some("Etc/UTC".to_owned()),
        -12..=14 => Some(format!("Etc/GMT{:+}", -hours)),
        _ => None,
    }
}

/// `UTC` or `Area/Place`, not an abbreviation such as `EST5EDT`.
fn is_iana_name(name: &str) -> bool {
    let mut parts = name.split('/');
    let area = parts.next().unwrap_or_default();
    let is_place = |part: &str| {
        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-'))
    };
    name == "UTC"
        || (!area.is_empty()
            && area.bytes().all(|byte| byte.is_ascii_alphabetic())
            && name.contains('/')
            && parts.all(is_place))
}

fn instant(airing: &Airing) -> Option<Timestamp> {
    airing.air_at.parse().ok()
}

/// The day an airing falls on for the viewer.
fn local_day(airing: &Airing, zone: &TimeZone) -> Option<Date> {
    match instant(airing) {
        Some(instant) => Some(instant.to_zoned(zone.clone()).date()),
        None => airing.air_date.parse().ok(),
    }
}

/// The first airing of a series still ahead, at most `window_days` days away. One without a time
/// counts until its day is over.
pub fn next_airing_for<'a>(
    airings: &'a [Airing],
    series_id: &str,
    now: &Zoned,
    window_days: Option<i32>,
) -> Option<&'a Airing> {
    let zone = now.time_zone();
    let last_day = window_days.map_or(Date::MAX, |days| now.date().saturating_add(days.days()));
    airings
        .iter()
        .filter(|airing| airing.series_id == series_id)
        .filter_map(|airing| {
            let day = local_day(airing, zone).filter(|day| *day <= last_day)?;
            let at = match instant(airing) {
                Some(instant) => (instant > now.timestamp()).then_some(instant),
                None if day < now.date() => None,
                None => Some(day.to_zoned(zone.clone()).ok()?.timestamp()),
            }?;
            Some((at, airing))
        })
        .min_by_key(|(at, _)| *at)
        .map(|(_, airing)| airing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_have_etc_names_on_the_hour() {
        let at = |zone: &str| offset_time_zone_id(&format!("2026-11-05T12:00[{zone}]").parse().unwrap());
        // Etc names invert the sign.
        assert_eq!(at("America/New_York").as_deref(), Some("Etc/GMT+5"));
        assert_eq!(at("Europe/Berlin").as_deref(), Some("Etc/GMT-1"));
        assert_eq!(at("UTC").as_deref(), Some("Etc/UTC"));
        assert_eq!(at("Pacific/Kiritimati").as_deref(), Some("Etc/GMT-14"));
        assert_eq!(at("Asia/Kolkata"), None);
    }
}
