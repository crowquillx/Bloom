# Contributing to Bloom

## Accessibility

Bloom is used from a couch, at a desk and with a screen reader. When you add or change something
on screen:

- **Everything interactive has a role and a name.** The shared parts in `crates/bloom/src/ui/`
  (`Button`, `Card`, `Menu`, `Dialog`, `Form`) set both. For anything else:

  ```rust
  row().key("episode-3").role("button").label("Episode 3, Violet, watched").focusable(true)
  ```

- **An icon alone is not a name.** `Button::icon_only(key, glyph, label)` takes one; it is also the
  tooltip on a desk. A TV has no tooltips: the buttons of a title's hero show the name below the
  focused one (`icon` in `crates/bloom/src/screens/title/hero.rs`). Elsewhere choose an icon that
  explains itself, or use a button with words.
- **States are said, not only coloured**: `.checked(on)`, `.disabled(true)`, or words in the label.
- **Focus is never lost or trapped.** On a TV exactly one element has it at all times, also after
  loading, after a dialog closes and after an item is removed. Give a new page its rows in
  `Bloom::rows` and a test that walks it with the arrow keys.
- **Reduced motion** (`Ui::animate` is false) removes the movement and keeps the change.

`docs/rewrite/DESIGN.md` has the rules for both layouts.

## Before you send a change

- `cargo test -p <crate>` and `cargo clippy --workspace --all-targets`
- Try it with the arrow keys, Enter and Escape alone, in the TV layout, and with the mouse in the
  desktop layout.
- Read the page with a screen reader (Orca, Narrator) if you changed roles or names.
