//! The part of libmpv's C API Bloom uses, from `mpv/client.h` and `mpv/render.h`.

use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::path::PathBuf;
use std::sync::OnceLock;

use libloading::Library;

#[repr(C)]
pub(super) struct Handle { _opaque: [u8; 0] }

pub(super) mod format {
    use std::ffi::c_int;
    pub const STRING: c_int = 1;
    pub const FLAG: c_int = 3;
    pub const INT64: c_int = 4;
    pub const DOUBLE: c_int = 5;
    pub const NODE: c_int = 6;
    pub const NODE_ARRAY: c_int = 7;
    pub const NODE_MAP: c_int = 8;
}

pub(super) mod event_id {
    use std::ffi::c_int;
    pub const NONE: c_int = 0;
    pub const SHUTDOWN: c_int = 1;
    pub const LOG_MESSAGE: c_int = 2;
    pub const GET_PROPERTY_REPLY: c_int = 3;
    pub const SET_PROPERTY_REPLY: c_int = 4;
    pub const COMMAND_REPLY: c_int = 5;
    pub const START_FILE: c_int = 6;
    pub const END_FILE: c_int = 7;
    pub const FILE_LOADED: c_int = 8;
    pub const IDLE: c_int = 11;
    pub const CLIENT_MESSAGE: c_int = 16;
    pub const PLAYBACK_RESTART: c_int = 21;
    pub const PROPERTY_CHANGE: c_int = 22;
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) union NodeValue {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double: f64,
    pub list: *mut NodeList,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Node { pub value: NodeValue, pub format: c_int }

impl Node {
    pub const NONE: Self = Self { value: NodeValue { int64: 0 }, format: 0 };
}

#[repr(C)]
pub(super) struct NodeList { pub count: c_int, pub values: *mut Node, pub keys: *mut *mut c_char }

#[repr(C)]
pub(super) struct Event { pub id: c_int, pub error: c_int, pub userdata: u64, pub data: *mut c_void }

#[repr(C)]
pub(super) struct EventProperty { pub name: *const c_char, pub format: c_int, pub data: *mut c_void }

#[repr(C)]
pub(super) struct EventLog { pub prefix: *const c_char, pub level: *const c_char, pub text: *const c_char, pub level_number: c_int }

/// Only the leading fields, which every version has.
#[repr(C)]
pub(super) struct EventEndFile { pub reason: c_int, pub error: c_int }

#[repr(C)]
pub(super) struct EventClientMessage { pub count: c_int, pub args: *const *const c_char }

#[repr(C)]
pub(super) struct RenderContext { _opaque: [u8; 0] }

#[repr(C)]
pub(super) struct RenderParam { pub kind: c_int, pub data: *mut c_void }

macro_rules! functions {
    ($($field:ident = $symbol:literal: fn($($arg:ty),*) $(-> $result:ty)?;)*) => {
        /// The loaded library's functions. Lives as long as the process: unloading a library that
        /// may still run threads is not safe.
        // Windows draws into a window instead of using the render functions.
        #[cfg_attr(windows, allow(dead_code))]
        pub(crate) struct Api { $(pub(super) $field: unsafe extern "C" fn($($arg),*) $(-> $result)?,)* pub library: Option<PathBuf> }

        impl Api {
            fn resolve(library: &Library) -> Result<Self, libloading::Error> {
                // SAFETY: the signatures are those of libmpv's stable client API, version 2.
                unsafe { Ok(Self { $($field: *library.get(concat!($symbol, "\0").as_bytes())?,)* library: None }) }
            }

            /// For tests, which replace the functions they expect to be called.
            #[cfg(test)]
            pub(super) fn stub() -> Self {
                Self {
                    $($field: {
                        unsafe extern "C" fn unexpected($(_: $arg),*) $(-> $result)? { panic!(concat!("unexpected call of ", $symbol)) }
                        unexpected
                    },)*
                    library: None,
                }
            }
        }
    };
}

functions! {
    client_api_version = "mpv_client_api_version": fn() -> c_ulong;
    error_string = "mpv_error_string": fn(c_int) -> *const c_char;
    create = "mpv_create": fn() -> *mut Handle;
    initialize = "mpv_initialize": fn(*mut Handle) -> c_int;
    terminate_destroy = "mpv_terminate_destroy": fn(*mut Handle);
    set_option = "mpv_set_option": fn(*mut Handle, *const c_char, c_int, *mut c_void) -> c_int;
    set_option_string = "mpv_set_option_string": fn(*mut Handle, *const c_char, *const c_char) -> c_int;
    command = "mpv_command": fn(*mut Handle, *const *const c_char) -> c_int;
    command_node_async = "mpv_command_node_async": fn(*mut Handle, u64, *mut Node) -> c_int;
    set_property_async = "mpv_set_property_async": fn(*mut Handle, u64, *const c_char, c_int, *mut c_void) -> c_int;
    get_property = "mpv_get_property": fn(*mut Handle, *const c_char, c_int, *mut c_void) -> c_int;
    get_property_async = "mpv_get_property_async": fn(*mut Handle, u64, *const c_char, c_int) -> c_int;
    observe_property = "mpv_observe_property": fn(*mut Handle, u64, *const c_char, c_int) -> c_int;
    request_log_messages = "mpv_request_log_messages": fn(*mut Handle, *const c_char) -> c_int;
    wait_event = "mpv_wait_event": fn(*mut Handle, f64) -> *mut Event;
    wakeup = "mpv_wakeup": fn(*mut Handle);
    free_node_contents = "mpv_free_node_contents": fn(*mut Node);
    render_context_create = "mpv_render_context_create": fn(*mut *mut RenderContext, *mut Handle, *mut RenderParam) -> c_int;
    render_context_set_update_callback = "mpv_render_context_set_update_callback": fn(*mut RenderContext, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void);
    render_context_update = "mpv_render_context_update": fn(*mut RenderContext) -> u64;
    render_context_render = "mpv_render_context_render": fn(*mut RenderContext, *mut RenderParam) -> c_int;
    render_context_free = "mpv_render_context_free": fn(*mut RenderContext);
}

impl Api {
    /// Loads libmpv on first use. The outcome is final for this process.
    pub fn load() -> Result<&'static Self, &'static str> {
        static API: OnceLock<Result<Api, String>> = OnceLock::new();
        API.get_or_init(|| {
            let mut failure = "no libmpv found".to_owned();
            for path in candidates() {
                match open(&path).and_then(|library| Ok((Self::resolve(&library)?, library))) {
                    Ok((mut api, library)) => {
                        std::mem::forget(library);
                        // SAFETY: a plain query.
                        let version = unsafe { (api.client_api_version)() };
                        if version >> 16 != 2 { failure = format!("unsupported libmpv client API {}", version >> 16); continue; }
                        api.library = module_path(&api).or(Some(path));
                        return Ok(api);
                    }
                    Err(error) => failure = error.to_string(),
                }
            }
            Err(failure)
        }).as_ref().map_err(String::as_str)
    }

    pub fn client_version(&self) -> (u32, u32) {
        // SAFETY: a plain query.
        let version = unsafe { (self.client_api_version)() } as u32;
        (version >> 16, version & 0xffff)
    }

    pub(super) fn error_text(&self, status: c_int) -> String {
        // SAFETY: returns a static string for any code.
        unsafe { text((self.error_string)(status)) }
    }

    pub(super) fn check(&self, status: c_int) -> Result<(), String> { if status < 0 { Err(self.error_text(status)) } else { Ok(()) } }
}

/// Copies a C string; null is empty.
///
/// # Safety
/// `value` is null or points to a terminated string.
pub(super) unsafe fn text(value: *const c_char) -> String {
    if value.is_null() { return String::new(); }
    // SAFETY: see above.
    unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned()
}

pub(super) fn c_string(value: &str) -> Result<CString, String> { CString::new(value).map_err(|_| "text holds a zero byte".to_owned()) }

/// `BLOOM_LIBMPV` names a library to use instead; otherwise the packaged one comes before the
/// system's. On Windows only the one next to Bloom counts.
fn candidates() -> Vec<PathBuf> {
    let forced = std::env::var_os("BLOOM_LIBMPV").filter(|path| !path.is_empty()).map(PathBuf::from);
    let program_dir = std::env::current_exe().ok().and_then(|path| Some(path.parent()?.to_owned()));
    let found: Vec<PathBuf> = if cfg!(windows) {
        ["libmpv-2.dll", "mpv-2.dll", "mpv.dll"].iter().filter_map(|name| Some(program_dir.as_ref()?.join(name))).collect()
    } else {
        let packaged = program_dir.map(|dir| dir.join("../lib/bloom/libmpv.so.2")).filter(|path| path.exists());
        packaged.into_iter().chain(["libmpv.so.2", "libmpv.so"].map(PathBuf::from)).collect()
    };
    forced.map_or(found, |path| vec![path])
}

#[cfg(unix)]
fn open(path: &std::path::Path) -> Result<Library, libloading::Error> {
    // SAFETY: libmpv has no load-time side effects that matter here.
    unsafe { Library::new(path) }
}

#[cfg(windows)]
fn open(path: &std::path::Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library as WindowsLibrary};
    // Its own directory and the system's, never the current one.
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    // SAFETY: libmpv has no load-time side effects that matter here.
    unsafe { WindowsLibrary::load_with_flags(path, flags) }.map(Library::from)
}

#[cfg(unix)]
fn module_path(api: &Api) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: dladdr fills `info` or fails; the name it returns is static for a loaded module.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(api.create as *const c_void, &mut info) == 0 || info.dli_fname.is_null() { return None; }
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(CStr::from_ptr(info.dli_fname).to_bytes())))
    }
}

#[cfg(windows)]
fn module_path(_: &Api) -> Option<PathBuf> { None }
