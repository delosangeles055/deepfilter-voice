"""Compare hum removers. Needs hum_offline.exe outputs (see run in PowerShell).

Makes test inputs with --make, then with --score prints:
  voice change: clean speech in, how much the output differs (higher = less change)
  ringing: energy 20-200 ms after isolated clicks (lower = less echo)
  hum left: residual hum vs. the hum that was added, in pauses and during speech
"""
import sys
import wave

import numpy as np

SR = 48000
CLEAN = str(__import__("pathlib").Path(__file__).resolve().parent.parent / "DeepFilterNet" / "assets" / "clean_freesound_33711.wav")


def read(p):
    with wave.open(p) as w:
        return np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(np.float64) / 32768


def write(p, x):
    with wave.open(p, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(SR)
        w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())


def hum(n, f0):
    t = np.arange(n) / SR
    h = sum(a * np.sin(2 * np.pi * f0 * k * t + k) for k, a in [(1, 1), (2, .6), (3, .5), (4, .3), (5, .25), (7, .15), (9, .1)])
    return h * 10 ** (-30 / 20) / np.sqrt((h ** 2).mean())


def db(v):
    return 10 * np.log10(max(v, 1e-20))


clean = read(CLEAN)
if sys.argv[1] == "--make":
    write("hc_clean.wav", clean)
    clicks = np.zeros(SR * 4)
    clicks[SR // 2::SR // 2] = 0.5
    write("hc_clicks.wav", clicks)
    for name, f0 in [("hc_hum60.wav", 60.0), ("hc_hum_drift.wav", 60.04)]:
        write(name, clean + hum(len(clean), f0))
    sys.exit()

for ver in ("old", "new"):
    out_clean = read(f"hc_clean_{ver}.wav")
    change = db((clean ** 2).mean()) - db(((out_clean - clean) ** 2).mean())
    c = read(f"hc_clicks_{ver}.wav")
    ring = [db((c[i + 960:i + 9600] ** 2).sum()) for i in range(SR // 2, len(c) - SR // 2, SR // 2)]
    # speech / pause mask from clean signal energy in 20 ms frames
    fr = 960
    nf = len(clean) // fr
    e = (clean[:nf * fr].reshape(nf, fr) ** 2).mean(axis=1)
    speech = np.repeat(e > e.max() * 1e-3, fr)
    line = f"{ver}: voice change {change:5.1f} dB | ringing after clicks {np.mean(ring):6.1f} dB"
    for name in ("hc_hum60", "hc_hum_drift"):
        added = read(f"{name}.wav")[:nf * fr] - clean[:nf * fr]
        left = read(f"{name}_{ver}.wav")[:nf * fr] - clean[:nf * fr]
        sl = slice(SR, None)  # ignore the first second while it locks on
        for lab, m in (("pauses", ~speech), ("speech", speech)):
            mm = m.copy(); mm[:SR] = False
            line += f" | {name[3:]} {lab} {db((left[mm]**2).mean()) - db((added[mm]**2).mean()):6.1f} dB"
    print(line)
