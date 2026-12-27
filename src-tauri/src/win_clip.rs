use crate::models::{file_tag, is_image_ext, is_video_ext, FileEntry, ItemKind};
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, SelectObject, BITMAP,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows_sys::Win32::System::Ole::CF_HDROP;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, KEYEVENTF_KEYUP, MOD_ALT,
    MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    VK_V,
};
use windows_sys::Win32::UI::Shell::{
    DragQueryFileW, SHCreateItemFromParsingName, SHGetFileInfoW, HDROP, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyIcon, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetIconInfo, GetMessageW, GetWindowTextW, GetWindowThreadProcessId,
    PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HHOOK, ICONINFO, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_APP,
    WM_CLIPBOARDUPDATE, WM_DESTROY, WM_DESTROYCLIPBOARD, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP,
    WM_RENDERALLFORMATS, WM_RENDERFORMAT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_DIBV5: u32 = 17;
const HOTKEY_ID: i32 = 1;
const WM_REBIND_HOTKEY: u32 = WM_APP + 101;
const WM_STOP_MONITOR: u32 = WM_APP + 102;
const WM_TOGGLE_POPUP: u32 = WM_APP + 103;
const VK_DUMMY: u8 = 0xE8;
const EXTRA_INFO_TAG: usize = 0x4E434C50; // "NCLP"
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const DWMWCP_ROUND: i32 = 2;

const IID_ISHELL_ITEM_IMAGE_FACTORY: GUID = GUID {
    data1: 0xbcc18b79,
    data2: 0xba16,
    data3: 0x442f,
    data4: [0x80, 0xc4, 0x8a, 0x59, 0xc3, 0x0c, 0x46, 0x3b],
};

const SIIGBF_RESIZETOFIT: u32 = 0x00;

#[repr(C)]
#[derive(Copy, Clone)]
struct WinSize {
    cx: i32,
    cy: i32,
}

#[repr(C)]
struct IShellItemImageFactoryVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(this: *mut std::ffi::c_void) -> u32,
    get_image: unsafe extern "system" fn(
        this: *mut std::ffi::c_void,
        size: WinSize,
        flags: u32,
        phbm: *mut HBITMAP,
    ) -> i32,
}

#[repr(C)]
struct IShellItemImageFactory {
    lp_vtbl: *const IShellItemImageFactoryVtbl,
}

#[repr(C)]
struct DropFiles {
    p_files: u32,
    pt_x: i32,
    pt_y: i32,
    f_nc: i32,
    f_wide: i32,
}

#[derive(Debug, Clone)]
pub enum CapturedClipboard {
    Text {
        text: String,
        source_app: String,
    },
    Image {
        png_bytes: Vec<u8>,
        thumb_bytes: Vec<u8>,
        pixel_hash: String,
        width: u32,
        height: u32,
        source_app: String,
    },
    Files {
        kind: ItemKind,
        files: Vec<FileEntry>,
        total_size: u64,
        thumb_bytes: Vec<u8>,
        source_app: String,
    },
}

struct MonitorCallbacks {
    on_clipboard: Box<dyn Fn(CapturedClipboard) + Send + Sync + 'static>,
    on_hotkey: Box<dyn Fn() + Send + Sync + 'static>,
    on_hotkey_status: Box<dyn Fn(String) + Send + Sync + 'static>,
    on_render_files: Box<dyn Fn(String) -> Option<Vec<String>> + Send + Sync + 'static>,
}

static CALLBACKS: OnceLock<MonitorCallbacks> = OnceLock::new();
static MONITOR_HWND: AtomicIsize = AtomicIsize::new(0);
static HOOK_HANDLE: AtomicIsize = AtomicIsize::new(0);
static LAST_SEQ: AtomicU32 = AtomicU32::new(0);
static SUPPRESS_SEQ: AtomicU32 = AtomicU32::new(0);
static SUPPRESS_UNTIL_MS: AtomicIsize = AtomicIsize::new(0);
static PAUSED: AtomicBool = AtomicBool::new(false);
static PENDING_HOTKEY: OnceLock<Mutex<String>> = OnceLock::new();
static PENDING_DELAYED_ITEM_ID: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static SETTING_DELAYED: AtomicBool = AtomicBool::new(false);
static SWALLOW_V_UP: AtomicBool = AtomicBool::new(false);
static LAST_WIN_V_MS: AtomicIsize = AtomicIsize::new(0);
static LAST_FOREIGN_HWND: AtomicIsize = AtomicIsize::new(0);
static OUR_PID: AtomicU32 = AtomicU32::new(0);

fn delayed_slot() -> &'static Mutex<Option<String>> {
    PENDING_DELAYED_ITEM_ID.get_or_init(|| Mutex::new(None))
}

