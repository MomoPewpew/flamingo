# Flamingo

Automatic "pink noise mixing": a plugin that learns, per track, the gain that puts the
source just at the edge of a pink-noise reference curve. You add makeup or a role offset
on top. See [SPEC.md](SPEC.md) for the design.

Status: **milestone 2**, a single plugin instance (Learn / Reset, makeup, role, tilt,
percentile, band sum). The hub and communication between instances come next.

## Layout

| Path | What |
|---|---|
| `crates/flamingo-core` | Analysis library (pure Rust, no plugin deps), a port of the prototype |
| `crates/flamingo` | The CLAP / VST3 plugin (nih-plug + egui) |
| `prototype/` | Python reference implementation and experiments ([README](prototype/README.md)) |
| `tools/compare_with_prototype.py` | Checks that Rust and Python learn the same gains |

## Install a prebuilt release

Download the zip for your system from
[Releases](https://github.com/MomoPewpew/flamingo/releases) and copy the bundles into your
plugin folders. Each zip has `Flamingo.vst3` and `Flamingo.clap`; you only need the format
your DAW uses (Ardour 8: VST3).

| System | VST3 folder | CLAP folder |
|---|---|---|
| Linux (`Flamingo-linux.zip`) | `~/.vst3/` | `~/.clap/` |
| Windows (`Flamingo-windows.zip`) | `C:\Program Files\Common Files\VST3\` | `C:\Program Files\Common Files\CLAP\` |
| macOS (`Flamingo-macos.zip`, Intel + Apple Silicon) | `~/Library/Audio/Plug-Ins/VST3/` | `~/Library/Audio/Plug-Ins/CLAP/` |

On Linux, for example:

```bash
unzip Flamingo-linux.zip
cp -r Flamingo.clap ~/.clap/
cp -r Flamingo.vst3 ~/.vst3/
```

The Linux build needs glibc 2.35 or newer (Ubuntu 22.04 and later); on older distributions,
build from source. The macOS build isn't signed by a registered Apple developer, so macOS
blocks it at first. Remove the download quarantine once:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/Flamingo.vst3 ~/Library/Audio/Plug-Ins/CLAP/Flamingo.clap
```

Windows and macOS builds come from CI and haven't been tested in a DAW yet.

Releases are built by GitHub Actions (`.github/workflows/build.yml`) when a `v*` tag is
pushed.

## Build from source (Linux)

You need a Rust toolchain ([rustup](https://rustup.rs)) and the X11/XCB/OpenGL development
packages used by the plugin GUI. On Debian/Ubuntu, roughly:

```bash
sudo apt install build-essential pkg-config libx11-dev libx11-xcb-dev libxcb1-dev \
    libxcb-icccm4-dev libxcb-dri2-0-dev libxcursor-dev libgl-dev
```

Then:

```bash
cargo xtask bundle flamingo --release
cp -r target/bundled/Flamingo.clap ~/.clap/
cp -r target/bundled/Flamingo.vst3 ~/.vst3/
```

In Ardour: *Window → Plugin Manager*, rescan if needed, then add **Flamingo** as
the last insert on a track (before the fader).

**After updating the plugin,** Ardour won't load the new version until it has been rescanned
(*Window → Plugin Manager → Re-scan*). Until then it reports Flamingo as missing. From a
terminal: `/opt/Ardour-8.12.0/lib/ardour-vst3-scanner -f ~/.vst3/Flamingo.vst3` (adjust the path
to your Ardour version). Don't overwrite the plugin while Ardour has it loaded. Delete the
old bundle and copy the new one, or close Ardour first.

## Using it

1. Press **Learn** and play the song (or a representative part).
2. Press **■ Stop**. The gain is computed and applied (50 ms ramp).
3. Adjust **Makeup** / **Role** to taste. The DAW fader stays free.
4. Changing **Tilt**, **Percentile** or **Band sum** afterwards recomputes from the last
   recording instantly. After reopening a project the learned gain is restored, but the
   recording isn't kept, so re-learn to apply new analysis settings.

### Learn all (passes)

**Learn all** in any instance learns every instance in the session, in passes:

1. Press **Learn all**, then play the song. Recording only happens while the transport plays.
2. **Stop playback.** The pass ends: its instances apply their gains, and the next pass is armed.
3. If the message says so, play the song again for the next pass, and stop again.

Each instance's **Learn all pass** setting decides when it learns. Lower passes learn first,
so a bus hears its sources at their new gains. Give every bus a higher pass than everything
that feeds it. A typical orchestral session:

| Pass | What |
|---|---|
| 1 (default) | Tracks |
| 2 | Group buses (violins, horns, ...) |
| 3 | Section buses (strings, brass, ...) |
| 4 | Master, or a premaster bus |

Pass numbers go up to 10; empty passes are skipped. **None** leaves an instance out of Learn
all and Reset all.

**Auto (detect once)** is an optional helper: the instance records in pass 1, and at the end
of pass 1 Flamingo checks whether its input is a mix of other Flamingo instances' outputs.
Then the setting is replaced by the detected pass number (1 for a track, higher for a bus),
and the reason is shown underneath. Detection needs Flamingo on the tracks feeding the bus;
if too much of a bus's input is unexplained, it comes out as pass 1, so check the result.
When no instance is set to Auto, nothing is recorded or computed for detection.

**Finish pass** ends a pass without stopping playback. **Cancel** discards the running pass.
Each track's own Learn button still works independently, also only while playing.

Limits of this first version: all instances must run in one process (Ardour, Reaper) and be
the same format. Shared memory (milestone 3) lifts both limits.

## Tests

```bash
cargo test -p flamingo-core --release
.venv/bin/python tools/compare_with_prototype.py path/to/stems   # Rust vs Python on real stems
```

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
