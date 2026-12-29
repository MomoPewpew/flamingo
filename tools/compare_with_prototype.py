#!/usr/bin/env python3
"""Check that the Rust core (crates/flamingo-core) learns the same gains as the Python prototype.

Decodes every stem in a folder (any format the prototype reads, e.g. mp3) to float WAV
at the first stem's sample rate, runs both implementations with default settings, and
compares. The two use different random pink-noise instances for calibration, so a small
common offset is expected. What matters is the balance, i.e. the difference after removing
the mean offset.

    .venv/bin/python tools/compare_with_prototype.py path/to/stems [--tol 0.25]
"""
import argparse
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
import soundfile as sf

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "prototype"))
from pinkmix import AUDIO_EXTS, Leveller, add_analysis_args, load  # noqa: E402


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("stems", type=Path)
    ap.add_argument("--tol", type=float, default=0.25, help="max allowed balance difference (dB)")
    args = ap.parse_args()
    files = sorted(p for p in args.stems.iterdir() if p.suffix.lower() in AUDIO_EXTS)
    if not files:
        sys.exit("no audio files")
    sr = sf.info(str(files[0])).samplerate

    defaults = argparse.ArgumentParser()
    add_analysis_args(defaults)
    lev = Leveller(sr, defaults.parse_args([]))

    py, wavs = {}, []
    with tempfile.TemporaryDirectory() as tmp:
        for f in files:
            x, _ = load(f, sr)
            r = lev.learn(x)
            py[f.stem] = r
            w = Path(tmp) / f"{f.stem}.wav"
            sf.write(str(w), x.astype(np.float32), sr, subtype="FLOAT")
            wavs.append(str(w))
        out = subprocess.run(
            ["cargo", "run", "-q", "--release", "-p", "flamingo-core", "--example", "learn", "--", *wavs],
            cwd=ROOT, check=True, capture_output=True, text=True).stdout

    rs = {}
    for line in out.strip().splitlines():
        parts = line.split("\t")
        rs[Path(parts[0]).stem] = None if parts[1] == "silent" else dict(
            learned_db=float(parts[1]), limit_band_hz=float(parts[2]), set_by=parts[3])

    both = [k for k in py if py[k] is not None and rs.get(k) is not None]
    diff = np.array([rs[k]["learned_db"] - py[k]["learned_db"] for k in both])
    offset = diff.mean()
    w = max(len(k) for k in both)
    print(f"{'stem':<{w}}   python     rust    diff  centred  band py/rs   set by py/rs")
    for k, d in zip(both, diff):
        p, r = py[k], rs[k]
        flag = "" if p["limit_band_hz"] == r["limit_band_hz"] and p["set_by"] == r["set_by"] else "  *"
        print(f"{k:<{w}}  {p['learned_db']:+7.2f}  {r['learned_db']:+7.2f}  {d:+6.2f}  {d - offset:+6.2f}"
              f"  {p['limit_band_hz']:>5.0f}/{r['limit_band_hz']:<5.0f}  {p['set_by']:>5}/{r['set_by']}{flag}")
    silent_mismatch = [k for k in py if (py[k] is None) != (rs.get(k) is None)]
    worst = np.max(np.abs(diff - offset))
    print(f"\ncommon offset {offset:+.3f} dB (calibration noise instance), "
          f"worst balance difference {worst:.3f} dB (tolerance {args.tol})")
    if silent_mismatch:
        print("silent/non-silent mismatch:", silent_mismatch)
    ok = worst <= args.tol and not silent_mismatch
    print("PASS" if ok else "FAIL")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
