use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ptr::null_mut,
    sync::{Mutex, atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering}},
    time::Instant,
};

use once_cell::sync::Lazy;
use rust_i18n::t;
use serde::{Deserialize, Serialize};

#[cfg(target_os = "android")]
use crate::{
    android::sensor::{self, SensorAvailability, SensorKind},
    core::gui::Gui,
    il2cpp::hook::UnityEngine_CoreModule::Screen,
};
#[cfg(target_os = "windows")]
use crate::windows::wnd_hook;
use crate::{
    core::{gui::RawKeybind, Hachimi},
    il2cpp::{
        ext::Il2CppStringExt,
        hook::{
            UnityEngine_CoreModule::{Component, GameObject, Object, Transform},
            Unity_InputSystem::Gamepad::{
                GamepadAxes, GamepadButton, GamepadSnapshot, current_gamepad_state,
                DPAD_UP, DPAD_DOWN, DPAD_LEFT, DPAD_RIGHT,
                LEFT_SHOULDER, RIGHT_SHOULDER,
                BUTTON_SOUTH, BUTTON_EAST, BUTTON_WEST, BUTTON_NORTH,
            },
            umamusume::{
                HorseRaceInfo,
                ModelController,
                RaceHorseManagerBase,
                RaceResultScene,
                RaceViewBase,
                SceneManager
            }
        },
        symbols::IEnumerable,
        types::*,
    }
};

const LOOK_RADIUS: f32 = 5.0;
const OVERLAY_FADE_IN: f32 = 0.18;
const OVERLAY_HOLD: f32 = 1.6;
const OVERLAY_FADE_OUT: f32 = 0.35;

pub const LIVE_POSITION_CHOICES: &[(&str, i32)] = &[
    ("Place01", 0x1),
    ("Place02", 0x2),
    ("Place03", 0x4),
    ("Place04", 0x8),
    ("Place05", 0x10),
    ("Place06", 0x20),
    ("Place07", 0x40),
    ("Place08", 0x80),
    ("Place09", 0x100),
    ("Place10", 0x200),
    ("Place11", 0x400),
    ("Place12", 0x800),
    ("Place13", 0x1000),
    ("Place14", 0x2000),
    ("Place15", 0x4000),
    ("Place16", 0x8000),
    ("Place17", 0x10000),
    ("Place18", 0x20000),
    ("Place19", 0x40000),
    ("Place20", 0x80000),
    ("Center", 0x1),
    ("Left", 0x2),
    ("Right", 0x4),
    ("Side", 0x6),
    ("Back", 0xffff8),
    ("Other", 0xffffe),
    ("All", 0xfffff),
];

pub const LIVE_PART_CHOICES: &[(&str, i32)] = &[
    ("Face", 0x0),
    ("Waist", 0x1),
    ("LeftHandWrist", 0x2),
    ("RightHandAttach", 0x3),
    ("Chest", 0x4),
    ("Foot", 0x5),
    ("InitFaceHeight", 0x6),
    ("InitWaistHeight", 0x7),
    ("InitChestHeight", 0x8),
    ("RightHandWrist", 0x9),
    ("LeftHandAttach", 0xa),
    ("ConstFaceHeight", 0xb),
    ("ConstChestHeight", 0xc),
    ("ConstWaistHeight", 0xd),
    ("ConstFootHeight", 0xe),
    ("Position", 0xf),
    ("PositionWithoutOffset", 0x10),
    ("InitialHeightFace", 0x11),
    ("InitialHeightChest", 0x12),
    ("InitialHeightWaist", 0x13),
    ("StartFrameFace", 0x14),
    ("Max", 0x15),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum FreeCameraMode {
    Free,
    FirstPerson,
    SelfieStick,
}

impl Default for FreeCameraMode {
    fn default() -> Self {
        Self::Free
    }
}

#[cfg(target_os = "android")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum FreeCameraLookaroundMode {
    #[default]
    Default,
    Gyroscope,
    Accelerometer,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(default)]
