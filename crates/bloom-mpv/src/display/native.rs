//! The Windows display API. All changes run on one process-wide thread, so an outdated switch can
//! never overtake a newer restore, and nobody has to wait for a call that hangs.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Gdi::{
    CDS_FULLSCREEN, CDS_TYPE, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY,
    ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
};
use windows_core::PCWSTR;

use super::{DisplayError, rates};
use crate::child::Cancel;

const SETTLE_POLL: Duration = Duration::from_millis(50);

/// False once the operation was replaced or ran out of time.
pub(super) type Guard<'a> = &'a dyn Fn() -> bool;

type Job = Box<dyn FnOnce() + Send>;

/// Runs `job` after everything queued before it, whether or not anybody still waits.
pub(super) fn queue(job: impl FnOnce() + Send + 'static) {
    static WORKER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        let started = std::thread::Builder::new().name("bloom-display".into()).spawn(move || for job in jobs { job(); });
        if let Err(error) = started { log::error!("no thread for display changes: {error}"); }
        Mutex::new(sender)
    });
    let _ = worker.lock().unwrap().send(Box::new(job));
}

/// Runs `job` on the display thread and waits for it until the deadline or a cancel.
pub(super) fn run<T: Send + Sync + 'static>(
    cancel: &Cancel, deadline: Duration, job: impl FnOnce(Guard) -> Result<T, DisplayError> + Send + 'static,
) -> Result<T, DisplayError> {
    let slot = Arc::new(Mutex::new(None));
    let (answer, token) = (slot.clone(), cancel.clone());
    queue(move || {
        let result = if token.is_cancelled() { Err(DisplayError::Superseded) } else { job(&|| !token.is_cancelled()) };
        *answer.lock().unwrap() = Some(result);
        token.wake();
    });
    if cancel.wait(Instant::now() + deadline, || slot.lock().unwrap().is_some()) { return Err(DisplayError::Superseded); }
    let answer = slot.lock().unwrap().take();
    answer.unwrap_or_else(|| {
        // Keeps a job that is still queued or polling from changing the display later.
        cancel.cancel();
        Err(DisplayError::TimedOut)
    })
}

fn check(guard: Guard) -> Result<(), DisplayError> { if guard() { Ok(()) } else { Err(DisplayError::Superseded) } }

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

/// Whether the display runs in advanced colour, which is how Windows does HDR.
fn hdr_state(path: &DISPLAYCONFIG_PATH_INFO) -> Option<bool> {
    let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size: size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        },
        ..Default::default()
    };
    // SAFETY: the header starts a structure of the size and type it names; the union is plain bits.
    // The second bit is `advancedColorEnabled`.
    unsafe { (DisplayConfigGetDeviceInfo(&mut info.header) == 0).then(|| info.Anonymous.value & 0b10 != 0) }
}

pub(super) fn is_hdr_enabled() -> bool { active_paths().is_ok_and(|paths| paths.iter().any(|path| hdr_state(path) == Some(true))) }

/// Switches every active display and waits until each one reports the new state.
pub(super) fn set_hdr(enabled: bool, deadline: Duration, guard: Guard) -> Result<(), DisplayError> {
    check(guard)?;
    let until = Instant::now() + deadline;
    let paths = active_paths()?;
    let (mut handled, mut failure) = (false, None);
    for path in &paths {
        check(guard)?;
        let target = path.targetInfo.id;
        let before = hdr_state(path);
        if before == Some(enabled) { handled = true; continue; }
        if before.is_none() { failure = Some(format!("display {target} does not tell its HDR state")); }

        let mut request = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
                size: size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: target,
            },
            ..Default::default()
        };
        request.Anonymous.value = u32::from(enabled);
        // SAFETY: the header starts a structure of the size and type it names.
        let result = unsafe { DisplayConfigSetDeviceInfo(&request.header) };
        log::info!("HDR {} for display {target}: result {result}", if enabled { "on" } else { "off" });
        if result != 0 { failure = Some(format!("display {target} refused the HDR switch: error {result}")); continue; }
        handled = true;
        while hdr_state(path) != Some(enabled) {
            check(guard)?;
            if Instant::now() >= until { failure = Some(format!("display {target} did not settle after the HDR switch")); break; }
            std::thread::sleep(SETTLE_POLL);
        }
    }
    match failure {
        Some(reason) => Err(DisplayError::Failed(reason)),
        None if handled => Ok(()),
        None => Err(DisplayError::Failed("no active display".into())),
    }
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
