//! The Windows display API.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, LUID};
use windows::Win32::Graphics::Gdi::{
    CDS_FULLSCREEN, CDS_TYPE, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY,
    ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
};
use windows_core::PCWSTR;

use super::several::{self, Refusal};
use super::worker::{Guard, SETTLE_POLL, check};
use super::{DisplayError, rates};

fn active_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>, DisplayError> {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: both counts are valid for writes.
    let result = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) };
    if result != ERROR_SUCCESS { return Err(DisplayError::Failed(format!("cannot size the display configuration: error {}", result.0))); }
    let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
    let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
    // SAFETY: the buffers hold as many entries as the counts say.
    let result = unsafe {
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path_list.as_mut_ptr(), &mut modes, mode_list.as_mut_ptr(), None)
    };
    if result != ERROR_SUCCESS { return Err(DisplayError::Failed(format!("cannot read the display configuration: error {}", result.0))); }
    path_list.truncate(paths as usize);
    Ok(path_list)
}

/// A display as Windows names it: the adapter's id in two parts, and the target on it.
type Target = (u32, i32, u32);
/// The displays Bloom turned HDR on for. Shared with the worker, which may outlive the call.
pub(super) type Switched = Arc<Mutex<Vec<Target>>>;

fn target(path: &DISPLAYCONFIG_PATH_INFO) -> Target { (path.targetInfo.adapterId.LowPart, path.targetInfo.adapterId.HighPart, path.targetInfo.id) }

fn adapter(target: &Target) -> LUID { LUID { LowPart: target.0, HighPart: target.1 } }

/// Whether the display can run in advanced colour, which is how Windows does HDR, and whether it does.
fn hdr_state(target: &Target) -> Option<(bool, bool)> {
    let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size: size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
            adapterId: adapter(target),
            id: target.2,
        },
        ..Default::default()
    };
    // SAFETY: the header starts a structure of the size and type it names; the union is plain bits.
    // The first bit is `advancedColorSupported`, the second `advancedColorEnabled`.
    unsafe { (DisplayConfigGetDeviceInfo(&mut info.header) == 0).then_some((info.Anonymous.value & 0b01 != 0, info.Anonymous.value & 0b10 != 0)) }
}

fn is_on(target: &Target) -> Option<bool> { hdr_state(target).map(|(_, on)| on) }

pub(super) fn is_hdr_enabled() -> bool { active_paths().is_ok_and(|paths| paths.iter().any(|path| is_on(&target(path)) == Some(true))) }

/// Turns HDR on for every active display that can do it, or off for those in `switched`, and waits
/// until each one reports the new state.
pub(super) fn set_hdr(enabled: bool, switched: &Switched, deadline: Duration, guard: Guard) -> Result<(), DisplayError> {
    check(guard)?;
    let until = Instant::now() + deadline;
    let displays: Vec<(Target, Option<bool>)> = active_paths()?.iter().map(target).filter_map(|target| match hdr_state(&target) {
        Some((false, false)) => None,
        state => Some((target, state.map(|(_, on)| on))),
    }).collect();
    if enabled && displays.is_empty() { return Err(DisplayError::Failed("no active display does HDR".into())); }
    // Only this thread changes the list.
    let mut switched = switched.lock().unwrap_or_else(PoisonError::into_inner);
    let result = several::switch(&displays, &mut switched, enabled, |target| set_display_hdr(target, enabled, until, guard));
    check(guard)?;
    result.map_err(DisplayError::Failed)
}

fn set_display_hdr(target: &Target, enabled: bool, until: Instant, guard: Guard) -> Result<(), Refusal> {
    let name = target.2;
    if !guard() { return Err(Refusal::Unchanged(format!("display {name} was not switched any more"))); }
    let mut request = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
            size: size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>() as u32,
            adapterId: adapter(target),
            id: name,
        },
        ..Default::default()
    };
    request.Anonymous.value = u32::from(enabled);
    // SAFETY: the header starts a structure of the size and type it names.
    let result = unsafe { DisplayConfigSetDeviceInfo(&request.header) };
    log::info!("HDR {} for display {name}: result {result}", if enabled { "on" } else { "off" });
    if result != 0 { return Err(Refusal::Unchanged(format!("display {name} refused the HDR switch: error {result}"))); }
    while is_on(target) != Some(enabled) {
        if !guard() || Instant::now() >= until { return Err(Refusal::Unclear(format!("display {name} did not settle after the HDR switch"))); }
        std::thread::sleep(SETTLE_POLL);
    }
    Ok(())
}

fn current_mode() -> Option<DEVMODEW> {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: the structure names its size.
    unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool().then_some(mode)
}

/// 0 and 1 stand for the hardware's default rate.
pub(super) fn refresh_rate() -> Option<f64> {
    current_mode().map(|mode| mode.dmDisplayFrequency).filter(|rate| *rate > 1).map(f64::from)
}

pub(super) fn set_refresh_rate(hz: f64, guard: Guard) -> Result<(), DisplayError> {
    check(guard)?;
    let mut mode = current_mode().ok_or_else(|| DisplayError::Failed("cannot read the display mode".into()))?;
    mode.dmFields = DM_DISPLAYFREQUENCY;
    // Windows names the 23.976 Hz mode 23. Only without one does the rounded rate have to do.
    let mut failure = String::new();
    for rate in rates::fractional_family(hz).into_iter().chain([hz.round() as i32]) {
        check(guard)?;
        mode.dmDisplayFrequency = rate as u32;
        // Not written to the registry, so its defaults stay a way back.
        // SAFETY: the mode is a complete structure from the system.
        let result = unsafe { ChangeDisplaySettingsExW(PCWSTR::null(), Some(&mode), None, CDS_FULLSCREEN, None) };
        if result == DISP_CHANGE_SUCCESSFUL { log::info!("display set to {rate} Hz for {hz}"); return Ok(()); }
        failure = format!("the display refused {rate} Hz: error {}", result.0);
        log::info!("{failure}");
    }
    Err(DisplayError::Failed(failure))
}

pub(super) fn restore_refresh_rate(target: f64, guard: Guard) -> Result<(), DisplayError> {
    if target > 0.0 {
        match set_refresh_rate(target, guard) {
            Err(DisplayError::Failed(reason)) => log::warn!("{reason}; returning to the registry's display settings"),
            other => return other,
        }
    }
    check(guard)?;
    // SAFETY: no mode means the registry's.
    let result = unsafe { ChangeDisplaySettingsExW(PCWSTR::null(), None, None, CDS_TYPE(0), None) };
    if result == DISP_CHANGE_SUCCESSFUL { Ok(()) } else { Err(DisplayError::Failed(format!("cannot restore the display settings: error {}", result.0))) }
}
