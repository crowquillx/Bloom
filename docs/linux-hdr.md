# HDR and refresh rate on Linux

With "Enable HDR" on, Bloom puts the screen into HDR for an HDR film and back afterwards. With
framerate matching on, it does the same with the refresh rate. This page is about the Rust app
(`crates/bloom-mpv/src/display/`); only gamescope and old Umbriels need something set up, and the two command settings are only
for desktops that are not listed or for a different way.

## What each desktop gets

| Desktop | HDR | Refresh rate | Through |
| --- | --- | --- | --- |
| KDE Plasma 6 | yes | yes | `kde_output_management_v2` |
| GNOME 48 and later | yes | yes | `org.gnome.Mutter.DisplayConfig`; older GNOME and Pantheon: rate only |
| Hyprland 0.50 and later | yes | yes | its own `render:cm_auto_hdr`, turned on for the film if it is off |
| Sway 1.12 and later | yes, with `WLR_RENDERER=vulkan` | yes | Sway's IPC |
| Mango | yes, its `wl-only` edition with `WLR_RENDERER=vulkan` | yes | Mango's IPC |
| Umbriel | yes: from 1.1 by itself, before that with `hdr = "auto"` in its settings | yes | its own `output.<name>.hdr`, set to `auto` for the film if it is off |
| Jay | yes | yes | the `jay` program; its colour protocol is turned on for the film |
| gamescope (SteamOS game mode) | yes, with its Vulkan layer installed | yes, on a TV after [one line of setup](#gamescope) | properties of its X11 root window, `gamescope_control` |
| COSMIC, niri, Wayfire, river, other wlroots desktops | no, they have none | yes | `wlr-output-management` |
| labwc | no, only from its config file | yes | `wlr-output-management` |
| Cinnamon on Wayland | no | yes | `org.cinnamon.Muffin.DisplayConfig` |
| Any X11 desktop | no, X11 has none | yes | RandR |

Bloom asks the session what it offers and does not trust `XDG_CURRENT_DESKTOP`, except for Jay. HDR
also needs a screen that says it takes it (its EDID) and a driver that passes it on.

Where HDR cannot be switched on, the film still plays: mpv tone-maps it to SDR.

## How it goes

1. Remember the mode, switch HDR, then the rate: HDR can reset the mode. The new mode keeps the
   size and is the rate itself, then a whole multiple, then its neighbour (24 for 23.976).
2. Wait until the desktop *reports* the change. Several say yes first and find out later.
3. Start mpv. With more than one screen it gets `--fs-screen-name` for the switched one.
4. Afterwards HDR goes off, then the old mode comes back. HDR that was on before stays on. Quitting
   Bloom restores too. If Bloom is *killed* the change stays; KDE remembers it past the login, too.

The screen is the one with the focused window: from `zwlr_foreign_toplevel_manager_v1`, KWin's
`activeOutputName`, or `_NET_ACTIVE_WINDOW`. GNOME and Cinnamon do not tell, so there it is the
primary screen; Jay's is the first.

### What mpv is told

By default mpv sends HDR when the compositor calls the window's screen an HDR one
(`--target-colorspace-hint=auto`). KDE and GNOME say so in time, and with the screen's real
brightness. Sway and Mango say so only after the first frames, Jay never, Hyprland and Umbriel only once they
see HDR, and gamescope's X11 cannot. There Bloom passes `--target-colorspace-hint=yes` and
`--target-colorspace-hint-mode=source` (or `source-dynamic` from the profile), only for HDR films
(`Desktop::announces_hdr`).

The embedded Linux player draws SDR frames into Bloom's window, so with it the screen stays in SDR.

### Dolby Vision

Nothing on Linux sends Dolby Vision itself over HDMI. Profiles 7 and 8 go out as HDR10, with the
RPU and FEL applied by mpv. Profile 5 has no HDR10 picture beneath it; mpv's `gpu-next` makes one from
the RPU, and it goes out as HDR10 too. "Dolby Vision without HDR10" in the settings can turn those into
SDR instead. See [Dolby Vision](dolby-vision.md).

### gamescope

gamescope switches a handheld's own screen, but lists a single rate for a TV until this file exists.
Restart game mode after adding it:

```lua
-- ~/.config/gamescope/scripts/refresh-rate.lua
gamescope.convars.drm_allow_dynamic_modes_for_external_display.value = true
```

With it, gamescope shows menus and games at the TV's highest rate for its preferred size.

It knows whole rates only and takes the highest that the film's rate divides: 24 becomes 120 on a
120 Hz TV, and 24 on a 60 Hz one. Which of 23.976 and 24 the TV then shows is up to gamescope. Bloom
leaves the rate alone while variable refresh is active, and while a lower rate is set in Steam. A
frame limit that Steam set without a lower rate cannot be seen and is gone after the film until Steam
sets it again. The protocol is one gamescope calls private, so a new version may change it.

### Flatpak

The sandbox may talk to Mutter's and Muffin's display services, and KDE needs no permission.
It may also use gamescope's
own socket, `gamescope-0`, for the refresh rate; HDR in gamescope needs Vulkan, which the Flatpak's
mpv is built without.
wlroots desktops hide `wlr-output-management` from sandboxed programs, and the sockets of Sway,
Hyprland and Umbriel are left out on purpose, since they can start any program. There, a command setting does
not help either; use another package.

## Trying it

```sh
cargo run -p bloom-mpv --example display                # what this desktop offers; changes nothing
cargo run -p bloom-mpv --example display -- try 23.976  # HDR and this rate for five seconds, then back
```

## What was tried

On 2026-12-28, in a virtual machine: a kernel with `vkms` patched to be a 10-bit HDR screen, software
rendering, and the versions below. Each row is the example above, with the connector's mode and
`HDR_OUTPUT_METADATA` read from the kernel meanwhile, and everything back afterwards.

| Desktop | Mode in the kernel | HDR in the kernel | mpv's output during it |
| --- | --- | --- | --- |
| KWin 6.8.1, Mutter 50.5 | 23.976 Hz | PQ | PQ, BT.2020, with Vulkan and OpenGL |
| Hyprland 0.56.2 | 23.976 Hz | PQ, once mpv showed HDR | PQ, BT.2020, with Vulkan |
| Sway 1.12, Mango 0.18.2 `wl-only` | 23.976 Hz | PQ | PQ, BT.2020, with Vulkan |
| Umbriel 1.1.0 with `hdr` off, and of 2026-10-16 with `hdr = "auto"` | 23.976 Hz | PQ, once mpv showed HDR | PQ, BT.2020, with Vulkan |
| Jay 1.15.0 | 23.976 Hz | PQ | PQ, BT.2020, with Vulkan |
| Mango 0.18.2, labwc 0.20.2, niri 26.04, cosmic-comp 1.11.0, Wayfire 0.10.1, river 0.5.0, Muffin 6.6.3, Xorg | 23.976 Hz | none, as expected | not tried |
| gamescope 3.16.31, with the line above | 50 Hz for 25 fps, 120 Hz kept for 23.976 | PQ | PQ, BT.2020, with Vulkan and gamescope's own layer (`VK_LAYER_FROG_gamescope_wsi`); SDR without it |

A Dolby Vision profile 5 clip went out as PQ on Umbriel and gamescope; its colours were not judged. The
clip was made for the test and carries real profile 5 metadata.

Sway, Mango, niri and gamescope were patched to accept a software renderer. KWin, Mutter, Sway, Hyprland, Muffin
and Xorg were also tried with several screens: only the chosen one changed. Not tried: any real HDR
screen, a real GPU or its driver, gamescope
on SteamOS or with HDR off at first, older gamescopes, GNOME before 50, Pantheon, and the Flatpak.
