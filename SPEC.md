# Flamingo: plugin spec (draft v0.1)

## 1. Goal

Automate "pink noise mixing": every source in a mix gets a gain that puts it
*just at the edge of audibility* over a pink-noise reference. Each source also
keeps a user **makeup** offset on top. The result is a fast, repeatable
starting balance, not a finished mix.

Criterion: a source is balanced when its loudest frequency band, measured over
time, just touches the reference curve. The reference is pink noise by default,
and a **target tilt** control can change it.

## 2. Concepts

| Term | Meaning |
|---|---|
| **Node** | One instance of the plugin. It sits on a track or a bus. |
| **Learned gain** | Gain the node computes so the source meets the curve. Static unless learning. |
| **Makeup** | User offset in dB, added after the learned gain. Never changed automatically. |
| **Target curve** | Reference spectrum. Pink noise (−3 dB/oct per Hz) with an adjustable tilt. |
| **Hub panel** | A view that any node can open, showing and controlling the nodes below it. |
| **Session** | The set of nodes that can see each other (normally one DAW project). |

## 3. Architecture

### 3.1 One plugin, many nodes

There is a single plugin binary. Every instance is a node with a **role**:

- **Level:** measure this signal and apply learned gain + makeup. This is the default on tracks.
- **Pass-through:** no levelling; the node exists only to host a hub panel and
  group children (for example on a drum bus whose elements are levelled individually).

Any node can open the hub panel. It lists every node whose **parent** is this
node, recursively, as a tree.

### 3.2 Signal flow inside a node

```
in ──► [analysis tap] ──► × learned gain ──► × makeup ──► out
```

- Analysis happens **before** the node's own gain, so learned gain doesn't feed back into the measurement.
- Recommended placement: last insert on the track, before the DAW fader. The DAW fader stays free for creative mixing and automation.
- Zero latency. Gain changes ramp smoothly (≈50 ms) to avoid clicks.

### 3.3 Hierarchy

Plugins can't query DAW routing, so the parent/child tree is explicit:

- Each node has a **Parent** dropdown listing the session's nodes (default: none / top level).
- Labels come from the host's track name and colour (VST3 `IInfoListener`,
  CLAP `track-info`), with a fallback to a user-editable name.
- *Later:* routing auto-detection. A bus node correlates its input with the
  reported outputs of other nodes and suggests parents for the user to confirm.

### 3.4 Inter-instance communication

- A shared-memory segment per session, using a memory-mapped file /
  `boost::interprocess`, **not** an in-process static. Bitwig and optionally Reaper
  run plugins in separate processes.
- Session ID: the user can edit it, default `"default"`. The master node's hub stores it,
  and nodes join on load.
- Each node owns one slot: ID, name, colour, parent, role, learned gain, makeup,
  learn state, a heartbeat, and a small rolling band-level summary for the hub's meters.
- Commands from the hub (set makeup, start learn, reset) go through per-slot
  lock-free mailboxes. The node is the single owner of its values.
- Stale slots (no heartbeat for more than 2 s) are greyed out in the hub, then reclaimed.

### 3.5 Real-time safety

- Audio thread: windowing, FFT, band summing and gain only. Band powers go to
  a lock-free FIFO.
- Analysis thread: smoothing, statistics and gain computation.
- No allocation, locks or IPC syscalls on the audio thread.

## 4. Analysis

### 4.1 Bands

- v1: 1/3-octave bands, 31.5 Hz – 16 kHz (28 bands). Pink noise is flat on this scale.
- STFT: Hann, ~170 ms window (8192 @ 48 kHz), hop ~43 ms.
- Stereo: average power across channels.
- *Later:* ERB bands plus spreading between neighbouring bands (simultaneous
  masking), to get closer to real audibility over noise.

### 4.2 Target curve

- Calibrate by running the same analysis on generated pink noise at the
  reference level (default −18 dBFS RMS), **using the same smoothing and percentile
  statistic as the sources**. This absorbs window/FFT scaling. It also cancels the
  larger level fluctuation of the narrow low bands, which otherwise makes broadband
  sources look "limited by 31 Hz" (found in the prototype).
- **Tilt** `t` in dB/oct on the per-Hz spectrum: pink = −3 (default), white = 0,
  "modern mix" ≈ −4.5. Per-band target:
  `T[b] = pinkCal[b] + (t + 3) · log2(fc[b] / 1 kHz)`.
