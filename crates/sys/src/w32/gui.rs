//! APIs graficas y de shell resueltas en tiempo de ejecucion (nunca importadas estaticamente,
//! para que el renderer con win32k desactivado no cargue `user32.dll`).

#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms, dead_code)]

use super::{BOOL, HANDLE, HMODULE, HRESULT, HWND, PSID, dll_api};
use std::ffi::c_void;

pub type HDC = *mut c_void;
pub type WNDPROC = unsafe extern "system" fn(HWND, u32, usize, isize) -> isize;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

/// Datos que `WM_COPYDATA` copia de un proceso a otro.
#[repr(C)]
pub struct COPYDATASTRUCT {
    pub dwData: usize,
    pub cbData: u32,
    pub lpData: *const c_void,
}

#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: WNDPROC,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HMODULE,
    pub hIcon: HANDLE,
    pub hCursor: HANDLE,
    pub hbrBackground: HANDLE,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: HANDLE,
}

#[repr(C)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: usize,
    pub lParam: isize,
    pub time: u32,
    pub pt: POINT,
    pub lPrivate: u32,
}

#[repr(C)]
pub struct PAINTSTRUCT {
    pub hdc: HDC,
    pub fErase: BOOL,
    pub rcPaint: RECT,
    pub fRestore: BOOL,
    pub fIncUpdate: BOOL,
    pub rgbReserved: [u8; 32],
}

#[repr(C)]
pub struct TRACKMOUSEEVENT {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub hwndTrack: HWND,
    pub dwHoverTime: u32,
}

#[repr(C)]
pub struct MONITORINFOEXW {
    pub cbSize: u32,
    pub rcMonitor: RECT,
    pub rcWork: RECT,
    pub dwFlags: u32,
    pub szDevice: [u16; 32],
}

#[repr(C)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

#[repr(C)]
pub struct MARGINS {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

#[repr(C)]
pub struct NCCALCSIZE_PARAMS {
    pub rgrc: [RECT; 3],
    pub lppos: *mut c_void,
}

#[repr(C)]
pub struct MINMAXINFO {
    pub ptReserved: POINT,
    pub ptMaxSize: POINT,
    pub ptMaxPosition: POINT,
    pub ptMinTrackSize: POINT,
    pub ptMaxTrackSize: POINT,
}

#[repr(C)]
pub struct CANDIDATEFORM {
    pub dwIndex: u32,
    pub dwStyle: u32,
    pub ptCurrentPos: POINT,
    pub rcArea: RECT,
}

#[repr(C)]
pub struct COMPOSITIONFORM {
    pub dwStyle: u32,
    pub ptCurrentPos: POINT,
    pub rcArea: RECT,
}

#[repr(C)]
pub struct OPENFILENAMEW {
    pub lStructSize: u32,
    pub hwndOwner: HWND,
    pub hInstance: HMODULE,
    pub lpstrFilter: *const u16,
    pub lpstrCustomFilter: *mut u16,
    pub nMaxCustFilter: u32,
    pub nFilterIndex: u32,
    pub lpstrFile: *mut u16,
    pub nMaxFile: u32,
    pub lpstrFileTitle: *mut u16,
    pub nMaxFileTitle: u32,
    pub lpstrInitialDir: *const u16,
    pub lpstrTitle: *const u16,
    pub Flags: u32,
    pub nFileOffset: u16,
    pub nFileExtension: u16,
    pub lpstrDefExt: *const u16,
    pub lCustData: isize,
    pub lpfnHook: *mut c_void,
    pub lpTemplateName: *const u16,
    pub pvReserved: *mut c_void,
    pub dwReserved: u32,
    pub FlagsEx: u32,
}

#[repr(C)]
pub struct SHELLEXECUTEINFOW {
    pub cbSize: u32,
    pub fMask: u32,
    pub hwnd: HWND,
    pub lpVerb: *const u16,
    pub lpFile: *const u16,
    pub lpParameters: *const u16,
    pub lpDirectory: *const u16,
    pub nShow: i32,
    pub hInstApp: HMODULE,
    pub lpIDList: *mut c_void,
    pub lpClass: *const u16,
    pub hkeyClass: HANDLE,
    pub dwHotKey: u32,
    pub hIconOrMonitor: HANDLE,
    pub hProcess: HANDLE,
}

#[repr(C)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

/// FOLDERID_LocalAppData {F1B32785-6FBA-4FCF-9D55-7B8E7F157091}
pub const FOLDERID_LOCAL_APP_DATA: GUID = GUID { data1: 0xF1B3_2785, data2: 0x6FBA, data3: 0x4FCF, data4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91] };

