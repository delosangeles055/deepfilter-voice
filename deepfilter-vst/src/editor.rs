//! Plain Win32 settings window: one row per parameter with a name, a slider and
//! the current value. No GUI framework, so nothing extra to ship.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::log::dlog;
use crate::vst2::State;
use crate::{param_steps, N_PARAMS, SPECS};

pub const WIDTH: i32 = 470;
const ROW_H: i32 = 34;
const TOP: i32 = 10;
pub const HEIGHT: i32 = TOP * 2 + ROW_H * N_PARAMS as i32 + 22;

const ID_SLIDER: i32 = 100;
const ID_VALUE: i32 = 200;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const SS_LEFT: u32 = 0;
const SS_RIGHT: u32 = 2;
const TBS_HORZ: u32 = 0;
const TBS_AUTOTICKS: u32 = 1;
const TBS_NOTICKS: u32 = 0x10;
const WM_DESTROY: u32 = 0x0002;
const WM_SETFONT: u32 = 0x0030;
const WM_HSCROLL: u32 = 0x0114;
const TBM_GETPOS: u32 = 0x0400;
const TBM_SETPOS: u32 = 0x0405;
const TBM_SETRANGE: u32 = 0x0406;
const TBM_SETPAGESIZE: u32 = 0x0415;
const GWLP_USERDATA: i32 = -21;
const DEFAULT_GUI_FONT: i32 = 17;
const COLOR_BTNFACE: isize = 15;
const IDC_ARROW: usize = 32512;
const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x2;

type WndProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    wnd_proc: WndProc,
    cls_extra: i32,
    wnd_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
    icon_sm: isize,
}

#[link(name = "user32", kind = "raw-dylib")]
extern "system" {
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn UnregisterClassW(name: *const u16, inst: isize) -> i32;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
        parent: isize, menu: isize, inst: isize, param: *mut c_void) -> isize;
    fn DefWindowProcW(h: isize, msg: u32, w: usize, l: isize) -> isize;
    fn DestroyWindow(h: isize) -> i32;
    fn IsWindow(h: isize) -> i32;
    fn SendMessageW(h: isize, msg: u32, w: usize, l: isize) -> isize;
    fn SetWindowLongPtrW(h: isize, idx: i32, v: isize) -> isize;
    fn GetWindowLongPtrW(h: isize, idx: i32) -> isize;
    fn SetWindowTextW(h: isize, s: *const u16) -> i32;
    fn GetDlgCtrlID(h: isize) -> i32;
    fn GetDlgItem(h: isize, id: i32) -> isize;
    fn LoadCursorW(inst: isize, name: usize) -> isize;
}
#[link(name = "kernel32", kind = "raw-dylib")]
extern "system" {
    fn GetModuleHandleExW(flags: u32, addr: *const u16, out: *mut isize) -> i32;
    fn LoadLibraryW(name: *const u16) -> isize;
}
#[link(name = "gdi32", kind = "raw-dylib")]
extern "system" {
    fn GetStockObject(i: i32) -> isize;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
const CLASS_NAME: &str = "DeepFilterVoicePanel";

unsafe fn module_instance() -> isize {
    let mut h = 0isize;
    GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        wnd_proc as *const u16,
        &mut h,
    );
    h
}

unsafe fn register_class(inst: isize) -> bool {
    if CLASS_REGISTERED.load(Ordering::Acquire) {
        return true;
    }
    // Trackbars live in comctl32; loading it registers the class.
    LoadLibraryW(wide("comctl32.dll").as_ptr());
    let name = wide(CLASS_NAME);
    // A class left over from an earlier load of this DLL would point at freed code.
    UnregisterClassW(name.as_ptr(), inst);
    let wc = WndClassExW {
        cb_size: std::mem::size_of::<WndClassExW>() as u32,
        style: 0,
        wnd_proc,
        cls_extra: 0,
        wnd_extra: 0,
        instance: inst,
        icon: 0,
        cursor: LoadCursorW(0, IDC_ARROW),
        background: COLOR_BTNFACE + 1,
        menu_name: std::ptr::null(),
        class_name: name.as_ptr(),
        icon_sm: 0,
    };
    let ok = RegisterClassExW(&wc) != 0;
    CLASS_REGISTERED.store(ok, Ordering::Release);
    ok
}