- The tilt is global, with an optional per-node override.
- **Learn tilt from reference:** drop in a reference track; the plugin measures its
  long-term spectrum minus pink noise (same analysis), fits a line over 50 Hz – 10 kHz,
  and sets the tilt from the slope. It shows the fit error and warns above ~3 dB, where
  the reference isn't line-shaped. Prototyped (`--tilt-from`): coloured noise from 0 to
  −6 dB/oct measures back within 0.02 dB/oct.

### 4.3 Statistic and gain

1. Smooth band power at **two time scales**: ~300 ms (loudness) and ~50 ms
   (transients).
2. Gate: ignore frames where the node's full-band level is below −60 dBFS.
3. Per band, excess over the target: `E[t,b] = L[t,b] − T[b]` (dB).
4. Per frame, **combine bands** with a power-domain p-norm:
   `C[t] = (10/p)·log10 Σ_b 10^(p·E[t,b]/10)`. p = ∞ → loudest band only;
   p = 1 → energy sum. Default p = 2. Lower p makes wide-band sources
   (shakers, cymbals, string sections) count as louder.
5. Take the **95th percentile** of `C` over active frames, minus the same
   statistic measured on the pink noise (so a pink source at the reference level
   is exactly 0 dB for any p or percentile).
6. Do this at both time scales and use the **larger** excess (the stricter gain).
   Sparse transient sources then aren't averaged down by the long window.
7. `learnedGain = −excess`. Also show the band with the highest percentile excess
   ("limited by 63 Hz") and which time scale decided it.

The percentile (user setting: 90 / 95 / 99 / max) keeps a single fill or
transient from setting the level for the whole song.

Prototype finding (orchestral stems): moving from loudest-band-only to p = 2
plus the short window lowered the shakers about 4.5 dB relative to the rest
(p = 1: about 7.5 dB) and left tonal instruments within about 1 dB. In a
loudness-matched A/B without shakers, p = 2 and p = 1 sounded close, and p = 2 was
preferred (fuller low-mids). **Default stays p = 2.** The measurement
fixes alone still don't bring the shakers down far enough for orchestral taste. Percussion-as-texture also needs a **role**
offset (§10), or eventually a partial-loudness model (Glasberg & Moore),
which models audibility in noise directly.

## 5. Learn modes

| Mode | Behaviour |
|---|---|
| **Learn** (default) | Press Learn, play the song or a section, press Stop. The statistics accumulate during playback (histograms per band), and the gain is computed and applied when you press Stop. A live preview of the would-be gain shows while learning. |
| **Ratchet** (optional) | Learning that never stops: the gain may only decrease, using slow statistics. For people who prefer "just play and it settles". |
| **Reset** | Per node and "Reset all" in the hub: learned gain → 0 dB, statistics cleared. Makeup is untouched. |

Makeup never changes during learning.

### 5.1 Learn ordering in a hierarchy

Within a branch, a bus and its children shouldn't learn at the same time,
because the bus would measure a signal that's still changing.

- v1 rule: within a branch, the user levels **either** the bus (role Level, which
  treats the whole bus as one source) **or** its children (bus role Pass-through).
  The hub warns when both are set.
- *Later:* "Learn all" in the hub runs bottom-up passes: children learn and apply,
  then their parents learn, and so on.

## 6. Parameters (exposed to the host)

Per node: `Learned Gain` (read-mostly, automatable display), `Makeup`, `Role`,
`Tilt Override` (on/off + value), `Bypass`.
Global (stored in each node, edited from any hub): `Tilt`, `Percentile`,
`Reference Level`, `Smoothing`, `Learn Mode`.

The learned gain is stored in the plugin state, so projects reopen with the
balance intact even if the hub isn't loaded.

## 7. UI sketch

**Node view (compact):**

```
┌ Kick ─────────────────────────── [Hub ▸] ┐
│ Learned  −7.4 dB   limited by 63 Hz      │
│ Makeup   [====|=====]  +2.0 dB           │
│ Role [Level ▾]   Parent [Drums ▾]        │
│ [● Learn]  [Reset]     Tilt: global −3.0 │
│ ▁▂▃▅▇▅▃▂▁  band excess vs target         │
└──────────────────────────────────────────┘
```

