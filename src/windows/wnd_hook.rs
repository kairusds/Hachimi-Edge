use std::{os::raw::c_uint, ptr, sync::{Arc, atomic::{self, AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicUsize}}};

use rust_i18n::t;
use windows::{core::{w, BOOL, HSTRING}, Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{ClientToScreen, RedrawWindow, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW},
    System::{
        LibraryLoader::GetModuleHandleW,
        SystemServices::MK_RBUTTON,
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::{
        Input::{
            Ime::ISC_SHOWUICOMPOSITIONWINDOW,
            KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON, VK_RETURN},
        },
        WindowsAndMessaging::{
            CallNextHookEx, CallWindowProcW, ClipCursor, DefWindowProcW, EnumWindows, GetClassNameW, GetClientRect, GetCursor, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW,
            GetWindowRect, GetWindowThreadProcessId, LoadCursorW, PostMessageW, SetCursor, SetCursorPos, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW,
            UnhookWindowsHookEx, SetWindowTextW,
            GWLP_WNDPROC, HCBT_CREATEWND, HCBT_MINMAX, HHOOK, HTCLIENT, IDC_ARROW, SM_SWAPBUTTON, SW_RESTORE, WH_CBT, WM_CLOSE, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_SYSKEYDOWN, WNDPROC,
            WM_IME_SETCONTEXT, WM_IME_NOTIFY, WM_ACTIVATE, WA_INACTIVE, GWL_STYLE, SIZE_MAXIMIZED,
            SIZE_MINIMIZED,
            SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_ENTERSIZEMOVE,
            WM_EXITSIZEMOVE, WM_KEYUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVING, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN,
            WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_SIZING, WM_SYSKEYUP, WM_INPUT, WINDOW_LONG_PTR_INDEX, WS_MAXIMIZEBOX
        },
    }
}};

use crate::{
    core::{free_camera, game::Region, gui, Gui, Hachimi},
    il2cpp::{
        hook::{
            umamusume::{GameSystem, Screen as GallopScreen, StandaloneWindowResize, UIManager, RaceManagerReplayBase},
            UnityEngine_CoreModule::{Application, FullScreenMode_Windowed, FullScreenMode_FullScreenWindow, Screen as UnityScreen, UnityAction::UNITYACTION_CLASS}
        },
        symbols::{create_delegate, get_assembly_image, get_class, get_method_addr, Thread},
        types::{Il2CppDelegate, RefreshRate}
    },
    windows::utils
};

use super::{gui_impl::input, discord, smtc, taskbar, webview};

static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static ALT_ENTER_PRESSED: AtomicBool = AtomicBool::new(false);
static WNDPROC_ORIG: AtomicIsize = AtomicIsize::new(0);
static GAME_WNDPROC_ORIG: AtomicIsize = AtomicIsize::new(0);
static RESTORING_WNDPROC: AtomicBool = AtomicBool::new(false);
static WNDPROC_INLINE_HOOKED: AtomicBool = AtomicBool::new(false);
static RESIZE_WAIT_ACTIVE: AtomicBool = AtomicBool::new(false);
static RESIZE_WAIT_FRAMES: AtomicI32 = AtomicI32::new(0);
static RESIZE_GENERATION: AtomicU32 = AtomicU32::new(0);
static RESIZE_WAIT_FOR_END_FRAME_ADDR: AtomicUsize = AtomicUsize::new(0);
static FREEFORM_LANDSCAPE_CLOSE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static SET_WINDOW_LONG_PTR_W_HOOK_ID: AtomicBool = AtomicBool::new(false);
static SET_WINDOW_LONG_PTR_A_HOOK_ID: AtomicBool = AtomicBool::new(true);
static WND_HOOK_INIT_DONE: AtomicBool = AtomicBool::new(false);
static FREE_CAMERA_CURSOR_LOCKED: AtomicBool = AtomicBool::new(false);
static SAVED_CURSOR_X: AtomicI32 = AtomicI32::new(0);
static SAVED_CURSOR_Y: AtomicI32 = AtomicI32::new(0);
static LOCK_CENTER_X: AtomicI32 = AtomicI32::new(0);
static LOCK_CENTER_Y: AtomicI32 = AtomicI32::new(0);

fn is_secondary_mouse_down() -> bool {
    unsafe {
        let vk = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_LBUTTON
        } else {
            VK_RBUTTON
        };
        GetAsyncKeyState(vk.0 as i32) < 0
    }
}

