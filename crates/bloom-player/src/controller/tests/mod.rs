//! The controller's behaviour, seen from outside: what the viewer does and mpv reports goes in,
//! what mpv, the server and the UI get comes out. Ported from the C++ player tests.

mod display;
mod endings;
mod interruptions;
mod playing;
mod rig;
mod shuffled;
mod sleeping;
mod sound;
mod starting;
mod streams;
mod subtitles;
mod tracks;