/// Create the settings window inside `parent`. Returns false if that failed.
pub fn open(st: &State, parent: isize) -> bool {
    unsafe {
        close(st);
        if parent == 0 {
            dlog!("effEditOpen without a parent window");
            return false;
        }
        let inst = module_instance();
        if !register_class(inst) {
            dlog!("could not register window class");
            return false;
        }
        let hwnd = CreateWindowExW(0, wide(CLASS_NAME).as_ptr(), wide("DeepFilter Voice").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, WIDTH, HEIGHT, parent, 0, inst, std::ptr::null_mut());
        if hwnd == 0 {
            dlog!("could not create settings window");
            return false;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st as *const State as isize);
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let stat = wide("STATIC");
        let track = wide("msctls_trackbar32");
        let mk = |class: &[u16], text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: i32| -> isize {
            let c = CreateWindowExW(0, class.as_ptr(), wide(text).as_ptr(), WS_CHILD | WS_VISIBLE | style,
                x, y, w, h, hwnd, id as isize, inst, std::ptr::null_mut());
            SendMessageW(c, WM_SETFONT, font as usize, 1);
            c
        };
        for i in 0..N_PARAMS {
            let y = TOP + i as i32 * ROW_H;
            mk(&stat, SPECS[i].name, SS_LEFT, 12, y + 7, 120, 18, 0);
            let steps = param_steps(i);
            let style = TBS_HORZ | if steps <= 2 { TBS_AUTOTICKS } else { TBS_NOTICKS };
            let tb = mk(&track, "", style, 132, y, 230, 30, ID_SLIDER + i as i32);
            SendMessageW(tb, TBM_SETRANGE, 0, ((steps as isize) << 16) & 0xFFFF_0000);
            SendMessageW(tb, TBM_SETPAGESIZE, 0, (steps / 10).max(1) as isize);
            mk(&stat, "", SS_RIGHT, 366, y + 7, 92, 18, ID_VALUE + i as i32);
        }
        mk(&stat, "Noise Learn: switch on, stay quiet 3-5 s, switch off. Then raise Noise Subtract.", SS_LEFT,
            12, TOP + ROW_H * N_PARAMS as i32 + 2, WIDTH - 24, 18, 0);
        st.editor_hwnd.store(hwnd, Ordering::Release);
        for i in 0..N_PARAMS {
            refresh(st, i);
        }
        dlog!("settings window opened");
        true
    }
}

pub fn close(st: &State) {
    let hwnd = st.editor_hwnd.swap(0, Ordering::AcqRel);
    if hwnd != 0 {
        unsafe {
            if IsWindow(hwnd) != 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DestroyWindow(hwnd);
            }
        }
        dlog!("settings window closed");
    }
}

/// Move slider `i` and its value text to the current parameter value.
pub fn refresh(st: &State, i: usize) {
    let hwnd = st.editor_hwnd.load(Ordering::Acquire);
    if hwnd == 0 || i >= N_PARAMS {
        return;
    }
    unsafe {
        let steps = param_steps(i);
        let tb = GetDlgItem(hwnd, ID_SLIDER + i as i32);
        if tb != 0 {
            let pos = (st.param(i) * steps as f32).round() as isize;
            SendMessageW(tb, TBM_SETPOS, 1, pos);
        }
        let v = GetDlgItem(hwnd, ID_VALUE + i as i32);
        if v != 0 {
            let label = SPECS[i].label;
            let text = st.param_display(i);
            let text = if label.is_empty() || text == "Unlimited" || text == "Off" {
                text
            } else {
                format!("{text} {label}")
            };
            SetWindowTextW(v, wide(&text).as_ptr());
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, w: usize, l: isize) -> isize {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match msg {
            WM_HSCROLL if l != 0 => {
                let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
                if st.is_null() {
                    return None;
                }
                let st = &*st;
                let id = GetDlgCtrlID(l) - ID_SLIDER;
                if (0..N_PARAMS as i32).contains(&id) {
                    let i = id as usize;
                    let pos = SendMessageW(l, TBM_GETPOS, 0, 0) as f32;
                    st.set_param_from_gui(i, pos / param_steps(i) as f32);
                    refresh(st, i);
                }
                Some(0)
            }
            WM_DESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                None
            }
            _ => None,
        }
    }));
    match r {
        Ok(Some(v)) => v,
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
