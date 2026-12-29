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

## Install a prebuilt release (Linux x86_64)

Download `Flamingo-<version>-linux-x86_64.tar.gz` from
[Releases](https://github.com/MomoPewpew/flamingo/releases) and unpack the bundles into
your plugin folders:

```bash
tar xzf Flamingo-*-linux-x86_64.tar.gz
cp -r Flamingo.clap ~/.clap/
cp -r Flamingo.vst3 ~/.vst3/
```

The prebuilt binaries are built on Ubuntu 24.04 and need glibc 2.39 or newer. On older
distributions, build from source.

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

## Using it

1. Press **Learn** and play the song (or a representative part).
2. Press **■ Stop**. The gain is computed and applied (50 ms ramp).
3. Adjust **Makeup** / **Role** to taste. The DAW fader stays free.
4. Changing **Tilt**, **Percentile** or **Band sum** afterwards recomputes from the last
   recording instantly. After reopening a project the learned gain is restored, but the
   recording isn't kept, so re-learn to apply new analysis settings.

### Learn all (passes and automatic bus detection)

**Learn all** in any instance learns every instance in the session, in passes:

1. Press **Learn all**, then play the song. Recording only happens while the transport plays.
2. **Stop playback.** The pass ends: its instances apply their gains, and the next pass is armed.
3. If the message says so, play the song again for the next pass (buses), and stop again.

Each instance's **Learn all pass** setting decides when it learns:

| Setting | Meaning |
|---|---|
| **Auto** (default) | Records in pass 1. At the end of pass 1, Flamingo checks whose input is a mix of other Flamingo instances' outputs. Those are **buses**: they discard pass 1 and learn in pass 2 (or 3 for a bus that feeds from other buses), on their sources' new gains. The detected result is shown under the setting. |
| Pass 1 / 2 / 3 | Fixed pass, no detection. |
| Off | Not part of Learn all / Reset all. |

**Finish pass** ends a pass without stopping playback. **Cancel** discards the running pass.
Each track's own Learn button still works independently, also only while playing.

Bus detection needs Flamingo on the tracks feeding the bus. Sources without Flamingo make
the bus's input harder to explain; if too much is unexplained, it's treated as a track. Set
such a bus to **Pass 2** by hand.

Limits of this first version: all instances must run in one process (Ardour, Reaper) and be
the same format. Shared memory (milestone 3) lifts both limits.

## Tests

```bash
cargo test -p flamingo-core --release
.venv/bin/python tools/compare_with_prototype.py path/to/stems   # Rust vs Python on real stems
```

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
