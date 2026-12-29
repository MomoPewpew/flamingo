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

## Build & install (Linux)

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

### Learn all

**Learn all** in any instance puts every instance in the session into learn mode, so one
playback pass learns every track. **Stop all** computes them all. **Reset all** clears them.
Untick *"This track follows Learn all / Reset all"* to leave an instance out (e.g. a bus that
shouldn't learn in the same pass as its tracks). Each track's own Learn button keeps working
independently.

Limits of this first version: it works when all instances run in one process (Ardour,
Reaper) and are the same format. CLAP and VST3 instances don't see each other, so use one
format throughout a session. Shared memory (milestone 3) lifts both limits.

## Tests

```bash
cargo test -p flamingo-core --release
.venv/bin/python tools/compare_with_prototype.py path/to/stems   # Rust vs Python on real stems
```

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
