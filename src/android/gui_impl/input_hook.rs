use std::sync::{
    atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicUsize, Ordering},
    LazyLock, Mutex,
};

use egui::Vec2;
use jni::{
    objects::{GlobalRef, JObject, JValue},
    sys::{jboolean, jint, JNI_TRUE},
    JNIEnv,
};

use crate::{
    android::utils::{BACK_BUTTON_PRESSED, IS_IME_VISIBLE, get_activity, get_device_api_level, get_screen_dimensions},
    core::{free_camera, gui, Error, Gui, Hachimi},
    il2cpp::{
        hook::umamusume::RaceManagerReplayBase,
        symbols::Thread
    }
};

use super::keymap;

const ACTION_DOWN: jint = 0;
const ACTION_UP: jint = 1;
const ACTION_MOVE: jint = 2;
const ACTION_CANCEL: jint = 3;
const ACTION_POINTER_DOWN: jint = 5;
const ACTION_POINTER_UP: jint = 6;
const ACTION_HOVER_MOVE: jint = 7;
const ACTION_SCROLL: jint = 8;
const ACTION_BUTTON_PRESS: jint = 11;
const ACTION_BUTTON_RELEASE: jint = 12;
const ACTION_MASK: jint = 0xff;
const ACTION_POINTER_INDEX_MASK: jint = 0xff00;
const ACTION_POINTER_INDEX_SHIFT: jint = 8;

const TOOL_TYPE_MOUSE: jint = 3;
const BUTTON_SECONDARY: jint = 2;
const POINTER_ICON_TYPE_NULL: jint = 0;

const SOURCE_DPAD: jint = 0x00000201;
const SOURCE_GAMEPAD: jint = 0x00000401;
const SOURCE_JOYSTICK: jint = 0x01000010;

const AXIS_X: jint = 0;
const AXIS_Y: jint = 1;
const AXIS_VSCROLL: jint = 9;
const AXIS_HSCROLL: jint = 10;
const AXIS_Z: jint = 11;
const AXIS_RZ: jint = 14;
const AXIS_HAT_X: jint = 15;
const AXIS_HAT_Y: jint = 16;
const AXIS_LTRIGGER: jint = 17;
const AXIS_RTRIGGER: jint = 18;
const AXIS_GAS: jint = 22;
const AXIS_BRAKE: jint = 23;
static SCROLL_AXIS_SCALE: f32 = 10.0;

static VOLUME_UP_PRESSED: AtomicBool = AtomicBool::new(false);
static VOLUME_DOWN_PRESSED: AtomicBool = AtomicBool::new(false);

static POINTER_CAPTURED: AtomicBool = AtomicBool::new(false);
static MOUSE_CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);
static MOUSE_LOOK_POINTER_ID: AtomicI32 = AtomicI32::new(-1);
static SAVED_POINTER_ICON: LazyLock<Mutex<Option<GlobalRef>>> = LazyLock::new(|| Mutex::new(None));

fn set_pointer_icon_hidden(env: &mut JNIEnv, hidden: bool) -> bool {
    if get_device_api_level(env.get_native_interface()) < 24 {
        return false;
    }

    let result = env.with_local_frame(16, |env| -> jni::errors::Result<()> {
        let activity = get_activity(unsafe { env.unsafe_clone() }).ok_or(jni::errors::Error::JavaException)?;
        let window = env.call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?.l()?;
        if window.is_null() {
            return Err(jni::errors::Error::NullPtr("Window"));
        }

        let decor_view = env.call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?.l()?;
        if decor_view.is_null() {
            return Err(jni::errors::Error::NullPtr("DecorView"));
        }

        if hidden {
            let prev_icon = env.call_method(&decor_view, "getPointerIcon", "()Landroid/view/PointerIcon;", &[])?.l()?;
            let prev_ref = if prev_icon.is_null() {
                None
            } else {
                Some(env.new_global_ref(prev_icon)?)
            };
            let mut saved = match SAVED_POINTER_ICON.lock() {
                Ok(guard) => guard,
                Err(poisoned) => {
                    warn!("[input_hook] SAVED_POINTER_ICON mutex poisoned, recovering");
                    poisoned.into_inner()
                }
            };
            *saved = prev_ref;

            let null_icon = env.call_static_method(
                "android/view/PointerIcon",
                "getSystemIcon",
                "(Landroid/content/Context;I)Landroid/view/PointerIcon;",
                &[JValue::from(&activity), JValue::Int(POINTER_ICON_TYPE_NULL)],
            )?.l()?;
            env.call_method(&decor_view, "setPointerIcon", "(Landroid/view/PointerIcon;)V", &[JValue::from(&null_icon)])?;
        } else {
            let saved = match SAVED_POINTER_ICON.lock() {
                Ok(mut guard) => guard.take(),
                Err(poisoned) => {
                    warn!("[input_hook] SAVED_POINTER_ICON mutex poisoned, recovering");
                    poisoned.into_inner().take()
                }
            };
            let null_obj = JObject::null();
            let restore_icon = match saved.as_ref() {
                Some(icon_ref) => JValue::from(icon_ref.as_obj()),
                None => JValue::from(&null_obj),
            };
            env.call_method(&decor_view, "setPointerIcon", "(Landroid/view/PointerIcon;)V", &[restore_icon])?;
        }

        Ok(())
    });

    match result {
        Ok(()) => true,
        Err(e) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
            error!("JNI PointerIcon error: {:?}", e);
            false
        }
    }
}

