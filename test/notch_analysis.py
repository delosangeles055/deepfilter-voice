"""Rebuild the plugin's hum-notch cascade (same formulas as prefilter.rs) and
measure it: level loss in bass bands, how long it rings after a click, and
how much a voice-like signal changes.
"""
import numpy as np

SR = 48000


def notch(f, bw, sr=SR):
    w0 = 2 * np.pi * f / sr
    q = f / bw
    alpha = np.sin(w0) / (2 * q)
    a0 = 1 + alpha
    return np.array([1, -2 * np.cos(w0), 1]) / a0, np.array([1, -2 * np.cos(w0) / a0, (1 - alpha) / a0])


def cascade(f0, bw, fmax=1000):
    return [notch(f0 * k, bw) for k in range(1, 17) if f0 * k <= fmax]


def run(filters, x):
    y = x.copy()
    for b, a in filters:
        out = np.zeros_like(y)
        z1 = z2 = 0.0
        for i, v in enumerate(y):
            o = b[0] * v + z1
            z1 = b[1] * v - a[1] * o + z2
            z2 = b[2] * v - a[2] * o
            out[i] = o
        y = out
    return y


filters = cascade(60, 4)
# Frequency response
f = np.linspace(20, 1200, 23600)
z = np.exp(1j * 2 * np.pi * f / SR)
H = np.ones_like(z)
for b, a in filters:
    H *= (b[0] + b[1] / z + b[2] / z ** 2) / (a[0] + a[1] / z + a[2] / z ** 2)
mag = 20 * np.log10(np.abs(H) + 1e-12)
for lo, hi in [(20, 100), (100, 250), (250, 500), (500, 1000)]:
    m = (f >= lo) & (f < hi)
    print(f"average level change {lo:4d}-{hi:4d} Hz: {10*np.log10(np.mean(np.abs(H[m])**2)):6.2f} dB")
print(f"frequencies cut by more than 3 dB: {(mag < -3).mean()*100:.1f}% of 20-1200 Hz")

# Ringing: impulse response energy after 20 ms relative to total
imp = np.zeros(SR); imp[0] = 1
h = run(filters, imp)
tail = h.copy(); tail[0] -= 1  # remove the direct click
e = np.cumsum(tail[::-1] ** 2)[::-1]
for ms in (20, 50, 100, 200):
    print(f"ringing energy still present after {ms:3d} ms: {10*np.log10(e[int(ms*48)]+1e-20):6.1f} dB re click")