**Hub panel:** a tree of children, one strip each: name and colour, learned gain,
makeup slider, limit band, learn state, solo-with-noise button. Top bar: Learn all,
Reset all, Tilt, Percentile, and a **Noise check** toggle that injects the
reference pink noise into the hub's output so the user can hear whether each source
is "just audible".

## 8. Tech stack

- **Rust + nih-plug** → CLAP and VST3 (no AU). egui for the editor.
- **License: GPL-3.0-or-later** (compatible with nih-plug's GPLv3 VST3 bindings).
- Primary test host: **Ardour 8** on Linux. Ardour hosts plugins in-process, but the
  session/IPC layer must still work across processes for other hosts (Bitwig).
- `flamingo-core`: analysis library, a port of the Python prototype, verified against it with
  `tools/compare_with_prototype.py` (balance within 0.2 dB on 21 orchestral stems).
- Real-time design: the audio thread applies gain and, only while learning, copies samples
  into a lock-free ring buffer (`rtrb`). A worker thread runs the STFT and statistics, and
  **keeps the recorded band frames**, so changes to tilt / percentile / band sum recompute
  instantly without re-learning (until the project is reloaded).
- Shared memory for milestone 3: `shm_open` + `mmap` (via a small crate such as
  `shared_memory`), one segment per session.

## 9. Milestones

1. ✅ **Python prototype** (`prototype/`): offline stems → gains → rendered mix.
   Check that the result sounds sensible and tune the defaults (percentile,
   smoothing, bands).
2. 🔨 **Single node:** one plugin instance, Learn/Reset, makeup, role, tilt, percentile,
   band sum. No IPC. Built and passing clap-validator; awaiting a test in Ardour.
   Still to do: tilt-from-reference file picker.
   Early piece of milestone 3 done: **Learn all / Reset all** across instances (in-process
   backend in `group.rs`), now in **passes** with transport-following (record only while
   playing; stopping playback ends a pass). Pass is a number per instance (1–10, default 1).
   Optional one-shot **Auto** pass: bus detection at the end of
   pass 1, which then writes the detected pass number into the setting (`flamingo-core/src/detect.rs`): non-negative least-squares fit of each instance's
   input band envelope (0.25 s blocks, keyed by transport position) against the others'
   outputs. Bus if R² ≥ 0.8 with ≥ 2 sources; pass = 1 + deepest nested bus (leaf-set
   subset rule). On Woodlands stems with synthetic buses: buses fit 0.97–0.99, tracks
   ≤ 0.14; robust to ±512-sample misalignment (0.83+ even at 4096). Runs in ~0.3 s for 24
   instances.
3. **Session + hub:** shared memory, parent dropdown, hub panel.
4. **Polish:** ratchet mode, noise check, ERB/masking option, routing auto-detect,
   bottom-up "Learn all".

## 10. Open questions

- Is "just touching" the right point, or should the default sit at a fixed
  offset (for example −3 dB under the curve)? Tune in the prototype.
- Should learned gain show as an automatable parameter, or would that clutter
  the host's automation lanes?
- Per-section snapshots (verse/chorus learned separately), worth it?
- Genre makeup presets (EDM: kick/bass +3, pop: vocal +3, …).
- Per-node **role** (none / lead / support / texture) with default makeups of
  0 / +3 / −3 / −8 dB. Pink-noise levelling gives every source equal presence, which
  is wrong for background textures (orchestral percussion) and for lead elements
  (pop vocals came out too quiet on two Cambridge multitracks). Implemented in the
  prototype. Calibrate the lead value with `musdb_eval.py` once MUSDB18-HQ is available.
  Caveat: raw, uncompressed vocals also measure quiet because their peaks set the level.
  In real use the node sits after the vocal compressor.
- Replace the band p-norm with a partial-loudness model (Glasberg & Moore 2005)?

## 11. Out of scope for v1

- **Reference mastering** (Matchering-style: learn an EQ curve + loudness from a
  reference and apply it to the master). It's technically a good fit: same learn-mode,
  long-term spectrum and reference-handling building blocks, and it would learn after the
  balance (bottom-up). But it changes tone, and v1's promise is "gain only, predictable".
  It belongs in a later optional module or a separate plugin.