fn sync_mouse_cursor(env: &mut JNIEnv) {
    let want_hidden = free_camera::is_right_mouse_down();
    if MOUSE_CURSOR_HIDDEN.load(Ordering::Acquire) == want_hidden {
        return;
    }

    if set_pointer_icon_hidden(env, want_hidden) || !want_hidden {
        MOUSE_CURSOR_HIDDEN.store(want_hidden, Ordering::Release);
    }
}

fn end_mouse_look(env: &mut JNIEnv) {
    MOUSE_LOOK_POINTER_ID.store(-1, Ordering::Release);
    if free_camera::is_right_mouse_down() {
        free_camera::on_mouse_button(false);
    }
    sync_mouse_cursor(env);
}

const FREECAM_TOUCH_DRAG_SLOP_DP: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TouchRole {
    HoldControl,
    Egui,
    Camera,
}

#[derive(Clone, Copy)]
struct TrackedPointer {
    id: jint,
    role: TouchRole,
    start_x: f32,
    start_y: f32,
    last_x: f32,
    last_y: f32,
}

struct FreecamTouchTracker {
    pointers: Vec<TrackedPointer>,
    egui_pointer_id: Option<jint>,
    camera_dragging: bool,
    camera_pinching: bool,
    prev_pinch_dist: Option<f32>,
    unity_touch_active: bool,
}

impl FreecamTouchTracker {
    fn new() -> Self {
        Self {
            pointers: Vec::new(),
            egui_pointer_id: None,
            camera_dragging: false,
            camera_pinching: false,
            prev_pinch_dist: None,
            unity_touch_active: false,
        }
    }

    fn clear(&mut self) {
        self.pointers.clear();
        self.egui_pointer_id = None;
        self.camera_dragging = false;
        self.camera_pinching = false;
        self.prev_pinch_dist = None;
        self.unity_touch_active = false;
    }

    fn compute_hold_state(&self) -> free_camera::TouchHoldState {
        let mut hold = free_camera::TouchHoldState::default();
        for p in &self.pointers {
            if p.role == TouchRole::HoldControl {
                let (_, p_hold) = free_camera::eval_touch_hold_rect(p.last_x, p.last_y);
                hold.merge(p_hold);
            }
        }
        hold
    }
}

static FREECAM_TOUCH_TRACKER: LazyLock<Mutex<FreecamTouchTracker>> =
    LazyLock::new(|| Mutex::new(FreecamTouchTracker::new()));

fn clear_freecam_touch_tracker() {
    let had_active = {
        let mut tracker = FREECAM_TOUCH_TRACKER
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let active = !tracker.pointers.is_empty()
            || tracker.egui_pointer_id.is_some()
            || tracker.camera_dragging
            || tracker.camera_pinching
            || tracker.unity_touch_active;
        if active {
            tracker.clear();
        }
        active
    };
    if had_active {
        free_camera::set_touch_hold_state(free_camera::TouchHoldState::default());
    }
}

fn send_unity_cancel(
    env: &mut JNIEnv,
    obj: &JObject,
    input_event: &JObject,
    extra_param: jint,
) {
    let Ok(copied) = env.call_static_method(
        "android/view/MotionEvent",
        "obtain",
        "(Landroid/view/MotionEvent;)Landroid/view/MotionEvent;",
        &[input_event.into()],
    ) else {
        return;
    };
    let Ok(cancel_obj) = copied.l() else {
        return;
    };
    if cancel_obj.is_null() {
        return;
    }
    let _ = env.call_method(&cancel_obj, "setAction", "(I)V", &[ACTION_CANCEL.into()]);
    if let (Ok(obj_ref), Ok(cancel_ref)) = (env.new_local_ref(obj), env.new_local_ref(&cancel_obj)) {
        let _ = get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(
            unsafe { env.unsafe_clone() },
            obj_ref,
            cancel_ref,
            extra_param,
        );
    }
    let _ = env.call_method(&cancel_obj, "recycle", "()V", &[]);
}