fn enter_free_camera_mouse_look(hwnd: HWND) {
    if FREE_CAMERA_CURSOR_LOCKED.load(atomic::Ordering::Acquire) {
        unsafe { SetCursor(None); }
        return;
    }

    let mut saved = POINT::default();
    if unsafe { GetCursorPos(&mut saved) }.is_err() {
        return;
    }

    let mut client_rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client_rect) }.is_err() {
        return;
    }

    let mut top_left = POINT { x: client_rect.left, y: client_rect.top };
    let mut bottom_right = POINT { x: client_rect.right, y: client_rect.bottom };
    let converted = unsafe {
        ClientToScreen(hwnd, &mut top_left).as_bool() && ClientToScreen(hwnd, &mut bottom_right).as_bool()
    };
    if !converted || bottom_right.x - top_left.x < 4 || bottom_right.y - top_left.y < 4 {
        return;
    }

    let center_x = top_left.x + (bottom_right.x - top_left.x) / 2;
    let center_y = top_left.y + (bottom_right.y - top_left.y) / 2;
    let clip_rect = RECT {
        left: top_left.x,
        top: top_left.y,
        right: bottom_right.x,
        bottom: bottom_right.y,
    };

    SAVED_CURSOR_X.store(saved.x, atomic::Ordering::Release);
    SAVED_CURSOR_Y.store(saved.y, atomic::Ordering::Release);
    LOCK_CENTER_X.store(center_x, atomic::Ordering::Release);
    LOCK_CENTER_Y.store(center_y, atomic::Ordering::Release);

    if unsafe { SetCursorPos(center_x, center_y) }.is_err() {
        return;
    }

    FREE_CAMERA_CURSOR_LOCKED.store(true, atomic::Ordering::Release);
    unsafe {
        let _ = ClipCursor(Some(&clip_rect));
        SetCursor(None);
    }
}

fn exit_free_camera_mouse_look(hwnd: HWND, orig_fn: WNDPROC) {
    if !FREE_CAMERA_CURSOR_LOCKED.swap(false, atomic::Ordering::AcqRel) {
        return;
    }

    let saved_x = SAVED_CURSOR_X.load(atomic::Ordering::Acquire);
    let saved_y = SAVED_CURSOR_Y.load(atomic::Ordering::Acquire);
    unsafe {
        let _ = ClipCursor(None);
        let _ = SetCursorPos(saved_x, saved_y);
        let lparam = LPARAM((HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16));
        if let Some(orig) = orig_fn {
            orig(hwnd, WM_SETCURSOR, WPARAM(hwnd.0 as usize), lparam);
        }
        if GetCursor().0.is_null() {
            if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(Some(arrow));
            }
        }
    }
}

pub fn notify_free_camera_mouse_look_ended() {
    if !FREE_CAMERA_CURSOR_LOCKED.load(atomic::Ordering::Acquire) {
        return;
    }

    let hwnd = get_target_hwnd();
    if hwnd.0.is_null() {
        FREE_CAMERA_CURSOR_LOCKED.store(false, atomic::Ordering::Release);
        unsafe { let _ = ClipCursor(None); }
        return;
    }

    let lparam = LPARAM((HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16));
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_SETCURSOR, WPARAM(hwnd.0 as usize), lparam);
    }
}

fn wnd_class_is(name: &[u16]) -> bool {
    let expected = w!("UnityWndClass");
    unsafe {
        let mut p = expected.0;
        for &c in name {
            if *p == 0 || *p != c {
                return false;
            }
            p = p.add(1);
        }
        *p == 0
    }
}

fn find_game_window() -> HWND {
    static FOUND_HWND: AtomicIsize = AtomicIsize::new(0);

    extern "system" fn enum_proc(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != GetCurrentProcessId() {
                return BOOL(1);
            }

            let mut class_name = [0u16; 32];
            let len = GetClassNameW(hwnd, &mut class_name) as usize;
            if len == 0 || !wnd_class_is(&class_name[..len]) {
                return BOOL(1);
            }

            FOUND_HWND.store(hwnd.0 as isize, atomic::Ordering::Release);
            BOOL(0) // stop enumeration
        }
    }

    FOUND_HWND.store(0, atomic::Ordering::Release);
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(0));
        HWND(FOUND_HWND.load(atomic::Ordering::Acquire) as *mut _)
    }
}

pub fn get_target_hwnd() -> HWND {
    HWND(TARGET_HWND.load(atomic::Ordering::Acquire) as *mut _)
}

pub fn window_unfocused() -> bool {
    let hwnd = TARGET_HWND.load(atomic::Ordering::Relaxed);
    if hwnd == 0 {
        return false;
    }
    unsafe { GetForegroundWindow().0 as isize != hwnd }
}

pub fn get_client_size() -> Option<(i32, i32)> {
    let hwnd = get_target_hwnd();
    if hwnd.0 == ptr::null_mut() {
        return None;
    }

    let mut rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() {
        return None;
    }

    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        None
    }
    else {
        Some((width, height))
    }
}

pub fn apply_freeform_window_style() {
    if close_freeform_window_for_landscape() {
        return;
    }

    if !Hachimi::instance().config.load().windows.freeform_window {
        return;
    }

    let hwnd = get_target_hwnd();
    if hwnd.0 == ptr::null_mut() {
        return;
    }

    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let maximize_style = WS_MAXIMIZEBOX.0 as isize;
        if style & maximize_style == 0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, style | maximize_style);
            _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER
            );
        }
    }
}

