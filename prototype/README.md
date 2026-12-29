# pinkmix prototype

An offline version of the plugin's analysis (see `../SPEC.md` §4). Use it to hear
whether automatic pink-noise levelling gives a sensible balance before building
the plugin.

## Setup

```bash
python3 -m venv .venv && .venv/bin/pip install -r prototype/requirements.txt
```

## Use

Export your stems (same start point, effects on, faders at 0 dB) into a folder:

```bash
.venv/bin/python prototype/pinkmix.py path/to/stems -o out --makeup vocal=+3 kick=+1
```

Output:
- a table with learned gain, makeup, total, and the band that set each stem's level
- `out/mix.wav`: the balanced mix, peak-normalised to −1 dBFS
- `out/gains.json`: all numbers and settings
- `out/check/<stem>_vs_pink.wav`: each stem at its learned gain over the reference
  noise. It should sound "just audible". This tests the method itself.

Makeup rules match file names as substrings (case-insensitive) and add up.

**Roles** add a fixed offset for musical function. Defaults: `lead` +3, `support` −3,
`texture` −8 dB. Change them or add your own with `--role-db`:

```bash
.venv/bin/python prototype/pinkmix.py stems -o out --role shaker=texture vocal=lead --role-db texture=-10
```

**Tilt from a reference:** `--tilt-from song.wav` measures a reference track's
spectral slope (50 Hz–10 kHz, same units as `--tilt`) and uses it as the target, so
the balance leans like that song. The script prints the fitted tilt and a fit error.
Above about 3 dB the reference's spectrum isn't line-shaped (e.g. a solo instrument),
and the tilt is only a rough summary. Use a full mix in the genre you're aiming for.

For a fair A/B between settings, leave stems out with `--exclude shaker` and
loudness-match the mixes with `--normalize-rms -20` instead of peak normalisation.

## Knobs worth trying

| Flag | Default | Try |
|---|---|---|
| `--tilt` | −3 (pink) | −4.5 for a darker, modern balance |
| `--percentile` | 95 | 90 (more forgiving) / 99 (stricter) / 100 (true max) |
| `--band-sum` | 2 | `inf` (loudest band only, the v1 behaviour) / 1 (full energy sum: wide-band sources come down further) |
| `--short-smooth` | 0.05 s | 0 to turn off the transient window |
| `--offset` | 0 | −3 to sit under the curve instead of touching it |
| `--smooth` | 0.3 s | 0.1 – 1.0 |

The table's `set by` column shows which window decided each stem's gain:
`long` (sustained loudness) or `short` (transients).

## Known behaviour

- A pink-noise stem at the reference level comes out within about 0.5 dB of 0 under
  any setting. The calibration runs the same statistic on the reference noise. The small
  remainder is random variation between noise instances.
- Gains are relative to how the stems were exported (for example MuseScore's mixer levels).

## Comparing against professional mixes (MUSDB18-HQ)

[MUSDB18-HQ](https://zenodo.org/records/3338373) has 150 songs split into vocals /
drums / bass / other, and the stems add up exactly to the released mix. That makes
the pro balance "0 dB on every stem", and the deviation from 0 measures how the
algorithm disagrees with real engineers:

```bash
.venv/bin/python prototype/musdb_eval.py ~/datasets/musdb18hq --subset test --limit 20
```

Per stem type it reports the mean deviation, how consistent it is across songs (std), and
the makeup that would reproduce the pro balance. A consistent deviation (small std)
can be fixed with a role default. A large std means it depends on the song. The script
fits a level per song and an offset per stem together, so songs with a silent stem
(instrumentals) don't skew the result. Per-song numbers go to `musdb_eval.csv`.

Note: "other" lumps together everything except vocals, drums and bass (guitars, keys,
synths, …), so it's a wide-band stem and reacts most to `--band-sum`.