fn handle_freecam_touch(
    mut env: JNIEnv,
    obj: JObject,
    input_event: JObject,
    extra_param: jint,
    action_masked: jint,
    pointer_index: jint,
) -> jboolean {
    let pointer_count = env
        .call_method(&input_event, "getPointerCount", "()I", &[])
        .ok()
        .and_then(|v| v.i().ok())
        .unwrap_or(0);
    if pointer_count <= 0 {
        return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
    }

    let ppp = {
        let Some(gui) = Gui::instance().map(|m| m.lock().unwrap_or_else(|e| e.into_inner())) else {
            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
        };
        get_ppp(unsafe { env.unsafe_clone() }, &gui)
    };
    if !ppp.is_finite() || ppp <= 0.0 {
        return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
    }

    let mut samples: Vec<(jint, f32, f32)> = Vec::with_capacity(pointer_count as usize);
    for idx in 0..pointer_count {
        let id = env
            .call_method(&input_event, "getPointerId", "(I)I", &[idx.into()])
            .ok()
            .and_then(|v| v.i().ok())
            .unwrap_or(idx);
        let px = env
            .call_method(&input_event, "getX", "(I)F", &[idx.into()])
            .ok()
            .and_then(|v| v.f().ok())
            .unwrap_or(0.0);
        let py = env
            .call_method(&input_event, "getY", "(I)F", &[idx.into()])
            .ok()
            .and_then(|v| v.f().ok())
            .unwrap_or(0.0);
        samples.push((id, px / ppp, py / ppp));
    }

    let active_idx = (pointer_index.max(0) as usize).min(samples.len() - 1);
    let (active_id, active_x, active_y) = samples[active_idx];

    let active_over_gui = if matches!(action_masked, ACTION_DOWN | ACTION_POINTER_DOWN) {
        if let Some(gui) = Gui::instance().map(|m| m.lock().unwrap_or_else(|e| e.into_inner())) {
            is_pos_over_gui(&gui.context, egui::pos2(active_x, active_y))
        } else {
            false
        }
    } else {
        false
    };
    let active_over_hold = if matches!(action_masked, ACTION_DOWN | ACTION_POINTER_DOWN) {
        free_camera::eval_touch_hold_rect(active_x, active_y).0
    } else {
        false
    };

    let mut egui_events: Vec<egui::Event> = Vec::new();
    let mut need_cancel_unity = false;
    let mut pass_to_unity = false;
    let mut hold_update: Option<free_camera::TouchHoldState> = None;
    let mut look_delta: Option<(f32, f32)> = None;
    let mut pinch_delta: Option<f32> = None;

    {
        let mut tracker = FREECAM_TOUCH_TRACKER
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        match action_masked {
            ACTION_DOWN => {
                tracker.clear();
                if active_over_hold {
                    tracker.pointers.push(TrackedPointer {
                        id: active_id,
                        role: TouchRole::HoldControl,
                        start_x: active_x,
                        start_y: active_y,
                        last_x: active_x,
                        last_y: active_y,
                    });
                    hold_update = Some(tracker.compute_hold_state());
                } else if active_over_gui {
                    tracker.pointers.push(TrackedPointer {
                        id: active_id,
                        role: TouchRole::Egui,
                        start_x: active_x,
                        start_y: active_y,
                        last_x: active_x,
                        last_y: active_y,
                    });
                    tracker.egui_pointer_id = Some(active_id);
                    let pos = egui::pos2(active_x, active_y);
                    egui_events.push(egui::Event::PointerMoved(pos));
                    egui_events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    });
                    hold_update = Some(free_camera::TouchHoldState::default());
                } else {
                    tracker.pointers.push(TrackedPointer {
                        id: active_id,
                        role: TouchRole::Camera,
                        start_x: active_x,
                        start_y: active_y,
                        last_x: active_x,
                        last_y: active_y,
                    });
                    tracker.unity_touch_active = true;
                    pass_to_unity = true;
                    hold_update = Some(free_camera::TouchHoldState::default());
                }
            }
            ACTION_POINTER_DOWN => {
                for &(id, lx, ly) in &samples {
                    if let Some(p) = tracker.pointers.iter_mut().find(|p| p.id == id) {
                        p.last_x = lx;
                        p.last_y = ly;
                    }
                }
                tracker.pointers.retain(|p| p.id != active_id);

                if active_over_hold {
                    tracker.pointers.push(TrackedPointer {
                        id: active_id,
                        role: TouchRole::HoldControl,
                        start_x: active_x,
                        start_y: active_y,
                        last_x: active_x,
                        last_y: active_y,
                    });
                    if tracker.unity_touch_active {
                        need_cancel_unity = true;
                        tracker.unity_touch_active = false;
                        tracker.camera_dragging = true;
                    }
                    hold_update = Some(tracker.compute_hold_state());
                } else if active_over_gui {
                    tracker.pointers.push(TrackedPointer {
                        id: active_id,
                        role: TouchRole::Egui,
                        start_x: active_x,
                        start_y: active_y,
                        last_x: active_x,
                        last_y: active_y,
                    });
                    if tracker.egui_pointer_id.is_none() {
                        tracker.egui_pointer_id = Some(active_id);
                        let pos = egui::pos2(active_x, active_y);
                        egui_events.push(egui::Event::PointerMoved(pos));
                        egui_events.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default(),
                        });
                    }
                    if tracker.unity_touch_active {
                        need_cancel_unity = true;
                        tracker.unity_touch_active = false;
                    }
                } else {
                    tracker.pointers.push(TrackedPointer {
                        id: active_id,
                        role: TouchRole::Camera,
                        start_x: active_x,
                        start_y: active_y,
                        last_x: active_x,
                        last_y: active_y,
                    });
                    let cam_pts: Vec<(f32, f32)> = tracker
                        .pointers
                        .iter()
                        .filter(|p| p.role == TouchRole::Camera)
                        .map(|p| (p.last_x, p.last_y))
                        .collect();
                    if cam_pts.len() >= 2 {
                        if tracker.unity_touch_active {
                            need_cancel_unity = true;
                            tracker.unity_touch_active = false;
                        }
                        tracker.camera_pinching = true;
                        tracker.camera_dragging = true;
                        let dx = cam_pts[0].0 - cam_pts[1].0;
                        let dy = cam_pts[0].1 - cam_pts[1].1;
                        tracker.prev_pinch_dist = Some((dx * dx + dy * dy).sqrt());
                    } else if tracker.pointers.len() > 1 {
                        tracker.camera_dragging = true;
                    }
                }
            }
            ACTION_MOVE => {
                let mut prev_cam_pos: Option<(jint, f32, f32)> = None;
                let mut had_hold = false;
                for p in &tracker.pointers {
                    if p.role == TouchRole::HoldControl {
                        had_hold = true;
                    } else if p.role == TouchRole::Camera && prev_cam_pos.is_none() {
                        prev_cam_pos = Some((p.id, p.last_x, p.last_y));
                    }
                }

                for &(id, lx, ly) in &samples {
                    if let Some(p) = tracker.pointers.iter_mut().find(|p| p.id == id) {
                        p.last_x = lx;
                        p.last_y = ly;
                    }
                    if tracker.egui_pointer_id == Some(id) {
                        egui_events.push(egui::Event::PointerMoved(egui::pos2(lx, ly)));
                    }
                }

                if had_hold {
                    hold_update = Some(tracker.compute_hold_state());
                }

                let cam_pts: Vec<TrackedPointer> = tracker
                    .pointers
                    .iter()
                    .copied()
                    .filter(|p| p.role == TouchRole::Camera)
                    .collect();

                if cam_pts.len() >= 2 {
                    if tracker.unity_touch_active {
                        need_cancel_unity = true;
                        tracker.unity_touch_active = false;
                    }
                    tracker.camera_pinching = true;
                    tracker.camera_dragging = true;
                    let dx = cam_pts[0].last_x - cam_pts[1].last_x;
                    let dy = cam_pts[0].last_y - cam_pts[1].last_y;
                    let dist = (dx * dx + dy * dy).sqrt();
                    if let Some(prev_dist) = tracker.prev_pinch_dist {
                        let delta = dist - prev_dist;
                        if delta.abs() > 0.05 {
                            pinch_delta = Some(delta);
                        }
                    }
                    tracker.prev_pinch_dist = Some(dist);
                } else if cam_pts.len() == 1 {
                    tracker.prev_pinch_dist = None;
                    let c = cam_pts[0];
                    let (prev_x, prev_y) = match prev_cam_pos {
                        Some((pid, px, py)) if pid == c.id => (px, py),
                        _ => (c.last_x, c.last_y),
                    };
                    if !tracker.camera_dragging {
                        let sdx = c.last_x - c.start_x;
                        let sdy = c.last_y - c.start_y;
                        if (sdx * sdx + sdy * sdy).sqrt() >= FREECAM_TOUCH_DRAG_SLOP_DP {
                            if tracker.unity_touch_active {
                                need_cancel_unity = true;
                                tracker.unity_touch_active = false;
                            }
                            tracker.camera_dragging = true;
                            look_delta = Some((c.last_x - prev_x, c.last_y - prev_y));
                        }
                    } else {
                        look_delta = Some((c.last_x - prev_x, c.last_y - prev_y));
                    }
                }

                if tracker.unity_touch_active {
                    pass_to_unity = true;
                }
            }
            ACTION_POINTER_UP => {
                for &(id, lx, ly) in &samples {
                    if let Some(p) = tracker.pointers.iter_mut().find(|p| p.id == id) {
                        p.last_x = lx;
                        p.last_y = ly;
                    }
                }
                let removed_role = tracker
                    .pointers
                    .iter()
                    .find(|p| p.id == active_id)
                    .map(|p| p.role);
                tracker.pointers.retain(|p| p.id != active_id);

                if removed_role == Some(TouchRole::HoldControl) {
                    hold_update = Some(tracker.compute_hold_state());
                } else if tracker.egui_pointer_id == Some(active_id) {
                    let pos = egui::pos2(active_x, active_y);
                    egui_events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    });
                    egui_events.push(egui::Event::PointerGone);
                    tracker.egui_pointer_id = None;
                } else if removed_role == Some(TouchRole::Camera) {
                    tracker.prev_pinch_dist = None;
                    let remaining_cam = tracker
                        .pointers
                        .iter()
                        .filter(|p| p.role == TouchRole::Camera)
                        .count();
                    if remaining_cam < 2 {
                        tracker.camera_pinching = false;
                    }
                    if remaining_cam >= 1 {
                        tracker.camera_dragging = true;
                    }
                }
            }
            ACTION_UP => {
                pass_to_unity = tracker.unity_touch_active
                    && !tracker.camera_dragging
                    && !tracker.camera_pinching;
                if tracker.egui_pointer_id.is_some() {
                    let pos = egui::pos2(active_x, active_y);
                    egui_events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    });
                    egui_events.push(egui::Event::PointerGone);
                }
                tracker.clear();
                hold_update = Some(free_camera::TouchHoldState::default());
            }
            ACTION_CANCEL => {
                pass_to_unity = tracker.unity_touch_active;
                if tracker.egui_pointer_id.is_some() {
                    let pos = egui::pos2(active_x, active_y);
                    egui_events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    });
                    egui_events.push(egui::Event::PointerGone);
                }
                tracker.clear();
                hold_update = Some(free_camera::TouchHoldState::default());
            }
            _ => {}
        }
    }

    if !egui_events.is_empty() {
        if let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap_or_else(|e| e.into_inner())) {
            gui.input.events.extend(egui_events);
        }
    }
    if let Some(hold) = hold_update {
        free_camera::set_touch_hold_state(hold);
    }
    if let Some((dx, dy)) = look_delta {
        free_camera::on_touch_look(dx, dy);
    }
    if let Some(delta_dp) = pinch_delta {
        free_camera::on_touch_pinch(delta_dp);
    }
    if need_cancel_unity {
        send_unity_cancel(&mut env, &obj, &input_event, extra_param);
    }

    if pass_to_unity {
        return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
    }

    JNI_TRUE
}

