#!/usr/bin/env python3
"""Offline pink-noise auto-leveller (prototype for the Flamingo plugin).

Give it a folder of stems. For each stem it computes the gain that makes the
stem's 1/3-octave spectrum (95th percentile over time) just touch a pink-noise
reference curve. It then adds optional makeup offsets and renders a balanced
mix. See ../SPEC.md section 4 for the algorithm.

Two measurement refinements (both calibrated so that a pink-noise stem at the
reference level always lands at 0 dB):
  --band-sum P      how the bands combine: inf = loudest band only, 1 = full
                    energy sum. Lower values make wide-band sources (shakers,
                    cymbals, strings sections) count as louder.
  --short-smooth S  also measure with a short window (seconds) and use the
                    stricter of the two gains, so sparse transient sources are
                    not averaged down by the long window. 0 = off.

Example:
    python pinkmix.py stems/ -o out --makeup vocal=+3 shaker=-6 --tilt -3
"""
from __future__ import annotations

import argparse
import json
import sys
from math import gcd
from pathlib import Path

import numpy as np
import soundfile as sf
from scipy.signal import resample_poly

AUDIO_EXTS = {".wav", ".flac", ".aif", ".aiff", ".ogg", ".mp3"}


def db(x):
    return 10.0 * np.log10(np.maximum(x, 1e-20))


# --------------------------------------------------------------------------- spectrum

class Analyzer:
    """STFT → unsmoothed 1/3-octave band powers."""

    def __init__(self, sr: int, n_fft: int = 8192, hop: int = 2048, f_lo: float = 31.5, f_hi: float = 16000.0):
        self.sr = sr
        # Scale FFT size with sample rate so the frequency resolution stays similar.
        scale = max(1, round(sr / 48000))
        self.n_fft, self.hop = n_fft * scale, hop * scale
        self.window = np.hanning(self.n_fft)
        self.win_norm = np.sum(self.window ** 2)

        # 1/3-octave band centres (base-2), clipped to range and Nyquist.
        fc = 1000.0 * 2.0 ** (np.arange(-20, 15) / 3.0)
        fc = fc[(fc >= f_lo * 0.99) & (fc <= f_hi * 1.01)]
        lo, hi = fc * 2 ** (-1 / 6), fc * 2 ** (1 / 6)
        keep = hi < sr / 2
        fc, lo, hi = fc[keep], lo[keep], hi[keep]

        freqs = np.fft.rfftfreq(self.n_fft, 1.0 / sr)
        m = (freqs[:, None] >= lo[None, :]) & (freqs[:, None] < hi[None, :])
        has_bins = m.sum(axis=0) > 0
        self.fc = fc[has_bins]
        self.band_matrix = m[:, has_bins].astype(np.float64)  # (bins, bands)

    def frames_for(self, seconds: float) -> int:
        return max(1, round(seconds * self.sr / self.hop))

    def band_powers(self, x: np.ndarray) -> np.ndarray:
        """x: (samples, channels). Returns raw band power, shape (frames, bands)."""
        if x.shape[0] < self.n_fft:
            x = np.pad(x, ((0, self.n_fft - x.shape[0]), (0, 0)))
        n_frames = 1 + (x.shape[0] - self.n_fft) // self.hop
        out = np.zeros((n_frames, len(self.fc)))
        chunk = 256
        for ch in range(x.shape[1]):
            sig = np.ascontiguousarray(x[:, ch])
            frames = np.lib.stride_tricks.sliding_window_view(sig, self.n_fft)[:: self.hop]
            for s in range(0, n_frames, chunk):
                f = frames[s : s + chunk] * self.window
                p = np.abs(np.fft.rfft(f, axis=1)) ** 2 / self.win_norm
                p[:, 1:-1] *= 2.0  # one-sided spectrum
                out[s : s + chunk] += p @ self.band_matrix
        return out / x.shape[1]  # average power over channels


def smooth(bp: np.ndarray, k: int) -> np.ndarray:
    """Moving average over k frames, in the power domain."""
    if k <= 1:
        return bp
    kernel = np.ones(k) / k
    return np.apply_along_axis(lambda c: np.convolve(c, kernel, mode="same"), 0, bp)


def combine_bands(E: np.ndarray, p: float) -> np.ndarray:
    """Per-frame combination of band excess E (dB), shape (frames, bands) → (frames,).

    Power-domain p-norm: p = inf gives the loudest band, p = 1 the energy sum.
    """
    if np.isinf(p):
        return E.max(axis=1)
    a = E * (p * np.log(10) / 10)  # natural-log domain of (10^(E/10))^p
    m = a.max(axis=1, keepdims=True)
    lse = m[:, 0] + np.log(np.exp(a - m).sum(axis=1))
    return lse * 10 / (p * np.log(10))


