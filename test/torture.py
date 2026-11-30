"""Abuse the plugin the way sloppy hosts do. Any crash kills this process, so
reaching the final line means the plugin survived.

python torture.py plugin.dll
"""
import ctypes as C
import sys
import threading

import numpy as np

from vst_host import AEffect, MASTER, host_cb

lib = C.CDLL(sys.argv[1])
entry = C.CFUNCTYPE(C.POINTER(AEffect), MASTER)(("VSTPluginMain", lib))


def new():
    eff = entry(host_cb)
    e = eff.contents
    assert e.magic == 0x56737450
    return eff, e


def d(eff, op, idx=0, val=0, ptr=None, opt=0.0):
    return eff.contents.dispatcher(eff, op, idx, val, ptr, opt)


def bufs(n, ch=2, fill=0.1):
    arrs = [(C.c_float * n)(*([fill] * n)) for _ in range(ch)]
    pp = (C.POINTER(C.c_float) * ch)(*[C.cast(a, C.POINTER(C.c_float)) for a in arrs])
    return arrs, pp


def process(eff, n=480, inplace=False):
    ia, ip = bufs(n)
    if inplace:
        eff.contents.processReplacing(eff, ip, ip, n)
        return np.frombuffer(ia[0], dtype=np.float32)
    oa, op = bufs(n, fill=0.0)
    eff.contents.processReplacing(eff, ip, op, n)
    return np.frombuffer(oa[0], dtype=np.float32)


# 1. Open, query everything like an editor would, never resume, close twice.
eff, e = new()
d(eff, 0)
for i in range(e.numParams):
    for op in (6, 7, 8):
        s = C.create_string_buffer(64)
        d(eff, op, i, ptr=C.cast(s, C.c_void_p))
    e.setParameter(eff, i, 0.5)
    e.getParameter(eff, i)
s = C.create_string_buffer(64); d(eff, 45, ptr=C.cast(s, C.c_void_p))
for cando in (b"bypass", b"sendVstEvents", b"2in2out"):
    d(eff, 51, ptr=C.cast(C.c_char_p(cando), C.c_void_p))
d(eff, 13); d(eff, 14); d(eff, 15); d(eff, 23)    # editor + chunk calls
d(eff, 1)
d(eff, 1)                                         # double close
# 2. Use after close.
d(eff, 12, val=1); d(eff, 7, 0, ptr=C.cast(C.create_string_buffer(64), C.c_void_p))
e.setParameter(eff, 0, 0.3); e.getParameter(eff, 0)
out = process(eff)
print("1-2 editor-style use, double close, use after close: OK (after-close output passes through:",
      np.allclose(out, 0.1), ")")

# 3. Two live instances, one fed from another thread, in-place buffers.
a, _ = new(); b, _ = new()
for x in (a, b):
    d(x, 0); d(x, 10, opt=48000.0); d(x, 11, val=480); d(x, 12, val=1)
err = []
def worker():
    try:
        for _ in range(300):
            process(b, 441, inplace=True)
    except Exception as ex:  # noqa
        err.append(ex)
t = threading.Thread(target=worker); t.start()
for _ in range(300):
    process(a, 512)
t.join()
print("3 two instances, other thread, in-place, odd block sizes: OK", err or "")

# 4. Suspend/resume cycles and close while another instance keeps running.
for _ in range(5):
    d(a, 12, val=0); d(a, 12, val=1); process(a, 480)
d(a, 12, val=0); d(a, 1); process(b, 480); d(b, 1)
print("4 suspend/resume, close one while other runs: OK")

# 5. 44.1 kHz must pass through unchanged.
c, _ = new(); d(c, 0); d(c, 10, opt=44100.0); d(c, 12, val=1)
out = process(c, 441)
print("5 44.1 kHz pass-through:", np.allclose(out, 0.1)); d(c, 1)

# 6. Null / zero-length calls.
f, _ = new(); d(f, 0); d(f, 12, val=1)
f.contents.processReplacing(f, None, None, 480)
f.contents.processReplacing(f, None, bufs(480)[1], 0)
d(f, 7, 0, ptr=None); d(f, 51, ptr=None); d(f, 1)
print("6 null pointers / zero frames: OK")
print("ALL SURVIVED")