pub struct MultiTapState {
    pub count: AtomicUsize,
    pub last_tap_time: AtomicI64,
}

impl MultiTapState {
    pub const fn new() -> Self {
        Self {
            count: AtomicUsize::new(0),
            last_tap_time: AtomicI64::new(0),
        }
    }

    pub fn register_tap(&self, limit: usize, window_ms: i64) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;

        let last_time = self.last_tap_time.swap(now, Ordering::Relaxed); // Update time immediately and get old
        let delta = now - last_time;

        if delta > window_ms || last_time == 0 {
            self.count.store(1, Ordering::Relaxed);
            return limit == 1;
        }

        let current = self.count.fetch_add(1, Ordering::Relaxed) + 1;

        if current >= limit {
            self.count.store(0, Ordering::Relaxed);
            self.last_tap_time.store(0, Ordering::Relaxed);
            return true;
        }

        false
    }
}

const CORNER_TAP_LIMIT: usize = 3;
const RESET_GUI_CONSUMING_TAP_LIMIT: usize = 4;
const TAP_WINDOW_MS: i64 = 300;
const CORNER_ZONE_RATIO: f32 = 0.12; // 12% screen size

static CORNER_TAP_STATE: MultiTapState = MultiTapState::new();
static TOGGLE_GAME_UI_TAP_STATE: MultiTapState = MultiTapState::new();
static RESET_GUI_CONSUMING_STATE: MultiTapState = MultiTapState::new();
static SCREEN_WIDTH: AtomicI32 = AtomicI32::new(0);
static SCREEN_HEIGHT: AtomicI32 = AtomicI32::new(0);

