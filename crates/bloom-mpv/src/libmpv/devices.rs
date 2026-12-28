//! Lists audio outputs without playing anything.

use std::sync::Mutex;

use super::api::Api;
use super::engine::Core;
use crate::event::audio_devices;
use crate::runtime::AudioDevice;

type Waiter = Box<dyn FnOnce(Vec<AudioDevice>) + Send>;

/// Asks a temporary, unconfigured core. Drivers may block for a long time and cannot be cancelled,
/// so this runs on a thread nobody waits for, one at a time; callers meanwhile share the answer.
pub(super) fn list(api: &'static Api, done: impl FnOnce(Vec<AudioDevice>) + Send + 'static) {
    static WAITING: Mutex<Option<Vec<Waiter>>> = Mutex::new(None);
    {
        let mut waiting = WAITING.lock().unwrap();
        if let Some(waiting) = &mut *waiting { waiting.push(Box::new(done)); return; }
        *waiting = Some(vec![Box::new(done)]);
    }
    let work = move || {
        let devices = query(api).unwrap_or_default();
        let waiting = WAITING.lock().unwrap().take().unwrap_or_default();
        for done in waiting { done(devices.clone()); }
    };
    if std::thread::Builder::new().name("bloom-audio-list".into()).spawn(work).is_err() { *WAITING.lock().unwrap() = None; }
}

fn query(api: &'static Api) -> Option<Vec<AudioDevice>> {
    let core = Core::create(api)?;
    for (name, value) in [("config", "no"), ("terminal", "no"), ("idle", "yes"), ("load-scripts", "no"), ("ytdl", "no"), ("input-default-bindings", "no")] {
        let _ = core.set_option(name, value);
    }
    let devices = core.initialize().ok().and_then(|()| core.property("audio-device-list"));
    core.destroy();
    audio_devices(&devices?)
}