fn restore_freeform_window_defaults() {
    Thread::main_thread().schedule(|| {
        StandaloneWindowResize::set_is_prevent_reshape(false);
        StandaloneWindowResize::set_is_window_dragging(false);
        StandaloneWindowResize::set_is_window_size_changing(false);
        StandaloneWindowResize::finish_window_update();
        UIManager::apply_ui_scale();

        let hwnd = get_target_hwnd();
        unsafe {
            let _ = RedrawWindow(
                Some(hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME
            );
        }
    });
}

fn disable_freeform_window() -> bool {
    let hachimi = Hachimi::instance();
    let config = hachimi.config.load();
    if !config.windows.freeform_window {
        return false;
    }

    let mut new_config = config.as_ref().clone();
    drop(config); 
    
    new_config.windows.freeform_window = false;

    if let Err(e) = hachimi.save_and_reload_config(new_config.clone()) {
        error!("Failed to save disabled freeform window config: {}", e);
        hachimi.config.store(Arc::new(new_config));
    }

    restore_freeform_window_defaults();
    true
}

fn wait_for_resize_end_frame(callback: fn()) -> bool {
    let addr = RESIZE_WAIT_FOR_END_FRAME_ADDR.load(atomic::Ordering::Acquire);
    let game_system = GameSystem::instance();
    let delegate_class = unsafe { UNITYACTION_CLASS };
    if addr == 0 || game_system.is_null() || delegate_class.is_null() {
        return false;
    }

    let Some(delegate) = create_delegate(delegate_class, 0, callback) else {
        return false;
    };
    let wait_for_end_frame: extern "C" fn(*mut crate::il2cpp::types::Il2CppObject, *mut Il2CppDelegate) = unsafe { std::mem::transmute(addr) };
    wait_for_end_frame(game_system, delegate);
    true
}

fn resize_end_frame_tick() {
    let generation = RESIZE_GENERATION.load(atomic::Ordering::Acquire);
    let frames = RESIZE_WAIT_FRAMES.fetch_sub(1, atomic::Ordering::AcqRel);
    if frames > 1 {
        if !wait_for_resize_end_frame(resize_end_frame_tick) {
            Thread::main_thread().schedule(resize_end_frame_tick);
        }
        return;
    }

    let hwnd = get_target_hwnd();
    let mut client_rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client_rect) }.is_ok() {
        let width = client_rect.right - client_rect.left;
        let height = client_rect.bottom - client_rect.top;
        if width > 0 && height > 0 {
            let mut window_rect = RECT::default();
            let (ww, wh) = if unsafe { GetWindowRect(hwnd, &mut window_rect) }.is_ok() {
                (window_rect.right - window_rect.left, window_rect.bottom - window_rect.top)
            } else {
                (width, height)
            };

            StandaloneWindowResize::update_window_state(width, height, ww, wh);
            UIManager::refresh_after_window_resize(width, height);
            StandaloneWindowResize::finish_window_update();
            apply_freeform_window_style();
            unsafe {
                let _ = RedrawWindow(
                    Some(hwnd), None, None,
                    RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME
                );
            }
        }
    }

    if generation != RESIZE_GENERATION.load(atomic::Ordering::Acquire) {
        RESIZE_WAIT_FRAMES.store(2, atomic::Ordering::Release);
        if !wait_for_resize_end_frame(resize_end_frame_tick) {
            Thread::main_thread().schedule(resize_end_frame_tick);
        }
        return;
    }

    RESIZE_WAIT_ACTIVE.store(false, atomic::Ordering::Release);
    if generation != RESIZE_GENERATION.load(atomic::Ordering::Acquire) &&
        !RESIZE_WAIT_ACTIVE.swap(true, atomic::Ordering::AcqRel) {
        RESIZE_WAIT_FRAMES.store(2, atomic::Ordering::Release);
        if !wait_for_resize_end_frame(resize_end_frame_tick) {
            Thread::main_thread().schedule(resize_end_frame_tick);
        }
    }
}

fn begin_resize_end_frame_wait() {
    if !wait_for_resize_end_frame(resize_end_frame_tick) {
        Thread::main_thread().schedule(resize_end_frame_tick);
    }
}

fn queue_freeform_resize(width: i32, height: i32) {
    if width <= 0 || height <= 0 {
        return;
    }

    RESIZE_GENERATION.fetch_add(1, atomic::Ordering::AcqRel);
    RESIZE_WAIT_FRAMES.store(2, atomic::Ordering::Release);
    if !RESIZE_WAIT_ACTIVE.swap(true, atomic::Ordering::AcqRel) {
        Thread::main_thread().schedule(begin_resize_end_frame_wait);
    }
}

fn queue_current_client_resize(hwnd: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        queue_freeform_resize(rect.right - rect.left, rect.bottom - rect.top);
    }
}

pub fn close_freeform_window_for_landscape() -> bool {
    if !Hachimi::instance().config.load().windows.freeform_window {
        return false;
    }

    // 2. Safe to call IL2CPP methods.
    if !GallopScreen::get_IsLandscapeMode() {
        return false;
    }

    if FREEFORM_LANDSCAPE_CLOSE_IN_PROGRESS.swap(true, atomic::Ordering::AcqRel) {
        return true;
    }

    if disable_freeform_window() {
        gui::request_notification(gui::NotificationRequest::Custom(
            t!("notification.freeform_window_disabled_landscape").into_owned()
        ));
    }
    FREEFORM_LANDSCAPE_CLOSE_IN_PROGRESS.store(false, atomic::Ordering::Release);
    true
}

