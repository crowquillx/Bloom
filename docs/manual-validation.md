# Manual validation ledger

What the tests cannot show: real servers, screens, receivers, controllers and Windows. A gate passes
only when someone saw the required behaviour with the present app. Reading the code, a unit test or
a successful HTTP status is not a pass, and neither is `NOT RUN` or an unavailable device.

**Results of the Qt app do not count.** Until December 2026 Bloom was a C++/Qt app. Its results,
including the maintainer's live tests of October 2026, say nothing about the present one, so the
gates below start again. The old ledger is in the git history
(`git show 5bbf6c6:docs/manual-validation.md`). The results at the
[end of this page](#servers-and-mpv-without-bloom) are about servers and mpv alone.

To record a result, write the date, the commit, the system and devices, and a short observation into
the Result column. Say what was not tried when only a part was. Never write tokens, addresses with
signatures or account names here. A change that touches a gate sets it back to `NOT RUN`.

What the tests and stand-in servers cover is in the [parity lists](rewrite/parity/).

## What was tried so far

| Gate | Result | What was seen, and the limit |
| --- | --- | --- |
| Screens against a real Silo server | PARTIAL, READ-ONLY | The rows marked **R** in the [screens list](rewrite/parity/bloom-ui.md). Nothing was changed on the server, and no controller, TV or Windows was used. |
| Real Jellyfin server | NOT RUN | Only a stand-in server on the same computer, with real mpv. |
| Tests on Windows | PASS, CI | Run 52211640667, 2026-12-28: every test passed. They do not play into the Windows child window. |
| Windows installer and portable zip | PARTIAL, WINE | A silent upgrade over a Qt install, start and uninstall. Not on Windows. |
| Linux packages | PARTIAL | The AppImage, tarball and deb were built in an Ubuntu 24.04 tree under proot, the deb installed and started. CI built the portable packages and the Flatpak bundle too (run 52211640667, 2026-12-28), but nobody started those. `makepkg` was not run, and no film was played from a package. |
| Linux keyring | PARTIAL | A private GNOME Keyring, in both directions with `secret-tool`. Not KWallet, not an unlock prompt, not a user without a keyring. |

## Linux HDR and refresh rate through the desktop, 2026-12-28 UTC

The Rust app switches screens through the desktop itself ([HDR and refresh rate on
Linux](linux-hdr.md)).

| Gate | Result | Evidence or procedure |
| --- | --- | --- |
| Desktops in a virtual machine | PASS, VIRTUAL SCREEN | `cargo run -p bloom-mpv --example display -- try 23.976` on every desktop of the page's table, with the kernel's mode and `HDR_OUTPUT_METADATA` read meanwhile. The screen was a patched `vkms`, the renderer software. |
| GNOME on a real screen | PASS, LOOKED ONLY | GNOME 50 lists the screen, its modes and its HDR, and accepts the change in Mutter's verify mode. Nothing was switched. |
| HDR on a real screen, per desktop and GPU vendor | NOT RUN | With "Enable HDR" and framerate matching on, play an HDR10 film at 23.976 fps: the TV's info shows HDR and 23.976 Hz, colours look right in mpv's stats (Shift+I), and stopping, Up Next and quitting Bloom bring the old mode and SDR back. |
| Dolby Vision profiles 5, 7 and 8 on a real HDR screen | NOT RUN | All arrive as HDR10, and 5 has the right colours, neither green nor purple. With "Dolby Vision without HDR10" on "Convert to SDR", 5 arrives as SDR. |
| Two real screens | NOT RUN | The film opens on Bloom's screen and only that one switches; on GNOME it is the primary screen. |
| gamescope on SteamOS | NOT RUN | An HDR film turns HDR on, also when it was off in the quick settings, and off again. With the line from [the page](linux-hdr.md#gamescope), a 24 fps film on a 60 Hz TV plays at 24 Hz and menus are back at 60 Hz afterwards. The same from the Flatpak. |
| Flatpak on KDE and GNOME | NOT RUN | As on a real screen above. |

## Windows embedded playback

Run this after any change to `crates/bloom-mpv/src/windows.rs`, `crates/bloom-mpv/src/windows/` or
the player overlay in `crates/bloom/src/screens/player.rs`. mpv draws into a child window that
covers what Bloom's own window draws there, so the controls are in a transparent window above it.

| Gate | Result | Procedure |
| --- | --- | --- |
| Controls above the video | NOT RUN | Play a film. The controls, their menus, messages, the skip button and the sleep timer's countdown show above it, and so does the screensaver while paused. |
| Video stays in place | NOT RUN | Watch the picture while the controls show and hide, and through resize, minimize and restore, maximize, and full screen and back. It neither moves nor gets cut off, and the controls stay on it. |
| Several screens and scaling | NOT RUN | Move the window between screens with different scaling. The video and controls keep their size and place. |
| End of playback | NOT RUN | Up Next and the after-movie screen appear without a rest of the video window over them, and the next title plays. |
| Theme songs and sounds | NOT RUN | They open no window, also when the file holds a cover. |
| HDR and refresh rate | NOT RUN | On an HDR screen, play SDR, HDR10 and Dolby Vision with framerate matching on and off. The UI stays responsive, HDR settles before the rate changes, Up Next does not switch back and forth, and stopping or quitting restores both. A second screen that Bloom did not switch stays as it was. |

## Windows system integration

| Gate | Result | Procedure |
| --- | --- | --- |
| Install, upgrade, uninstall | NOT RUN | A fresh install by a standard user who elevates as an administrator puts the shortcuts in the all-users places. A typed `C:\Apps` becomes `C:\Apps\Bloom`. An upgrade over 0.8 removes the Qt files and keeps the folder. An upgrade in a shared folder leaves other files alone. Uninstalling keeps `%APPDATA%\Bloom`. |
| Built-in update | NOT RUN | From an installed older version, install an update from Settings. Windows asks for elevation once, Bloom closes, the installer runs silently, and Bloom starts again **without** administrator rights. Declining the prompt leaves the old version running. See [updates](updates.md#install-handoff). |
| Which copies may update themselves | NOT RUN | An install found in the 64-bit registry view, and an old one in the 32-bit view, can update. The portable zip and a Scoop install only show what to do. |
| Signature and publisher | NOT RUN | With a publisher compiled in, an installer without a valid signature, or signed by someone else, is refused before elevation. |
| Credentials | NOT RUN | Sign in and restart: the session returns. Credential Manager has the entries of [security](SECURITY.md#storage-schema). Signing out removes them. A login of the Qt app is found. |
| Settings of an old install | NOT RUN | Settings from the nested directory of older versions are taken over. |
| Program file | NOT RUN | `Bloom.exe` has its icon and version, starts without a console window, and `Bloom.exe --version` prints in the console it is started from. |
| One Bloom for each user | NOT RUN | A second launch brings the window forward, also while the first is quitting. |

## Linux system integration

| Gate | Result | Procedure |
| --- | --- | --- |
| Keyrings | NOT RUN | On KDE with KWallet and on GNOME: sign in, restart, and the session returns. With the keyring locked, the desktop asks for it. Without any keyring, Bloom works until it is closed and the log says why the sign-in was not kept. |
| Packages | NOT RUN | Install the AppImage, deb, Flatpak and Arch package on real systems and play a film from each. The deb goes beside the distribution's `mpv` package, and playback uses Bloom's own. |
| Flatpak | NOT RUN | On a host with Flatpak 1.15.6 or newer and no Flathub remote, the bundle installs, keeps its sign-in over a restart, and a controller works. |
| One Bloom for each user | NOT RUN | On Wayland and from the Flatpak, a second launch brings the window forward. |
| Restart and shut down | NOT RUN | The power menu asks first, then restarts Bloom, restarts the computer and shuts it down, on Linux and on Windows. |

## Keyboard, controller and TV

| Gate | Result | Procedure |
| --- | --- | --- |
| Controllers | NOT RUN | Use an Xbox, a PlayStation and a generic controller, over USB and Bluetooth, on Linux and on Windows. The buttons match [input bindings](input-bindings.md). Unplugging and plugging in while Bloom runs works, and a button held while connecting does nothing. |
| Every page with a D-pad | NOT RUN | With only the D-pad, Confirm, Back and Menu, go through the first run, sign-in, Home, a library, its filters and letters, a collection, titles, people, Search, Discover, a request, Upcoming, history, spaces, Settings and the player. One thing has focus at all times, it is in sight, and Back returns to where you came from. |
| Remote and CEC | NOT RUN | The same with a TV remote that acts as a keyboard. |
| Reading distance | NOT RUN | On a 4K TV and at 720p, 1080p and ultrawide: text, badges and the focus ring are clear from the couch in a dark and a light theme, and nothing is cut off at other content scales. |
| Speed | NOT RUN | Hold a direction in a large library at 4K on a small computer. The list keeps up and pictures follow. |
| Pictures on Home and title pages | NOT RUN | The change from one backdrop to the next shows no flash or black frame, also on a slow network, and stops with animations off. |
| Screensaver | NOT RUN | It starts after its time, over a paused video too, and the key that ends it does nothing else. |

## Finding servers on the network

See [server discovery](server-discovery.md).

| Gate | Result | Procedure |
| --- | --- | --- |
| Silo | NOT RUN | With `server.lan_discovery` on, the server shows once with its name, even with several network interfaces. Choosing it fills in the address, and signing in works. A second Silo server shows as a second entry. |
| Jellyfin | NOT RUN | The server shows with its name, also when its published address cannot be reached from here. With auto discovery off it is not listed, and the page says that nothing was found. |
| Beside a system mDNS service | NOT RUN | On Linux with Avahi or systemd-resolved, and on Windows with the DNS Client service, Silo is found and the service keeps working. With UDP 5353 held by a program that does not share it, Jellyfin is still found and typing an address works. |
| Firewalls and other networks | NOT RUN | With incoming UDP blocked, or the Windows firewall prompt declined, the search ends without a result and nothing hangs. A server in another subnet is not listed. Nothing is sent into a VPN. |
| Only while searching | NOT RUN | `ss -ulpn` or `netstat -ano -p udp` shows the sockets only during a search. |

## Signing in and accounts

| Gate | Result | Procedure |
| --- | --- | --- |
| Password | NOT RUN | On Jellyfin and Silo: right and wrong passwords, a Silo profile with and without a PIN, a wrong PIN. After a restart the session returns. |
| Silo code | NOT RUN | The code and link are readable from the couch. Approving on a phone goes on to the profiles. Declining, letting the code run out and "Get a new code" do what they say. After Back, the server's page refuses the code. With `password_login` off, only the code is offered. |
| Jellyfin Quick Connect | NOT RUN | It is offered only when the server has it on. Approving the code signs in within about five seconds, and the dashboard lists one Bloom device, with the computer's name, also after signing out and in again. |
| Token renewal | NOT RUN | Leave Bloom open past the token's lifetime, also for the second source of a merged space: everything goes on without a message. Revoke the renewal token: Bloom asks to sign in to that server only. |
| Server down | NOT RUN | Start Bloom while its server is off. It says that the server cannot be reached and keeps the sign-in, and works once the server is back. |
| Other devices | NOT RUN | A Jellyfin administrator can sign out another device and it is signed out; another user gets an explanation. On Silo the same with sign-in sessions. |
| Signing out | NOT RUN | The server no longer lists the session, and other accounts keep theirs. |

## Libraries and titles

| Gate | Result | Procedure |
| --- | --- | --- |
| Home on Silo | NOT RUN | The profile's rows have the order and titles of Silo's web app, without audiobooks and without a second Continue Watching or Recently Added. Watch Tonight shows only for a profile with taste data. |
| Home on Jellyfin | NOT RUN | Films in progress are in Continue Watching. Favorites and recommendations show and follow their settings. On 10.11 only rows about people show, on 12 also "Because you watched". No title of a hidden library is recommended. |
| Continue Watching | NOT RUN | Removing a film works at once; on Silo Undo brings it back. Stopping a show asks first, and Trakt, when connected, shows it as dropped. |
| Sorts, filters and letters | NOT RUN | In film and series libraries on Jellyfin 10.11, 12 and Silo, each sort, resolution and status filter gives what the web client gives, past the first 100 titles and without repeats. A letter goes to the first title filed under it, also "The Matrix" under M. |
| Collections | NOT RUN | On Jellyfin 12 a library lists only its own box sets; on 10.11 also, when the server groups films into collections, and otherwise those of the whole server, which the page says. On Silo curated and personal collections have the web app's order. "Part of" shows where it should. |
| Long stay on Silo | NOT RUN | Leave a page open until its picture addresses expire, then scroll on. Every picture still loads. |
| People | NOT RUN | A person's page matches the web client. Search finds no authors or musicians. Two people with one name have their own pages. |
| Upcoming | NOT RUN | Days and times match Silo's web calendar in the same time zone, also around a change to or from summer time. On Jellyfin the page appears only when a plugin creates unaired episodes. |
| Ratings, watchlist, not interested | NOT RUN | Each change shows in the server's web client. With the server off, the control returns to what it was, with a message. |
| Watch history | NOT RUN | The newest is first, without hidden libraries on Jellyfin. Removing a title on Silo asks first and makes it unwatched. |
| Taste seeding | NOT RUN | A new Silo profile is asked once. Three picks become favorites on the server. Skipping is remembered over a restart, for this profile only. |
| Requests and Discover | NOT RUN | With Silo and with Seerr: rows match the server's own page. Request a film, a whole series and some seasons; the server shows them right. Withdraw one, follow someone else's, and put a missing title on the watchlist. With Seerr also a 4K request and a user over the quota. A profile that may not request sees no Discover. |

## Spaces

See [profiles](profiles.md).

| Gate | Result | Procedure |
| --- | --- | --- |
| Merged space | NOT RUN | Two users on one Jellyfin server and one account elsewhere: every source shows with its name, and equal libraries stay apart. With one server off, it is named and the others go on. |
| Right owner | NOT RUN | From merged Home and Search, open, play and mark titles of each source. Each change arrives at the right server and account, and Up Next stays with it. |
| Switching and editing | NOT RUN | Create, rename and delete spaces, add and remove accounts, cancel an addition, and switch to a space that needs a PIN. Other accounts keep their sign-in. |
| Library choices | NOT RUN | A hidden library is gone from the navigation, Home and Recently Added. One left out of search is not searched. Both come back. |

## Playback

Try each with external mpv on Linux and with embedded mpv on Windows, unless it says otherwise.

| Gate | Result | Procedure |
| --- | --- | --- |
| Direct play | NOT RUN | On Jellyfin and Silo: start, resume, seek, pause for longer than half an hour, stop. The server shows the right position and state. |
| Silo HLS | NOT RUN | A file that needs a remux, one that needs a transcode, and one with a subtitle to burn in, each from the middle. The length is that of the film, chapters and skip buttons are in the right place, and a film of two hours or more plays through. |
| Seeking in a remux | NOT RUN | Go back, far ahead, and by many small steps. Each far seek makes one new stream, without a jump back. |
| Tracks in HLS | NOT RUN | Change the audio, choose an embedded, an external and a burned-in subtitle, and turn it off. Subtitles stay in time. |
| Track choices | NOT RUN | A choice in one episode holds for the season, also on another device (Silo), and goes into the next season's first episode. |
| Subtitle search | NOT RUN | On Silo and on Jellyfin with the OpenSubtitles plugin, a found subtitle loads in time and is there the next time. A user without the right is not offered the search. |
| Subtitle sync | NOT RUN | On Silo, sync a subtitle that is two seconds late. It is right without choosing it again, and also in a remux started in the middle. Reset takes it back. Stopping ends the questions to the server. |
| Subtitle appearance | NOT RUN | The preview matches mpv's picture for text subtitles, with each built-in mpv profile. A look set in Silo's web player arrives, and a change in Bloom applies to this device only. |
| Local seek previews | NOT RUN | Play a title without server previews. Frames appear only when the strip is opened, playback does not stutter, also with a remote mount and 4K HDR, and nothing goes on after stopping. |
| Server seek previews | NOT RUN | On Jellyfin with trickplay, and on a Silo server that has previews, the pictures fit the time. |
| Skip buttons | NOT RUN | Segments from the server, TheIntroDB and IntroDB. An episode with two intros offers both. |
| Up Next and "Still watching?" | NOT RUN | The next episode starts after the countdown. After the chosen number without a key the question comes, and Stop ends it. |
| Sleep timer | NOT RUN | It counts only while playing, warns before it stops, and any key keeps the film. "End of this episode" plays nothing after it. |
| Several parts and versions | NOT RUN | A film in two files plays on without a gap in its position. The next episode stays with the same version. |
| Shuffle | NOT RUN | A series, season, library and collection on Silo and Jellyfin. Nothing repeats early, missing episodes never play, and the old resume points stay. |
| After a film | NOT RUN | The screen comes after the end, not after stopping early, a trailer or an error, and the screen goes back to its normal mode when it is left. |
| Interruptions | NOT RUN | Stop the server or unplug the network for a minute. Playback goes on where it was. End the session as an administrator: it stops with a message and does not start again. |
| Theme songs | NOT RUN | They fade in and out, follow the volume setting and are silent during a video. |

## Audio

The steps are in [audio output](audio.md#checking-on-real-hardware).

| Gate | Result | Procedure |
| --- | --- | --- |
| Passthrough | NOT RUN | A receiver shows AC-3, E-AC-3 with Atmos, TrueHD with Atmos, DTS and DTS-HD as such. |
| Channels | NOT RUN | 2.0, 5.1 and 7.1 come out of the right speakers without passthrough. |
| Devices | NOT RUN | Turn the receiver off and on, unplug a USB device and change the system's default during a film. The sound returns, and the saved device stays saved. |
| Exclusive mode (Windows) | NOT RUN | Bloom holds the device while playing and lets it go afterwards. When another program holds it, Bloom uses shared mode and says so. |

## Dolby Vision FEL upgrade

The commands, pins and limits are in [Dolby Vision and FEL](dolby-vision.md).

| Gate | Result | Procedure or evidence |
| --- | --- | --- |
| Real profile 7 FEL film, Linux | NOT RUN, no sample | Run `scripts/verify-dolby-vision-fel.py`, then play the film in Bloom and read its log. |
| The same on Windows with HDR | NOT RUN | As above, with embedded mpv. |
| Profile 7 at 4K on small computers | NOT RUN | The film plays without dropped frames. Name the hardware, also when it is too slow. |

## Servers and mpv without Bloom

These results are about the servers and mpv, tested without Bloom's own code. They explain some of
its rules and hold for the versions named.

| What | Result | Evidence and limit |
| --- | --- | --- |
| Silo `35ef973b`, 2026-10-18: discovery, sign-in, renewal, paging, capabilities, direct play from start to stop, theme songs | PASS, API | [Report](evidence/silo-v2-2026-10-18.json) of `tests/contracts/run_live_contracts.py`. It returned failure as a whole, because the server had no seek previews. The later pins `62b1a6e8` and `a103c2c8` were never run. |
| Silo's signed `st` parameter, same run | SEEN | Alone it gave `401`; with the account token the file loaded. |
| Silo seek previews, same run | UNAVAILABLE | None of the first 100 episodes and 100 films had any. |
| HLS in mpv 0.41 with FFmpeg 9.0.2, 2026-10-27 | PASS, LOCAL FILES | A WebVTT rendition shows as a subtitle track and still after a seek. `EXT-X-DEFINE` is not expanded. `http-header-fields` reaches every segment. A growing playlist opens near its end unless `live_start_index=0`. |
| Jellyfin discovery, 2026-11-02 | SEEN | A real server's reply named an address that could not be reached, while the address the reply came from answered with the same ID. |
| FEL script with an HDR10 clip, 2026-10-17 | PASS, NEGATIVE | It failed the clip, as it should: the pictures with and without the enhancement layer were the same. |
| mpv 0.41.0 with FFmpeg 8.1 and libplacebo 7.360.1, 2026-10-17 | PASS, NEGATIVE | The capability check refused it, as it should. |
| Windows libmpv archive of that time, 2026-10-17 | PASS, STATIC | The DLL has the FEL parts. It says nothing about playback. |