fn is_gamepad_key_event(source: jint, key_code: jint) -> bool {
    (source & SOURCE_GAMEPAD) == SOURCE_GAMEPAD
        || (source & SOURCE_JOYSTICK) == SOURCE_JOYSTICK
        || (source & SOURCE_DPAD) == SOURCE_DPAD
        || matches!(
            key_code,
            keymap::KEYCODE_BUTTON_A
                | keymap::KEYCODE_BUTTON_B
                | keymap::KEYCODE_BUTTON_X
                | keymap::KEYCODE_BUTTON_Y
                | keymap::KEYCODE_BUTTON_L1
                | keymap::KEYCODE_BUTTON_R1
                | keymap::KEYCODE_BUTTON_L2
                | keymap::KEYCODE_BUTTON_R2
                | keymap::KEYCODE_BUTTON_START
                | keymap::KEYCODE_BUTTON_SELECT
        )
}

fn get_motion_axis(env: &mut JNIEnv, input_event: &JObject, axis: jint) -> f32 {
    env.call_method(input_event, "getAxisValue", "(I)F", &[axis.into()])
        .ok()
        .and_then(|v| v.f().ok())
        .unwrap_or(0.0)
}

type NativeInjectEventFn = extern "C" fn(env: JNIEnv, obj: JObject, input_event: JObject, extra_param: jint) -> jboolean;
extern "C" fn nativeInjectEvent(mut env: JNIEnv, obj: JObject, input_event: JObject, extra_param: jint) -> jboolean {
    let action = env.call_method(&input_event, "getAction", "()I", &[])
        .unwrap()
        .i()
        .unwrap();
    let action_masked = action & ACTION_MASK;
    let is_consuming = Gui::is_consuming_input_atomic();
    let free_camera_active = free_camera::is_game_input_capture_active();

    if MOUSE_CURSOR_HIDDEN.load(Ordering::Acquire) && !free_camera::is_right_mouse_down() {
        end_mouse_look(&mut env);
    }

    if !is_consuming && !free_camera_active && matches!(action_masked, ACTION_MOVE | ACTION_HOVER_MOVE) {
        return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
    }

    let key_event_class = env.find_class("android/view/KeyEvent").unwrap();
    if env.is_instance_of(&input_event, &key_event_class).unwrap() {
        let key_code = env.call_method(&input_event, "getKeyCode", "()I", &[])
            .unwrap()
            .i()
            .unwrap();
        let repeat_count = env.call_method(&input_event, "getRepeatCount", "()I", &[])
            .unwrap()
            .i()
            .unwrap();

        let pressed = action == ACTION_DOWN;
        let released = action == ACTION_UP;

        match key_code {
            keymap::KEYCODE_VOLUME_UP => {
                VOLUME_UP_PRESSED.store(pressed, Ordering::Relaxed);                
                if pressed && VOLUME_DOWN_PRESSED.load(Ordering::Relaxed) {
                    if let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) {
                        gui.toggle_menu();
                    }
                }
            }

            keymap::KEYCODE_VOLUME_DOWN => {
                VOLUME_DOWN_PRESSED.store(pressed, Ordering::Relaxed);

                if pressed && VOLUME_UP_PRESSED.load(Ordering::Relaxed) && repeat_count == 0 {
                    if let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) {
                        gui.toggle_menu();
                    }
                }
                
                if pressed && RESET_GUI_CONSUMING_STATE.register_tap(RESET_GUI_CONSUMING_TAP_LIMIT, TAP_WINDOW_MS) {
                    if let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) {
                        gui.set_consuming_input(false);
                    }
                    return JNI_TRUE;
                }
            }

            _ => {
                if gui::is_keybind_capture_active() {
                    if pressed && repeat_count == 0 {
                        let display = keymap::keycode_display_label(key_code);
                        gui::report_keybind_capture(key_code, display);
                        return JNI_TRUE;
                    }
                }

                let source = env.call_method(&input_event, "getSource", "()I", &[])
                    .unwrap()
                    .i()
                    .unwrap();
                if is_gamepad_key_event(source, key_code) {
                    if released {
                        free_camera::on_android_gamepad_key(key_code, false);
                    }
                    if free_camera_active && !Gui::is_gui_input_active_atomic() {
                        if pressed {
                            free_camera::on_android_gamepad_key(key_code, true);
                        }
                        return JNI_TRUE;
                    }
                }

                if !Gui::is_egui_typing_atomic() {
                    if pressed && key_code == Hachimi::instance().config.load().android.menu_open_key {
                        let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) else {
                            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
                        };
                        gui.toggle_menu();
                        return JNI_TRUE;
                    }

                    if Hachimi::instance().config.load().hide_ingame_ui_hotkey && pressed
                        && key_code == Hachimi::instance().config.load().android.hide_ingame_ui_hotkey_bind {
                        Thread::main_thread().schedule(Gui::toggle_game_ui);
                    }

                    if pressed && key_code == Hachimi::instance().config.load().android.race_stat_hud_toggle_key
                        && Hachimi::instance().config.load().race_stat_hud {
                        Thread::main_thread().schedule(gui::toggle_race_stat_hud);
                    }

                    if pressed && Hachimi::instance().config.load().race_stat_hud {
                        if let Some(i) = Hachimi::instance().config.load().race_stat_hud_clones.iter()
                            .position(|c| c.toggle_key == Some(key_code)) {
                            gui::toggle_race_stat_hud_clone(i);
                        }
                    }

                    if pressed && key_code == Hachimi::instance().config.load().android.race_playback_key
                        && Hachimi::instance().config.load().race_playback_key_enable {
                        Thread::main_thread().schedule(RaceManagerReplayBase::toggle_playback);
                    }

                    if pressed && repeat_count == 0 && gui::handle_shortcut_key(key_code) {
                        return JNI_TRUE;
                    }
                }

                if released {
                    free_camera::on_key(key_code, false, false);
                } else if pressed && free_camera_active && !Gui::is_gui_input_active_atomic() && !Gui::is_egui_typing_atomic() {
                    free_camera::on_key(key_code, true, repeat_count > 0);
                }
                if free_camera_active && !Gui::is_gui_input_active_atomic() && !Gui::is_egui_typing_atomic() && free_camera::is_key_bound(key_code) {
                    return JNI_TRUE;
                }

                if pressed && key_code == keymap::KEYCODE_BACK {
                    BACK_BUTTON_PRESSED.store(pressed, Ordering::Release);
                    if IS_IME_VISIBLE.load(Ordering::Acquire) {
                        return JNI_TRUE; 
                    }
                }

                if Gui::is_consuming_input_atomic() {
                    {
                        let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) else {
                            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
                        };

                        if let Some(key) = keymap::get_key(key_code) {
                            gui.input.events.push(egui::Event::Key {
                                key,
                                physical_key: None,
                                pressed,
                                repeat: false,
                                modifiers: Default::default()
                            });
                        }

                        if pressed {
                            let c = env.call_method(&input_event, "getUnicodeChar", "()I", &[])
                                .unwrap()
                                .i()
                                .unwrap();
                            if c != 0 {
                                if let Some(c) = char::from_u32(c as _) {
                                    gui.input.events.push(egui::Event::Text(c.to_string()));
                                }
                            }
                        }
                    }

                    if !Gui::wants_input_atomic() {
                        return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
                    }
                    return JNI_TRUE;
                }
            }
        }

        return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
    }

    let motion_event_class = env.find_class("android/view/MotionEvent").unwrap();
    if env.is_instance_of(&input_event, &motion_event_class).unwrap() {
        let source = env.call_method(&input_event, "getSource", "()I", &[])
            .unwrap()
            .i()
            .unwrap();
        if (source & SOURCE_JOYSTICK) == SOURCE_JOYSTICK && action_masked == ACTION_MOVE {
            if free_camera_active && !Gui::is_gui_input_active_atomic() {
                let left_x = get_motion_axis(&mut env, &input_event, AXIS_X);
                let left_y = -get_motion_axis(&mut env, &input_event, AXIS_Y);
                let right_x = get_motion_axis(&mut env, &input_event, AXIS_Z);
                let right_y = -get_motion_axis(&mut env, &input_event, AXIS_RZ);
                let left_trigger = get_motion_axis(&mut env, &input_event, AXIS_LTRIGGER)
                    .max(get_motion_axis(&mut env, &input_event, AXIS_BRAKE))
                    .clamp(0.0, 1.0);
                let right_trigger = get_motion_axis(&mut env, &input_event, AXIS_RTRIGGER)
                    .max(get_motion_axis(&mut env, &input_event, AXIS_GAS))
                    .clamp(0.0, 1.0);
                let hat_x = get_motion_axis(&mut env, &input_event, AXIS_HAT_X);
                let hat_y = get_motion_axis(&mut env, &input_event, AXIS_HAT_Y);
                free_camera::on_android_gamepad_motion(
                    left_x,
                    left_y,
                    right_x,
                    right_y,
                    left_trigger,
                    right_trigger,
                    hat_x,
                    hat_y,
                );
                return JNI_TRUE;
            }
            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
        }

        let pointer_index = (action & ACTION_POINTER_INDEX_MASK) >> ACTION_POINTER_INDEX_SHIFT;

        let real_x = env.call_method(&input_event, "getX", "()F", &[])
            .unwrap()
            .f()
            .unwrap();
        let real_y = env.call_method(&input_event, "getY", "()F", &[])
            .unwrap()
            .f()
            .unwrap();

        
        if action_masked == ACTION_DOWN {
            let mut current_w = SCREEN_WIDTH.load(Ordering::Relaxed);
            let mut current_h = SCREEN_HEIGHT.load(Ordering::Relaxed);

            let mut corner_zone_size = if current_w > 0 && current_h > 0 {
                (current_w.min(current_h) as f32) * CORNER_ZONE_RATIO
            } else {
                150.0
            };

            let out_of_bounds = real_x > current_w as f32 || real_y > current_h as f32;
            let is_bottom_left_rotation = current_h > current_w && real_x < corner_zone_size && real_y < (current_h as f32 * 0.6);
            let looks_wrong = is_bottom_left_rotation || (current_w > current_h && real_y < corner_zone_size && real_x < (current_w as f32 * 0.6));

            if current_h == 0 || out_of_bounds || looks_wrong {
                let (new_w, new_h) = get_screen_dimensions(unsafe { env.unsafe_clone() });
                SCREEN_WIDTH.store(new_w, Ordering::Relaxed);
                SCREEN_HEIGHT.store(new_h, Ordering::Relaxed);
                current_w = new_w;
                current_h = new_h;

                if current_w > 0 && current_h > 0 {
                    corner_zone_size = (current_w.min(current_h) as f32) * CORNER_ZONE_RATIO;
                }
            }

            // top left (toggle gui)
            if !Hachimi::instance().config.load().disable_gui {
                if real_x < corner_zone_size && real_y < corner_zone_size {
                    if CORNER_TAP_STATE.register_tap(CORNER_TAP_LIMIT, TAP_WINDOW_MS) {
                        let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) else {
                            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
                        };
                        gui.toggle_menu();
                        return JNI_TRUE;
                    }
                }
            }

            // top right (toggle in-game ui)
            if Hachimi::instance().config.load().hide_ingame_ui_hotkey {
                if real_x > (current_w as f32 - corner_zone_size) && real_y < corner_zone_size {
                    if TOGGLE_GAME_UI_TAP_STATE.register_tap(CORNER_TAP_LIMIT, TAP_WINDOW_MS) {
                        Thread::main_thread().schedule(Gui::toggle_game_ui);
                        return JNI_TRUE;
                    }
                }
            }
        }

        if free_camera_active && !Gui::is_gui_input_active_atomic() {
            let captured_mouse_id = MOUSE_LOOK_POINTER_ID.load(Ordering::Acquire);
            let mouse_idx = if captured_mouse_id >= 0 {
                env.call_method(&input_event, "findPointerIndex", "(I)I", &[captured_mouse_id.into()])
                    .ok()
                    .and_then(|v| v.i().ok())
                    .unwrap_or(-1)
            } else {
                pointer_index
            };
            let tool_type = if mouse_idx >= 0 {
                env.call_method(&input_event, "getToolType", "(I)I", &[mouse_idx.into()])
                    .ok()
                    .and_then(|v| v.i().ok())
                    .unwrap_or(0)
            } else {
                0
            };

            if captured_mouse_id >= 0 && mouse_idx < 0 {
                end_mouse_look(&mut env);
            } else if tool_type == TOOL_TYPE_MOUSE {
                clear_freecam_touch_tracker();
                let mouse_x = env.call_method(&input_event, "getX", "(I)F", &[mouse_idx.into()])
                    .ok()
                    .and_then(|v| v.f().ok())
                    .unwrap_or(real_x);
                let mouse_y = env.call_method(&input_event, "getY", "(I)F", &[mouse_idx.into()])
                    .ok()
                    .and_then(|v| v.f().ok())
                    .unwrap_or(real_y);
                let over_gui = if is_consuming {
                    if let Some(gui) = Gui::instance().map(|m| match m.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => {
                            warn!("[input_hook] Gui mutex poisoned, recovering");
                            poisoned.into_inner()
                        }
                    }) {
                        let ppp = get_ppp(unsafe { env.unsafe_clone() }, &gui);
                        let pos = egui::Pos2 { x: mouse_x / ppp, y: mouse_y / ppp };
                        is_pos_over_gui(&gui.context, pos)
                    } else {
                        false
                    }
                } else {
                    false
                };

                if action_masked == ACTION_SCROLL && !over_gui {
                    let vscroll = get_motion_axis(&mut env, &input_event, AXIS_VSCROLL);
                    if vscroll != 0.0 {
                        free_camera::on_mouse_wheel(if vscroll > 0.0 { 1 } else { -1 });
                        return JNI_TRUE;
                    }
                } else if action_masked == ACTION_CANCEL {
                    if free_camera::is_right_mouse_down() {
                        end_mouse_look(&mut env);
                        return JNI_TRUE;
                    }
                } else if matches!(
                    action_masked,
                    ACTION_DOWN
                        | ACTION_POINTER_DOWN
                        | ACTION_MOVE
                        | ACTION_POINTER_UP
                        | ACTION_UP
                        | ACTION_HOVER_MOVE
                        | ACTION_BUTTON_PRESS
                        | ACTION_BUTTON_RELEASE
                ) {
                    let button_state = env.call_method(&input_event, "getButtonState", "()I", &[])
                        .ok()
                        .and_then(|v| v.i().ok())
                        .unwrap_or(0);
                    let pointer_released = action_masked == ACTION_UP || (action_masked == ACTION_POINTER_UP && pointer_index == mouse_idx);
                    let right_down = (button_state & BUTTON_SECONDARY) != 0 && !pointer_released;
                    let mouse_look_allowed = free_camera::is_mouse_look_allowed();
                    if right_down && mouse_look_allowed && (!over_gui || free_camera::is_right_mouse_down()) {
                        if !free_camera::is_right_mouse_down() {
                            let mouse_id = env.call_method(&input_event, "getPointerId", "(I)I", &[mouse_idx.into()])
                                .ok()
                                .and_then(|v| v.i().ok())
                                .unwrap_or(-1);
                            MOUSE_LOOK_POINTER_ID.store(mouse_id, Ordering::Release);
                            free_camera::on_mouse_button(true);
                        }
                        sync_mouse_cursor(&mut env);
                        free_camera::on_mouse_move(mouse_x as i32, mouse_y as i32);
                        return JNI_TRUE;
                    } else if free_camera::is_right_mouse_down() && (!right_down || !mouse_look_allowed) {
                        end_mouse_look(&mut env);
                        if matches!(action_masked, ACTION_UP | ACTION_POINTER_UP | ACTION_BUTTON_RELEASE | ACTION_CANCEL) {
                            return JNI_TRUE;
                        }
                    }
                }
            } else if free_camera::is_android_touch_controls_enabled()
                && matches!(
                    action_masked,
                    ACTION_DOWN
                        | ACTION_POINTER_DOWN
                        | ACTION_MOVE
                        | ACTION_POINTER_UP
                        | ACTION_UP
                        | ACTION_CANCEL
                )
            {
                return handle_freecam_touch(
                    env,
                    obj,
                    input_event,
                    extra_param,
                    action_masked,
                    pointer_index,
                );
            } else {
                clear_freecam_touch_tracker();
            }
        } else {
            clear_freecam_touch_tracker();
            end_mouse_look(&mut env);
        }

        if !is_consuming {
            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
        }

        if pointer_index != 0 {
            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
        }

        let capture;

        {
            let Some(mut gui) = Gui::instance().map(|m| m.lock().unwrap()) else {
                return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
            };

            let ppp = get_ppp(unsafe { env.unsafe_clone() }, &gui);
            let pos = egui::Pos2 { x: real_x / ppp, y: real_y / ppp };

            match action_masked {
                ACTION_DOWN | ACTION_POINTER_DOWN | ACTION_SCROLL => {
                    capture = is_pos_over_gui(&gui.context, pos);
                    POINTER_CAPTURED.store(capture, Ordering::Release);
                }
                ACTION_MOVE | ACTION_HOVER_MOVE => {
                    capture = POINTER_CAPTURED.load(Ordering::Acquire);
                }
                ACTION_UP | ACTION_POINTER_UP => {
                    capture = POINTER_CAPTURED.load(Ordering::Acquire);
                    POINTER_CAPTURED.store(false, Ordering::Release);
                }
                _ => return JNI_TRUE
            }

            if action_masked == ACTION_SCROLL {
                let x = env.call_method(&input_event, "getAxisValue", "(I)F", &[AXIS_HSCROLL.into()])
                    .unwrap()
                    .f()
                    .unwrap();
                let y = env.call_method(&input_event, "getAxisValue", "(I)F", &[AXIS_VSCROLL.into()])
                    .unwrap()
                    .f()
                    .unwrap();
                gui.input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(x, y) * SCROLL_AXIS_SCALE,
                    modifiers: egui::Modifiers::default(),
                });
            }
            else {
                // borrowing egui's touch phase enum
                let phase = match action_masked {
                    ACTION_DOWN | ACTION_POINTER_DOWN => egui::TouchPhase::Start,
                    ACTION_MOVE | ACTION_HOVER_MOVE => egui::TouchPhase::Move,
                    ACTION_UP | ACTION_POINTER_UP => egui::TouchPhase::End,
                    _ => return JNI_TRUE
                };

                // dumb and simple, no multi touch
                let tool_type = env.call_method(&input_event, "getToolType", "(I)I", &[0.into()])
                    .unwrap()
                    .i()
                    .unwrap();

                match phase {
                    egui::TouchPhase::Start => {
                        gui.input.events.push(egui::Event::PointerMoved(pos));
                        gui.input.events.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default()
                        });
                    },
                    egui::TouchPhase::Move => {
                        gui.input.events.push(egui::Event::PointerMoved(pos));
                    },
                    egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                        gui.input.events.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Default::default()
                        });
                        if tool_type != TOOL_TYPE_MOUSE {
                            gui.input.events.push(egui::Event::PointerGone);
                        }
                    }
                }
            }
        }

        if !capture {
            return get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param);
        }

        return JNI_TRUE;
    }

    get_orig_fn!(nativeInjectEvent, NativeInjectEventFn)(env, obj, input_event, extra_param)
}

