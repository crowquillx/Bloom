//! Any desktop on X11, through RandR. X11 has no HDR.

use x11rb::connection::Connection;
use x11rb::protocol::randr::{ConnectionExt as _, GetCrtcInfoReply, ModeFlag, ModeInfo, SetConfig};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

use super::super::desktop::{Desktop, Hdr, Mode, Screen};

pub(super) struct X11;

pub(super) fn failed(error: impl std::fmt::Display) -> String { format!("X11: {error}") }

pub(super) fn connect() -> Result<(RustConnection, Window), String> {
    let (connection, screen) = x11rb::connect(None).map_err(failed)?;
    let root = connection.setup().roots.get(screen).ok_or("X11 has no screen")?.root;
    Ok((connection, root))
}

/// The middle of the window that has the focus.
fn focus(connection: &RustConnection, root: Window) -> Option<(i32, i32)> {
    let atom = connection.intern_atom(true, b"_NET_ACTIVE_WINDOW").ok()?.reply().ok()?.atom;
    let window = connection.get_property(false, root, atom, AtomEnum::WINDOW, 0, 1).ok()?.reply().ok()?.value32()?.next()?;
    let size = connection.get_geometry(window).ok()?.reply().ok()?;
    let place = connection.translate_coordinates(window, root, 0, 0).ok()?.reply().ok()?;
    Some((i32::from(place.dst_x) + i32::from(size.width) / 2, i32::from(place.dst_y) + i32::from(size.height) / 2))
}

fn mode(info: &ModeInfo) -> Option<Mode> {
    let flags = info.mode_flags;
    if flags.contains(ModeFlag::INTERLACE) || info.htotal == 0 || info.vtotal == 0 { return None; }
    let lines = f64::from(info.vtotal) * if flags.contains(ModeFlag::DOUBLE_SCAN) { 2.0 } else { 1.0 };
    let hz = f64::from(info.dot_clock) / (f64::from(info.htotal) * lines);
    // A virtual screen has no clock.
    if hz < 1.0 { return None; }
    Some(Mode { width: info.width.into(), height: info.height.into(), refresh: (hz * 1000.0).round() as u32, id: info.id.to_string() })
}

/// An output that is on.
struct Lit { name: String, crtc: u32, shows: GetCrtcInfoReply, modes: Vec<Mode>, primary: bool }

fn lit(connection: &RustConnection, root: Window) -> Result<(Vec<Lit>, u32), String> {
    let resources = connection.randr_get_screen_resources_current(root).map_err(failed)?.reply().map_err(failed)?;
    let known: Vec<Mode> = resources.modes.iter().filter_map(mode).collect();
    let primary = connection.randr_get_output_primary(root).map_err(failed)?.reply().map_err(failed)?.output;
    let mut outputs = Vec::new();
    for id in &resources.outputs {
        let output = connection.randr_get_output_info(*id, resources.config_timestamp).map_err(failed)?.reply().map_err(failed)?;
        if output.crtc == 0 { continue; }
        let shows = connection.randr_get_crtc_info(output.crtc, resources.config_timestamp).map_err(failed)?.reply().map_err(failed)?;
        let modes = known.iter().filter(|mode| output.modes.iter().any(|id| id.to_string() == mode.id)).cloned().collect();
        outputs.push(Lit { name: String::from_utf8_lossy(&output.name).into_owned(), crtc: output.crtc, shows, modes, primary: *id == primary });
    }
    Ok((outputs, resources.config_timestamp))
}

impl Desktop for X11 {
    fn name(&self) -> String { "X11 RandR".into() }

    fn screens(&self) -> Result<Vec<Screen>, String> {
        let (connection, root) = connect()?;
        let (outputs, _) = lit(&connection, root)?;
        let focus = focus(&connection, root);
        Ok(outputs.into_iter().map(|output| {
            let (x, y) = (i32::from(output.shows.x), i32::from(output.shows.y));
            let (right, bottom) = (x + i32::from(output.shows.width), y + i32::from(output.shows.height));
            Screen {
                mode: output.modes.iter().find(|mode| mode.id == output.shows.mode.to_string()).cloned(),
                hdr: Hdr::Unsupported,
                focused: focus.is_some_and(|(at, down)| (x..right).contains(&at) && (y..bottom).contains(&down)),
                primary: output.primary,
                modes: output.modes,
                name: output.name,
            }
        }).collect())
    }

    fn set_hdr(&self, _: &str, _: bool) -> Result<(), String> { Err("X11 has no HDR".into()) }

    fn set_mode(&self, screen: &str, mode: &Mode) -> Result<(), String> {
        let (connection, root) = connect()?;
        let (outputs, timestamp) = lit(&connection, root)?;
        let output = outputs.into_iter().find(|output| output.name == screen).ok_or_else(|| format!("{screen} is gone"))?;
        let id = mode.id.parse().map_err(|_| "this is no X11 mode")?;
        let shows = output.shows;
        // The size stays, so neither the X11 screen nor the other outputs have to move.
        let answer = connection.randr_set_crtc_config(output.crtc, x11rb::CURRENT_TIME, timestamp, shows.x, shows.y, id, shows.rotation, &shows.outputs)
            .map_err(failed)?.reply().map_err(failed)?;
        if answer.status == SetConfig::SUCCESS { Ok(()) } else { Err(format!("X11 refused the mode: {:?}", answer.status)) }
    }
}