pub fn apply_freeform_window_config() {
    Thread::main_thread().schedule(|| {
        if close_freeform_window_for_landscape() {
            return;
        }

        if !Hachimi::instance().config.load().windows.freeform_window {
            restore_freeform_window_defaults();
            return;
        }

        apply_freeform_window_style();
        queue_current_client_resize(get_target_hwnd());
    });
}

fn toggle_freeform_full_screen() {
    let resolution = UnityScreen::get_currentResolution();
    let mode = if UnityScreen::get_fullScreen() {
        FullScreenMode_Windowed
    } else {
        FullScreenMode_FullScreenWindow
    };
    let refresh_rate = RefreshRate { numerator: 0, denominator: 1 };
    UnityScreen::set_resolution_direct(
        resolution.width,
        resolution.height,
        mode,
        &refresh_rate
    );
}

type SetWindowLongPtrFn = unsafe extern "system" fn(HWND, WINDOW_LONG_PTR_INDEX, isize) -> isize;
unsafe extern "system" fn set_window_long_ptr_w_hook(
    hwnd: HWND,
    index: WINDOW_LONG_PTR_INDEX,
    new_long: isize
) -> isize {
    std::hint::black_box(SET_WINDOW_LONG_PTR_W_HOOK_ID.load(atomic::Ordering::Relaxed));
    let orig_fn = get_orig_fn!(set_window_long_ptr_w_hook, SetWindowLongPtrFn);
    let target_hwnd = get_target_hwnd();

    if hwnd.0 == target_hwnd.0 &&
        index == GWLP_WNDPROC &&
        !RESTORING_WNDPROC.load(atomic::Ordering::Acquire) {
        if new_long != 0 && new_long != wnd_proc as *const () as isize {
            return GAME_WNDPROC_ORIG.swap(new_long, atomic::Ordering::AcqRel);
        }
        return GAME_WNDPROC_ORIG.load(atomic::Ordering::Acquire);
    }

    let mut new_long = new_long;
    if hwnd.0 == target_hwnd.0 &&
        index == GWL_STYLE &&
        Hachimi::instance().config.load().windows.freeform_window {
        new_long |= WS_MAXIMIZEBOX.0 as isize;
    }

    orig_fn(hwnd, index, new_long)
}

unsafe extern "system" fn set_window_long_ptr_a_hook(
    hwnd: HWND,
    index: WINDOW_LONG_PTR_INDEX,
    new_long: isize
) -> isize {
    std::hint::black_box(SET_WINDOW_LONG_PTR_A_HOOK_ID.load(atomic::Ordering::Relaxed));
    let orig_fn = get_orig_fn!(set_window_long_ptr_a_hook, SetWindowLongPtrFn);
    let target_hwnd = get_target_hwnd();

    if hwnd.0 == target_hwnd.0 &&
        index == GWLP_WNDPROC &&
        !RESTORING_WNDPROC.load(atomic::Ordering::Acquire)
    {
        if new_long != 0 && new_long != wnd_proc as *const () as isize {
            return GAME_WNDPROC_ORIG.swap(new_long, atomic::Ordering::AcqRel);
        }
        return GAME_WNDPROC_ORIG.load(atomic::Ordering::Acquire);
    }

    let mut new_long = new_long;
    if hwnd.0 == target_hwnd.0 &&
        index == GWL_STYLE &&
        Hachimi::instance().config.load().windows.freeform_window
    {
        new_long |= WS_MAXIMIZEBOX.0 as isize;
    }

    orig_fn(hwnd, index, new_long)
}

fn restore_original_wnd_proc(hwnd: HWND) {
    if WNDPROC_INLINE_HOOKED.load(atomic::Ordering::Acquire) {
        return;
    }

    let freeform_orig = WNDPROC_ORIG.swap(0, atomic::Ordering::AcqRel);
    let game_orig = GAME_WNDPROC_ORIG.swap(0, atomic::Ordering::AcqRel);
    let orig = if game_orig != 0 { game_orig } else { freeform_orig };
    if orig == 0 {
        return;
    }

    RESTORING_WNDPROC.store(true, atomic::Ordering::Release);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig);
    }
    RESTORING_WNDPROC.store(false, atomic::Ordering::Release);
}