fn clear_delayed_item() {
    *delayed_slot().lock().unwrap() = None;
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::Relaxed);
}

pub fn suppress_next_seconds(secs: i64) {
    let cur = unsafe { GetClipboardSequenceNumber() };
    SUPPRESS_SEQ.store(cur, Ordering::SeqCst);
    let until = crate::models::epoch_ms() + secs * 1000;
    SUPPRESS_UNTIL_MS.store(until as isize, Ordering::SeqCst);
}

pub fn capture_foreground_hwnd() {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        let our = OUR_PID.load(Ordering::Relaxed);
        if pid != 0 && pid != our {
            LAST_FOREIGN_HWND.store(fg as isize, Ordering::SeqCst);
        }
    }
}

pub fn restore_foreground_and_paste(auto_paste: bool) {
    let target = LAST_FOREIGN_HWND.load(Ordering::SeqCst);
    if target == 0 {
        return;
    }
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(70));
        unsafe {
            let hwnd = target as HWND;
            SetForegroundWindow(hwnd);
            if auto_paste {
                thread::sleep(Duration::from_millis(60));
                // Release any modifier keys user may still hold
                for vk in [VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN] {
                    if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                        keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, EXTRA_INFO_TAG);
                    }
                }
                keybd_event(VK_CONTROL as u8, 0, 0, EXTRA_INFO_TAG);
                keybd_event(VK_V as u8, 0, 0, EXTRA_INFO_TAG);
                keybd_event(VK_V as u8, 0, KEYEVENTF_KEYUP, EXTRA_INFO_TAG);
                keybd_event(VK_CONTROL as u8, 0, KEYEVENTF_KEYUP, EXTRA_INFO_TAG);
            }
        }
    });
}

pub fn cursor_pos() -> (i32, i32) {
    let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut pt) != 0 {
            return (pt.x, pt.y);
        }
    }
    (400, 300)
}

pub fn apply_window_style(hwnd: HWND, dark: bool) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let dark_val: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &dark_val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let corner: i32 = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &corner as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        // Subtle BGR border color
        let border_bgr: u32 = if dark { 0x00403834 } else { 0x00E4DDD6 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            &border_bgr as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

pub fn is_system_dark_mode() -> bool {
    unsafe {
        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let value = to_wide("AppsUseLightTheme");
        let mut data: u32 = 1;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut _ as *mut _,
            &mut size,
        );
        if status == 0 {
            data == 0
        } else {
            true
        }
    }
}

pub fn set_startup_enabled(enabled: bool) -> Result<(), String> {
    unsafe {
        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let val_name = to_wide("NetClipboard");
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if rc != 0 {
            return Err(format!("打开注册表失败: {}", rc));
        }
        let res = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .to_string();
            let quoted = format!("\"{}\" --hidden", exe);
            let wide = to_wide(&quoted);
            let byte_len = (wide.len() * 2) as u32;
            let s = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr() as *const u8,
                byte_len,
            );
            if s != 0 {
                Err(format!("写入自启失败: {}", s))
            } else {
                Ok(())
            }
        } else {
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            Ok(())
        };
        RegCloseKey(hkey);
        res
    }
}

pub fn rebind_hotkey(spec: &str) {
    let lock = PENDING_HOTKEY.get_or_init(|| Mutex::new(String::new()));
    *lock.lock().unwrap() = spec.to_string();
    let hwnd = MONITOR_HWND.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_REBIND_HOTKEY, 0, 0);
        }
    }
}

pub fn stop_monitor() {
    let hwnd = MONITOR_HWND.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_STOP_MONITOR, 0, 0);
        }
    }
}

pub fn start_monitor<F1, F2, F3, F4>(
    initial_hotkey: String,
    on_clipboard: F1,
    on_hotkey: F2,
    on_hotkey_status: F3,
    on_render_files: F4,
) where
    F1: Fn(CapturedClipboard) + Send + Sync + 'static,
    F2: Fn() + Send + Sync + 'static,
    F3: Fn(String) + Send + Sync + 'static,
    F4: Fn(String) -> Option<Vec<String>> + Send + Sync + 'static,
{
    OUR_PID.store(std::process::id(), Ordering::Relaxed);
    let _ = CALLBACKS.set(MonitorCallbacks {
        on_clipboard: Box::new(on_clipboard),
        on_hotkey: Box::new(on_hotkey),
        on_hotkey_status: Box::new(on_hotkey_status),
        on_render_files: Box::new(on_render_files),
    });
    let lock = PENDING_HOTKEY.get_or_init(|| Mutex::new(initial_hotkey.clone()));
    *lock.lock().unwrap() = initial_hotkey;

    unsafe {
        LAST_SEQ.store(GetClipboardSequenceNumber(), Ordering::SeqCst);
    }

    thread::spawn(move || unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls_name = to_wide("NetClipboardMonitorClass");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(monitor_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            cls_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            -3isize as HWND, // HWND_MESSAGE
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            CoUninitialize();
            return;
        }
        MONITOR_HWND.store(hwnd as isize, Ordering::SeqCst);
        let _ = AddClipboardFormatListener(hwnd);

        apply_hotkey_on_hwnd(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        uninstall_kb_hook();
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        let _ = RemoveClipboardFormatListener(hwnd);
        MONITOR_HWND.store(0, Ordering::SeqCst);
        CoUninitialize();
    });
}