fn get_ppp(mut env: JNIEnv, gui: &Gui) -> f32 {
    // SAFETY: view doesn't live past the lifetime of this function
    let Some(view) = get_view(unsafe { env.unsafe_clone() }) else {
        return gui.context.pixels_per_point();
    };
    let view_width = env.call_method(&view, "getWidth", "()I", &[]).unwrap().i().unwrap();
    let view_height = env.call_method(&view, "getHeight", "()I", &[]).unwrap().i().unwrap();
    let view_main_axis_size = if view_width < view_height { view_width } else { view_height };

    gui.context.zoom_factor() * (view_main_axis_size as f32 / gui.prev_main_axis_size as f32)
}

fn is_pos_over_gui(context: &egui::Context, pos: egui::Pos2) -> bool {
    match context.layer_id_at(pos) {
        Some(layer) if layer.order != egui::Order::Background => true,
        Some(_) => context.viewport(|vp| !vp.prev_pass.unused_rect.contains(pos)),
        None => false,
    }
}

fn get_view(mut env: JNIEnv<'_>) -> Option<JObject<'_>> {
    let activity = get_activity(unsafe { env.unsafe_clone() })?;
    let jni_window = env
        .call_method(activity, "getWindow", "()Landroid/view/Window;", &[])
        .ok()?
        .l()
        .ok()?;

    env.call_method(jni_window, "getDecorView", "()Landroid/view/View;", &[])
        .ok()?
        .l()
        .ok()
}

pub static mut NATIVE_INJECT_EVENT_ADDR: usize = 0;

fn init_internal() -> Result<(), Error> {
    let native_inject_event_addr = unsafe { NATIVE_INJECT_EVENT_ADDR };
    if native_inject_event_addr != 0 {
        info!("Hooking nativeInjectEvent");
        Hachimi::instance().interceptor.hook(unsafe { NATIVE_INJECT_EVENT_ADDR }, nativeInjectEvent as usize)?;
    }
    else {
        error!("native_inject_event_addr is null");
    }

    Ok(())
}

pub fn init() {
    init_internal().unwrap_or_else(|e| {
        error!("Init failed: {}", e);
    });
}