extern "system" fn wnd_proc(hwnd: HWND, umsg: c_uint, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let freeform_window = Hachimi::instance().config.load().windows.freeform_window;
    let inline_hooked = WNDPROC_INLINE_HOOKED.load(atomic::Ordering::Acquire);

    let orig_addr = if inline_hooked || freeform_window {
        WNDPROC_ORIG.load(atomic::Ordering::Acquire)
    }
    else {
        GAME_WNDPROC_ORIG.load(atomic::Ordering::Acquire)
    };
    let Some(orig_fn) = (unsafe {
        std::mem::transmute::<isize, WNDPROC>(orig_addr)
    }) else {
        return unsafe { DefWindowProcW(hwnd, umsg, wparam, lparam) };
    };

    if Hachimi::instance().game.region != Region::Global {
        if freeform_window {
            if umsg == WM_SYSKEYDOWN &&
                wparam.0 == VK_RETURN.0 as usize &&
                lparam.0 & (1 << 29) != 0 {
                if !ALT_ENTER_PRESSED.swap(true, atomic::Ordering::AcqRel) {
                    Thread::main_thread().schedule(toggle_freeform_full_screen);
                }
                return LRESULT(0);
            }

            if umsg == WM_SYSKEYUP && wparam.0 == VK_RETURN.0 as usize {
                ALT_ENTER_PRESSED.store(false, atomic::Ordering::Release);
                return LRESULT(0);
            }

            if umsg == WM_SIZING {
                // Keep the proposed RECT untouched. The game's original WndProc
                // rewrites it here to enforce its portrait/landscape aspect ratio.
                return LRESULT(1);
            } else if umsg == WM_ENTERSIZEMOVE {
                StandaloneWindowResize::set_is_window_size_changing(true);
            } else if umsg == WM_MOVING {
                StandaloneWindowResize::set_is_window_dragging(true);
            } else if umsg == WM_EXITSIZEMOVE {
                let res = unsafe { orig_fn(hwnd, umsg, wparam, lparam) };
                StandaloneWindowResize::set_is_window_dragging(false);
                StandaloneWindowResize::set_is_window_size_changing(false);
                queue_current_client_resize(hwnd);
                free_camera::on_window_input_lost();
                exit_free_camera_mouse_look(hwnd, Some(orig_fn));
                return res;
            } else if umsg == WM_SIZE {
                let res = unsafe { orig_fn(hwnd, umsg, wparam, lparam) };
                if wparam.0 != SIZE_MINIMIZED as usize {
                    let width = (lparam.0 & 0xFFFF) as u16 as i32;
                    let height = ((lparam.0 >> 16) & 0xFFFF) as u16 as i32;
                    queue_freeform_resize(width, height);

                    if wparam.0 == SIZE_MAXIMIZED as usize {
                        unsafe {
                            let _ = RedrawWindow(
                                Some(hwnd),
                                None,
                                None,
                                RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME
                            );
                        }
                    }
                }
                return res;
            }
        }
    }

    webview::process_message(umsg, lparam);
    match umsg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let current_key = wparam.0 as u16;
            let repeat = ((lparam.0 as usize) & (1usize << 30)) != 0;

            if gui::is_keybind_capture_active() {
                let display = utils::vk_to_display_label(current_key);
                gui::report_keybind_capture(current_key, display);
                return LRESULT(0);
            }

            if !Gui::is_egui_typing_atomic() {
                if current_key == 0x4B { // Virtual keycode for "K", see the get_key method on gui_impl/input.rs
                    let hotkey_vk = Hachimi::instance().config.load().windows.hide_ingame_ui_hotkey_bind;

                    if unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(hotkey_vk as i32) < 0 } {
                        if let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) {
                            gui.set_consuming_input(false);
                        }
                        return LRESULT(0); 
                    }
                }

                if current_key == Hachimi::instance().config.load().windows.menu_open_key {
                    let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) else {
                        return unsafe { orig_fn(hwnd, umsg, wparam, lparam) };
                    };
                    gui.toggle_menu();
                    return LRESULT(0);
                } else if current_key == Hachimi::instance().config.load().windows.hide_ingame_ui_hotkey_bind && Hachimi::instance().config.load().hide_ingame_ui_hotkey {
                    Thread::main_thread().schedule(Gui::toggle_game_ui);
                }

                if matches!(Hachimi::instance().game.region, Region::Japan | Region::Global) && current_key == Hachimi::instance().config.load().windows.race_stat_hud_toggle_key
                    && Hachimi::instance().config.load().race_stat_hud {
                    Thread::main_thread().schedule(gui::toggle_race_stat_hud);
                }

                if matches!(Hachimi::instance().game.region, Region::Japan | Region::Global) && Hachimi::instance().config.load().race_stat_hud {
                    if let Some(i) = Hachimi::instance().config.load().race_stat_hud_clones.iter()
                        .position(|c| c.toggle_key == Some(current_key as i32)) {
                        gui::toggle_race_stat_hud_clone(i);
                    }
                }

                if current_key == Hachimi::instance().config.load().windows.race_playback_key
                    && Hachimi::instance().config.load().race_playback_key_enable {
                    Thread::main_thread().schedule(RaceManagerReplayBase::toggle_playback);
                }

                if !repeat && gui::handle_shortcut_key(current_key as i32) {
                    return LRESULT(0);
                }
            }

            if !Gui::is_gui_input_active_atomic() {
                free_camera::on_key(current_key, true, repeat);
                if free_camera::is_key_bound(current_key) {
                    return LRESULT(0);
                }
            }
        },
        WM_KEYUP | WM_SYSKEYUP => {
            let current_key = wparam.0 as u16;
            if !Gui::is_gui_input_active_atomic() {
                free_camera::on_key(current_key, false, false);
                if free_camera::is_key_bound(current_key) {
                    return LRESULT(0);
                }
            }
        },
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP => {
            if FREE_CAMERA_CURSOR_LOCKED.load(atomic::Ordering::Acquire) && (wparam.0 & MK_RBUTTON.0 as usize) == 0 {
                free_camera::on_mouse_button(false);
                exit_free_camera_mouse_look(hwnd, Some(orig_fn));
            }
        },
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
            if !Gui::is_gui_input_active_atomic() {
                free_camera::on_mouse_button(true);
                if free_camera::is_right_mouse_down() {
                    enter_free_camera_mouse_look(hwnd);
                }
                if free_camera::is_game_input_capture_active() {
                    return LRESULT(0);
                }
            }
        },
        WM_RBUTTONUP => {
            let was_dragging = free_camera::is_right_mouse_down() || FREE_CAMERA_CURSOR_LOCKED.load(atomic::Ordering::Acquire);
            if was_dragging || !Gui::is_gui_input_active_atomic() {
                free_camera::on_mouse_button(false);
                exit_free_camera_mouse_look(hwnd, Some(orig_fn));
                if was_dragging || (!Gui::is_gui_input_active_atomic() && free_camera::is_game_input_capture_active()) {
                    return LRESULT(0);
                }
            }
        },
        WM_MOUSEMOVE => {
            if FREE_CAMERA_CURSOR_LOCKED.load(atomic::Ordering::Acquire) {
                if Gui::is_gui_input_active_atomic() || !free_camera::is_right_mouse_down() || (wparam.0 & MK_RBUTTON.0 as usize) == 0 {
                    free_camera::on_mouse_button(false);
                    exit_free_camera_mouse_look(hwnd, Some(orig_fn));
                } else {
                    let center_x = LOCK_CENTER_X.load(atomic::Ordering::Acquire);
                    let center_y = LOCK_CENTER_Y.load(atomic::Ordering::Acquire);
                    let mut cur = POINT::default();
                    if unsafe { GetCursorPos(&mut cur) }.is_ok() {
                        let dx = cur.x - center_x;
                        let dy = cur.y - center_y;
                        if dx != 0 || dy != 0 {
                            free_camera::on_mouse_delta(dx as f32, dy as f32);
                            unsafe { let _ = SetCursorPos(center_x, center_y); }
                        }
                    }
                    unsafe { SetCursor(None); }
                    return LRESULT(0);
                }
            }
            if !Gui::is_gui_input_active_atomic() {
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                free_camera::on_mouse_move(x, y);
                if free_camera::wants_input_capture() {
                    return LRESULT(0);
                }
            }
        },
        WM_SETCURSOR => {
            if FREE_CAMERA_CURSOR_LOCKED.load(atomic::Ordering::Acquire) {
                if !free_camera::is_right_mouse_down() || !is_secondary_mouse_down() {
                    free_camera::on_mouse_button(false);
                    exit_free_camera_mouse_look(hwnd, Some(orig_fn));
                } else if (lparam.0 & 0xffff) as u32 == HTCLIENT {
                    unsafe { SetCursor(None); }
                    return LRESULT(1);
                }
            }
        },
        WM_KILLFOCUS => {
            if free_camera::is_right_mouse_down() || FREE_CAMERA_CURSOR_LOCKED.load(atomic::Ordering::Acquire) {
                free_camera::on_window_input_lost();
                exit_free_camera_mouse_look(hwnd, Some(orig_fn));
            }
        },
        WM_MOUSEWHEEL => {
            if !Gui::is_gui_input_active_atomic() {
                let delta = (wparam.0 >> 16) as u16 as i16;
                free_camera::on_mouse_wheel(delta);
                if free_camera::is_game_input_capture_active() {
                    return LRESULT(0);
                }
            }
        },
        WM_INPUT => {
            if !Gui::is_gui_input_active_atomic() && free_camera::is_game_input_capture_active() {
                return LRESULT(0);
            }
        },
        WM_ACTIVATE => {
            let res = unsafe { orig_fn(hwnd, umsg, wparam, lparam) };

            if Hachimi::instance().target_fps_unfocused.load(atomic::Ordering::Relaxed) != -1 {
                std::thread::spawn(|| {
                    Thread::main_thread().schedule(Application::poke_target_frame_rate);
                });
            }

            if (wparam.0 & 0xFFFF) != WA_INACTIVE as usize {
                std::thread::spawn(move || {
                    if let Some(gui) = Gui::instance().map(|m| m.lock().unwrap()) {
                        if gui.context.wants_keyboard_input() {
                            Thread::main_thread().schedule(|| {
                                crate::il2cpp::hook::UnityEngine_InputLegacyModule::Input::set_imeCompositionMode(1);
                            });
                        }
                    }
                });
            } else {
                free_camera::on_window_input_lost();
                exit_free_camera_mouse_look(hwnd, Some(orig_fn));
            }
            return res;
        },
        WM_CLOSE => {
            return unsafe { CallWindowProcW(Some(orig_fn), hwnd, umsg, wparam, lparam) };
        },
        _ => ()
    }

    // Only capture input if gui needs it
    if !Gui::is_consuming_input_atomic() {
        return unsafe { orig_fn(hwnd, umsg, wparam, lparam) };
    }

    if umsg == WM_IME_SETCONTEXT {
        let new_lparam = lparam.0 & !(ISC_SHOWUICOMPOSITIONWINDOW as isize);
        if Gui::is_consuming_input_atomic() {
            return unsafe { DefWindowProcW(hwnd, umsg, wparam, LPARAM(new_lparam)) };
        }
        return unsafe { orig_fn(hwnd, umsg, wparam, LPARAM(new_lparam)) };
    }

    if umsg == WM_IME_NOTIFY {
        if Gui::is_consuming_input_atomic() {
            return unsafe { DefWindowProcW(hwnd, umsg, wparam, lparam) };
        }
    }

    // Extract the IME data BEFORE spanning the thread
    let (is_ime, ime_commit, ime_preedit) = input::process_ime_sync(hwnd, umsg, lparam.0);

    // Check if the input processor handles this message (Skip check if it is an IME msg)
    if !input::is_handled_msg(umsg) && !is_ime {
        return unsafe { orig_fn(hwnd, umsg, wparam, lparam) };
    }

    // A deadlock would *sometimes* consistently occur if this was done on the current thread
    // (when moving the window, etc.)
    // I assume that SwapChain::Present and WndProc are running on the same thread
    std::thread::spawn(move || {
        let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) else {
            return;
        };

        // Inject IME strings directly into egui
        if let Some(s) = ime_commit {
            gui.input.events.push(egui::Event::Ime(egui::ImeEvent::Commit(s)));
        }
        if let Some(s) = ime_preedit {
            gui.input.events.push(egui::Event::Ime(egui::ImeEvent::Preedit(s)));
        }

        // Process standard Key/Mouse inputs ONLY if it wasn't an IME message
        if !is_ime {
            let zoom_factor = gui.context.zoom_factor();
            input::process(&mut gui.input, zoom_factor, umsg, wparam.0, lparam.0);
        }
    });

    if is_ime {
        return LRESULT(0);
    }

    if !Gui::wants_input_atomic() {
        return unsafe { orig_fn(hwnd, umsg, wparam, lparam) };
    }

    LRESULT(0)
}