def pink_noise(n: int, rng: np.random.Generator) -> np.ndarray:
    """Pink noise via spectral shaping (power ~ 1/f)."""
    spec = np.fft.rfft(rng.standard_normal(n))
    f = np.arange(len(spec), dtype=np.float64)
    f[0] = 1.0
    spec /= np.sqrt(f)
    spec[0] = 0.0
    y = np.fft.irfft(spec, n)
    return y / np.sqrt(np.mean(y ** 2))  # unit RMS


# --------------------------------------------------------------------------- reference tilt

TILT_FIT_HZ = (50.0, 10000.0)  # ignore sub-bass and air, where mixes roll off for other reasons


def measure_tilt(an: Analyzer, x: np.ndarray, gate_db: float = -60.0) -> tuple[float, float]:
    """Spectral slope of a reference track, in the same units as --tilt (pink = -3 dB/oct).

    Long-term average band power (over non-silent frames) minus the same measurement
    on real pink noise, then a straight-line fit over TILT_FIT_HZ. Subtracting pink makes
    the result exact for pink (-3) and immune to band/bin quantisation.
    Returns (tilt, rms fit error in dB). A large error means the spectrum isn't line-like.
    """
    bp = an.band_powers(x)
    bp = bp[db(bp.sum(axis=1)) > gate_db]
    if len(bp) == 0:
        sys.exit("reference track is silent")
    noise = pink_noise(30 * an.sr, np.random.default_rng(4321))
    rel = db(bp.mean(axis=0)) - db(an.band_powers(noise[:, None]).mean(axis=0))
    sel = (an.fc >= TILT_FIT_HZ[0]) & (an.fc <= TILT_FIT_HZ[1])
    xo = np.log2(an.fc[sel] / 1000.0)
    slope, icept = np.polyfit(xo, rel[sel], 1)
    err = float(np.sqrt(np.mean((rel[sel] - (slope * xo + icept)) ** 2)))
    return float(slope - 3.0), err


# --------------------------------------------------------------------------- measurement

class Meter:
    """One smoothing time scale, calibrated against real pink noise.

    Calibration has two parts:
      * per-band target T: the noise's own percentile level in each band, plus tilt.
        This cancels the larger fluctuation of narrow low bands.
      * scalar `cal`: the noise's combined statistic, so that a pink stem at the
        reference level measures exactly 0 dB for any band-sum / percentile choice.
    """

    def __init__(self, an: Analyzer, noise_bp: np.ndarray, smooth_s: float, tilt: float,
                 percentile: float, band_p: float):
        self.an, self.k, self.pct, self.p = an, an.frames_for(smooth_s), percentile, band_p
        nb = db(smooth(noise_bp, self.k))
        pink_T = np.percentile(nb, percentile, axis=0)
        self.T = pink_T + (tilt + 3.0) * np.log2(an.fc / 1000.0)
        self.cal = np.percentile(combine_bands(nb - pink_T, band_p), percentile)

    def measure(self, raw_bp: np.ndarray, gate_db: float):
        """Returns (excess dB over target, limiting band Hz, active fraction) or None if silent."""
        bp = smooth(raw_bp, self.k)
        active = db(bp.sum(axis=1)) > gate_db
        if not active.any():
            return None
        E = db(bp[active]) - self.T[None, :]
        excess = np.percentile(combine_bands(E, self.p), self.pct) - self.cal
        band = self.an.fc[int(np.argmax(np.percentile(E, self.pct, axis=0)))]
        return float(excess), float(band), float(active.mean())


# --------------------------------------------------------------------------- io

