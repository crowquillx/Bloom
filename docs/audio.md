# Audio output

Bloom plays the original audio of a file whenever mpv can decode it, whatever the sound output
takes. If the output cannot take encoded sound, mpv decodes it here. Decoded TrueHD and DTS-HD MA
stay lossless, but lose the object data of Atmos and DTS:X.

| Part | Where |
| --- | --- |
| Decisions, without I/O: the plan, checking it, falling back, finding the device | `crates/bloom-policy/src/audio.rs` |
| What an output can do, and noticing changes | `AudioOutputService` in `crates/bloom-mpv/src/audio.rs` |
| Carrying it out during playback | `crates/bloom-player/src/controller/audio.rs` |
| What a track is: codec, channels, Atmos | `AudioSourceMetadata` in `crates/bloom-models/src/audio.rs` |

## What servers are told

Both servers get the codecs that Bloom's mpv decodes (`LOCAL_DECODE_CODECS` in
`crates/bloom-models/src/codecs.rs`). What the sound output takes does not matter to them: a TV
without DTS is no reason to convert DTS-HD MA. Silo also gets an empty list for passthrough. When
Jellyfin has to convert the sound after all, FLAC comes first.

The server can still decide otherwise, for example because of the account's rights.

## The plan

For each track `plan` decides between passthrough and PCM, and `mpv_options` turns that into mpv's
options. They come after the mpv profile's, so a profile cannot change them:

| Option | Value |
| --- | --- |
| `audio-spdif` | the codec to pass through, or nothing |
| `audio-device` | the chosen device, or `auto` while it is missing |
| `audio-exclusive` | `yes` only for WASAPI with exclusive mode on |
| `audio-channels` | `mono` or `stereo` for such tracks, so nothing is upmixed. More channels: `auto-safe` in shared mode, where the system's speaker layout counts. In exclusive mode the track's layout if the driver takes it, with stereo as second choice, else `auto` |
| `audio-fallback-to-null` | `yes`: without a device the video still plays, silently |

Bloom forces no sample rate or format.

## Surround passthrough

- **Auto** passes through what the output is known to take.
- **Disabled** always decodes here.
- **Custom** passes through the formats you choose, whether or not the output is known to take them.

Atmos and DTS:X are not choices of their own: they travel inside Dolby Digital Plus, TrueHD and
DTS-HD.

On Windows `crates/bloom-mpv/src/audio/wasapi.rs` asks the driver which encoded formats and PCM
layouts it takes in exclusive mode. The answer is about the driver only. A soundbar behind a TV may
still not decode the format, and nothing in Bloom can see that.

On Linux nothing tells what an output takes, so Auto means PCM there. Use Custom for a receiver you
know.

The question gets 1.5 seconds; then playback starts as if nothing were known. A driver that hangs
blocks neither playback nor quitting.

## Output device selection

The choice is in the settings and in the player's panel: the system default and the devices of the
**active driver**. That is the driver mpv uses, or before the first playback the first one mpv
lists. Devices of other drivers stay out, or a choice of raw ALSA would bypass PipeWire without
anybody meaning it.

Bloom saves mpv's name of the device and its label, for each operating system
(`settings.playback.audio_output_devices`). `resolve_device` finds it again:

- A listed device of the active driver is used.
- A missing one stays the choice, shown as not connected, and the system default plays until it
  returns.
- If its name changed but exactly one device of that driver has the same label, that one is used.
  Between two Bloom does not guess.

mpv provides the list. Outside of playback a short-lived mpv or libmpv is asked: at the start, when
Settings or the player's panel opens, and when the system's outputs change. On Linux Bloom learns of
changes from `pactl subscribe`. Without `pactl` it notices them only during playback, from mpv.

Changing the device, exclusive mode or passthrough during playback applies at once. Only the audio
output is opened again, with a short gap in the sound. The video, position, tracks and server
session stay.

## Exclusive mode (Windows)

Exclusive mode is on by default and only offered on Windows. mpv then has the output for itself and
tries the track's own rate, format and layout first. Meanwhile:

- Other programs, and Bloom's own interface sounds, are silent on that device.
- The Windows volume has no effect. Bloom's has; at 100 % it changes nothing.

It is no promise of bit-perfect sound. Lossy codecs are decoded, and the driver may still convert.
Encoded sound over WASAPI is always exclusive, whatever this setting says.

If the output cannot be opened, Bloom goes on in shared mode for this playback and says so. Windows
can forbid exclusive use in the device's settings; Bloom does not change those.

On Linux Bloom always passes `audio-exclusive=no`. mpv has such a mode for PipeWire, but with
PipeWire 1.6.9 it ended playback with "no target node available".

## Checking and recovering

Every 3 seconds, and 1.2 seconds after opening the output again, `verify` compares the plan with
what mpv really opened. Passthrough counts as working only if mpv reports the encoded format on a
real output. Each check takes at most one step (`next_fallback`):

1. The output did not take encoded sound: decode here.
2. Nothing opens in exclusive mode: shared mode.
3. A chosen device does not open: the system default.
4. The system default does not open: try again every 5 seconds. A TV that wakes up slowly is found
   that way.

Steps 2 and 3 show a message. The next playback tries everything again. So does choosing the same
device again. When mpv's device list changes, exclusive mode gets another chance.

The log has a line for each plan, for what mpv opened when that changes, and for every step above.

Changes to the devices are collected for half a second. The output is opened again if the list
changed, or if the plan or the system's default device did. A jump in the clock counts as sleep,
after which nothing is assumed about the outputs. While Bloom holds a device exclusively, the driver
may reject every question about it; the earlier answers then stay.

## Checking on real hardware

Encoded sound, HDMI and exclusive mode can only be checked with the devices. Results belong in
[manual validation](manual-validation.md); a missing device is not a pass.

**What arrives.** Play each format with Auto on Windows, or Custom with that format, and look at the
receiver:

| Track | `audio-spdif` | mpv's output format | Receiver shows |
| --- | --- | --- | --- |
| Stereo or multichannel PCM, AAC, FLAC | empty | PCM | PCM with the track's channels, no upmix |
| Dolby Digital | `ac3` | `spdif-ac3` | Dolby Digital |
| Dolby Digital Plus, also with Atmos | `eac3` | `spdif-eac3` | Dolby Digital Plus or Atmos |
| TrueHD, also with Atmos | `truehd` | `spdif-truehd` | TrueHD or Atmos |
| DTS | `dts` | `spdif-dts` | DTS |
| DTS-HD MA, DTS:X | `dts-hd` | `spdif-dtshd` | DTS-HD or DTS:X |

Repeat with passthrough disabled: everything has to arrive as PCM with all channels, and the server
must not convert the track. mpv's statistics in the player ("Technical details") show the output.

**Changes.** While it plays and while paused:

1. Switch between two outputs in the panel. Position, tracks and the pause stay; only the sound has
   a gap.
2. Unplug the chosen device. Expect a message and the system default. Plug it in again: the sound
   goes back to it.
3. Turn the TV or receiver off and on, and send the computer to sleep and wake it before them. The
   sound comes back by itself.
4. Change the system's default output with "System default" chosen. Bloom follows.
5. Restart Bloom. The chosen output is still chosen.

**Windows.** With exclusive mode on, other programs are silent. Turning it off during playback makes
them audible. If another program already has the device, Bloom says that it uses shared mode.

**Linux.** Try PipeWire and PulseAudio. The volume of each application and the system's routing
still apply.