pub struct Vec3Config {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3Config {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

impl Default for Vec3Config {
    fn default() -> Self {
        Self::new(0.0, 0.0, 0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct FreeCameraKeybinds {
    pub move_forward: RawKeybind,
    pub move_back: RawKeybind,
    pub move_left: RawKeybind,
    pub move_right: RawKeybind,
    pub move_down: RawKeybind,
    pub move_up: RawKeybind,
    pub look_up: RawKeybind,
    pub look_down: RawKeybind,
    pub look_left: RawKeybind,
    pub look_right: RawKeybind,
    pub fov_increase: RawKeybind,
    pub fov_decrease: RawKeybind,
    pub follow_offset_up: RawKeybind,
    pub follow_offset_down: RawKeybind,
    pub follow_offset_left: RawKeybind,
    pub follow_offset_right: RawKeybind,
    pub target_previous: RawKeybind,
    pub target_next: RawKeybind,
    pub part_previous: RawKeybind,
    pub part_next: RawKeybind,
    pub reset: RawKeybind,
    pub cycle_mode: RawKeybind,
    pub reverse: RawKeybind,
}

impl Default for FreeCameraKeybinds {
    fn default() -> Self {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::UI::Input::KeyboardAndMouse::*;
            Self {
                move_forward: VK_W.0,
                move_back: VK_S.0,
                move_left: VK_A.0,
                move_right: VK_D.0,
                move_down: VK_LCONTROL.0,
                move_up: VK_SPACE.0,
                look_up: VK_UP.0,
                look_down: VK_DOWN.0,
                look_left: VK_LEFT.0,
                look_right: VK_RIGHT.0,
                fov_increase: VK_Q.0,
                fov_decrease: VK_E.0,
                follow_offset_up: VK_I.0,
                follow_offset_down: VK_K.0,
                follow_offset_left: VK_J.0,
                follow_offset_right: VK_L.0,
                target_previous: VK_OEM_4.0,
                target_next: VK_OEM_6.0,
                part_previous: VK_OEM_1.0,
                part_next: VK_OEM_7.0,
                reset: VK_R.0,
                cycle_mode: VK_F.0,
                reverse: VK_V.0,
            }
        }
        #[cfg(target_os = "android")]
        {
            use crate::android::gui_impl::keymap::*;
            Self {
                move_forward: KEYCODE_W,
                move_back: KEYCODE_S,
                move_left: KEYCODE_A,
                move_right: KEYCODE_D,
                move_down: KEYCODE_CTRL_LEFT,
                move_up: KEYCODE_SPACE,
                look_up: KEYCODE_DPAD_UP,
                look_down: KEYCODE_DPAD_DOWN,
                look_left: KEYCODE_DPAD_LEFT,
                look_right: KEYCODE_DPAD_RIGHT,
                fov_increase: KEYCODE_Q,
                fov_decrease: KEYCODE_E,
                follow_offset_up: KEYCODE_I,
                follow_offset_down: KEYCODE_K,
                follow_offset_left: KEYCODE_J,
                follow_offset_right: KEYCODE_L,
                target_previous: KEYCODE_LEFT_BRACKET,
                target_next: KEYCODE_RIGHT_BRACKET,
                part_previous: KEYCODE_SEMICOLON,
                part_next: KEYCODE_APOSTROPHE,
                reset: KEYCODE_R,
                cycle_mode: KEYCODE_F,
                reverse: KEYCODE_V,
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct FreeCameraConfig {
    pub enabled: bool,
    pub remove_camera_effects: bool,
    pub live_remove_screen_effects: bool,
    pub live_disable_character_teleport: bool,
    pub live_force_all_characters_visible: bool,
    pub show_overlay: bool,
    #[cfg(target_os = "android")]
    pub android_touch_controls: bool,
    #[cfg(target_os = "android")]
    pub touch_sensitivity: f32,
    #[cfg(target_os = "android")]
    pub lookaround_mode: FreeCameraLookaroundMode,
    #[cfg(target_os = "android")]
    pub gyro_sensitivity: f32,
    #[cfg(target_os = "android")]
    pub gyro_deadzone: f32,
    #[cfg(target_os = "android")]
    pub accelero_sensitivity: f32,
    #[cfg(target_os = "android")]
    pub accelero_deadzone: f32,
    pub reset_on_race_end: bool,
    pub selfie_use_head_transform: bool,
    pub live_selfie_horizontal_stabilization: f32,
    pub live_selfie_vertical_stabilization: f32,
    pub mode: FreeCameraMode,
    pub live_move_step: f32,
    pub race_move_step: f32,
    pub look_step: f32,
    pub mouse_speed: f32,
    pub live_fov: f32,
    pub race_fov: f32,
    pub live_target_position_index: i32,
    pub live_target_part_index: i32,
    pub live_follow_offset: Vec3Config,
    pub live_follow_lookat_offset: Vec3Config,
    pub live_follow_smooth: bool,
    pub live_follow_smooth_lookat_step: f32,
    pub live_follow_smooth_pos_step: f32,
    pub live_first_person_offset: Vec3Config,
    pub race_target_index: i32,
    pub race_follow_offset: Vec3Config,
    pub race_follow_distance: f32,
    pub race_first_person_lookat_offset: Vec3Config,
    pub gamepad_deadzone: f32,
    pub gamepad_move_speed: f32,
    pub gamepad_look_speed: f32,
    pub keybinds: FreeCameraKeybinds,
}

impl Default for FreeCameraConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            remove_camera_effects: true,
            live_remove_screen_effects: false,
            live_disable_character_teleport: false,
            live_force_all_characters_visible: false,
            show_overlay: true,
            #[cfg(target_os = "android")]
            android_touch_controls: false,
            #[cfg(target_os = "android")]
            touch_sensitivity: 10.0,
            #[cfg(target_os = "android")]
            lookaround_mode: FreeCameraLookaroundMode::Default,
            #[cfg(target_os = "android")]
            gyro_sensitivity: 10.0,
            #[cfg(target_os = "android")]
            gyro_deadzone: 0.015,
            #[cfg(target_os = "android")]
            accelero_sensitivity: 10.0,
            #[cfg(target_os = "android")]
            accelero_deadzone: 0.08,
            reset_on_race_end: false,
            selfie_use_head_transform: false,
            live_selfie_horizontal_stabilization: 0.0,
            live_selfie_vertical_stabilization: 0.0,
            mode: FreeCameraMode::Free,
            live_move_step: 0.2,
            race_move_step: 0.25,
            look_step: 1.0,
            mouse_speed: 10.0,
            live_fov: 60.0,
            race_fov: 60.0,
            live_target_position_index: 0,
            live_target_part_index: 0,
            live_follow_offset: Vec3Config::new(0.0, 0.0, -2.0),
            live_follow_lookat_offset: Vec3Config::default(),
            live_follow_smooth: false,
            live_follow_smooth_lookat_step: 0.35,
            live_follow_smooth_pos_step: 0.25,
            live_first_person_offset: Vec3Config::new(0.0, 0.075, 0.015),
            race_target_index: -1,
            race_follow_offset: Vec3Config::new(0.0, 2.5, -8.0),
            race_follow_distance: 0.0,
            race_first_person_lookat_offset: Vec3Config::default(),
            gamepad_deadzone: 0.18,
            gamepad_move_speed: 1.0,
            gamepad_look_speed: 1.0,
            keybinds: FreeCameraKeybinds::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraScene {
    #[default]
    None,
    Live,
    Race,
}

#[derive(Clone, Copy, Debug, Default)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

impl Vec3 {
    const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    fn from_config(value: Vec3Config) -> Self {
        Self::new(value.x, value.y, value.z)
    }

    fn len(self) -> f32 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }

    fn normalized(self) -> Self {
        let len = self.len();
        if len <= f32::EPSILON {
            Self::default()
        }
        else {
            self * (1.0 / len)
        }
    }

    fn lerp(self, target: Self, amount: f32) -> Self {
        self + (target - self) * amount
    }

    fn to_vector3(self) -> Vector3_t {
        Vector3_t { x: self.x, y: self.y, z: self.z }
    }
}

impl From<Vector3_t> for Vec3 {
    fn from(value: Vector3_t) -> Self {
        Self::new(value.x, value.y, value.z)
    }
}

impl std::ops::Add for Vec3 {
    type Output = Vec3;

    fn add(self, rhs: Self) -> Self::Output {
        Vec3::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl std::ops::Sub for Vec3 {
    type Output = Vec3;

    fn sub(self, rhs: Self) -> Self::Output {
        Vec3::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl std::ops::Mul<f32> for Vec3 {
    type Output = Vec3;

    fn mul(self, rhs: f32) -> Self::Output {
        Vec3::new(self.x * rhs, self.y * rhs, self.z * rhs)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Quat {
    w: f32,
    x: f32,
    y: f32,
    z: f32,
}

impl Quat {
    fn from_quaternion(value: Quaternion_t) -> Self {
        Self {
            w: value.w,
            x: value.x,
            y: value.y,
            z: value.z,
        }
    }

    fn to_quaternion(self) -> Quaternion_t {
        Quaternion_t {
            w: self.w,
            x: self.x,
            y: self.y,
            z: self.z,
        }
    }

    fn conjugate(self) -> Self {
        Self { w: self.w, x: -self.x, y: -self.y, z: -self.z }
    }

    fn dot(self, rhs: Self) -> f32 {
        self.w * rhs.w + self.x * rhs.x + self.y * rhs.y + self.z * rhs.z
    }

    fn normalized(self) -> Self {
        let len = (self.dot(self)).sqrt();
        if len <= f32::EPSILON {
            return Self { w: 1.0, x: 0.0, y: 0.0, z: 0.0 };
        }
        Self {
            w: self.w / len,
            x: self.x / len,
            y: self.y / len,
            z: self.z / len,
        }
    }

    fn rotate_axis(self, angle_degrees: f32, axis: Vec3) -> Self {
        let angle = angle_degrees.to_radians() * 0.5;
        let axis = axis.normalized();
        let q = Quat {
            w: angle.cos(),
            x: axis.x * angle.sin(),
            y: axis.y * angle.sin(),
            z: axis.z * angle.sin(),
        };
        (self * q).normalized()
    }

    fn rotate_vec(self, vec: Vec3) -> Vec3 {
        let p = Quat { w: 0.0, x: vec.x, y: vec.y, z: vec.z };
        let out = self * p * self.conjugate();
        Vec3::new(out.x, out.y, out.z)
    }

    fn slerp(self, rhs: Self, t: f32) -> Self {
        let mut other = rhs;
        let mut dot = self.dot(other);
        if dot < 0.0 {
            dot = -dot;
            other = Quat {
                w: -other.w,
                x: -other.x,
                y: -other.y,
                z: -other.z,
            };
        }

        if dot > 0.95 {
            return Quat {
                w: self.w + t * (other.w - self.w),
                x: self.x + t * (other.x - self.x),
                y: self.y + t * (other.y - self.y),
                z: self.z + t * (other.z - self.z),
            }.normalized();
        }

        let angle = dot.clamp(-1.0, 1.0).acos();
        let sin_angle = angle.sin();
        if sin_angle.abs() <= f32::EPSILON {
            return self;
        }
        let sin_a = ((1.0 - t) * angle).sin() / sin_angle;
        let sin_b = (t * angle).sin() / sin_angle;
        Quat {
            w: self.w * sin_a + other.w * sin_b,
            x: self.x * sin_a + other.x * sin_b,
            y: self.y * sin_a + other.y * sin_b,
            z: self.z * sin_a + other.z * sin_b,
        }.normalized()
    }
}

impl std::ops::Mul for Quat {
    type Output = Quat;

    fn mul(self, rhs: Self) -> Self::Output {
        Quat {
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct KeyState {
    forward: bool,
    back: bool,
    left: bool,
    right: bool,
    down: bool,
    up: bool,
    look_up: bool,
    look_down: bool,
    look_left: bool,
    look_right: bool,
    fov_increase: bool,
    fov_decrease: bool,
    follow_offset_up: bool,
    follow_offset_down: bool,
    follow_offset_left: bool,
    follow_offset_right: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct GamepadState {
    axes: GamepadAxes,
    lb: bool,
    rb: bool,
    last_buttons: u16,
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, Default)]
struct AndroidGamepadInput {
    seen: bool,
    axes: GamepadAxes,
    key_buttons: u16,
    hat_buttons: u16,
    digital_lt: bool,
    digital_rt: bool,
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchHoldState {
    pub forward: bool,
    pub back: bool,
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
}

#[cfg(target_os = "android")]
impl TouchHoldState {
    pub fn merge(&mut self, other: Self) {
        self.forward |= other.forward;
        self.back |= other.back;
        self.left |= other.left;
        self.right |= other.right;
        self.up |= other.up;
        self.down |= other.down;
    }
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, Default)]
pub struct TouchRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

#[cfg(target_os = "android")]
impl TouchRect {
    pub const fn new(min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Self {
        Self { min_x, min_y, max_x, max_y }
    }

    pub fn contains_padded(&self, x: f32, y: f32, pad: f32) -> bool {
        x >= self.min_x - pad
            && x <= self.max_x + pad
            && y >= self.min_y - pad
            && y <= self.max_y + pad
    }
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, Default)]
pub struct TouchControlRects {
    pub visible: bool,
    pub dpad_bounds: Option<TouchRect>,
    pub forward: Option<TouchRect>,
    pub back: Option<TouchRect>,
    pub left: Option<TouchRect>,
    pub right: Option<TouchRect>,
    pub up: Option<TouchRect>,
    pub down: Option<TouchRect>,
}

#[cfg(target_os = "android")]
impl TouchControlRects {
    pub fn eval_hold(&self, x: f32, y: f32) -> (bool, TouchHoldState) {
        if !self.visible {
            return (false, TouchHoldState::default());
        }
        let pad = 4.0;
        let mut hold = TouchHoldState::default();
        let mut hit = false;

        if let Some(r) = self.forward {
            if r.contains_padded(x, y, pad) {
                hold.forward = true;
                hit = true;
            }
        }
        if let Some(r) = self.back {
            if r.contains_padded(x, y, pad) {
                hold.back = true;
                hit = true;
            }
        }
        if let Some(r) = self.left {
            if r.contains_padded(x, y, pad) {
                hold.left = true;
                hit = true;
            }
        }
        if let Some(r) = self.right {
            if r.contains_padded(x, y, pad) {
                hold.right = true;
                hit = true;
            }
        }
        if let Some(r) = self.up {
            if r.contains_padded(x, y, pad) {
                hold.up = true;
                hit = true;
            }
        }
        if let Some(r) = self.down {
            if r.contains_padded(x, y, pad) {
                hold.down = true;
                hit = true;
            }
        }

        if !hit {
            if let (Some(bounds), Some(fwd), Some(bck), Some(lft), Some(rgt)) =
                (self.dpad_bounds, self.forward, self.back, self.left, self.right)
            {
                if bounds.contains_padded(x, y, pad) {
                    let top_zone = y < fwd.max_y;
                    let bot_zone = y > bck.min_y;
                    let left_zone = x < lft.max_x;
                    let right_zone = x > rgt.min_x;
                    if top_zone && left_zone {
                        hold.forward = true;
                        hold.left = true;
                        hit = true;
                    } else if top_zone && right_zone {
                        hold.forward = true;
                        hold.right = true;
                        hit = true;
                    } else if bot_zone && left_zone {
                        hold.back = true;
                        hold.left = true;
                        hit = true;
                    } else if bot_zone && right_zone {
                        hold.back = true;
                        hold.right = true;
                        hit = true;
                    }
                }
            }
        }

        (hit, hold)
    }
}

#[derive(Debug)]
struct FreeCameraState {
    scene: CameraScene,
    mode: FreeCameraMode,
    camera_pos: Vec3,
    camera_look_at: Vec3,
    camera_rotation: Option<Quat>,
    free_camera_pos: Vec3,
    yaw: f32,
    pitch: f32,
    live_fov: f32,
    race_fov: f32,
    live_target_position_index: i32,
    live_target_part_index: i32,
    live_follow_offset: Vec3,
    live_follow_lookat_offset: Vec3,
    live_first_person_offset: Vec3,
    live_follow_target: Option<Vec3>,
    live_follow_position_target: Option<Vec3>,
    live_follow_precise_target: bool,
    live_follow_timeline_updated: bool,
    live_head_part_target: Option<Vec3>,
    live_selfie_camera_offset: Option<Vec3>,
    live_selfie_look_offset: Option<Vec3>,
    live_selfie_head_pos: Option<Vec3>,
    live_selfie_head_forward: Option<Vec3>,
    live_selfie_last_head_pos: Option<Vec3>,
    live_selfie_stabilized_target: Option<Vec3>,
    race_target_index: i32,
    race_follow_offset: Vec3,
    race_follow_distance: f32,
    race_selfie_lookat_offset: Vec3,
    race_first_person_lookat_offset: Vec3,
    race_target_last: Vec3,
    race_target: Vec3,
    race_target_rot: Quat,
    race_target_seen: bool,
    race_was_running: bool,
    key_state: KeyState,
    gamepad: GamepadState,
    #[cfg(target_os = "android")]
    android_gamepad: AndroidGamepadInput,
    #[cfg(target_os = "android")]
    touch_hold: TouchHoldState,
    #[cfg(target_os = "android")]
    sensor_reset_baseline: bool,
    right_mouse_down: bool,
    last_mouse_pos: Option<(i32, i32)>,
    last_tick: Instant,
    last_enabled: bool,
    last_config_mode: FreeCameraMode,
    last_overlay_mode: FreeCameraMode,
}

struct OverlayMessage {
    content: String,
    created_at: Instant,
}

impl FreeCameraState {
    fn new() -> Self {
        let config = FreeCameraConfig::default();
        let mut state = Self {
            scene: CameraScene::None,
            mode: config.mode,
            camera_pos: Vec3::default(),
            camera_look_at: Vec3::default(),
            camera_rotation: None,
            free_camera_pos: Vec3::default(),
            yaw: 0.0,
            pitch: 0.0,
            live_fov: config.live_fov,
            race_fov: config.race_fov,
            live_target_position_index: 0,
            live_target_part_index: 0,
            live_follow_offset: Vec3::default(),
            live_follow_lookat_offset: Vec3::default(),
            live_first_person_offset: Vec3::default(),
            live_follow_target: None,
            live_follow_position_target: None,
            live_follow_precise_target: false,
            live_follow_timeline_updated: false,
            live_head_part_target: None,
            live_selfie_camera_offset: None,
            live_selfie_look_offset: None,
            live_selfie_head_pos: None,
            live_selfie_head_forward: None,
            live_selfie_last_head_pos: None,
            live_selfie_stabilized_target: None,
            race_target_index: -1,
            race_follow_offset: Vec3::default(),
            race_follow_distance: 0.0,
            race_selfie_lookat_offset: Vec3::default(),
            race_first_person_lookat_offset: Vec3::default(),
            race_target_last: Vec3::default(),
            race_target: Vec3::default(),
            race_target_rot: Quat { w: 1.0, x: 0.0, y: 0.0, z: 0.0 },
            race_target_seen: false,
            race_was_running: false,
            key_state: KeyState::default(),
            gamepad: GamepadState::default(),
            #[cfg(target_os = "android")]
            android_gamepad: AndroidGamepadInput::default(),
            #[cfg(target_os = "android")]
            touch_hold: TouchHoldState::default(),
            #[cfg(target_os = "android")]
            sensor_reset_baseline: true,
            right_mouse_down: false,
            last_mouse_pos: None,
            last_tick: Instant::now(),
            last_enabled: false,
            last_config_mode: config.mode,
            last_overlay_mode: config.mode,
        };
        state.reset_with_config(&config);
        state
    }

    fn reset_with_config(&mut self, config: &FreeCameraConfig) {
        self.mode = config.mode;
        self.last_config_mode = config.mode;
        self.last_overlay_mode = config.mode;
        self.live_fov = config.live_fov;
        self.live_target_position_index =
            config.live_target_position_index.clamp(0, LIVE_POSITION_CHOICES.len() as i32 - 1);
        self.live_target_part_index =
            config.live_target_part_index.clamp(0, LIVE_PART_CHOICES.len() as i32 - 1);
        self.live_follow_offset = Vec3::from_config(config.live_follow_offset);
        self.live_follow_lookat_offset = Vec3::from_config(config.live_follow_lookat_offset);
        self.live_first_person_offset = Vec3::from_config(config.live_first_person_offset);
        self.live_follow_target = None;
        self.live_follow_position_target = None;
        self.live_follow_precise_target = false;
        self.live_follow_timeline_updated = false;
        self.live_head_part_target = None;
        self.live_selfie_camera_offset = None;
        self.live_selfie_look_offset = None;
        self.live_selfie_head_pos = None;
        self.live_selfie_head_forward = None;
        self.live_selfie_last_head_pos = None;
        self.live_selfie_stabilized_target = None;
        self.race_target_index = config.race_target_index;
        self.race_follow_offset = Vec3::from_config(config.race_follow_offset);
        self.race_follow_distance = config.race_follow_distance;
        self.race_selfie_lookat_offset = Vec3::from_config(config.race_first_person_lookat_offset);
        self.race_first_person_lookat_offset = Vec3::from_config(config.race_first_person_lookat_offset);

        if config.selfie_use_head_transform {
            self.live_follow_offset = Vec3::new(0.0, 0.0, -2.0);
            self.live_follow_lookat_offset = Vec3::default();
            self.race_follow_offset = Vec3::new(0.0, 0.0, -2.0);
            self.race_follow_distance = 0.0;
            self.race_selfie_lookat_offset = Vec3::default();
        }

        self.race_target_seen = false;
        self.camera_rotation = None;
        self.key_state = KeyState::default();
        self.gamepad = GamepadState::default();
        #[cfg(target_os = "android")]
        {
            self.android_gamepad = AndroidGamepadInput::default();
            self.sensor_reset_baseline = true;
        }
        self.set_right_mouse_down(false);

        self.free_camera_pos = if self.scene == CameraScene::Race {
            Vec3::new(-51.72, 7.91, 108.57)
        } else {
            Vec3::new(0.093706, 0.467159, 9.588791)
        };
        self.yaw = 0.0;
        self.pitch = 0.0;
        self.restore_free_camera_pose();
    }

    fn reset_current_mode_camera(&mut self, config: &FreeCameraConfig) {
        self.live_fov = config.live_fov;
        self.race_fov = config.race_fov;
        self.camera_rotation = None;
        self.key_state = KeyState::default();
        #[cfg(target_os = "android")]
        {
            self.sensor_reset_baseline = true;
        }
        self.set_right_mouse_down(false);

        match self.mode {
            FreeCameraMode::Free => {
                self.free_camera_pos = if self.scene == CameraScene::Race {
                    Vec3::new(-51.72, 7.91, 108.57)
                } else {
                    Vec3::new(0.093706, 0.467159, 9.588791)
                };
                self.yaw = 0.0;
                self.pitch = 0.0;
                self.restore_free_camera_pose();
            },
            FreeCameraMode::SelfieStick => {
                self.live_follow_target = None;
                self.live_follow_position_target = None;
                self.live_follow_precise_target = false;
                self.live_follow_timeline_updated = false;
                self.live_head_part_target = None;
                self.live_selfie_camera_offset = None;
                self.live_selfie_look_offset = None;
                self.live_selfie_head_pos = None;
                self.live_selfie_head_forward = None;
                self.live_selfie_last_head_pos = None;
                self.live_selfie_stabilized_target = None;
                if self.scene == CameraScene::Race {
                    if config.selfie_use_head_transform {
                        self.race_follow_offset = Vec3::new(0.0, 0.0, -2.0);
                        self.race_follow_distance = 0.0;
                        self.race_selfie_lookat_offset = Vec3::default();
                    } else {
                        self.race_follow_offset = Vec3::from_config(config.race_follow_offset);
                        self.race_follow_distance = config.race_follow_distance;
                        self.race_selfie_lookat_offset =
                            Vec3::from_config(config.race_first_person_lookat_offset);
                        update_race_follow_locked(self);
                    }
                } else {
                    self.live_follow_offset = if config.selfie_use_head_transform {
                        Vec3::new(0.0, 0.0, -2.0)
                    }
                    else {
                        Vec3::from_config(config.live_follow_offset)
                    };
                    self.live_follow_lookat_offset = Vec3::from_config(config.live_follow_lookat_offset);
                }
            },
            FreeCameraMode::FirstPerson => {
                if self.scene == CameraScene::Live {
                    self.live_first_person_offset = Vec3::from_config(config.live_first_person_offset);
                }
                else {
                    self.race_first_person_lookat_offset =
                        Vec3::from_config(config.race_first_person_lookat_offset);
                }
            },
        }
    }

    fn set_scene(&mut self, scene: CameraScene, config: &FreeCameraConfig) {
        if self.scene != scene {
            self.scene = scene;
            self.race_was_running = false;
            self.reset_with_config(config);
        }
    }

    fn restore_free_camera_pose(&mut self) {
        self.camera_pos = self.free_camera_pos;
        self.update_look_from_angles();
    }

    fn update_look_from_angles(&mut self) {
        self.camera_pos = self.free_camera_pos;
        let yaw = self.yaw.to_radians();
        let pitch = self.pitch.to_radians();
        let forward = Vec3::new(
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            -yaw.cos() * pitch.cos(),
        );
        self.camera_look_at = self.camera_pos + forward * LOOK_RADIUS;
        self.camera_rotation = None;
    }

    fn set_right_mouse_down(&mut self, down: bool) {
        let prev = self.right_mouse_down;
        self.right_mouse_down = down;
        if !down || !prev {
            self.last_mouse_pos = None;
        }

        #[cfg(target_os = "windows")]
        {
            if MOUSE_LOOK_ACTIVE.swap(down, Ordering::AcqRel) && !down {
                wnd_hook::notify_free_camera_mouse_look_ended();
            }
        }

        #[cfg(target_os = "android")]
        {
            MOUSE_LOOK_ACTIVE.store(down, Ordering::Release);
        }
    }
}

static STATE: Lazy<Mutex<FreeCameraState>> = Lazy::new(|| Mutex::new(FreeCameraState::new()));
static OVERLAY_MESSAGE: Lazy<Mutex<Option<OverlayMessage>>> = Lazy::new(|| Mutex::new(None));
static RELOAD_CONFIG_REQUESTED: AtomicBool = AtomicBool::new(false);
static LIVE_MUSIC_ID: AtomicI32 = AtomicI32::new(0);
static LIVE_DEBUG_HOOK_MASK: AtomicU32 = AtomicU32::new(0);
static TOGGLE_LIVE_PAUSE_REQUESTED: AtomicBool = AtomicBool::new(false);
static MOUSE_LOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "android")]
static TOUCH_CONTROL_RECTS: Lazy<Mutex<TouchControlRects>> =
    Lazy::new(|| Mutex::new(TouchControlRects::default()));

thread_local! {
    static LIVE_SECONDARY_CAMERA_UPDATE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

pub struct LiveSecondaryCameraUpdateGuard;

impl Drop for LiveSecondaryCameraUpdateGuard {
    fn drop(&mut self) {
        LIVE_SECONDARY_CAMERA_UPDATE_DEPTH.with(|depth| {
            depth.set(depth.get().saturating_sub(1));
        });
    }
}

pub fn begin_live_secondary_camera_update() -> LiveSecondaryCameraUpdateGuard {
    LIVE_SECONDARY_CAMERA_UPDATE_DEPTH.with(|depth| {
        depth.set(depth.get().saturating_add(1));
    });
    LiveSecondaryCameraUpdateGuard
}

pub fn is_live_secondary_camera_update() -> bool {
    LIVE_SECONDARY_CAMERA_UPDATE_DEPTH.with(|depth| depth.get() != 0)
}

pub fn reload_runtime_config() {
    RELOAD_CONFIG_REQUESTED.store(true, Ordering::Release);
}

pub fn is_enabled() -> bool {
    Hachimi::instance().config.load().free_camera.enabled
}

pub fn set_live_music_id(music_id: i32) {
    LIVE_MUSIC_ID.store(music_id, Ordering::Release);
    LIVE_DEBUG_HOOK_MASK.store(0, Ordering::Release);
    let config = Hachimi::instance().config.load();
    debug!(
        "[free_camera] live awake: music_id={} enabled={} remove_cam_fx={} remove_screen_fx={} disable_tp={}",
        music_id,
        config.free_camera.enabled,
        config.free_camera.remove_camera_effects,
        config.free_camera.live_remove_screen_effects,
        config.free_camera.live_disable_character_teleport
    );
}

pub fn live_music_id() -> i32 {
    LIVE_MUSIC_ID.load(Ordering::Acquire)
}

pub fn debug_log_live_hook_once(bit: u32, name: &str) {
    let prev = LIVE_DEBUG_HOOK_MASK.fetch_or(bit, Ordering::AcqRel);
    if prev & bit == 0 {
        debug!(
            "[free_camera] live hook active: {} (music_id={})",
            name,
            LIVE_MUSIC_ID.load(Ordering::Acquire)
        );
    }
}

pub fn is_race_running() -> bool {
    SceneManager::is_race_scene_family()
        && RaceHorseManagerBase::is_race_active()
        && !HorseRaceInfo::is_finished_cached()
}

fn is_race_suppressed(config: &FreeCameraConfig) -> bool {
    config.reset_on_race_end && !is_race_running()
}

pub fn is_game_input_capture_active() -> bool {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return false;
    }

    match lock_state().scene {
        CameraScene::Live => true,
        CameraScene::Race => {
            !is_race_suppressed(&config.free_camera)
                && !RaceResultScene::is_active()
        }
        CameraScene::None => false,
    }
}

pub fn overlay_message() -> Option<(String, f32)> {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || !config.free_camera.show_overlay {
        return None;
    }

    let mut lock = OVERLAY_MESSAGE.lock().unwrap();
    let message = lock.as_ref()?;
    let elapsed = message.created_at.elapsed().as_secs_f32();
    let lifetime = OVERLAY_FADE_IN + OVERLAY_HOLD + OVERLAY_FADE_OUT;
    if elapsed >= lifetime {
        *lock = None;
        return None;
    }

    let alpha = if elapsed < OVERLAY_FADE_IN {
        elapsed / OVERLAY_FADE_IN
    }
    else if elapsed > OVERLAY_FADE_IN + OVERLAY_HOLD {
        1.0 - ((elapsed - OVERLAY_FADE_IN - OVERLAY_HOLD) / OVERLAY_FADE_OUT)
    }
    else {
        1.0
    };

    Some((message.content.clone(), alpha.clamp(0.0, 1.0)))
}

pub fn has_overlay_message() -> bool {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || !config.free_camera.show_overlay {
        return false;
    }

    let lock = OVERLAY_MESSAGE.lock().unwrap();
    let Some(message) = lock.as_ref() else {
        return false;
    };

    message.created_at.elapsed().as_secs_f32() <= OVERLAY_FADE_IN + OVERLAY_HOLD + OVERLAY_FADE_OUT
}

fn set_overlay_message(content: String) {
    if !Hachimi::instance().config.load().free_camera.show_overlay {
        return;
    }

    *OVERLAY_MESSAGE.lock().unwrap() = Some(OverlayMessage {
        content,
        created_at: Instant::now(),
    });
}

fn live_target_label(index: i32) -> String {
    LIVE_POSITION_CHOICES
        .get(index as usize)
        .map(|(name, _)| (*name).to_owned())
        .unwrap_or_else(|| "Unknown".to_owned())
}

fn live_part_label(index: i32) -> String {
    LIVE_PART_CHOICES
        .get(index as usize)
        .map(|(name, _)| (*name).to_owned())
        .unwrap_or_else(|| "Unknown".to_owned())
}

fn race_target_label(index: i32) -> String {
    if index < 0 {
        t!("free_camera.target_auto").into_owned()
    }
    else {
        t!("free_camera.target_gate", index = index + 1).into_owned()
    }
}

fn mode_label(mode: FreeCameraMode) -> String {
    match mode {
        FreeCameraMode::Free => t!("free_camera.mode_free").into_owned(),
        FreeCameraMode::FirstPerson => t!("free_camera.mode_first_person").into_owned(),
        FreeCameraMode::SelfieStick => t!("free_camera.mode_selfie_stick").into_owned(),
    }
}

pub fn scene() -> CameraScene {
    STATE.lock().unwrap().scene
}

pub fn is_scene_enabled(scene: CameraScene) -> bool {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return false;
    }
    if scene == CameraScene::Race
        && (is_race_suppressed(&config.free_camera)
            || RaceResultScene::is_active())
    {
        return false;
    }
    lock_state().scene == scene
}

pub fn mode() -> FreeCameraMode {
    STATE.lock().unwrap().mode
}

pub fn is_live_selfie_stick() -> bool {
    if !is_enabled() {
        return false;
    }

    let state = STATE.lock().unwrap();
    state.scene == CameraScene::Live && state.mode == FreeCameraMode::SelfieStick
}

pub fn is_live_first_person() -> bool {
    if !is_enabled() {
        return false;
    }

    let state = STATE.lock().unwrap();
    state.scene == CameraScene::Live && state.mode == FreeCameraMode::FirstPerson
}

pub fn is_race_first_person() -> bool {
    if !is_scene_enabled(CameraScene::Race) {
        return false;
    }

    let state = lock_state();
    state.scene == CameraScene::Race && state.mode == FreeCameraMode::FirstPerson
}

pub fn is_live_head_selfie() -> bool {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || !config.free_camera.selfie_use_head_transform {
        return false;
    }

    let state = STATE.lock().unwrap();
    state.scene == CameraScene::Live && state.mode == FreeCameraMode::SelfieStick
}

pub fn is_race_head_selfie() -> bool {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.selfie_use_head_transform || !is_scene_enabled(CameraScene::Race) {
        return false;
    }

    let state = lock_state();
    state.scene == CameraScene::Race && state.mode == FreeCameraMode::SelfieStick
}

pub fn camera_pos() -> Vector3_t {
    STATE.lock().unwrap().camera_pos.to_vector3()
}

pub fn camera_look_at() -> Vector3_t {
    STATE.lock().unwrap().camera_look_at.to_vector3()
}

pub fn camera_rotation() -> Option<Quaternion_t> {
    STATE.lock().unwrap().camera_rotation.map(|rot| rot.to_quaternion())
}

pub fn fov_for_scene(scene: CameraScene) -> Option<f32> {
    if !is_scene_enabled(scene) {
        return None;
    }

    let state = lock_state();
    Some(match scene {
        CameraScene::Live => state.live_fov,
        CameraScene::Race => state.race_fov,
        CameraScene::None => return None,
    })
}

pub fn should_remove_camera_effects() -> bool {
    let config = Hachimi::instance().config.load();
    config.free_camera.enabled &&
        config.free_camera.remove_camera_effects &&
        STATE.lock().unwrap().scene == CameraScene::Live
}

pub fn should_remove_live_screen_effects() -> bool {
    let config = Hachimi::instance().config.load();
    config.free_camera.enabled &&
        config.free_camera.live_remove_screen_effects &&
        lock_state().scene == CameraScene::Live
}

pub fn should_disable_live_character_teleport() -> bool {
    let config = Hachimi::instance().config.load();
    config.free_camera.enabled &&
        config.free_camera.live_disable_character_teleport &&
        STATE.lock().unwrap().scene == CameraScene::Live
}

pub fn should_force_live_characters_visible() -> bool {
    let config = Hachimi::instance().config.load();
    config.free_camera.enabled &&
        config.free_camera.live_force_all_characters_visible &&
        STATE.lock().unwrap().scene == CameraScene::Live
}

pub fn set_live_active() {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    lock_state().set_scene(CameraScene::Live, &config.free_camera);
}

pub fn begin_live_director_update() {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    lock_state().live_follow_timeline_updated = false;
}

pub fn set_race_active() {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    lock_state().set_scene(CameraScene::Race, &config.free_camera);
}

pub fn end_scene(scene: CameraScene) {
    if scene == CameraScene::Live {
        LIVE_MUSIC_ID.store(0, Ordering::Release);
        LIVE_DEBUG_HOOK_MASK.store(0, Ordering::Release);
        TOGGLE_LIVE_PAUSE_REQUESTED.store(false, Ordering::Release);
    }

    let config = Hachimi::instance().config.load();
    let mut state = lock_state();
    if state.scene == scene {
        state.scene = CameraScene::None;
        state.race_was_running = false;
        #[cfg(target_os = "android")]
        {
            state.touch_hold = TouchHoldState::default();
            *TOUCH_CONTROL_RECTS
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = TouchControlRects::default();
        }
        state.reset_with_config(&config.free_camera);
    }
}

pub fn on_race_state_updated() {
    let config = Hachimi::instance().config.load();
    let running = is_race_running();
    let mut restore_heads = false;
    {
        let mut state = lock_state();
        if state.scene == CameraScene::Race {
            if running {
                state.race_was_running = true;
            } else if state.race_was_running {
                state.race_was_running = false;
                #[cfg(target_os = "android")]
                {
                    state.touch_hold = TouchHoldState::default();
                    *TOUCH_CONTROL_RECTS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = TouchControlRects::default();
                }
                if config.free_camera.reset_on_race_end {
                    state.reset_with_config(&config.free_camera);
                    restore_heads = true;
                }
            }
        }
    }
    if restore_heads {
        RaceViewBase::restore_race_disabled_heads(0, true);
    }
}

pub fn take_toggle_live_pause_request() -> bool {
    TOGGLE_LIVE_PAUSE_REQUESTED.swap(false, Ordering::AcqRel)
}

fn request_toggle_live_pause_locked(state: &FreeCameraState) {
    if state.scene == CameraScene::Live {
        TOGGLE_LIVE_PAUSE_REQUESTED.store(true, Ordering::Release);
    }
}

pub fn live_position_flag() -> i32 {
    let state = STATE.lock().unwrap();
    LIVE_POSITION_CHOICES
        .get(state.live_target_position_index as usize)
        .map(|(_, value)| *value)
        .unwrap_or(0x1)
}

pub fn live_character_position_index() -> i32 {
    let state = STATE.lock().unwrap();
    let index = state.live_target_position_index;

    LIVE_POSITION_CHOICES
        .get(index as usize)
        .and_then(|(_, flag)| {
            if flag.count_ones() == 1 {
                let index = flag.trailing_zeros() as i32;
                Some(if index >= 18 { index + 2 } else { index })
            }
            else {
                None
            }
        })
        .unwrap_or(0)
}

pub fn live_part() -> i32 {
    let state = STATE.lock().unwrap();
    LIVE_PART_CHOICES
        .get(state.live_target_part_index as usize)
        .map(|(_, value)| *value)
        .unwrap_or(0)
}

pub fn race_model_index() -> i32 {
    let index = STATE.lock().unwrap().race_target_index;
    if index < 0 { 0 } else { index }
}

pub fn update_live_follow_position_target(target: Vector3_t) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    let mut state = STATE.lock().unwrap();
    if state.scene != CameraScene::Live || state.mode != FreeCameraMode::SelfieStick {
        return;
    }

    let position_target = Vec3::from(target);
    state.live_follow_position_target = Some(position_target);
    state.live_follow_precise_target = true;
    state.live_follow_timeline_updated = true;
    state.live_selfie_last_head_pos = state.live_selfie_head_pos;
    update_live_follow_camera_locked(&mut state, &config.free_camera, position_target);
}

fn update_live_follow_camera_locked(
    state: &mut FreeCameraState,
    config: &FreeCameraConfig,
    position_target: Vec3,
) {
    let mut position_target = apply_live_selfie_dead_zone_locked(state, config, position_target);
    let had_target = state.live_follow_target.is_some();
    if config.live_follow_smooth && had_target {
        let old_pos_target = state.live_follow_target.unwrap();
        position_target =
            old_pos_target.lerp(position_target, config.live_follow_smooth_pos_step.clamp(0.02, 1.0));
    }
    state.live_follow_target = Some(position_target);

    let look_at = position_target + state.live_follow_lookat_offset;
    let angle = state.live_follow_offset.x.to_radians();
    let distance = state.live_follow_offset.z;
    let camera_pos = Vec3::new(
        look_at.x - angle.sin() * distance,
        look_at.y + state.live_follow_offset.y,
        look_at.z - angle.cos() * distance,
    );
    let camera_look_at = if config.live_follow_smooth && had_target {
        state.camera_look_at.lerp(look_at, config.live_follow_smooth_lookat_step.clamp(0.02, 1.0))
    }
    else {
        look_at
    };
    state.camera_pos = camera_pos;
    state.camera_look_at = camera_look_at;
    state.camera_rotation = None;
}

pub fn refresh_paused_live_camera() {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || config.free_camera.selfie_use_head_transform {
        return;
    }

    let mut state = STATE.lock().unwrap();
    if state.scene != CameraScene::Live || state.mode != FreeCameraMode::SelfieStick {
        return;
    }

    let Some(position_target) = state.live_follow_target else {
        return;
    };
    let look_at = position_target + state.live_follow_lookat_offset;
    let angle = state.live_follow_offset.x.to_radians();
    let distance = state.live_follow_offset.z;
    state.camera_pos = Vec3::new(
        look_at.x - angle.sin() * distance,
        look_at.y + state.live_follow_offset.y,
        look_at.z - angle.cos() * distance,
    );
    state.camera_look_at = look_at;
    state.camera_rotation = None;
}

fn apply_live_selfie_dead_zone_locked(
    state: &mut FreeCameraState,
    config: &FreeCameraConfig,
    position_target: Vec3,
) -> Vec3 {
    let horizontal_dead_zone = config.live_selfie_horizontal_stabilization.max(0.0);
    let vertical_dead_zone = config.live_selfie_vertical_stabilization.max(0.0);
    if config.selfie_use_head_transform ||
        (horizontal_dead_zone <= f32::EPSILON && vertical_dead_zone <= f32::EPSILON) ||
        has_selfie_manual_input(state)
    {
        state.live_selfie_stabilized_target = Some(position_target);
        return position_target;
    }

    if let Some(stabilized_target) = state.live_selfie_stabilized_target {
        let delta = position_target - stabilized_target;
        let horizontal_len = (delta.x * delta.x + delta.z * delta.z).sqrt();
        let vertical_len = delta.y.abs();
        let mut next_target = stabilized_target;

        if horizontal_dead_zone <= f32::EPSILON {
            next_target.x = position_target.x;
            next_target.z = position_target.z;
        }
        else if horizontal_len > horizontal_dead_zone {
            let amount = (horizontal_len - horizontal_dead_zone) / horizontal_len;
            next_target.x += delta.x * amount;
            next_target.z += delta.z * amount;
        }

        if vertical_dead_zone <= f32::EPSILON {
            next_target.y = position_target.y;
        }
        else if vertical_len > vertical_dead_zone {
            next_target.y += delta.y.signum() * (vertical_len - vertical_dead_zone);
        }

        if (next_target - stabilized_target).len() <= f32::EPSILON {
            return stabilized_target;
        }

        state.live_selfie_stabilized_target = Some(next_target);
        return next_target;
    }

    state.live_selfie_stabilized_target = Some(position_target);
    position_target
}

fn has_selfie_manual_input(state: &FreeCameraState) -> bool {
    state.key_state.forward ||
        state.key_state.back ||
        state.key_state.left ||
        state.key_state.right ||
        state.key_state.down ||
        state.key_state.up ||
        state.key_state.look_up ||
        state.key_state.look_down ||
        state.key_state.look_left ||
        state.key_state.look_right ||
        state.key_state.follow_offset_up ||
        state.key_state.follow_offset_down ||
        state.key_state.follow_offset_left ||
        state.key_state.follow_offset_right ||
        state.gamepad.axes.left_x.abs() > 0.01 ||
        state.gamepad.axes.left_y.abs() > 0.01 ||
        state.gamepad.axes.right_x.abs() > 0.01 ||
        state.gamepad.axes.right_y.abs() > 0.01 ||
        state.gamepad.axes.left_trigger.abs() > 0.01 ||
        state.gamepad.axes.right_trigger.abs() > 0.01
}

pub fn update_live_head_part_target(target: Vector3_t) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || !config.free_camera.selfie_use_head_transform {
        return;
    }

    let mut state = STATE.lock().unwrap();
    if state.scene == CameraScene::Live && state.mode == FreeCameraMode::SelfieStick {
        state.live_head_part_target = Some(Vec3::from(target));
    }
}

fn live_part_anchor_from_head(state: &FreeCameraState, head: Vec3, rot: Quat) -> Vec3 {
    let right = rot.rotate_vec(Vec3::new(1.0, 0.0, 0.0));
    let forward = rot.rotate_vec(Vec3::new(0.0, 0.0, 1.0));
    let part = LIVE_PART_CHOICES
        .get(state.live_target_part_index as usize)
        .map(|(_, value)| *value)
        .unwrap_or(0);
    match part {
        0x1 | 0x7 | 0xd | 0x13 => head + Vec3::new(0.0, -0.72, 0.0),
        0x2 => head + right * -0.36 + Vec3::new(0.0, -0.46, 0.0) + forward * -0.04,
        0x3 => head + right * 0.36 + Vec3::new(0.0, -0.46, 0.0) + forward * -0.04,
        0x4 | 0x8 | 0xc | 0x12 => head + Vec3::new(0.0, -0.34, 0.0),
        0x5 | 0xe => head + Vec3::new(0.0, -1.35, 0.0),
        0x9 => head + right * 0.36 + Vec3::new(0.0, -0.46, 0.0) + forward * -0.04,
        0xa => head + right * -0.36 + Vec3::new(0.0, -0.46, 0.0) + forward * -0.04,
        0xf | 0x10 => head + Vec3::new(0.0, -0.85, 0.0),
        _ => head,
    }
}

pub fn update_live_director_follow_target(
    pos: Vector3_t,
    root_pos: Vector3_t,
    rot: Quaternion_t,
    forward: Option<Vector3_t>,
) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }
    if config.free_camera.selfie_use_head_transform {
        return;
    }

    let rot = Quat::from_quaternion(rot);
    let forward = forward.map(Vec3::from)
        .filter(|value| value.len() > f32::EPSILON)
        .map(|value| value.normalized())
        .unwrap_or_else(|| rot.rotate_vec(Vec3::new(0.0, 0.0, 1.0)).normalized());
    let mut state = STATE.lock().unwrap();
    state.set_scene(CameraScene::Live, &config.free_camera);
    if state.mode != FreeCameraMode::SelfieStick {
        return;
    }

    let head_pos = Vec3::from(pos);
    state.live_selfie_head_pos = Some(head_pos);
    state.live_selfie_head_forward = Some(forward);
    if state.live_follow_timeline_updated {
        state.live_selfie_last_head_pos = Some(head_pos);
        return;
    }
    let position_target = {
        let part = LIVE_PART_CHOICES
            .get(state.live_target_part_index as usize)
            .map(|(_, value)| *value)
            .unwrap_or(0xf);
        if matches!(part, 0xf | 0x10) {
            Vec3::from(root_pos)
        }
        else {
            live_part_anchor_from_head(&state, head_pos, rot)
        }
    };
    if state.live_follow_precise_target {
        let mut position_target = state.live_follow_position_target.unwrap_or(position_target);
        if let Some(last_head_pos) = state.live_selfie_last_head_pos {
            let delta = head_pos - last_head_pos;
            position_target.x += delta.x;
            position_target.y += delta.y;
            state.live_follow_position_target = Some(position_target);
        }
        state.live_selfie_last_head_pos = Some(head_pos);
        update_live_follow_camera_locked(&mut state, &config.free_camera, position_target);
        return;
    }
    state.live_follow_position_target = Some(position_target);
    state.live_selfie_last_head_pos = Some(head_pos);
    update_live_follow_camera_locked(&mut state, &config.free_camera, position_target);
}

pub fn update_live_head_follow(pos: Vector3_t, rot: Quaternion_t, forward: Option<Vector3_t>) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || !config.free_camera.selfie_use_head_transform {
        return;
    }

    let mut state = STATE.lock().unwrap();
    state.set_scene(CameraScene::Live, &config.free_camera);
    if state.mode != FreeCameraMode::SelfieStick {
        return;
    }

    let rot = Quat::from_quaternion(rot);
    let head_pos = Vec3::from(pos);
    let fallback = live_part_anchor_from_head(&state, head_pos, rot);
    let base = state.live_head_part_target.unwrap_or(fallback);
    let right = rot.rotate_vec(Vec3::new(1.0, 0.0, 0.0));
    let up = rot.rotate_vec(Vec3::new(0.0, 1.0, 0.0));
    let forward = forward.map(Vec3::from)
        .filter(|value| value.len() > f32::EPSILON)
        .map(|value| value.normalized())
        .unwrap_or_else(|| rot.rotate_vec(Vec3::new(0.0, 0.0, 1.0)));
    let offset = state.live_follow_offset;
    let look_offset = state.live_follow_lookat_offset;
    let distance = offset.z.abs().max(0.05);

    state.camera_pos = base + right * offset.x + up * offset.y + forward * distance;
    state.camera_look_at =
        base +
        right * look_offset.x +
        up * look_offset.y +
        forward * look_offset.z;
    state.camera_rotation = None;
}

pub fn update_first_person(
    scene: CameraScene,
    pos: Vector3_t,
    rot: Quaternion_t,
    forward: Option<Vector3_t>,
) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    let mut state = STATE.lock().unwrap();
    state.set_scene(scene, &config.free_camera);
    if state.mode != FreeCameraMode::FirstPerson {
        return;
    }

    let base = Vec3::from(pos);
    let mut rot = Quat::from_quaternion(rot);
    if scene == CameraScene::Race {
        rot = rot
            .rotate_axis(state.race_first_person_lookat_offset.y, Vec3::new(1.0, 0.0, 0.0))
            .rotate_axis(state.race_first_person_lookat_offset.x, Vec3::new(0.0, 1.0, 0.0));
    }

    let offset = if scene == CameraScene::Live {
        state.live_first_person_offset
    }
    else {
        Vec3::default()
    };
    let right = rot.rotate_vec(Vec3::new(1.0, 0.0, 0.0));
    let forward = forward.map(Vec3::from)
        .filter(|value| value.len() > f32::EPSILON)
        .map(|value| value.normalized())
        .unwrap_or_else(|| rot.rotate_vec(Vec3::new(0.0, 0.0, 1.0)));
    state.camera_pos = base + right * offset.x + forward * offset.z;
    if scene == CameraScene::Live {
        state.camera_pos.y += offset.y;
    }
    state.camera_look_at = state.camera_pos + forward * LOOK_RADIUS;
    state.camera_rotation = Some(rot);
}

pub fn update_race_head_follow(pos: Vector3_t, rot: Quaternion_t) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || !config.free_camera.selfie_use_head_transform {
        return;
    }

    let mut state = STATE.lock().unwrap();
    state.set_scene(CameraScene::Race, &config.free_camera);
    if state.mode != FreeCameraMode::SelfieStick {
        return;
    }

    let base = Vec3::from(pos);
    let rot = Quat::from_quaternion(rot);
    let right = rot.rotate_vec(Vec3::new(1.0, 0.0, 0.0));
    let up = rot.rotate_vec(Vec3::new(0.0, 1.0, 0.0));
    let forward = rot.rotate_vec(Vec3::new(0.0, 0.0, 1.0));
    let offset = state.race_follow_offset;
    let look_offset = state.race_selfie_lookat_offset;
    let distance = (offset.z + state.race_follow_distance).abs().max(0.05);

    state.camera_pos =
        base +
        right * offset.x +
        up * offset.y +
        forward * distance;
    state.camera_look_at =
        base +
        right * look_offset.x +
        up * look_offset.y;
    state.camera_rotation = None;
}

pub fn update_race_target(index: i32, pos: Vector3_t, rot: Quaternion_t) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    let mut state = STATE.lock().unwrap();
    if state.race_target_index >= 0 && state.race_target_index != index {
        return;
    }

    let new_target = Vec3::from(pos) + Vec3::new(0.0, 1.0, 0.0);
    if state.race_target_seen &&
        ((new_target.x - state.race_target.x).abs() > f32::EPSILON ||
         (new_target.z - state.race_target.z).abs() > f32::EPSILON)
    {
        state.race_target_last = state.race_target;
    }
    else if !state.race_target_seen {
        state.race_target_last = new_target;
    }

    state.race_target = new_target;
    state.race_target_rot = Quat::from_quaternion(rot);
    state.race_target_seen = true;

    if state.mode == FreeCameraMode::SelfieStick && !config.free_camera.selfie_use_head_transform {
        update_race_follow_locked(&mut state);
    }
}

pub fn race_camera_pos(current: Vector3_t) -> Vector3_t {
    let config = Hachimi::instance().config.load();
    let mut state = STATE.lock().unwrap();
    if state.mode == FreeCameraMode::SelfieStick && !config.free_camera.selfie_use_head_transform {
        update_race_follow_locked(&mut state);
    }
    else if state.mode == FreeCameraMode::Free {
        let _ = current;
    }
    state.camera_pos.to_vector3()
}

fn update_race_follow_locked(state: &mut FreeCameraState) {
    if !state.race_target_seen {
        return;
    }

    let rot = state.race_target_rot;
    let mut forward = rot.rotate_vec(Vec3::new(0.0, 0.0, 1.0));
    forward.y = 0.0;
    forward = if forward.len() > f32::EPSILON {
        forward.normalized()
    }
    else {
        let mut move_dir = state.race_target - state.race_target_last;
        move_dir.y = 0.0;
        if move_dir.len() > f32::EPSILON {
            move_dir.normalized()
        }
        else {
            Vec3::new(0.0, 0.0, 1.0)
        }
    };
    let right = Vec3::new(forward.z, 0.0, -forward.x).normalized();
    let offset = state.race_follow_offset;
    state.camera_pos =
        state.race_target +
        right * offset.x +
        Vec3::new(0.0, offset.y, 0.0) +
        forward * (offset.z + state.race_follow_distance);
    state.camera_look_at =
        state.race_target +
        right * state.race_selfie_lookat_offset.x +
        Vec3::new(0.0, state.race_selfie_lookat_offset.y, 0.0);
    state.camera_rotation = None;
}

pub fn slerp_quaternion(a: Quaternion_t, b: Quaternion_t, t: f32) -> Quaternion_t {
    Quat::from_quaternion(a)
        .slerp(Quat::from_quaternion(b), t)
        .to_quaternion()
}

fn lock_state() -> std::sync::MutexGuard<'static, FreeCameraState> {
    match STATE.lock() {
        Ok(state) => state,
        Err(poisoned) => {
            warn!("[free_camera] STATE mutex poisoned, recovering");
            poisoned.into_inner()
        },
    }
}

pub fn on_window_input_lost() {
    let mut state = lock_state();
    state.key_state = KeyState::default();
    state.gamepad.axes = GamepadAxes::default();
    state.gamepad.lb = false;
    state.gamepad.rb = false;
    state.gamepad.last_buttons = 0;
    #[cfg(target_os = "android")]
    {
        state.android_gamepad.axes = GamepadAxes::default();
        state.android_gamepad.key_buttons = 0;
        state.android_gamepad.hat_buttons = 0;
        state.android_gamepad.digital_lt = false;
        state.android_gamepad.digital_rt = false;
        state.touch_hold = TouchHoldState::default();
    }
    state.set_right_mouse_down(false);
}

pub fn on_key(key: RawKeybind, pressed: bool, repeat: bool) {
    let config = Hachimi::instance().config.load();
    let kb = &config.free_camera.keybinds;
    if !pressed {
        if !config.free_camera.enabled {
            return;
        }
        let mut state = lock_state();
        set_key_flag(&mut state.key_state, key, false, kb);
        return;
    }

    if !is_game_input_capture_active() {
        return;
    }

    let mut state = lock_state();
    set_key_flag(&mut state.key_state, key, true, kb);

    if repeat {
        return;
    }

    if key == kb.reset {
        state.reset_current_mode_camera(&config.free_camera);
    } else if key == kb.cycle_mode {
        cycle_mode_locked(&mut state);
    } else if key == kb.reverse {
        reverse_locked(&mut state);
    } else if key == kb.target_previous {
        previous_target_locked(&mut state);
    } else if key == kb.target_next {
        next_target_locked(&mut state);
    } else if key == kb.part_previous {
        previous_live_part_locked(&mut state);
    } else if key == kb.part_next {
        next_live_part_locked(&mut state);
    }
}

pub fn is_key_bound(key: RawKeybind) -> bool {
    if !is_game_input_capture_active() {
        return false;
    }

    let config = Hachimi::instance().config.load();
    let kb = &config.free_camera.keybinds;
    [
        kb.move_forward,
        kb.move_back,
        kb.move_left,
        kb.move_right,
        kb.move_down,
        kb.move_up,
        kb.look_up,
        kb.look_down,
        kb.look_left,
        kb.look_right,
        kb.fov_increase,
        kb.fov_decrease,
        kb.follow_offset_up,
        kb.follow_offset_down,
        kb.follow_offset_left,
        kb.follow_offset_right,
        kb.target_previous,
        kb.target_next,
        kb.part_previous,
        kb.part_next,
        kb.reset,
        kb.cycle_mode,
        kb.reverse,
    ].contains(&key)
}

fn set_key_flag(state: &mut KeyState, key: RawKeybind, pressed: bool, kb: &FreeCameraKeybinds) {
    if key == kb.move_forward { state.forward = pressed; }
    if key == kb.move_back { state.back = pressed; }
    if key == kb.move_left { state.left = pressed; }
    if key == kb.move_right { state.right = pressed; }
    if key == kb.move_down { state.down = pressed; }
    if key == kb.move_up { state.up = pressed; }
    if key == kb.look_up { state.look_up = pressed; }
    if key == kb.look_down { state.look_down = pressed; }
    if key == kb.look_left { state.look_left = pressed; }
    if key == kb.look_right { state.look_right = pressed; }
    if key == kb.fov_increase { state.fov_increase = pressed; }
    if key == kb.fov_decrease { state.fov_decrease = pressed; }
    if key == kb.follow_offset_up { state.follow_offset_up = pressed; }
    if key == kb.follow_offset_down { state.follow_offset_down = pressed; }
    if key == kb.follow_offset_left { state.follow_offset_left = pressed; }
    if key == kb.follow_offset_right { state.follow_offset_right = pressed; }
}

pub fn wants_input_capture() -> bool {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return false;
    }

    let state = lock_state();
    if state.scene == CameraScene::Race
        && (is_race_suppressed(&config.free_camera)
            || RaceResultScene::is_active())
    {
        return false;
    }
    state.right_mouse_down ||
        state.key_state.forward ||
        state.key_state.back ||
        state.key_state.left ||
        state.key_state.right ||
        state.key_state.down ||
        state.key_state.up ||
        state.key_state.look_up ||
        state.key_state.look_down ||
        state.key_state.look_left ||
        state.key_state.look_right ||
        state.key_state.fov_increase ||
        state.key_state.fov_decrease ||
        state.key_state.follow_offset_up ||
        state.key_state.follow_offset_down ||
        state.key_state.follow_offset_left ||
        state.key_state.follow_offset_right
}

pub fn is_mouse_look_allowed() -> bool {
    if !is_game_input_capture_active() {
        return false;
    }

    #[cfg(target_os = "android")]
    {
        let config = Hachimi::instance().config.load();
        if effective_lookaround_mode(config.free_camera.lookaround_mode) != FreeCameraLookaroundMode::Default {
            return false;
        }
    }

    true
}

pub fn is_right_mouse_down() -> bool {
    MOUSE_LOOK_ACTIVE.load(Ordering::Acquire)
}

#[cfg(target_os = "android")]
pub fn on_android_gamepad_key(key_code: i32, pressed: bool) {
    use crate::{
        android::gui_impl::keymap,
        il2cpp::hook::Unity_InputSystem::Gamepad::START
    };

    if !pressed && !Hachimi::instance().config.load().free_camera.enabled {
        return;
    }
    if pressed && !is_game_input_capture_active() {
        return;
    }

    let mut state = lock_state();
    if pressed {
        state.android_gamepad.seen = true;
    }

    match key_code {
        keymap::KEYCODE_BUTTON_L2 => state.android_gamepad.digital_lt = pressed,
        keymap::KEYCODE_BUTTON_R2 => state.android_gamepad.digital_rt = pressed,
        _ => {
            let mask = match key_code {
                keymap::KEYCODE_BUTTON_A => BUTTON_SOUTH,
                keymap::KEYCODE_BUTTON_B => BUTTON_EAST,
                keymap::KEYCODE_BUTTON_X => BUTTON_WEST,
                keymap::KEYCODE_BUTTON_Y => BUTTON_NORTH,
                keymap::KEYCODE_BUTTON_L1 => LEFT_SHOULDER,
                keymap::KEYCODE_BUTTON_R1 => RIGHT_SHOULDER,
                keymap::KEYCODE_BUTTON_START => START,
                keymap::KEYCODE_DPAD_UP => DPAD_UP,
                keymap::KEYCODE_DPAD_DOWN => DPAD_DOWN,
                keymap::KEYCODE_DPAD_LEFT => DPAD_LEFT,
                keymap::KEYCODE_DPAD_RIGHT => DPAD_RIGHT,
                _ => 0,
            };
            if mask != 0 {
                if pressed {
                    state.android_gamepad.key_buttons |= mask;
                } else {
                    state.android_gamepad.key_buttons &= !mask;
                }
            }
        }
    }
}

#[cfg(target_os = "android")]
#[allow(clippy::too_many_arguments)]
pub fn on_android_gamepad_motion(
    left_x: f32,
    left_y: f32,
    right_x: f32,
    right_y: f32,
    left_trigger: f32,
    right_trigger: f32,
    hat_x: f32,
    hat_y: f32,
) {
    if !is_game_input_capture_active() {
        return;
    }

    let mut hat_buttons = 0u16;
    if hat_x < -0.5 {
        hat_buttons |= DPAD_LEFT;
    } else if hat_x > 0.5 {
        hat_buttons |= DPAD_RIGHT;
    }
    if hat_y < -0.5 {
        hat_buttons |= DPAD_UP;
    } else if hat_y > 0.5 {
        hat_buttons |= DPAD_DOWN;
    }

    let mut state = lock_state();
    state.android_gamepad.seen = true;
    state.android_gamepad.axes = GamepadAxes {
        left_x,
        left_y,
        right_x,
        right_y,
        left_trigger,
        right_trigger,
    };
    state.android_gamepad.hat_buttons = hat_buttons;
}

#[cfg(target_os = "android")]
pub fn is_android_touch_controls_enabled() -> bool {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled || !config.free_camera.android_touch_controls {
        return false;
    }

    match lock_state().scene {
        CameraScene::Live => true,
        CameraScene::Race => {
            is_race_running() && !RaceResultScene::is_active()
        }
        CameraScene::None => false,
    }
}

pub fn has_android_touch_controls() -> bool {
    #[cfg(target_os = "android")]
    {
        is_android_touch_controls_enabled()
    }
    #[cfg(target_os = "windows")]
    {
        false
    }
}

#[cfg(target_os = "android")]
pub fn set_touch_control_rects(rects: TouchControlRects) {
    *TOUCH_CONTROL_RECTS
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = rects;
}

#[cfg(target_os = "android")]
pub fn eval_touch_hold_rect(x: f32, y: f32) -> (bool, TouchHoldState) {
    TOUCH_CONTROL_RECTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .eval_hold(x, y)
}

#[cfg(target_os = "android")]
pub fn set_touch_hold_state(hold: TouchHoldState) {
    lock_state().touch_hold = hold;
}

#[cfg(target_os = "android")]
pub fn touch_hold_state() -> TouchHoldState {
    lock_state().touch_hold
}

#[cfg(target_os = "android")]
pub fn android_sensor_availability() -> SensorAvailability {
    sensor::availability()
}

#[cfg(target_os = "android")]
pub fn effective_lookaround_mode(mode: FreeCameraLookaroundMode) -> FreeCameraLookaroundMode {
    let avail = sensor::availability();
    match mode {
        FreeCameraLookaroundMode::Gyroscope if avail.has_gyroscope => FreeCameraLookaroundMode::Gyroscope,
        FreeCameraLookaroundMode::Accelerometer if avail.has_accelerometer => FreeCameraLookaroundMode::Accelerometer,
        _ => FreeCameraLookaroundMode::Default,
    }
}

#[cfg(target_os = "android")]
pub fn on_touch_look(dx_dp: f32, dy_dp: f32) {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let config = Hachimi::instance().config.load();
    if effective_lookaround_mode(config.free_camera.lookaround_mode) != FreeCameraLookaroundMode::Default {
        return;
    }
    let speed = (config.free_camera.touch_sensitivity / 100.0) * 1.8;
    let mut state = lock_state();
    apply_look_delta_locked(&mut state, -dx_dp * speed, -dy_dp * speed, true);
}

#[cfg(target_os = "android")]
pub fn on_touch_pinch(delta_dp: f32) {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let mut state = lock_state();
    change_fov_locked(&mut state, -delta_dp * 0.15);
}

#[cfg(target_os = "android")]
pub fn touch_reset() {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let config = Hachimi::instance().config.load();
    lock_state().reset_with_config(&config.free_camera);
}

#[cfg(target_os = "android")]
pub fn touch_cycle_mode() {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let mut state = lock_state();
    cycle_mode_locked(&mut state);
}

#[cfg(target_os = "android")]
pub fn touch_reverse() {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let mut state = lock_state();
    reverse_locked(&mut state);
}

#[cfg(target_os = "android")]
pub fn touch_previous_target() {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let mut state = lock_state();
    previous_target_locked(&mut state);
}

#[cfg(target_os = "android")]
pub fn touch_next_target() {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let mut state = lock_state();
    next_target_locked(&mut state);
}

#[cfg(target_os = "android")]
pub fn touch_previous_live_part() {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let mut state = lock_state();
    previous_live_part_locked(&mut state);
}

#[cfg(target_os = "android")]
pub fn touch_next_live_part() {
    if !is_android_touch_controls_enabled() {
        return;
    }
    let mut state = lock_state();
    next_live_part_locked(&mut state);
}

pub fn on_mouse_button(right_down: bool) {
    if right_down && !is_mouse_look_allowed() {
        return;
    }

    let mut state = lock_state();
    state.set_right_mouse_down(right_down);
}

pub fn on_mouse_delta(dx: f32, dy: f32) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    let mut state = lock_state();
    if !state.right_mouse_down {
        return;
    }