unsafe fn uninstall_kb_hook() {
    let h = HOOK_HANDLE.swap(0, Ordering::SeqCst);
    if h != 0 {
        let _ = UnhookWindowsHookEx(h as HHOOK);
    }
    SWALLOW_V_UP.store(false, Ordering::Relaxed);
}

unsafe extern "system" fn low_level_kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
        if kb.dwExtraInfo != EXTRA_INFO_TAG {
            let msg = wparam as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

            if kb.vkCode == VK_V as u32 {
                if is_down {
                    // Always read live hardware state via GetAsyncKeyState instead of caching Win key
                    // state, so missed key-up events across focus/UAC/VM switches can never stick plain 'V'.
                    let win_down = (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0
                        || (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0;
                    let other_mod = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0
                        || (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0
                        || (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
                    if win_down && !other_mod {
                        SWALLOW_V_UP.store(true, Ordering::SeqCst);
                        let now = crate::models::epoch_ms();
                        let last = LAST_WIN_V_MS.load(Ordering::Relaxed) as i64;
                        if now - last >= 220 {
                            LAST_WIN_V_MS.store(now as isize, Ordering::Relaxed);
                            // Emit harmless unassigned key to prevent Start Menu from popping on Win release
                            keybd_event(VK_DUMMY, 0, 0, EXTRA_INFO_TAG);
                            keybd_event(VK_DUMMY, 0, KEYEVENTF_KEYUP, EXTRA_INFO_TAG);
                            let hwnd = MONITOR_HWND.load(Ordering::SeqCst);
                            if hwnd != 0 {
                                PostMessageW(hwnd as HWND, WM_TOGGLE_POPUP, 0, 0);
                            }
                        }
                        return 1;
                    }
                } else if is_up && SWALLOW_V_UP.swap(false, Ordering::SeqCst) {
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

pub fn relaunch_as_admin() -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_w = to_wide(&exe.to_string_lossy());
    let verb_w = to_wide("runas");
    let args_w = to_wide("--relaunch");
    unsafe {
        let res = ShellExecuteW(
            std::ptr::null_mut(),
            verb_w.as_ptr(),
            exe_w.as_ptr(),
            args_w.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        ) as isize;
        if res <= 32 {
            return Err("未获得管理员权限或已取消 UAC 弹窗".to_string());
        }
    }
    Ok(())
}

fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;
    for part in spec.split('+') {
        let p = part.trim().to_ascii_uppercase();
        match p.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" | "META" => mods |= MOD_WIN,
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_alphanumeric() {
                    vk = Some(b as u32);
                }
            }
            _ => {}
        }
    }
    vk.map(|k| (mods, k))
}

unsafe fn apply_hotkey_on_hwnd(hwnd: HWND) {
    uninstall_kb_hook();
    let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
    let spec = PENDING_HOTKEY
        .get()
        .map(|m| m.lock().unwrap().clone())
        .unwrap_or_else(|| "Alt+V".to_string());

    // Special handling for Win+V: Windows Explorer reserves RegisterHotKey(MOD_WIN, 'V'),
    // so we use a lightweight WH_KEYBOARD_LL hook only when the user selects Win+V.
    if spec.eq_ignore_ascii_case("Win+V") {
        let hinst = GetModuleHandleW(std::ptr::null());
        let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_kb_proc), hinst, 0);
        if !h.is_null() {
            HOOK_HANDLE.store(h as isize, Ordering::SeqCst);
            if let Some(cb) = CALLBACKS.get() {
                (cb.on_hotkey_status)(String::new());
            }
            return;
        }
    } else if let Some((mods, vk)) = parse_hotkey(&spec) {
        if RegisterHotKey(hwnd, HOTKEY_ID, mods, vk) != 0 {
            if let Some(cb) = CALLBACKS.get() {
                (cb.on_hotkey_status)(String::new());
            }
            return;
        }
    }

    // Try fallback Ctrl+Shift+V if default failed
    if spec != "Ctrl+Shift+V" {
        if RegisterHotKey(hwnd, HOTKEY_ID, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, b'V' as u32) != 0
        {
            if let Some(cb) = CALLBACKS.get() {
                (cb.on_hotkey_status)(format!(
                    "快捷键 {} 被占用，已临时改用 Ctrl+Shift+V",
                    spec
                ));
            }
            return;
        }
    }

    if let Some(cb) = CALLBACKS.get() {
        (cb.on_hotkey_status)(format!(
            "快捷键 {} 注册失败（可能被其他程序占用），可在设置中更换",
            spec
        ));
    }
}

unsafe extern "system" fn monitor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            if !PAUSED.load(Ordering::Relaxed) {
                let seq = GetClipboardSequenceNumber();
                let last = LAST_SEQ.swap(seq, Ordering::SeqCst);
                if seq != last {
                    let suppressed_seq = SUPPRESS_SEQ.load(Ordering::SeqCst);
                    let until = SUPPRESS_UNTIL_MS.load(Ordering::SeqCst) as i64;
                    let now = crate::models::epoch_ms();
                    if !(seq == suppressed_seq || (now < until && seq <= suppressed_seq + 3)) {
                        // Read on a short-delayed worker thread so apps finish populating clipboard
                        thread::spawn(move || {
                            thread::sleep(Duration::from_millis(65));
                            if let Some(cap) = read_clipboard_with_retry() {
                                if let Some(cb) = CALLBACKS.get() {
                                    (cb.on_clipboard)(cap);
                                }
                            }
                        });
                    }
                }
            }
            0
        }
        WM_DESTROYCLIPBOARD => {
            if !SETTING_DELAYED.load(Ordering::SeqCst) {
                clear_delayed_item();
            }
            0
        }
        WM_RENDERFORMAT => {
            if wparam == CF_HDROP as usize {
                let item_id_opt = delayed_slot().lock().unwrap().clone();
                if let (Some(item_id), Some(cb)) = (item_id_opt, CALLBACKS.get()) {
                    // Stream file from origin peer RIGHT NOW when the user actually pastes (Ctrl+V)!
                    if let Some(paths) = (cb.on_render_files)(item_id) {
                        if let Some(hmem) = build_hdrop_hmem(&paths) {
                            let _ = SetClipboardData(CF_HDROP as u32, hmem);
                            suppress_next_seconds(2);
                        }
                    }
                }
            }
            0
        }
        WM_RENDERALLFORMATS => {
            // Do NOT trigger a multi-GB LAN transfer during shutdown/exit.
            0
        }
        WM_TOGGLE_POPUP => {
            capture_foreground_hwnd();
            if let Some(cb) = CALLBACKS.get() {
                (cb.on_hotkey)();
            }
            0
        }
        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ID {
                capture_foreground_hwnd();
                if let Some(cb) = CALLBACKS.get() {
                    (cb.on_hotkey)();
                }
            }
            0
        }
        WM_REBIND_HOTKEY => {
            apply_hotkey_on_hwnd(hwnd);
            0
        }
        WM_STOP_MONITOR => {
            uninstall_kb_hook();
            let _ = RemoveClipboardFormatListener(hwnd);
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn foreground_title() -> String {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(fg, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        // Keep a short clean tail (often the app name after " - ")
        if let Some(pos) = title.rfind(" - ") {
            let tail = title[pos + 3..].trim();
            if !tail.is_empty() && tail.chars().count() <= 24 {
                return tail.to_string();
            }
        }
        let t: String = title.trim().chars().take(24).collect();
        t
    }
}

struct ClipGuard;
impl Drop for ClipGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

fn open_clipboard_retry_owner(owner: HWND, attempts: usize) -> Option<ClipGuard> {
    for i in 0..attempts {
        unsafe {
            if OpenClipboard(owner) != 0 {
                return Some(ClipGuard);
            }
        }
        thread::sleep(Duration::from_millis(30 + (i as u64) * 20));
    }
    None
}

fn open_clipboard_retry(attempts: usize) -> Option<ClipGuard> {
    open_clipboard_retry_owner(std::ptr::null_mut(), attempts)
}

unsafe fn is_excluded_by_privacy_flags() -> bool {
    let fmt_exclude =
        RegisterClipboardFormatW(to_wide("ExcludeClipboardContentFromMonitorProcessing").as_ptr());
    if fmt_exclude != 0 && IsClipboardFormatAvailable(fmt_exclude) != 0 {
        return true;
    }
    let fmt_ignore = RegisterClipboardFormatW(to_wide("Clipboard Viewer Ignore").as_ptr());
    if fmt_ignore != 0 && IsClipboardFormatAvailable(fmt_ignore) != 0 {
        return true;
    }
    let fmt_history = RegisterClipboardFormatW(to_wide("CanIncludeInClipboardHistory").as_ptr());
    if fmt_history != 0 && IsClipboardFormatAvailable(fmt_history) != 0 {
        let h = GetClipboardData(fmt_history);
        if !h.is_null() {
            let p = GlobalLock(h) as *const u32;
            if !p.is_null() {
                let val = *p;
                GlobalUnlock(h);
                if val == 0 {
                    return true;
                }
            }
        }
    }
    false
}

fn read_clipboard_with_retry() -> Option<CapturedClipboard> {
    let _guard = open_clipboard_retry(6)?;
    let source_app = foreground_title();

    unsafe {
        if is_excluded_by_privacy_flags() {
            return None;
        }

        // 1. Check files / videos first (CF_HDROP)
        if IsClipboardFormatAvailable(CF_HDROP as u32) != 0 {
            if let Some(files) = read_hdrop_paths() {
                if !files.is_empty() {
                    let mut entries = Vec::with_capacity(files.len());
                    let mut total_size = 0u64;
                    let mut all_video = true;
                    let mut all_image = true;
                    for p in &files {
                        let meta = fs::metadata(p).ok();
                        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                        let sz = if is_dir {
                            0
                        } else {
                            meta.as_ref().map(|m| m.len()).unwrap_or(0)
                        };
                        total_size = total_size.saturating_add(sz);
                        if is_dir || !is_video_ext(p) {
                            all_video = false;
                        }
                        if is_dir || !is_image_ext(p) {
                            all_image = false;
                        }
                        let name = Path::new(p)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| p.clone());
                        let tag = file_tag(p, is_dir);
                        entries.push(FileEntry {
                            path: p.clone(),
                            name,
                            size: sz,
                            is_dir,
                            tag,
                        });
                    }
                    let kind = if all_video {
                        ItemKind::Video
                    } else if all_image {
                        ItemKind::Image
                    } else if entries.iter().any(|e| !e.is_dir && is_video_ext(&e.path))
                        && entries.len() == 1
                    {
                        ItemKind::Video
                    } else {
                        ItemKind::File
                    };
                    let thumb_bytes = extract_shell_thumbnail_png(&files[0], 240).unwrap_or_default();
                    return Some(CapturedClipboard::Files {
                        kind,
                        files: entries,
                        total_size,
                        thumb_bytes,
                        source_app,
                    });
                }
            }
        }

        // 2. Check PNG format (highest fidelity for browsers/Snipping Tool/WeChat)
        let fmt_png = RegisterClipboardFormatW(to_wide("PNG").as_ptr());
        if fmt_png != 0 && IsClipboardFormatAvailable(fmt_png) != 0 {
            if let Some(png_bytes) = read_global_bytes(fmt_png) {
                if png_bytes.len() > 8 && png_bytes.len() <= 40 * 1024 * 1024 {
                    if let Some((w, h, thumb, pixel_hash)) =
                        decode_png_info_and_thumb(&png_bytes, 360)
                    {
                        return Some(CapturedClipboard::Image {
                            png_bytes,
                            thumb_bytes: thumb,
                            pixel_hash,
                            width: w,
                            height: h,
                            source_app,
                        });
                    }
                }
            }
        }

        // 3. Check DIBV5 / DIB bitmap
        if IsClipboardFormatAvailable(CF_DIBV5) != 0 || IsClipboardFormatAvailable(CF_DIB) != 0 {
            let fmt = if IsClipboardFormatAvailable(CF_DIBV5) != 0 {
                CF_DIBV5
            } else {
                CF_DIB
            };
            if let Some(dib) = read_global_bytes(fmt) {
                if let Some((rgba, w, h)) = dib_to_rgba(&dib) {
                    if w > 0 && h > 0 && (w as u64) * (h as u64) <= 64_000_000 {
                        if let Some(png_bytes) = encode_rgba_png(&rgba, w, h) {
                            let pixel_hash = compute_rgba_hash(&rgba, w, h);
                            let thumb = make_rgba_thumb_png(&rgba, w, h, 360).unwrap_or_default();
                            return Some(CapturedClipboard::Image {
                                png_bytes,
                                thumb_bytes: thumb,
                                pixel_hash,
                                width: w,
                                height: h,
                                source_app,
                            });
                        }
                    }
                }
            }
        }

        // 4. Check Unicode text
        if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
            if let Some(text) = read_unicode_text() {
                if !text.trim().is_empty() {
                    return Some(CapturedClipboard::Text { text, source_app });
                }
            }
        }
    }
    None
}

