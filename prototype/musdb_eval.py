#!/usr/bin/env python3
"""Compare pink-noise levelling against professional mixes, using MUSDB18-HQ.

In MUSDB18-HQ, each song's stems (vocals, drums, bass, other) add up exactly to
the released mix. So the professional balance is "0 dB on every stem". For each
song this script computes the learned gain of each stem, fits a per-song level
plus a per-stem offset (only the balance matters), and reports how far the algorithm deviates from
the pro mix, per stem type, averaged over songs.

  deviation > 0  → the algorithm would push that stem LOUDER than the pro mix
  suggested makeup = −mean deviation → offset that reproduces the pro balance

Dataset layout expected (as unzipped from Zenodo):
    ROOT/train/<Artist - Title>/{vocals,drums,bass,other}.wav
    ROOT/test/<Artist - Title>/...

Example:
    python musdb_eval.py ~/datasets/musdb18hq --subset test --limit 20 --jobs 6
"""
from __future__ import annotations

import argparse
import csv
import os
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from pinkmix import Leveller, add_analysis_args, load  # noqa: E402

STEMS = ("vocals", "drums", "bass", "other")
SR = 44100  # MUSDB18-HQ is 44.1 kHz throughout

_lev: Leveller | None = None


def _init(args):
    global _lev
    _lev = Leveller(SR, args)


def analyse_song(song: Path):
    gains, info = {}, {}
    for s in STEMS:
        f = song / f"{s}.wav"
        if not f.exists():
            continue
        x, _ = load(f, SR)
        r = _lev.learn(x)
        if r is not None:  # silent stem (e.g. instrumental track without vocals)
            gains[s] = r["learned_db"]
            info[s] = r
    return song.name, gains, info


def fit_balance(rows, iters: int = 200):
    """Least-squares fit gain[song, stem] = level[song] + offset[stem], offsets summing to 0.

    Fitting the song level and stem offsets together handles songs with a missing or
    silent stem without biasing the others, unlike centring each song on its own mean.
    Returns (offset per stem, per-song deviations = gain − level).
    """
    off = {s: 0.0 for s in STEMS}
    level = {}
    for _ in range(iters):
        for name, g, _ in rows:
            if g:
                level[name] = np.mean([g[s] - off[s] for s in g])
        for s in STEMS:
            v = [g[s] - level[n] for n, g, _ in rows if s in g]
            off[s] = float(np.mean(v)) if v else 0.0
        present = [s for s in STEMS if any(s in g for _, g, _ in rows)]
        c = np.mean([off[s] for s in present])
        for s in present:
            off[s] -= c
    devs = {n: {s: g[s] - level[n] for s in g} for n, g, _ in rows if g}
    return off, devs


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("root", type=Path, help="MUSDB18-HQ root folder (contains train/ and test/)")
    ap.add_argument("--subset", choices=["train", "test", "both"], default="both")
    ap.add_argument("--limit", type=int, default=0, help="only the first N songs (0 = all)")
    ap.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) // 2), help="parallel worker processes")
    ap.add_argument("--csv", type=Path, default=Path("musdb_eval.csv"), help="per-song results")
    add_analysis_args(ap)
    args = ap.parse_args()

    subsets = ["train", "test"] if args.subset == "both" else [args.subset]
    songs = sorted(p for sub in subsets if (args.root / sub).is_dir() for p in (args.root / sub).iterdir() if p.is_dir())
    if not songs:
        sys.exit(f"no song folders found under {args.root}/{{{','.join(subsets)}}}/")
    if args.limit:
        songs = songs[: args.limit]
    print(f"analysing {len(songs)} songs with {args.jobs} workers "
          f"(band-sum {args.band_sum}, tilt {args.tilt}, percentile {args.percentile})")

    rows = []
    with ProcessPoolExecutor(args.jobs, initializer=_init, initargs=(args,)) as ex:
        for i, (name, gains, info) in enumerate(ex.map(analyse_song, songs), 1):
            print(f"  [{i:3d}/{len(songs)}] {name[:60]:60s} "
                  + "  ".join(f"{s[:3]} {gains[s]:+6.1f}" if s in gains else f"{s[:3]}    -  " for s in STEMS))
            rows.append((name, gains, info))
    off, devs = fit_balance(rows)

    with open(args.csv, "w", newline="") as fh:
        w = csv.writer(fh)
        w.writerow(["song"] + [f"{s}_dev_db" for s in STEMS] + [f"{s}_limit_hz" for s in STEMS])
        for name, _, info in rows:
            dev = devs.get(name, {})
            w.writerow([name] + [f"{dev[s]:.2f}" if s in dev else "" for s in STEMS]
                       + [info[s]["limit_band_hz"] if s in info else "" for s in STEMS])

    print(f"\n{'stem':8s} {'songs':>5s} {'mean dev':>9s} {'median':>7s} {'std':>5s}   suggested makeup")
    for s in STEMS:
        d = np.array([dev[s] for dev in devs.values() if s in dev])
        if len(d) == 0:
            continue
        print(f"{s:8s} {len(d):5d} {off[s]:+9.1f} {np.median(d):+7.1f} {d.std():5.1f}   {-off[s]:+.1f} dB")
    print(f"\nper-song results → {args.csv}")
    print("Reading it: a small std means the deviation is consistent across songs, so a fixed role/makeup "
          "can correct it. A large std means it depends on the song.")


if __name__ == "__main__":
    main()