dll_api! { pub struct User32 from "user32.dll" {
    fn RegisterClassExW(c: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
        parent: HWND, menu: HANDLE, inst: HMODULE, param: *mut c_void) -> HWND;
    fn DestroyWindow(h: HWND) -> BOOL;
    fn DefWindowProcW(h: HWND, m: u32, w: usize, l: isize) -> isize;
    fn GetMessageW(msg: *mut MSG, h: HWND, min: u32, max: u32) -> BOOL;
    fn PeekMessageW(msg: *mut MSG, h: HWND, min: u32, max: u32, remove: u32) -> BOOL;
    fn TranslateMessage(msg: *const MSG) -> BOOL;
    fn DispatchMessageW(msg: *const MSG) -> isize;
    fn PostMessageW(h: HWND, m: u32, w: usize, l: isize) -> BOOL;
    fn PostQuitMessage(code: i32);
    fn SetWindowLongPtrW(h: HWND, idx: i32, v: isize) -> isize;
    fn GetWindowLongPtrW(h: HWND, idx: i32) -> isize;
    fn ShowWindow(h: HWND, cmd: i32) -> BOOL;
    fn SetWindowPos(h: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> BOOL;
    fn GetClientRect(h: HWND, r: *mut RECT) -> BOOL;
    fn GetWindowRect(h: HWND, r: *mut RECT) -> BOOL;
    fn SetWindowTextW(h: HWND, s: *const u16) -> BOOL;
    fn InvalidateRect(h: HWND, r: *const RECT, erase: BOOL) -> BOOL;
    fn ValidateRect(h: HWND, r: *const RECT) -> BOOL;
    fn BeginPaint(h: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(h: HWND, ps: *const PAINTSTRUCT) -> BOOL;
    fn GetDC(h: HWND) -> HDC;
    fn ReleaseDC(h: HWND, dc: HDC) -> i32;
    fn SetTimer(h: HWND, id: usize, ms: u32, f: *const c_void) -> usize;
    fn KillTimer(h: HWND, id: usize) -> BOOL;
    fn SetCapture(h: HWND) -> HWND;
    fn ReleaseCapture() -> BOOL;
    fn GetCapture() -> HWND;
    fn TrackMouseEvent(t: *mut TRACKMOUSEEVENT) -> BOOL;
    fn LoadCursorW(inst: HMODULE, name: *const u16) -> HANDLE;
    fn SetCursor(c: HANDLE) -> HANDLE;
    fn GetKeyState(vk: i32) -> i16;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> BOOL;
    fn GetDpiForWindow(h: HWND) -> u32;
    fn GetSystemMetricsForDpi(idx: i32, dpi: u32) -> i32;
    fn AdjustWindowRectExForDpi(r: *mut RECT, style: u32, menu: BOOL, ex: u32, dpi: u32) -> BOOL;
    fn MonitorFromWindow(h: HWND, flags: u32) -> HANDLE;
    fn MonitorFromPoint(pt: POINT, flags: u32) -> HANDLE;
    fn GetMonitorInfoW(m: HANDLE, info: *mut MONITORINFOEXW) -> BOOL;
    fn GetDpiForSystem() -> u32;
    fn EnumDisplaySettingsW(dev: *const u16, mode: u32, dm: *mut u8) -> BOOL;
    fn IsZoomed(h: HWND) -> BOOL;
    fn IsIconic(h: HWND) -> BOOL;
    fn IsWindow(h: HWND) -> BOOL;
    fn IsWindowVisible(h: HWND) -> BOOL;
    fn EnumWindows(cb: unsafe extern "system" fn(HWND, isize) -> BOOL, param: isize) -> BOOL;
    fn GetWindowTextW(h: HWND, buf: *mut u16, len: i32) -> i32;
    fn FindWindowExW(parent: HWND, after: HWND, class: *const u16, title: *const u16) -> HWND;
    fn GetWindowThreadProcessId(h: HWND, pid: *mut u32) -> u32;
    fn AllowSetForegroundWindow(pid: u32) -> BOOL;
    fn SetForegroundWindow(h: HWND) -> BOOL;
    fn GetWindowTextLengthW(h: HWND) -> i32;
    fn MessageBoxW(owner: HWND, text: *const u16, title: *const u16, flags: u32) -> i32;
    fn SendMessageTimeoutW(h: HWND, m: u32, w: usize, l: isize, flags: u32, ms: u32, result: *mut usize) -> isize;
    fn OpenClipboard(h: HWND) -> BOOL;
    fn CloseClipboard() -> BOOL;
    fn EmptyClipboard() -> BOOL;
    fn GetClipboardData(fmt: u32) -> HANDLE;
    fn SetClipboardData(fmt: u32, h: HANDLE) -> HANDLE;
    fn IsClipboardFormatAvailable(fmt: u32) -> BOOL;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
    fn GetClipboardSequenceNumber() -> u32;
    fn PrintWindow(h: HWND, dc: HDC, flags: u32) -> BOOL;
    fn GetDoubleClickTime() -> u32;
    fn GetSystemMetrics(idx: i32) -> i32;
    fn ScreenToClient(h: HWND, p: *mut POINT) -> BOOL;
    fn ClientToScreen(h: HWND, p: *mut POINT) -> BOOL;
    fn SystemParametersInfoW(action: u32, param: u32, pv: *mut c_void, ini: u32) -> BOOL;
    fn GetForegroundWindow() -> HWND;
    fn ClipCursor(r: *const RECT) -> BOOL;
    fn GetCursorPos(p: *mut POINT) -> BOOL;
    fn SetCursorPos(x: i32, y: i32) -> BOOL;
    fn RegisterRawInputDevices(devices: *const c_void, count: u32, size: u32) -> BOOL;
    fn GetRawInputData(input: HANDLE, command: u32, data: *mut c_void, size: *mut u32, header: u32) -> u32;
    fn FillRect(dc: HDC, r: *const RECT, brush: HANDLE) -> i32;
    fn GetWindowPlacement(h: HWND, p: *mut WINDOWPLACEMENT) -> BOOL;
    fn SetWindowPlacement(h: HWND, p: *const WINDOWPLACEMENT) -> BOOL;
}}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WINDOWPLACEMENT {
    pub length: u32,
    pub flags: u32,
    pub showCmd: u32,
    pub ptMinPosition: POINT,
    pub ptMaxPosition: POINT,
    pub rcNormalPosition: RECT,
}

#[repr(C)]
pub struct CREATESTRUCTW {
    pub lpCreateParams: *mut c_void,
}

dll_api! { pub struct Gdi32 from "gdi32.dll" {
    fn CreateCompatibleDC(dc: HDC) -> HDC;
    fn DeleteDC(dc: HDC) -> BOOL;
    fn CreateDIBSection(dc: HDC, bmi: *const BITMAPINFOHEADER, usage: u32, bits: *mut *mut c_void, section: HANDLE, off: u32) -> HANDLE;
    fn SelectObject(dc: HDC, obj: HANDLE) -> HANDLE;
    fn DeleteObject(obj: HANDLE) -> BOOL;
    fn BitBlt(dst: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32) -> BOOL;
    fn GdiFlush() -> BOOL;
    fn CreateSolidBrush(color: u32) -> HANDLE;
}}

dll_api! { pub struct Dwm from "dwmapi.dll" {
    fn DwmExtendFrameIntoClientArea(h: HWND, m: *const MARGINS) -> HRESULT;
    fn DwmSetWindowAttribute(h: HWND, attr: u32, v: *const c_void, size: u32) -> HRESULT;
    fn DwmGetWindowAttribute(h: HWND, attr: u32, v: *mut c_void, size: u32) -> HRESULT;
    fn DwmFlush() -> HRESULT;
}}

dll_api! { pub struct Imm32 from "imm32.dll" {
    fn ImmGetContext(h: HWND) -> HANDLE;
    fn ImmReleaseContext(h: HWND, c: HANDLE) -> BOOL;
    fn ImmGetCompositionStringW(c: HANDLE, idx: u32, buf: *mut c_void, len: u32) -> i32;
    fn ImmSetCandidateWindow(c: HANDLE, f: *const CANDIDATEFORM) -> BOOL;
    fn ImmSetCompositionWindow(c: HANDLE, f: *const COMPOSITIONFORM) -> BOOL;
    fn ImmAssociateContextEx(h: HWND, c: HANDLE, flags: u32) -> BOOL;
    fn ImmNotifyIME(c: HANDLE, action: u32, idx: u32, value: u32) -> BOOL;
}}

dll_api! { pub struct Shell32 from "shell32.dll" {
    fn DragAcceptFiles(h: HWND, accept: BOOL);
    fn DragQueryFileW(drop: HANDLE, i: u32, buf: *mut u16, len: u32) -> u32;
    fn DragQueryPoint(drop: HANDLE, p: *mut POINT) -> BOOL;
    fn DragFinish(drop: HANDLE);
    fn SHGetKnownFolderPath(id: *const GUID, flags: u32, token: HANDLE, path: *mut *mut u16) -> HRESULT;
    fn ShellExecuteExW(info: *mut SHELLEXECUTEINFOW) -> BOOL;
    fn SHCreateItemFromParsingName(path: *const u16, bc: *mut c_void, riid: *const GUID, out: *mut *mut c_void) -> HRESULT;
}}

dll_api! { pub struct Ole32 from "ole32.dll" {
    fn CoTaskMemFree(p: *mut c_void);
    fn CoInitializeEx(r: *mut c_void, flags: u32) -> HRESULT;
    fn CoUninitialize();
    fn CoCreateInstance(clsid: *const GUID, outer: *mut c_void, ctx: u32, riid: *const GUID, out: *mut *mut c_void) -> HRESULT;
}}

dll_api! { pub struct Comdlg32 from "comdlg32.dll" {
    fn GetOpenFileNameW(ofn: *mut OPENFILENAMEW) -> BOOL;
    fn GetSaveFileNameW(ofn: *mut OPENFILENAMEW) -> BOOL;
    fn CommDlgExtendedError() -> u32;
}}

dll_api! { pub struct Userenv from "userenv.dll" {
    fn DeriveAppContainerSidFromAppContainerName(name: *const u16, sid: *mut PSID) -> HRESULT;
    fn CreateAppContainerProfile(name: *const u16, display: *const u16, desc: *const u16,
        caps: *const c_void, count: u32, sid: *mut PSID) -> HRESULT;
    fn DeleteAppContainerProfile(name: *const u16) -> HRESULT;
}}