unsafe fn read_global_bytes(format: u32) -> Option<Vec<u8>> {
    let h = GetClipboardData(format);
    if h.is_null() {
        return None;
    }
    let size = GlobalSize(h);
    if size == 0 {
        return None;
    }
    let ptr = GlobalLock(h) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr, size);
    let out = slice.to_vec();
    GlobalUnlock(h);
    Some(out)
}

unsafe fn read_unicode_text() -> Option<String> {
    let h = GetClipboardData(CF_UNICODETEXT);
    if h.is_null() {
        return None;
    }
    let ptr = GlobalLock(h) as *const u16;
    if ptr.is_null() {
        return None;
    }
    let max_u16 = GlobalSize(h) / 2;
    let mut len = 0usize;
    while len < max_u16 && *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    let out = String::from_utf16_lossy(slice);
    GlobalUnlock(h);
    Some(out)
}

unsafe fn read_hdrop_paths() -> Option<Vec<String>> {
    let h = GetClipboardData(CF_HDROP as u32);
    if h.is_null() {
        return None;
    }
    let hdrop = h as HDROP;
    let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
    if count == 0 || count > 500 {
        return None;
    }
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
        let s = std::ffi::OsString::from_wide(&buf[..len as usize])
            .to_string_lossy()
            .to_string();
        if !s.is_empty() {
            paths.push(s);
        }
    }
    Some(paths)
}

pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    clear_delayed_item();
    let _guard = open_clipboard_retry(8).ok_or("无法打开剪贴板，可能正被其他程序占用")?;
    unsafe {
        EmptyClipboard();
        let wide = to_wide(text);
        let byte_len = wide.len() * 2;
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, byte_len);
        if hmem.is_null() {
            return Err("内存分配失败".to_string());
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            return Err("内存锁定失败".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            return Err("写入文字失败".to_string());
        }
    }
    suppress_next_seconds(2);
    Ok(())
}

pub fn set_clipboard_png(png_bytes: &[u8]) -> Result<(), String> {
    clear_delayed_item();
    let (rgba, w, h) = decode_png_rgba(png_bytes).ok_or("图片解析失败")?;
    let dib = rgba_to_dib(&rgba, w, h);

    let _guard = open_clipboard_retry(8).ok_or("无法打开剪贴板，可能正被其他程序占用")?;
    unsafe {
        EmptyClipboard();
        // Write CF_DIB for maximum compatibility
        let h_dib = GlobalAlloc(GMEM_MOVEABLE, dib.len());
        if !h_dib.is_null() {
            let ptr = GlobalLock(h_dib) as *mut u8;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
                GlobalUnlock(h_dib);
                let _ = SetClipboardData(CF_DIB, h_dib);
            }
        }
        // Also write PNG registered format for transparency & lossless apps
        let fmt_png = RegisterClipboardFormatW(to_wide("PNG").as_ptr());
        if fmt_png != 0 {
            let h_png = GlobalAlloc(GMEM_MOVEABLE, png_bytes.len());
            if !h_png.is_null() {
                let ptr = GlobalLock(h_png) as *mut u8;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(png_bytes.as_ptr(), ptr, png_bytes.len());
                    GlobalUnlock(h_png);
                    let _ = SetClipboardData(fmt_png, h_png);
                }
            }
        }
    }
    suppress_next_seconds(2);
    Ok(())
}

