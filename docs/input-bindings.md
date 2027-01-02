# Keyboard and controller

Every action has an ID, and keys and buttons are bound to it. The list is in
`crates/bloom-config/src/input/action.rs`, what a person changed is read and saved by
`InputBindings` in `bindings.rs` beside it, and `crates/bloom/src/app.rs` and
`crates/bloom/src/screens/player.rs` carry the actions out.

Moving the mouse records activity without rebuilding the page. In desktop playback, movement
reveals the controls and extends their timeout. Moving over the timeline updates the seek preview.
Arrow keys hide the pointer until it moves more than three layout points or clicks.

## Two contexts

The same key can mean one thing while browsing and another in the player. `InputContext` says which
one counts: the player's actions apply on its page unless a menu or dialog is open over it. In that
case the arrows, Select and Back move in the menu.

## Default bindings

Browsing:

| Action | Keyboard | Controller |
| --- | --- | --- |
| `nav.up`, `nav.down`, `nav.left`, `nav.right` | arrows | D-pad, left stick |
| `nav.select` | Return, Enter, Space | A |
| `nav.back` | Escape | B |
| `nav.menu`: the actions of what has focus | Menu, Shift+F10 | Start |

Playback:

| Action | Keyboard | Controller |
| --- | --- | --- |
| `playback.navigateUp`, `…Down`, `…Left`, `…Right` | see below | D-pad, left stick |
| `playback.select` | see below | A |
| `playback.back` | see below | B |
| `playback.playPause` | Space | Start |
| `playback.seekBack`, `playback.seekForward` (10 s) | J, L | LB, RB |
| `playback.previousChapter`, `playback.nextChapter` | none | LT, RT |
| `playback.skipSegment` | none | none |
| `playback.volumeUp` | `+`, `=`, Volume Up | right stick up |
| `playback.volumeDown` | `-`, Volume Down | right stick down |
| `playback.mute` | none | none |
| `playback.volumePanel` | V | Back (View) |
| `playback.audioSelector` | A | Y |
| `playback.subtitleSelector` | S, T, C | X |
| `playback.sleepTimer` | none | none |

Advanced playback:

| Action | Keyboard | Controller |
| --- | --- | --- |
| `playback.subtitleOverride`: Bloom's look on styled subtitles | K | left stick pressed |
| `playback.deband` | B | right stick pressed |
| `playback.stats`, `playback.statsOnce` | I, Shift+I | none |
| `playback.audioCycle`, `playback.subtitleCycle` | none | none |

A key with Shift that has no action of its own does what the key does without it.

## Fixed keys

These cannot be changed. In the player a binding of the same key wins.

| Key | Does |
| --- | --- |
| F11, Alt+Enter | full screen |
| Backspace, Alt+Left | back |
| M | between the page and the navigation bar |
| Ctrl+F, Ctrl+K | Search |
| Ctrl+, | Settings |
| Ctrl+Q | quit |
| Page Up, Page Down, Home, End | on a TV they move focus, on a desk they scroll |
| letters on the Search page | type into the search field, wherever focus is |

A key bound to moving, selecting or going back works everywhere like the original, also when two
trade places, such as Escape to select and Enter to go back. While text is typed a letter stays a
letter.

In a TV's navigation bar and on the letters beside a library, Back returns to the page first.

The Volume keys of a keyboard or remote only arrive when the desktop does not keep them for itself.
The window tells them to the focused element alone, so what can have the focus in the player and in
Settings is wrapped in `hears_volume_keys` (`crates/bloom/src/input.rs`).

In the player:

- Left and Right seek 10 seconds until the full controls are up; then they move between the
  controls, and seek again on the seek bar.
- Up and Down bring the controls and move in them. Enter pauses when no control has focus.
- Escape and Backspace undo one thing: the search for subtitles, the settings panel, an offer to
  skip, the controls. After that they stop playback and leave.
- 0 to 9 open the pages of mpv's statistics.
- `playback.volumePanel` and `playback.sleepTimer` open the same settings panel, each on its own
  row.

## Changing bindings

Settings › Controls: choose the device and where the actions apply, then an action to change it,
clear it or put it back to its default.

- For a keyboard the next key is taken, and Escape cancels. For a controller Bloom waits 8 seconds
  for a button.
- One key does one thing within a context. Giving it to another action takes it from the first, and
  a message names that action. Browsing and playback can share a key.
- One list or every control can be reset.

Changes are saved in `settings.input_bindings` of the configuration file, separately for `keyboard`
and `gamepad`, with names like `key:shift+i` and `gamepad:dpad_up`. An action that is not there has
its default; an empty list means that nothing is bound. Entries Bloom does not know are kept.

## Controllers

- The first controller that is found is used, and one can be plugged in at any time (a search every
  second).
- Linux reads `/dev/input` directly and knows the buttons from SDL's list of controllers,
  `crates/bloom-config/assets/gamepads/linux.txt`. Windows uses `gilrs`.
- Held buttons repeat after 360 ms, then every 120 ms. Only moving, seeking and volume repeat; a
  toggle switches once.

If a controller does nothing on Linux, check that the user may read its device in `/dev/input`.

## mpv's own window

With `external-mpv-ipc` mpv has its own window. Keys go to the window in front, so Bloom's keyboard
bindings do nothing while mpv is in front; its own `input.conf` counts. A controller always reaches
Bloom, which then only does what needs no button on screen: pause, seek, chapters, skip, volume,
mute, tracks, statistics and the sleep timer.

Bloom listens to messages from mpv, which can be bound in `~/.config/Bloom/mpv/input.conf`:

```text
Z      script-message bloom-sleep-timer          # next choice
Ctrl+z script-message bloom-sleep-timer off      # or: end, 15, 30, 45, 60, 90
G      script-message bloom-subtitle-size +      # larger; "-" is smaller, "reset" is 100 %
Alt+i  script-message bloom-skip-intro           # and bloom-skip-outro
Alt+n  script-message bloom-next-item            # next episode, or the next one of a shuffle
```

`G` replaces mpv's own subtitle size key, so that Bloom's setting stays in step with what mpv shows.

These messages also count as a sign that somebody is watching; messages of other scripts do not. See
[playback](playback.md) for "Still watching?" and the sleep timer.

## Adding an action

1. Add a line to `actions!` in `action.rs`: ID, group, label, description and defaults. Use IDs like
   `playback.volumeUp`, and keep defaults free of conflicts within a context. Settings shows it by
   itself.
2. Carry it out in `act` in `crates/bloom/src/screens/player.rs`. If it makes sense while nobody
   sees Bloom's window, add it to `works_unseen`.
3. A browsing action stands for a key: add that to `Action::navigation_key`.
4. If it should go on while the button is held, add it to `Action::repeats`.