static mut HCBTHOOK: HHOOK = HHOOK(ptr::null_mut());
extern "system" fn cbt_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode == HCBT_CREATEWND as i32 &&
        !WND_HOOK_INIT_DONE.load(atomic::Ordering::Acquire)
    {
        let hwnd = HWND(wparam.0 as *mut _);
        let mut class_name = [0u16; 32];
        let len = unsafe { GetClassNameW(hwnd, &mut class_name) } as usize;
        if len != 0 && wnd_class_is(&class_name[..len]) {
            TARGET_HWND.store(hwnd.0 as isize, atomic::Ordering::Release);
            Thread::main_thread().schedule(|| {
                unsafe { init_hwnd(get_target_hwnd()); }
            });
        }
    } else if ncode == HCBT_MINMAX as i32 &&
        WND_HOOK_INIT_DONE.load(atomic::Ordering::Acquire) &&
        lparam.0 as i32 != SW_RESTORE.0 &&
        Hachimi::instance().config.load().windows.block_minimize_in_full_screen &&
        UnityScreen::get_fullScreen()
    {
        return LRESULT(1);
    }

    unsafe { CallNextHookEx(Some(HCBTHOOK), ncode, wparam, lparam) }
}

pub fn init() {
    unsafe {
        let hwnd = find_game_window();
        if hwnd.0 == ptr::null_mut() {
            warn!("Game window not found yet, waiting for it to be created");
            if let Ok(hhook) = SetWindowsHookExW(WH_CBT, Some(cbt_proc), None, GetCurrentThreadId()) {
                HCBTHOOK = hhook;
            } else {
                error!("Failed to install CBT hook, falling back to polling");
                std::thread::spawn(|| {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        let hwnd = find_game_window();
                        if hwnd.0 != ptr::null_mut() {
                            TARGET_HWND.store(hwnd.0 as isize, atomic::Ordering::Release);
                            Thread::main_thread().schedule(|| {
                                init_hwnd(get_target_hwnd());
                            });
                            return;
                        }
                        if std::time::Instant::now() >= deadline {
                            error!("Timed out waiting for the game window");
                            return;
                        }
                    }
                });
            }
            return;
        }
        init_hwnd(hwnd);
    }
}