unsafe fn build_hdrop_hmem(paths: &[String]) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    if paths.is_empty() {
        return None;
    }
    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        wide_list.extend(OsStr::new(p).encode_wide());
        wide_list.push(0);
    }
    wide_list.push(0); // double null terminator

    let header_size = std::mem::size_of::<DropFiles>();
    let total = header_size + wide_list.len() * 2;
    let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total);
    if hmem.is_null() {
        return None;
    }
    let ptr = GlobalLock(hmem) as *mut u8;
    if ptr.is_null() {
        return None;
    }
    let df = DropFiles {
        p_files: header_size as u32,
        pt_x: 0,
        pt_y: 0,
        f_nc: 0,
        f_wide: 1,
    };
    std::ptr::write(ptr as *mut DropFiles, df);
    std::ptr::copy_nonoverlapping(
        wide_list.as_ptr() as *const u8,
        ptr.add(header_size),
        wide_list.len() * 2,
    );
    GlobalUnlock(hmem);
    Some(hmem)
}

/// Registers a delayed-rendering CF_HDROP placeholder owned by MONITOR_HWND.
/// Zero bytes are transferred until the user actually presses Ctrl+V (which sends WM_RENDERFORMAT).
pub fn set_clipboard_delayed_files(item_id: &str) -> Result<(), String> {
    let owner = MONITOR_HWND.load(Ordering::SeqCst);
    if owner == 0 {
        return Err("剪贴板监听窗口未就绪".to_string());
    }
    SETTING_DELAYED.store(true, Ordering::SeqCst);
    let guard = open_clipboard_retry_owner(owner as HWND, 8);
    if guard.is_none() {
        SETTING_DELAYED.store(false, Ordering::SeqCst);
        return Err("无法打开剪贴板".to_string());
    }
    unsafe {
        EmptyClipboard();
        // Register CF_HDROP with NULL handle -> Windows will send WM_RENDERFORMAT(CF_HDROP) on paste!
        SetClipboardData(CF_HDROP as u32, std::ptr::null_mut());
    }
    *delayed_slot().lock().unwrap() = Some(item_id.to_string());
    SETTING_DELAYED.store(false, Ordering::SeqCst);
    drop(guard);
    suppress_next_seconds(2);
    Ok(())
}