    #[cfg(target_os = "android")]
    {
        if effective_lookaround_mode(config.free_camera.lookaround_mode) != FreeCameraLookaroundMode::Default {
            state.set_right_mouse_down(false);
            return;
        }
    }

    let speed = config.free_camera.mouse_speed / 100.0;
    apply_look_delta_locked(&mut state, -dx * speed, -dy * speed, true);
}

pub fn on_mouse_move(x: i32, y: i32) {
    let config = Hachimi::instance().config.load();
    if !config.free_camera.enabled {
        return;
    }

    let mut state = lock_state();
    if !state.right_mouse_down {
        state.last_mouse_pos = Some((x, y));
        return;
    }

    #[cfg(target_os = "android")]
    {
        if effective_lookaround_mode(config.free_camera.lookaround_mode) != FreeCameraLookaroundMode::Default {
            state.set_right_mouse_down(false);
            return;
        }
    }

    let Some((last_x, last_y)) = state.last_mouse_pos else {
        state.last_mouse_pos = Some((x, y));
        return;
    };
    state.last_mouse_pos = Some((x, y));
    let dx = (x - last_x) as f32;
    let dy = (y - last_y) as f32;
    let speed = config.free_camera.mouse_speed / 100.0;
    apply_look_delta_locked(&mut state, -dx * speed, -dy * speed, true);
}

pub fn on_mouse_wheel(delta: i16) {
    if !is_game_input_capture_active() {
        return;
    }

    let mut state = STATE.lock().unwrap();
    let step = if delta > 0 { 0.5 } else { -0.5 };
    change_fov_locked(&mut state, step);
}

pub fn tick() {
    let config = Hachimi::instance().config.load();
    let config = &config.free_camera;
    let mut state = STATE.lock().unwrap();

    if RELOAD_CONFIG_REQUESTED.swap(false, Ordering::AcqRel) ||
        (config.enabled && !state.last_enabled) ||
        config.mode != state.last_config_mode
    {
        state.reset_with_config(config);
    }
    state.last_enabled = config.enabled;
    if !config.enabled {
        state.set_right_mouse_down(false);
        #[cfg(target_os = "android")]
        sensor::deactivate();
        return;
    }
    if !matches!(state.scene, CameraScene::Live | CameraScene::Race) {
        state.set_right_mouse_down(false);
        #[cfg(target_os = "android")]
        sensor::deactivate();
        state.last_tick = Instant::now();
        return;
    }
    if state.scene == CameraScene::Race
        && (is_race_suppressed(config)
            || RaceResultScene::is_active())
    {
        state.set_right_mouse_down(false);
        #[cfg(target_os = "android")]
        sensor::deactivate();
        state.last_tick = Instant::now();
        return;
    }
    if state.scene == CameraScene::Race && state.mode != state.last_overlay_mode {
        state.last_overlay_mode = state.mode;
        set_overlay_message(t!(
            "free_camera.overlay_mode",
            mode = mode_label(state.mode)
        ).into_owned());
    }

    poll_unity_gamepad_locked(&mut state, config);

    #[cfg(target_os = "android")]
    {
        let sensor_params = if Gui::is_gui_input_active_atomic() {
            None
        } else {
            match effective_lookaround_mode(config.lookaround_mode) {
                FreeCameraLookaroundMode::Gyroscope => Some((
                    SensorKind::Gyroscope,
                    config.gyro_sensitivity,
                    config.gyro_deadzone,
                )),
                FreeCameraLookaroundMode::Accelerometer => Some((
                    SensorKind::Accelerometer,
                    config.accelero_sensitivity,
                    config.accelero_deadzone,
                )),
                FreeCameraLookaroundMode::Default => None,
            }
        };
        if let Some((kind, sensitivity, deadzone)) = sensor_params {
            state.set_right_mouse_down(false);
            let reset_baseline = state.sensor_reset_baseline;
            state.sensor_reset_baseline = false;
            let (yaw_delta, pitch_delta) = sensor::poll_look_delta(
                kind,
                Screen::get_orientation(),
                sensitivity,
                deadzone,
                reset_baseline,
            );
            if yaw_delta != 0.0 || pitch_delta != 0.0 {
                apply_look_delta_locked(&mut state, yaw_delta, pitch_delta, true);
            }
        } else {
            sensor::deactivate();
        }
    }

    let now = Instant::now();
    let delta = now.duration_since(state.last_tick).as_secs_f32();
    state.last_tick = now;
    let step_scale = (delta / 0.01).clamp(0.25, 4.0);
    let move_step = match state.scene {
        CameraScene::Race => config.race_move_step,
        _ => config.live_move_step,
    } * step_scale;
    let look_step = config.look_step * step_scale;

    apply_input_locked(&mut state, config, move_step, look_step);
}

fn apply_input_locked(
    state: &mut FreeCameraState,
    config: &FreeCameraConfig,
    move_step: f32,
    look_step: f32,
) {
    let mut forward = bool_axis(state.key_state.forward, state.key_state.back);
    let mut side = bool_axis(state.key_state.left, state.key_state.right);
    let mut vertical = bool_axis(state.key_state.up, state.key_state.down);
    let mut look_x = bool_axis(state.key_state.look_left, state.key_state.look_right);
    let mut look_y = bool_axis(state.key_state.look_up, state.key_state.look_down);

    let axes = state.gamepad.axes;
    forward += deadzone(axes.left_y, config.gamepad_deadzone) * config.gamepad_move_speed;
    side -= deadzone(axes.left_x, config.gamepad_deadzone) * config.gamepad_move_speed;
    vertical += (axes.right_trigger - axes.left_trigger) * config.gamepad_move_speed;
    look_x -= deadzone(axes.right_x, config.gamepad_deadzone) * config.gamepad_look_speed;
    look_y += deadzone(axes.right_y, config.gamepad_deadzone) * config.gamepad_look_speed;

    #[cfg(target_os = "android")]
    {
        forward += bool_axis(state.touch_hold.forward, state.touch_hold.back);
        side += bool_axis(state.touch_hold.left, state.touch_hold.right);
        vertical += bool_axis(state.touch_hold.up, state.touch_hold.down);
    }

    if state.gamepad.lb {
        change_fov_locked(state, 0.5 * move_step.max(0.1));
    }
    if state.gamepad.rb {
        change_fov_locked(state, -0.5 * move_step.max(0.1));
    }
    if state.key_state.fov_increase {
        change_fov_locked(state, 0.5 * move_step.max(0.1));
    }
    if state.key_state.fov_decrease {
        change_fov_locked(state, -0.5 * move_step.max(0.1));
    }

    if state.key_state.follow_offset_up {
        adjust_follow_offset_y_locked(state, move_step / 3.0);
    }
    if state.key_state.follow_offset_down {
        adjust_follow_offset_y_locked(state, -move_step / 3.0);
    }
    if state.key_state.follow_offset_left {
        adjust_follow_offset_x_locked(state, move_step * 10.0);
    }
    if state.key_state.follow_offset_right {
        adjust_follow_offset_x_locked(state, -move_step * 10.0);
    }

    if forward.abs() > f32::EPSILON {
        move_forward_locked(state, forward * move_step);
    }
    if side.abs() > f32::EPSILON {
        move_side_locked(state, side * move_step);
    }
    if vertical.abs() > f32::EPSILON {
        move_vertical_locked(state, vertical * move_step);
    }
    if look_x.abs() > f32::EPSILON || look_y.abs() > f32::EPSILON {
        apply_look_delta_locked(state, look_x * look_step, look_y * look_step, false);
    }
}

fn bool_axis(positive: bool, negative: bool) -> f32 {
    positive as i32 as f32 - negative as i32 as f32
}

fn deadzone(value: f32, deadzone: f32) -> f32 {
    if value.abs() < deadzone {
        0.0
    }
    else {
        value
    }
}

fn move_forward_locked(state: &mut FreeCameraState, amount: f32) {
    match state.mode {
        FreeCameraMode::Free => {
            let yaw = state.yaw.to_radians();
            let pitch = state.pitch.to_radians();
            let dir = Vec3::new(
                yaw.sin() * pitch.cos(),
                pitch.sin(),
                -yaw.cos() * pitch.cos(),
            );
            state.free_camera_pos = state.free_camera_pos + dir * amount;
            state.camera_pos = state.free_camera_pos;
            state.camera_look_at = state.camera_look_at + dir * amount;
        },
        FreeCameraMode::SelfieStick => {
            let head_selfie = Hachimi::instance().config.load().free_camera.selfie_use_head_transform;
            if state.scene == CameraScene::Live {
                state.live_follow_offset.z -= amount / 2.0;
            }
            else if head_selfie {
                state.race_follow_offset.z -= amount / 2.0;
            }
            else {
                state.race_follow_offset.z += amount / 2.0;
                state.race_follow_distance += amount / 2.0;
            }
        },
        FreeCameraMode::FirstPerson => {
            if state.scene == CameraScene::Live {
                state.live_first_person_offset.z =
                    (state.live_first_person_offset.z + amount * 0.025).clamp(-1.0, 1.0);
            }
        },
    }
}

fn move_side_locked(state: &mut FreeCameraState, amount: f32) {
    match state.mode {
        FreeCameraMode::Free => {
            let yaw = state.yaw.to_radians();
            let dir = Vec3::new(yaw.cos(), 0.0, yaw.sin());
            state.free_camera_pos = state.free_camera_pos + dir * amount;
            state.camera_pos = state.free_camera_pos;
            state.camera_look_at = state.camera_look_at + dir * amount;
        },
        FreeCameraMode::SelfieStick => {
            let head_selfie = Hachimi::instance().config.load().free_camera.selfie_use_head_transform;
            if state.scene == CameraScene::Live && !head_selfie {
                state.live_follow_lookat_offset.x += amount;
            }
            else {
                adjust_follow_offset_x_locked(state, amount);
            }
        },
        FreeCameraMode::FirstPerson => (),
    }
}

fn move_vertical_locked(state: &mut FreeCameraState, amount: f32) {
    match state.mode {
        FreeCameraMode::Free => {
            state.free_camera_pos.y += amount;
            state.camera_pos.y = state.free_camera_pos.y;
            state.camera_look_at.y += amount;
        },
        FreeCameraMode::SelfieStick => {
            let head_selfie = Hachimi::instance().config.load().free_camera.selfie_use_head_transform;
            if state.scene == CameraScene::Live && !head_selfie {
                state.live_follow_lookat_offset.y += amount / 2.0;
            }
            else {
                adjust_follow_offset_y_locked(state, amount / 2.0);
            }
        },
        FreeCameraMode::FirstPerson => {
            if state.scene == CameraScene::Live {
                state.live_first_person_offset.y =
                    (state.live_first_person_offset.y + amount * 0.025).clamp(-1.0, 1.0);
            }
        },
    }
}

fn apply_look_delta_locked(state: &mut FreeCameraState, yaw_delta: f32, pitch_delta: f32, mouse: bool) {
    match state.mode {
        FreeCameraMode::Free => {
            state.yaw += yaw_delta;
            if state.yaw >= 360.0 {
                state.yaw -= 720.0;
            }
            if state.yaw <= -360.0 {
                state.yaw += 720.0;
            }
            state.pitch = (state.pitch + pitch_delta).clamp(-89.99, 89.99);
            state.update_look_from_angles();
        },
        FreeCameraMode::SelfieStick => {
            if state.scene == CameraScene::Live {
                state.live_follow_offset.x += yaw_delta * 2.0;
                state.live_follow_offset.y += pitch_delta;
            } else {
                state.race_selfie_lookat_offset.x -= yaw_delta;
                state.race_selfie_lookat_offset.y += if mouse { pitch_delta / 2.0 } else { pitch_delta };
            }
        },
        FreeCameraMode::FirstPerson => {
            if state.scene == CameraScene::Race {
                state.race_first_person_lookat_offset.x -= yaw_delta;
                state.race_first_person_lookat_offset.y += pitch_delta;
            }
        },
    }
}

fn adjust_follow_offset_x_locked(state: &mut FreeCameraState, value: f32) {
    if state.scene == CameraScene::Live && state.mode == FreeCameraMode::SelfieStick {
        state.live_follow_offset.x += value * 2.0;
    } else if state.scene == CameraScene::Race && state.mode == FreeCameraMode::SelfieStick {
        state.race_selfie_lookat_offset.x -= value;
        state.race_follow_offset.x += value / 4.0;
    }
}

fn adjust_follow_offset_y_locked(state: &mut FreeCameraState, value: f32) {
    if state.scene == CameraScene::Live && state.mode == FreeCameraMode::SelfieStick {
        state.live_follow_offset.y += value;
    }
    else if state.scene == CameraScene::Race && state.mode == FreeCameraMode::SelfieStick {
        state.race_follow_offset.y += value / 2.0;
    }
}

fn change_fov_locked(state: &mut FreeCameraState, value: f32) {
    match state.scene {
        CameraScene::Live => state.live_fov = (state.live_fov + value).clamp(1.0, 120.0),
        CameraScene::Race => state.race_fov = (state.race_fov + value).clamp(1.0, 120.0),
        CameraScene::None => (),
    }
}

fn cycle_mode_locked(state: &mut FreeCameraState) {
    state.mode = match state.mode {
        FreeCameraMode::Free => FreeCameraMode::SelfieStick,
        FreeCameraMode::SelfieStick => FreeCameraMode::FirstPerson,
        FreeCameraMode::FirstPerson => FreeCameraMode::Free,
    };
    state.camera_rotation = None;
    state.live_follow_target = None;
    state.live_head_part_target = None;
    state.live_follow_precise_target = false;
    state.live_follow_timeline_updated = false;
    state.live_selfie_camera_offset = None;
    state.live_selfie_look_offset = None;
    state.live_selfie_last_head_pos = None;
    state.live_selfie_stabilized_target = None;
    #[cfg(target_os = "android")]
    {
        state.sensor_reset_baseline = true;
    }

    match state.mode {
        FreeCameraMode::Free => {
            state.restore_free_camera_pose();
        },
        FreeCameraMode::SelfieStick => {
            if state.scene == CameraScene::Race && !Hachimi::instance().config.load().free_camera.selfie_use_head_transform {
                update_race_follow_locked(state);
            }
        },
        FreeCameraMode::FirstPerson => (),
    }

    state.last_overlay_mode = state.mode;
    set_overlay_message(t!(
        "free_camera.overlay_mode",
        mode = mode_label(state.mode)
    ).into_owned());
}

fn reverse_locked(state: &mut FreeCameraState) {
    if state.scene == CameraScene::Race {
        state.race_follow_offset.z = -state.race_follow_offset.z;
        state.race_follow_distance = -state.race_follow_distance;
    }
    else if state.scene == CameraScene::Live && state.mode == FreeCameraMode::SelfieStick {
        state.live_follow_offset.z = -state.live_follow_offset.z;
    }
}

fn previous_target_locked(state: &mut FreeCameraState) {
    let old_live_index = state.live_target_position_index;
    let old_race_index = state.race_target_index;

    if state.scene == CameraScene::Race {
        state.race_target_index -= 1;
        if state.race_target_index < -1 {
            state.race_target_index = -1;
        }
        if state.race_target_index != old_race_index {
            set_overlay_message(t!(
                "free_camera.overlay_target",
                target = race_target_label(state.race_target_index)
            ).into_owned());
        }
    }
    else if state.scene == CameraScene::Live &&
        (state.mode == FreeCameraMode::SelfieStick || state.mode == FreeCameraMode::FirstPerson)
    {
        state.live_target_position_index =
            (state.live_target_position_index - 1).rem_euclid(LIVE_POSITION_CHOICES.len() as i32);
        if state.live_target_position_index != old_live_index {
            state.live_follow_target = None;
            state.live_head_part_target = None;
            state.live_follow_precise_target = false;
            state.live_follow_timeline_updated = false;
            state.live_selfie_camera_offset = None;
            state.live_selfie_look_offset = None;
            state.live_selfie_last_head_pos = None;
            state.live_selfie_stabilized_target = None;
            set_overlay_message(t!(
                "free_camera.overlay_target",
                target = live_target_label(state.live_target_position_index)
            ).into_owned());
        }
    }
}

fn next_target_locked(state: &mut FreeCameraState) {
    let old_live_index = state.live_target_position_index;
    let old_race_index = state.race_target_index;

    if state.scene == CameraScene::Race {
        state.race_target_index += 1;
        if state.race_target_index > 17 {
            state.race_target_index = -1;
        }
        if state.race_target_index != old_race_index {
            set_overlay_message(t!(
                "free_camera.overlay_target",
                target = race_target_label(state.race_target_index)
            ).into_owned());
        }
    }
    else if state.scene == CameraScene::Live &&
        (state.mode == FreeCameraMode::SelfieStick || state.mode == FreeCameraMode::FirstPerson)
    {
        state.live_target_position_index =
            (state.live_target_position_index + 1).rem_euclid(LIVE_POSITION_CHOICES.len() as i32);
        if state.live_target_position_index != old_live_index {
            state.live_follow_target = None;
            state.live_head_part_target = None;
            state.live_follow_precise_target = false;
            state.live_follow_timeline_updated = false;
            state.live_selfie_camera_offset = None;
            state.live_selfie_look_offset = None;
            state.live_selfie_last_head_pos = None;
            state.live_selfie_stabilized_target = None;
            set_overlay_message(t!(
                "free_camera.overlay_target",
                target = live_target_label(state.live_target_position_index)
            ).into_owned());
        }
    }
}

fn previous_live_part_locked(state: &mut FreeCameraState) {
    if state.scene != CameraScene::Race && state.mode == FreeCameraMode::SelfieStick {
        let old_index = state.live_target_part_index;
        state.live_target_part_index =
            (state.live_target_part_index - 1).rem_euclid(LIVE_PART_CHOICES.len() as i32);
        if state.live_target_part_index != old_index {
            state.live_follow_target = None;
            state.live_head_part_target = None;
            state.live_follow_precise_target = false;
            state.live_follow_timeline_updated = false;
            state.live_selfie_stabilized_target = None;
            set_overlay_message(t!(
                "free_camera.overlay_part",
                part = live_part_label(state.live_target_part_index)
            ).into_owned());
        }
    }
}

fn next_live_part_locked(state: &mut FreeCameraState) {
    if state.scene != CameraScene::Race && state.mode == FreeCameraMode::SelfieStick {
        let old_index = state.live_target_part_index;
        state.live_target_part_index =
            (state.live_target_part_index + 1).rem_euclid(LIVE_PART_CHOICES.len() as i32);
        if state.live_target_part_index != old_index {
            state.live_follow_target = None;
            state.live_head_part_target = None;
            state.live_follow_precise_target = false;
            state.live_follow_timeline_updated = false;
            state.live_selfie_stabilized_target = None;
            set_overlay_message(t!(
                "free_camera.overlay_part",
                part = live_part_label(state.live_target_part_index)
            ).into_owned());
        }
    }
}

fn current_platform_gamepad_state(_state: &FreeCameraState) -> Option<GamepadSnapshot> {
    #[cfg(target_os = "android")]
    {
        if _state.android_gamepad.seen {
            let gp = _state.android_gamepad;
            return Some(GamepadSnapshot {
                buttons: gp.key_buttons | gp.hat_buttons,
                left_trigger: if gp.digital_lt { gp.axes.left_trigger.max(1.0) } else { gp.axes.left_trigger },
                right_trigger: if gp.digital_rt { gp.axes.right_trigger.max(1.0) } else { gp.axes.right_trigger },
                left_x: gp.axes.left_x,
                left_y: gp.axes.left_y,
                right_x: gp.axes.right_x,
                right_y: gp.axes.right_y,
            });
        }
    }

    current_gamepad_state()
}

fn poll_unity_gamepad_locked(state: &mut FreeCameraState, config: &FreeCameraConfig) {
    let Some(gamepad) = current_platform_gamepad_state(state) else {
        state.gamepad.axes = GamepadAxes::default();
        state.gamepad.lb = false;
        state.gamepad.rb = false;
        state.gamepad.last_buttons = 0;
        return;
    };

    state.gamepad.axes = GamepadAxes {
        left_x: gamepad.left_x,
        left_y: gamepad.left_y,
        right_x: gamepad.right_x,
        right_y: gamepad.right_y,
        left_trigger: gamepad.left_trigger,
        right_trigger: gamepad.right_trigger,
    };
    state.gamepad.lb = gamepad.buttons & LEFT_SHOULDER != 0;
    state.gamepad.rb = gamepad.buttons & RIGHT_SHOULDER != 0;

    let pressed = gamepad.buttons & !state.gamepad.last_buttons;
    state.gamepad.last_buttons = gamepad.buttons;

    for (mask, button) in [
        (BUTTON_SOUTH, GamepadButton::A),
        (BUTTON_EAST, GamepadButton::B),
        (BUTTON_WEST, GamepadButton::X),
        (BUTTON_NORTH, GamepadButton::Y),
        (DPAD_UP, GamepadButton::DpadUp),
        (DPAD_DOWN, GamepadButton::DpadDown),
        (DPAD_LEFT, GamepadButton::DpadLeft),
        (DPAD_RIGHT, GamepadButton::DpadRight),
    ] {
        if pressed & mask != 0 {
            match button {
                GamepadButton::A => request_toggle_live_pause_locked(state),
                GamepadButton::B => reverse_locked(state),
                GamepadButton::X => cycle_mode_locked(state),
                GamepadButton::Y => state.reset_current_mode_camera(config),
                GamepadButton::DpadLeft => previous_target_locked(state),
                GamepadButton::DpadRight => next_target_locked(state),
                GamepadButton::DpadUp => next_live_part_locked(state),
                GamepadButton::DpadDown => previous_live_part_locked(state),
            }
        }
    }
}
pub type DisabledHeadStore = Lazy<Mutex<HashMap<i32, HashSet<usize>>>>;

pub fn new_disabled_head_store() -> Mutex<HashMap<i32, HashSet<usize>>> {
    Mutex::new(HashMap::new())
}

pub fn first_enumerable_item(value: *mut Il2CppObject) -> *mut Il2CppObject {
    let enumerable = IEnumerable::<*mut Il2CppObject>::from(value);
    let Some(enumerator) = enumerable.enumerator() else {
        return null_mut();
    };
    let Some(mut iter) = enumerator.iter() else {
        return null_mut();
    };
    iter.find(|item| !item.is_null()).unwrap_or(null_mut())
}

pub fn hide_head_parts(
    store: &DisabledHeadStore,
    model_controller: *mut Il2CppObject,
    index: i32,
) {
    let owner = ModelController::get_OwnerObject(model_controller);
    if owner.is_null() {
        return;
    }

    let transform = GameObject::get_transform(owner);
    if transform.is_null() {
        return;
    }

    let count = Transform::get_childCount(transform);
    for i in 0..count {
        let child = Transform::GetChild(transform, i);
        if child.is_null() {
            continue;
        }
        let game_object = Component::get_gameObject(child);
        if game_object.is_null() {
            continue;
        }
        let name = Object::get_name(game_object);
        if name.is_null() {
            continue;
        }
        let name = unsafe { (*name).as_utf16str().to_string() };
        if name == "M_Hair" || name == "M_Face" {
            store.lock().unwrap().entry(index).or_default().insert(game_object as usize);
            GameObject::SetActive(game_object, false);
        }
    }
}

pub fn restore_disabled_heads(
    store: &DisabledHeadStore,
    current_index: i32,
    force_all: bool,
) {
    let mut store = store.lock().unwrap();
    let mut restored = Vec::new();

    for (index, objects) in store.iter() {
        if *index == current_index && !force_all {
            continue;
        }

        for obj in objects {
            let obj = *obj as *mut Il2CppObject;
            if Object::IsNativeObjectAlive(obj) {
                GameObject::SetActive(obj, true);
            }
        }
        restored.push(*index);
    }

    for index in restored {
        store.remove(&index);
    }
}