unsafe fn init_hwnd(hwnd: HWND) {
    if WND_HOOK_INIT_DONE.swap(true, atomic::Ordering::AcqRel) {
        return;
    }

    unsafe {
        let hachimi = Hachimi::instance();

        TARGET_HWND.store(hwnd.0 as isize, atomic::Ordering::Release);

        let title = hachimi.config.load().windows.custom_title_name.clone();
        if let Some(t) = title {
            let _ = SetWindowTextW(hwnd, &HSTRING::from(t));
        }

        taskbar::init(hwnd);

        if let Ok(umamusume) = get_assembly_image(c"umamusume.dll") {
            if let Ok(mono_behaviour_extension) =
                get_class(umamusume, c"Gallop", c"MonoBehaviourExtension")
            {
                RESIZE_WAIT_FOR_END_FRAME_ADDR.store(
                    get_method_addr(mono_behaviour_extension, c"WaitForEndFrame", 2),
                    atomic::Ordering::Release
                );
            }
        }

        info!("Subclassing game window");
        let wnd_proc_orig = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wnd_proc as *const () as isize);
        let actual_wndproc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);

        if wnd_proc_orig != 0 {
            WNDPROC_ORIG.store(wnd_proc_orig, atomic::Ordering::Release);
            GAME_WNDPROC_ORIG.store(wnd_proc_orig, atomic::Ordering::Release);
        }

        let subclass_ok = if actual_wndproc != 0 && actual_wndproc != wnd_proc as *const () as isize {
            if wnd_proc_orig == 0 {
                info!("SetWindowLongPtrW returned 0 and the WndProc was not replaced (foreign hook)");
            }
            info!("SetWindowLongPtrW was swallowed, falling back to inline WndProc hook");
            match hachimi.interceptor.hook(
                actual_wndproc as usize,
                wnd_proc as *const () as _) {
                Ok(_) => {
                    let trampoline = hachimi.interceptor.get_trampoline_addr(
                        wnd_proc as *const () as usize
                    );
                    WNDPROC_ORIG.store(trampoline as isize, atomic::Ordering::Release);
                    GAME_WNDPROC_ORIG.store(trampoline as isize, atomic::Ordering::Release);
                    WNDPROC_INLINE_HOOKED.store(true, atomic::Ordering::Release);
                    true
                }
                Err(e) => {
                    error!("Failed to inline-hook window procedure: {}", e);
                    false
                }
            }
        } else if wnd_proc_orig == 0 && actual_wndproc == 0 {
            error!("Failed to subclass game window");
            false
        } else {
            // Either the install succeeded, or it was swallowed while the
            // WndProc already points at Hachimi's wnd_proc.
            true
        };

        if subclass_ok {
            if Hachimi::instance().game.region != Region::Global {
                if let Ok(user32) = GetModuleHandleW(w!("user32.dll")) {
                    let set_window_long_ptr_w_addr = utils::get_proc_address(user32, c"SetWindowLongPtrW");
                    let set_window_long_ptr_a_addr = utils::get_proc_address(user32, c"SetWindowLongPtrA");

                    info!("Hooking SetWindowLongPtrW");
                    if set_window_long_ptr_w_addr == 0 {
                        error!("Failed to find SetWindowLongPtrW");
                    }
                    else if let Err(e) = hachimi.interceptor.hook(
                        set_window_long_ptr_w_addr,
                        set_window_long_ptr_w_hook as *const () as _
                    ) {
                        error!("Failed to hook SetWindowLongPtrW: {}", e);
                    }

                    info!("Hooking SetWindowLongPtrA");
                    if set_window_long_ptr_a_addr == 0 {
                        error!("Failed to find SetWindowLongPtrA");
                    } else if let Err(e) = hachimi.interceptor.hook(
                        set_window_long_ptr_a_addr,
                        set_window_long_ptr_a_hook as *const () as _
                    ) {
                        error!("Failed to hook SetWindowLongPtrA: {}", e);
                    }
                } else {
                    error!("Failed to get user32.dll module handle");
                }
            }
        }

        info!("Adding CBT hook");
        if HCBTHOOK.0 == ptr::null_mut() {
            if let Ok(hhook) = SetWindowsHookExW(WH_CBT, Some(cbt_proc), None, GetCurrentThreadId()) {
                HCBTHOOK = hhook;
            }
        }

        // Apply always on top
        if hachimi.window_always_on_top.load(atomic::Ordering::Relaxed) {
            _ = utils::set_window_topmost(hwnd, true);
        }

        if Hachimi::instance().game.region != Region::Global {
            apply_freeform_window_config();
        }

        if hachimi.discord_rpc.load(atomic::Ordering::Relaxed) {
            if let Err(e) = discord::start_rpc() {
                error!("{}", e);
            }
        }

        smtc::init(hwnd);
    }
}

pub fn uninit() {
    unsafe {
        if FREE_CAMERA_CURSOR_LOCKED.swap(false, atomic::Ordering::AcqRel) {
            let _ = ClipCursor(None);
        }
        restore_original_wnd_proc(get_target_hwnd());
        Hachimi::instance().interceptor.unhook(set_window_long_ptr_w_hook as *const () as _);
        Hachimi::instance().interceptor.unhook(set_window_long_ptr_a_hook as *const () as _);

        if HCBTHOOK.0 != ptr::null_mut() {
            info!("Removing CBT hook");
            if let Err(e) = UnhookWindowsHookEx(HCBTHOOK) {
                error!("Failed to remove CBT hook: {}", e);
            }
            HCBTHOOK = HHOOK(ptr::null_mut());
        }
        if let Err(e) = discord::stop_rpc() {
            error!("{}", e);
        }
    }
}
