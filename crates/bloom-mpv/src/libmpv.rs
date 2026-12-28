//! mpv inside this process, through the client library loaded at run time. Bloom does not link
//! libmpv, so it starts without one and can still play through an external mpv.

mod api;
mod devices;
mod engine;
mod node;
mod options;
#[cfg(target_os = "linux")]
pub(crate) mod render;
pub(crate) mod still;
mod stream_failure;

pub(crate) use api::Api;
pub(crate) use engine::{Core, Engine, Host, Surface};