def load(path: Path, sr_target: int | None):
    x, sr = sf.read(str(path), always_2d=True, dtype="float64")
    if sr_target is not None and sr != sr_target:
        g = gcd(sr, sr_target)
        x = resample_poly(x, sr_target // g, sr // g, axis=0)
        sr = sr_target
    return x, sr


def parse_makeup(items: list[str]) -> list[tuple[str, float]]:
    out = []
    for it in items or []:
        if "=" not in it:
            sys.exit(f"--makeup entries look like name=+3, got {it!r}")
        k, v = it.split("=", 1)
        out.append((k.lower(), float(v)))
    return out


def makeup_for(name: str, rules: list[tuple[str, float]]) -> float:
    """Sum of every rule whose key occurs in the stem's file name (case-insensitive)."""
    n = name.lower()
    return sum(v for k, v in rules if k in n)


DEFAULT_ROLE_DB = {"lead": 3.0, "support": -3.0, "texture": -8.0}  # no role = 0 dB


def parse_roles(items: list[str], role_db_items: list[str]):
    """--role shaker=texture vocal=lead, --role-db texture=-10 → (rules, role table)."""
    table = dict(DEFAULT_ROLE_DB)
    for k, v in parse_makeup(role_db_items):
        table[k] = v
    rules = []
    for it in items or []:
        if "=" not in it:
            sys.exit(f"--role entries look like name=texture, got {it!r}")
        k, r = it.split("=", 1)
        if r.lower() not in table:
            sys.exit(f"unknown role {r!r}; known: {', '.join(table)} (add one with --role-db {r}=-5)")
        rules.append((k.lower(), r.lower()))
    return rules, table


def role_for(name: str, rules) -> str | None:
    """First matching role rule (substring of the file name), or None."""
    n = name.lower()
    return next((r for k, r in rules if k in n), None)


# --------------------------------------------------------------------------- leveller

def add_analysis_args(ap: argparse.ArgumentParser):
    ap.add_argument("--tilt", type=float, default=-3.0, help="target slope in dB/oct per Hz (pink=-3, white=0)")
    ap.add_argument("--percentile", type=float, default=95.0, help="time percentile of excess (100 = max)")
    ap.add_argument("--band-sum", type=float, default=2.0, metavar="P",
                    help="band combination: inf = loudest band only, 1 = energy sum (default 2)")
    ap.add_argument("--smooth", type=float, default=0.3, help="main smoothing window in seconds")
    ap.add_argument("--short-smooth", type=float, default=0.05,
                    help="transient window in seconds; stricter gain wins (0 = off)")
    ap.add_argument("--offset", type=float, default=0.0, help="where to sit relative to the curve in dB (e.g. -3)")
    ap.add_argument("--ref", type=float, default=-18.0, help="pink reference level, dBFS RMS")
    ap.add_argument("--gate", type=float, default=-60.0, help="ignore frames below this full-band level (dBFS)")


class Leveller:
    """Everything one plugin node does to compute its learned gain, for a given sample rate."""

    def __init__(self, sr: int, args):
        self.sr, self.args = sr, args
        self.an = Analyzer(sr)
        noise = pink_noise(30 * sr, np.random.default_rng(1234)) * 10 ** (args.ref / 20)
        noise_bp = self.an.band_powers(noise[:, None])
        self.meters = {"long": Meter(self.an, noise_bp, args.smooth, args.tilt, args.percentile, args.band_sum)}
        if args.short_smooth > 0:
            self.meters["short"] = Meter(self.an, noise_bp, args.short_smooth, args.tilt, args.percentile,
                                         args.band_sum)

    def learn(self, x: np.ndarray) -> dict | None:
        """x: (samples, channels) at self.sr. Returns the learned gain and diagnostics, or None if silent."""
        raw = self.an.band_powers(x)
        m = {name: mt.measure(raw, self.args.gate) for name, mt in self.meters.items()}
        if m["long"] is None:
            return None
        # The stricter (larger excess → lower gain) time scale wins.
        by = max((k for k in m if m[k] is not None), key=lambda k: m[k][0])
        excess, band, _ = m[by]
        off = self.args.offset
        return dict(learned_db=round(off - excess, 2), limit_band_hz=round(band, 1), set_by=by,
                    long_db=round(off - m["long"][0], 2),
                    short_db=round(off - m["short"][0], 2) if m.get("short") else None,
                    active_pct=round(100 * m["long"][2], 1))


# --------------------------------------------------------------------------- main

def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("stems", type=Path, help="folder with stem audio files")
    ap.add_argument("-o", "--out", type=Path, default=Path("pinkmix_out"), help="output folder")
    add_analysis_args(ap)
    ap.add_argument("--tilt-from", type=Path, default=None, metavar="REF",
                    help="measure the target tilt from a reference track (overrides --tilt)")
    ap.add_argument("--role", nargs="*", default=[], metavar="NAME=ROLE",
                    help="e.g. shaker=texture vocal=lead (roles: lead +3, support -3, texture -8 dB; none = 0)")
    ap.add_argument("--role-db", nargs="*", default=[], metavar="ROLE=DB",
                    help="override or add role offsets, e.g. texture=-10 pad=-5")
    ap.add_argument("--makeup", nargs="*", default=[], metavar="NAME=DB", help="e.g. vocal=+3 shaker=-6")
    ap.add_argument("--normalize", type=float, default=-1.0, help="peak-normalise the mix to this dBFS (nan = off)")
    ap.add_argument("--normalize-rms", type=float, default=None, metavar="DB",
                    help="instead normalise the mix to this RMS level (dBFS), for loudness-matched A/B")
    ap.add_argument("--exclude", nargs="*", default=[], metavar="NAME",
                    help="skip stems whose file name contains any of these (case-insensitive)")
    ap.add_argument("--no-check", action="store_true", help="skip writing per-stem noise-check files")
    args = ap.parse_args()

    files = sorted(p for p in args.stems.iterdir() if p.suffix.lower() in AUDIO_EXTS)
    excl = [e.lower() for e in args.exclude]
    files = [p for p in files if not any(e in p.name.lower() for e in excl)]
    if not files:
        sys.exit(f"no audio files found in {args.stems} (looked for {', '.join(sorted(AUDIO_EXTS))})")

    # Common sample rate = the first stem's rate.
    sr = sf.info(str(files[0])).samplerate
    if args.tilt_from is not None:
        ref, _ = load(args.tilt_from, sr)
        args.tilt, err = measure_tilt(Analyzer(sr), ref)
        print(f"tilt from {args.tilt_from.name}: {args.tilt:+.2f} dB/oct "
              f"(pink = -3; line fit error {err:.1f} dB over {TILT_FIT_HZ[0]:.0f} Hz-{TILT_FIT_HZ[1] / 1000:.0f} kHz)")
        if err > 3:
            print("  note: the reference spectrum is far from a straight line; tilt is only a rough summary")
    lev = Leveller(sr, args)
    rules = parse_makeup(args.makeup)
    role_rules, role_table = parse_roles(args.role, args.role_db)

    results, stems = [], []
    for path in files:
        x, _ = load(path, sr)
        r = lev.learn(x)
        if r is None:
            print(f"  skip {path.name}: silent below gate")
            continue
        gain = r["learned_db"]
        role = role_for(path.stem, role_rules)
        role_db = role_table[role] if role else 0.0
        # Makeup = explicit makeup + role offset; both are static user offsets, never learned.
        mk = makeup_for(path.stem, rules) + role_db
        results.append(dict(stem=path.name, role=role, role_db=role_db, makeup_db=mk,
                            total_db=round(gain + mk, 2), **r))
        stems.append((path, x, gain, mk))

    # Report
    w = max(len(r["stem"]) for r in results)
    print(f"\n{'stem':<{w}}  learned  makeup   total  role      limited by   set by  active")
    for r in results:
        print(f"{r['stem']:<{w}}  {r['learned_db']:+7.2f} {r['makeup_db']:+7.2f} {r['total_db']:+7.2f}"
              f"  {(r['role'] or '-'):8s}  {r['limit_band_hz']:>7.0f} Hz  {r['set_by']:>6s}  {r['active_pct']:5.1f}%")

    # Render
    args.out.mkdir(parents=True, exist_ok=True)
    n = max(x.shape[0] for _, x, _, _ in stems)
    mix = np.zeros((n, 2))
    rng = np.random.default_rng(99)
    for path, x, gain, mk in stems:
        y = x if x.shape[1] == 2 else np.repeat(x[:, :1], 2, axis=1)
        mix[: y.shape[0]] += y * 10 ** ((gain + mk) / 20)
        if not args.no_check:
            # Stem at learned gain (no makeup) over the reference noise: it should be "just audible".
            noise = pink_noise(y.shape[0], rng) * 10 ** (args.ref / 20)
            chk = y * 10 ** (gain / 20) + noise[:, None]
            chk /= max(1.0, np.max(np.abs(chk)) / 0.99)
            (args.out / "check").mkdir(exist_ok=True)
            sf.write(str(args.out / "check" / f"{path.stem}_vs_pink.wav"), chk, sr, subtype="PCM_24")

    peak = np.max(np.abs(mix))
    trim = 0.0
    if args.normalize_rms is not None and peak > 0:
        trim = args.normalize_rms - 10 * np.log10(np.mean(mix ** 2))
        mix *= 10 ** (trim / 20)
        new_peak = 20 * np.log10(np.max(np.abs(mix)))
        if new_peak > -0.1:
            print(f"warning: RMS normalisation puts the peak at {new_peak:+.1f} dBFS (clipping); lower --normalize-rms")
    elif not np.isnan(args.normalize) and peak > 0:
        trim = args.normalize - 20 * np.log10(peak)
        mix *= 10 ** (trim / 20)
    sf.write(str(args.out / "mix.wav"), mix, sr, subtype="PCM_24")
    (args.out / "gains.json").write_text(json.dumps(
        dict(settings=vars(args) | {"stems": str(args.stems), "out": str(args.out)}, mix_trim_db=round(trim, 2),
             stems=results), indent=2, default=str))
    print(f"\nmix trim {trim:+.2f} dB → {args.out / 'mix.wav'}")
    if not args.no_check:
        print(f"noise-check files → {args.out / 'check'}/")


if __name__ == "__main__":
    main()
