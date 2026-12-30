# Screensaver

Bloom's screensaver protects a TV that was left on a menu or on a paused film. When it starts is
decided in `crates/bloom-player/src/screensaver.rs`, and `crates/bloom/src/screens/saver.rs` draws
it.

## Settings

Settings › Display › Screensaver:

- **On or off.** Off by default.
- **Style.** *Library artwork* shows backdrops from the library with the title's logo and facts.
  *Moving logo* lets the logo wander over a darker picture. *Black* shows nothing.
- **Start after** 1–1440 minutes, 5 by default. The configuration file takes seconds, from 15 to
  86400.

## When it starts

After that time without input, if all of this is true:

- Bloom's window is visible and somebody is signed in.
- Nothing plays, loads or buffers. **Paused playback does not hold it back**: a still picture is
  what burns in.
- Bloom does not wait to start the next episode, and the sleep timer is not about to stop.

Input is a key, a controller button, a click, the wheel, or a pointer that moves by more than a few pixels. A mouse that
trembles on a table does not count.

## While it runs

- The first input only ends it. The key does nothing else, and focus is where it was. Pointer
  movement is ignored for the first second.
- A title stays for 12 seconds, grows slowly and fades into the next. Its text is in another corner
  every time, so that no part of the panel shows text for long.
- The titles are asked from the open account. Until they arrive, or if they do not, Bloom uses
  titles it already knows. They are forgotten with the account, so nobody sees another person's
  library.
- The page under it is not drawn, but keeps its place.
- After a film the display goes back to its own HDR mode and refresh rate, as the screensaver needs
  neither.
- *Black* draws no frames at all.

On Windows it shows over a paused video because the player's controls are in a window of their own
above mpv's, and that window draws it. Changes there need the manual check described in
[AGENTS.md](../AGENTS.md).

Bloom does not switch off the desktop's own screensaver or screen blanking for menus. Set those in
the system.

## Trying it out

`BLOOM_SCREENSAVER_DEBUG=1` turns it on for this run whatever the setting says, after 3 seconds.
`BLOOM_SCREENSAVER_DEBUG_TIMEOUT_MS` sets another time, from 250 to 60000. The scenes `saver-tv` and
`saver-logo-tv` give a picture of it without waiting ([how](responsive.md#pictures-of-a-page)).

If it does not start: check that it is on, that nothing plays, and that no controller stick drifts.
