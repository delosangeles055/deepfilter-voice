"""Open the plugin's settings window inside a real top-level window, the way
Equalizer APO's "Open panel" does, move a slider and check the parameter and
host automation, then close everything (twice) and screenshot the panel.

python editor_test.py plugin.dll screenshot.bmp
"""
import ctypes as C
import ctypes.wintypes as W
import sys

from vst_host import AEffect, MASTER

u32 = C.WinDLL("user32", use_last_error=True)
g32 = C.WinDLL("gdi32")
u32.CreateWindowExW.restype = W.HWND
u32.CreateWindowExW.argtypes = [W.DWORD, W.LPCWSTR, W.LPCWSTR, W.DWORD, C.c_int, C.c_int, C.c_int, C.c_int,
                                W.HWND, W.HMENU, W.HINSTANCE, W.LPVOID]
u32.GetWindow.restype = W.HWND
u32.GetDlgItem.restype = W.HWND
u32.GetDlgItem.argtypes = [W.HWND, C.c_int]
u32.SendMessageW.restype = C.c_ssize_t
u32.SendMessageW.argtypes = [W.HWND, C.c_uint, C.c_size_t, C.c_ssize_t]
u32.GetWindowTextW.argtypes = [W.HWND, W.LPWSTR, C.c_int]

automated = []


@MASTER
def host_cb(eff, opcode, index, value, ptr, opt):
    if opcode == 0:
        automated.append((index, round(opt, 3)))
    return 2400 if opcode == 1 else 0


lib = C.CDLL(sys.argv[1])
entry = C.CFUNCTYPE(C.POINTER(AEffect), MASTER)(("VSTPluginMain", lib))
eff = entry(host_cb)
e = eff.contents
d = lambda op, idx=0, val=0, ptr=None, opt=0.0: e.dispatcher(eff, op, idx, val, ptr, opt)
print("has editor flag:", bool(e.flags & 1))
d(0)

class ERect(C.Structure):
    _fields_ = [("top", C.c_int16), ("left", C.c_int16), ("bottom", C.c_int16), ("right", C.c_int16)]

rp = C.POINTER(ERect)()
d(13, ptr=C.cast(C.byref(rp), C.c_void_p))
r = rp.contents
print(f"effEditGetRect: {r.right - r.left} x {r.bottom - r.top}")

WS_OVERLAPPEDWINDOW, WS_VISIBLE = 0x00CF0000, 0x10000000
top = u32.CreateWindowExW(0, "STATIC", "DeepFilter Voice test host", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                          200, 200, r.right + 40, r.bottom + 60, None, None, None, None)
print("effEditOpen returned", d(14, ptr=C.c_void_p(top)))
panel = u32.GetWindow(top, 5)  # GW_CHILD
assert panel, "no panel window created"

# Move the "Attenuation Limit" slider (id 100) to step 24 = 30 dB, like a user drag.
tb = u32.GetDlgItem(panel, 100)
u32.SendMessageW(tb, 0x0405, 1, 24)            # TBM_SETPOS
u32.SendMessageW(panel, 0x0114, 4, tb)          # WM_HSCROLL, SB_THUMBPOSITION
val = C.create_string_buffer(64); d(7, 0, ptr=C.cast(val, C.c_void_p))
txt = C.create_unicode_buffer(64); u32.GetWindowTextW(u32.GetDlgItem(panel, 200), txt, 64)
print(f"after slider move: param 0 = {e.getParameter(eff, 0):.3f} ({val.value.decode()}), "
      f"panel shows '{txt.value}', host automate calls: {automated}")

# Model switch slider (id 106) to Low latency.
tb = u32.GetDlgItem(panel, 106)
u32.SendMessageW(tb, 0x0405, 1, 1); u32.SendMessageW(panel, 0x0114, 4, tb)
txt = C.create_unicode_buffer(64); u32.GetWindowTextW(u32.GetDlgItem(panel, 206), txt, 64)
print("model slider ->", txt.value)

# Host sets a parameter while the panel is open: slider must follow.
e.setParameter(eff, 5, 1.0)
txt = C.create_unicode_buffer(64); u32.GetWindowTextW(u32.GetDlgItem(panel, 205), txt, 64)
print("host set Output Gain -> panel shows", txt.value)

# Pump messages briefly so it paints, then screenshot the top-level window.
msg = W.MSG()
for _ in range(50):
    while u32.PeekMessageW(C.byref(msg), None, 0, 0, 1):
        u32.TranslateMessage(C.byref(msg)); u32.DispatchMessageW(C.byref(msg))
    C.windll.kernel32.Sleep(10)
rc = W.RECT(); u32.GetWindowRect(top, C.byref(rc))
w, h = rc.right - rc.left, rc.bottom - rc.top
hdc = u32.GetWindowDC(top); mdc = g32.CreateCompatibleDC(hdc); bmp = g32.CreateCompatibleBitmap(hdc, w, h)
g32.SelectObject(mdc, bmp); u32.PrintWindow(top, mdc, 0)
class BIH(C.Structure):
    _fields_ = [("biSize", W.DWORD), ("biWidth", W.LONG), ("biHeight", W.LONG), ("biPlanes", W.WORD),
                ("biBitCount", W.WORD), ("biCompression", W.DWORD), ("biSizeImage", W.DWORD),
                ("biXPelsPerMeter", W.LONG), ("biYPelsPerMeter", W.LONG), ("biClrUsed", W.DWORD), ("biClrImportant", W.DWORD)]
bih = BIH(C.sizeof(BIH), w, h, 1, 24, 0, 0, 0, 0, 0, 0)
stride = (w * 3 + 3) & ~3
buf = C.create_string_buffer(stride * h)
g32.GetDIBits(mdc, bmp, 0, h, buf, C.byref(bih), 0)
with open(sys.argv[2], "wb") as f:
    f.write(b"BM" + (54 + len(buf)).to_bytes(4, "little") + b"\0\0\0\0" + (54).to_bytes(4, "little"))
    f.write(bytes(bih)); f.write(buf.raw)

d(15)            # effEditClose
d(14, ptr=C.c_void_p(top)); d(13, ptr=C.cast(C.byref(rp), C.c_void_p))   # reopen
d(1)             # effClose with the panel still open
d(1); d(13, ptr=C.cast(C.byref(rp), C.c_void_p)); d(14, ptr=C.c_void_p(top))  # after close
u32.DestroyWindow(top)
print("ALL SURVIVED")
