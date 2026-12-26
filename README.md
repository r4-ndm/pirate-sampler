# Pirate Sampler

The tinted metal texture is adapted from [Audio knobs, button, sliders etc.](https://opengameart.org/content/audio-knobs-button-sliders-etc) by Osmic, licensed under [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).

Knob, pushbutton and fader graphics are from [TeragonGuiComponents](https://github.com/teragonaudio/TeragonGuiComponents) by Max Rudberg and Teragon Audio, under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/). The knob filmstrip and pushbuttons are used unmodified; the slider thumb is rotated 90° to suit a horizontal fader. Any adapted artwork is likewise licensed under CC BY-SA 3.0.

Linux-first **standalone** rolling ring-buffer sampler, written in Rust.

![Pirate Sampler standalone window](assets/pirate-sampler.png)

Clean-room implementation driven only by [`SPEC.md`](./SPEC.md). Not derived from any proprietary binary.

## Target: standalone first

The standalone binary (`target/release/pirate-sampler`) is the supported product and the only
target behaviour is defined against: it captures the desktop monitor over PipeWire, owns its
window (frameless chrome, always-on-top), and drags clips straight into a DAW.

The `Vst3Plugin` implementation in `crates/pirate-sampler/src/lib.rs` is **kept on purpose** so the
plugin can be loaded in a host later, and it must keep compiling — but it is dormant, not shipped
or supported. Desktop routing and frameless window handling only exist in the standalone, and host
state/automation is not wired up. Do not build host-specific features without a concrete need.

## Features (v1)

- Fixed-length stereo **ring buffer** (oldest overwritten)
- Buffer length **30 s … 10 min** (default 45 s)
- Transparent **pass-through** in the VST3 build; the standalone mutes unplayed output so a monitored capture cannot feed back into itself
- **Pause** recording
- **Playback**: right-click loops a selection or plays the whole capture once; playback freezes recording
- **Live loop resize and scrub**: drag a brace edge while looping, or drag outside the brace to scrub under it
- **Playback gain**: -60 … +24 dB, smoothed, playback only
- **Remembers its last window size** between launches
- Waveform GUI with region select + **Export WAV** (32-bit float, host sample rate)
- Reported latency: **0 samples**

## Controls

- **Left-drag** outside a brace: create a selection.
- **Press inside the brace and drag**: drag the clip into a DAW (no nested selection).
- **Drop a WAV file on the window** (or drag an audio clip out of Bitwig Studio): decode it, pause capture, replace the buffer with the clip, and select it (ready to drag out). For Ableton Live under Wine, see [Ableton Live under Wine](#ableton-live-under-wine-optional).
- **Drag a brace edge**: resize; a running loop follows live.
- **Right-click**: toggle playback (a selection loops; otherwise the capture plays once).
- **Drag outside a loop brace**: scrub the captured audio under the fixed loop.
- **Right-drag**: pan; **scroll**: zoom; **Esc**: clear the selection.

## Ableton Live under Wine (optional)

Native drag-out and drop-in use XDND, which works with Bitwig Studio and file managers. Ableton
Live running under Wine cannot start native X11 drags, so an optional Wine-side bridge is included
for dragging clips and browser samples from Ableton into Pirate Sampler. It is Linux standalone
only and does nothing unless you install and inject the helper.

The helper is a small DLL plus injector in `tools/ableton-drag/`. The DLL watches Wine's OLE drag
tracker, reads the dragged `CF_HDROP` files and sends the Unix paths over loopback UDP port
`47823` to `crates/pirate-sampler/src/ableton_drag.rs`. That module detects the button release
over the Pirate Sampler window and loads the files through the normal dropped-file path. It replies
to the helper, which posts Escape to Wine's drag tracker so Wine's drag loop ends cleanly and
Ableton stays responsive after a drop to a native X11 window.

Build and install (needs `clang`, `lld` and Wine's MinGW import libraries):

```bash
tools/ableton-drag/build.sh
mkdir -p ~/.local/share/pirate-sampler/ableton-drag
cp target/ableton-drag/ps_ableton_drag.dll target/ableton-drag/ps_ableton_inject.exe \
   tools/ableton-drag/ps-ableton-drag-inject.sh ~/.local/share/pirate-sampler/ableton-drag/
```

Start Ableton Live under Wine, then inject the bridge into the running process:

```bash
~/.local/share/pirate-sampler/ableton-drag/ps-ableton-drag-inject.sh
```

The script defaults to `WINEPREFIX=$HOME/.wine-abl13` and `WINE_ROOT=/opt/ableton-wine`; override
those variables for another prefix. To inject automatically, call the script in the background
from your launcher after starting Wine, retrying until the Ableton process is ready.

Restart `target/release/pirate-sampler` after updating. Drag a clip or sample from Ableton onto
the window: it highlights and shows `DROP TO LOAD`, then loads on release. Only one Pirate Sampler
instance can listen on port `47823` at a time. Set `PIRATE_SAMPLER_XDND_DEBUG=1` on both Ableton
and Pirate Sampler to log bridge traffic (the DLL logs to `/tmp/pirate-sampler-ableton-drag.log`).

## Workspace

| Crate | Role |
|-------|------|
| `pirate-sampler-dsp` | Framework-free ring buffer + WAV export + unit/offline tests |
| `pirate-sampler` | nih-plug plugin core + egui editor; runs as the standalone app (VST3 impl kept dormant) |
| `xtask` | Bundle helper (`cargo xtask bundle pirate-sampler --release`) |

## Build (Linux)

For a complete fresh-machine installation — system packages, a user-local install, a desktop
launcher, update, and uninstall — see [`INSTALL.md`](./INSTALL.md).

From the repository root:

```bash
cargo test
cargo build --release -p pirate-sampler
```

Standalone binary: `target/release/pirate-sampler`

## Audio setup on a new Linux machine

Standalone routing needs a running PipeWire session with its JACK and Pulse compatibility layers,
plus `pw-link` and `pactl`. The app follows the system default sink; it has no output picker.

For a read-only check:

```bash
bash .agents/skills/pirate-sampler-audio-setup/scripts/diagnose.sh
```

The matching agent skill (`.agents/skills/pirate-sampler-audio-setup/SKILL.md`) covers capture,
playback, microphone, and wrong-sink problems. It only changes system settings after confirmation.
Ask your coding agent to "set up Pirate Sampler audio" on the new machine.

### Optional VST3 bundle (dormant)

Not part of the normal build or verification — only build it when touching the `Vst3Plugin` path.

```bash
cargo xtask bundle pirate-sampler --release
cp -r target/bundled/pirate-sampler.vst3 ~/.vst3/
```

## Real-time safety

See [`REALTIME.md`](./REALTIME.md).

## CI guidance

See [`.github/workflows/ci.yml`](./.github/workflows/ci.yml).

## License

GPL-3.0-or-later (compatible with nih-plug).