pub fn set_clipboard_files(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("文件列表为空".to_string());
    }
    clear_delayed_item();
    let _guard = open_clipboard_retry(8).ok_or("无法打开剪贴板，可能正被其他程序占用")?;
    unsafe {
        EmptyClipboard();
        let hmem = build_hdrop_hmem(paths).ok_or("内存分配失败")?;
        if SetClipboardData(CF_HDROP as u32, hmem).is_null() {
            return Err("写入文件失败".to_string());
        }
    }
    suppress_next_seconds(2);
    Ok(())
}

pub fn extract_shell_thumbnail_png(path: &str, max_dim: i32) -> Option<Vec<u8>> {
    // Call COM safely on a dedicated STA init guard (safe even if already initialized on thread)
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let wide = to_wide(path);
        let mut factory_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hr = SHCreateItemFromParsingName(
            wide.as_ptr(),
            std::ptr::null_mut(),
            &IID_ISHELL_ITEM_IMAGE_FACTORY,
            &mut factory_ptr,
        );
        if hr >= 0 && !factory_ptr.is_null() {
            let factory = factory_ptr as *mut IShellItemImageFactory;
            let vtbl = (*factory).lp_vtbl;
            let mut hbm: HBITMAP = std::ptr::null_mut();
            let hr_img = ((*vtbl).get_image)(
                factory_ptr,
                WinSize {
                    cx: max_dim,
                    cy: max_dim,
                },
                SIIGBF_RESIZETOFIT,
                &mut hbm,
            );
            let res = if hr_img >= 0 && !hbm.is_null() {
                let png = hbitmap_to_png(hbm);
                DeleteObject(hbm as _);
                png
            } else {
                None
            };
            ((*vtbl).release)(factory_ptr);
            if res.is_some() {
                return res;
            }
        }

        // Fallback: SHGetFileInfoW icon
        let mut shfi: SHFILEINFOW = std::mem::zeroed();
        let attr = if Path::new(path).is_dir() {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_NORMAL
        };
        let r = SHGetFileInfoW(
            wide.as_ptr(),
            attr,
            &mut shfi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
        );
        if r != 0 && !shfi.hIcon.is_null() {
            let mut ii: ICONINFO = std::mem::zeroed();
            let mut out = None;
            if GetIconInfo(shfi.hIcon, &mut ii) != 0 {
                if !ii.hbmColor.is_null() {
                    out = hbitmap_to_png(ii.hbmColor);
                    DeleteObject(ii.hbmColor as _);
                }
                if !ii.hbmMask.is_null() {
                    DeleteObject(ii.hbmMask as _);
                }
            }
            DestroyIcon(shfi.hIcon);
            return out;
        }
    }
    None
}

unsafe fn hbitmap_to_png(hbm: HBITMAP) -> Option<Vec<u8>> {
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(hbm as _, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _) == 0
    {
        return None;
    }
    let w = bm.bmWidth;
    let h = bm.bmHeight.abs();
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return None;
    }

    let hdc = CreateCompatibleDC(std::ptr::null_mut());
    if hdc.is_null() {
        return None;
    }
    let old = SelectObject(hdc, hbm as _);
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h; // top-down
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;

    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    let lines = GetDIBits(
        hdc,
        hbm,
        0,
        h as u32,
        buf.as_mut_ptr() as *mut _,
        &mut bi,
        DIB_RGB_COLORS,
    );
    SelectObject(hdc, old);
    DeleteDC(hdc);
    if lines == 0 {
        return None;
    }

    let mut any_alpha = false;
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2); // BGRA -> RGBA
        if px[3] != 0 {
            any_alpha = true;
        }
    }
    if !any_alpha {
        for px in buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    encode_rgba_png(&buf, w as u32, h as u32)
}

fn dib_to_rgba(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let width = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
    let height_raw = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;

    if width <= 0 || height_raw == 0 {
        return None;
    }
    let w = width as usize;
    let h = height_raw.unsigned_abs() as usize;
    let top_down = height_raw < 0;

    // Compression: 0 = BI_RGB, 3 = BI_BITFIELDS
    let mask_bytes = if compression == 3 && header_size == 40 {
        12usize
    } else {
        0usize
    };
    let palette_bytes = if bit_count <= 8 {
        let entries = if clr_used > 0 { clr_used } else { 1usize << bit_count };
        entries * 4
    } else {
        0
    };
    let pixel_offset = header_size + mask_bytes + palette_bytes;
    if pixel_offset >= dib.len() {
        return None;
    }
    let pixels = &dib[pixel_offset..];
    let mut out = vec![255u8; w * h * 4];

    match bit_count {
        32 => {
            let stride = w * 4;
            if pixels.len() < stride * h {
                return None;
            }
            let mut any_alpha = false;
            for y in 0..h {
                let src_y = if top_down { y } else { h - 1 - y };
                let src_row = &pixels[src_y * stride..(src_y + 1) * stride];
                let dst_row = &mut out[y * stride..(y + 1) * stride];
                for x in 0..w {
                    let s = x * 4;
                    dst_row[s] = src_row[s + 2];
                    dst_row[s + 1] = src_row[s + 1];
                    dst_row[s + 2] = src_row[s];
                    dst_row[s + 3] = src_row[s + 3];
                    if src_row[s + 3] != 0 {
                        any_alpha = true;
                    }
                }
            }
            if !any_alpha {
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            Some((out, w as u32, h as u32))
        }
        24 => {
            let stride = ((w * 3) + 3) & !3;
            if pixels.len() < stride * h {
                return None;
            }
            for y in 0..h {
                let src_y = if top_down { y } else { h - 1 - y };
                let src_row = &pixels[src_y * stride..src_y * stride + w * 3];
                let dst_row = &mut out[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    dst_row[x * 4] = src_row[x * 3 + 2];
                    dst_row[x * 4 + 1] = src_row[x * 3 + 1];
                    dst_row[x * 4 + 2] = src_row[x * 3];
                    dst_row[x * 4 + 3] = 255;
                }
            }
            Some((out, w as u32, h as u32))
        }
        _ => None,
    }
}

fn rgba_to_dib(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let stride = (w as usize) * 4;
    let img_size = stride * (h as usize);
    let mut dib = Vec::with_capacity(40 + img_size);
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&(h as i32).to_le_bytes()); // biHeight (bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&(img_size as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let mut pixels = vec![0u8; img_size];
    for y in 0..h as usize {
        let src_y = (h as usize) - 1 - y;
        let src_row = &rgba[src_y * stride..(src_y + 1) * stride];
        let dst_row = &mut pixels[y * stride..(y + 1) * stride];
        for x in 0..w as usize {
            let s = x * 4;
            dst_row[s] = src_row[s + 2];
            dst_row[s + 1] = src_row[s + 1];
            dst_row[s + 2] = src_row[s];
            dst_row[s + 3] = src_row[s + 3];
        }
    }
    dib.extend_from_slice(&pixels);
    dib
}

fn encode_rgba_png(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}

fn decode_png_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let (w, h) = (info.width, info.height);
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for c in data.chunks_exact(3) {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for c in data.chunks_exact(2) {
                out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for &g in data {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => return None,
    };
    Some((rgba, w, h))
}

fn compute_rgba_hash(rgba: &[u8], w: u32, h: u32) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(w.to_le_bytes());
    hasher.update(h.to_le_bytes());
    hasher.update(rgba);
    crate::models::hex_encode(&hasher.finalize())
}

pub fn decode_png_info_and_thumb(bytes: &[u8], max_dim: u32) -> Option<(u32, u32, Vec<u8>, String)> {
    let (rgba, w, h) = decode_png_rgba(bytes)?;
    let pixel_hash = compute_rgba_hash(&rgba, w, h);
    let thumb = make_rgba_thumb_png(&rgba, w, h, max_dim).unwrap_or_default();
    Some((w, h, thumb, pixel_hash))
}

fn make_rgba_thumb_png(rgba: &[u8], w: u32, h: u32, max_dim: u32) -> Option<Vec<u8>> {
    if w == 0 || h == 0 {
        return None;
    }
    if w <= max_dim && h <= max_dim {
        return encode_rgba_png(rgba, w, h);
    }
    let scale = (max_dim as f32 / w as f32).min(max_dim as f32 / h as f32);
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    let mut dst = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let sy = ((y as f32 * h as f32) / nh as f32) as u32;
        let sy = sy.min(h - 1);
        for x in 0..nw {
            let sx = ((x as f32 * w as f32) / nw as f32) as u32;
            let sx = sx.min(w - 1);
            let si = ((sy * w + sx) * 4) as usize;
            let di = ((y * nw + x) * 4) as usize;
            dst[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
        }
    }
    encode_rgba_png(&dst, nw, nh)
}
