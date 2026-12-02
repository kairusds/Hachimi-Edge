use std::{
    cell::RefCell,
    f32::consts::PI,
    ffi::{c_char, c_int, c_void, CString},
    ptr::{null, null_mut},
};

use once_cell::sync::OnceCell;

use crate::{
    android::game_impl,
    il2cpp::types::{
        ScreenOrientation,
        ScreenOrientation_LandscapeLeft,
        ScreenOrientation_LandscapeRight,
        ScreenOrientation_PortraitUpsideDown,
    },
};

#[repr(C)]
struct ALooper {
    _unused: [u8; 0],
}

#[repr(C)]
struct ASensorManager {
    _unused: [u8; 0],
}

#[repr(C)]
struct ASensor {
    _unused: [u8; 0],
}

#[repr(C)]
struct ASensorEventQueue {
    _unused: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ASensorEvent {
    version: i32,
    sensor: i32,
    sensor_type: i32,
    reserved0: i32,
    timestamp: i64,
    data: [f32; 16],
    flags: u32,
    reserved1: [i32; 3],
}

impl Default for ASensorEvent {
    fn default() -> Self {
        Self {
            version: 0,
            sensor: 0,
            sensor_type: 0,
            reserved0: 0,
            timestamp: 0,
            data: [0.0; 16],
            flags: 0,
            reserved1: [0; 3],
        }
    }
}

const _: () = assert!(std::mem::size_of::<ASensorEvent>() == 104);

const ALOOPER_PREPARE_ALLOW_NON_CALLBACKS: c_int = 1;
const ASENSOR_TYPE_ACCELEROMETER: c_int = 1;
const ASENSOR_TYPE_GYROSCOPE: c_int = 4;
const LOOPER_IDENT: c_int = 0x4843_534E;
const MAX_DRAIN_CALLS: usize = 512;
const MAX_ZERO_READS: u8 = 4;
const MAX_EVENT_DT_SEC: f32 = 0.1;
const FAST_EVENT_PERIOD_US: i32 = 1_000;
const UNPRIVILEGED_EVENT_PERIOD_US: i32 = 5_000;
const FALLBACK_EVENT_PERIOD_US: i32 = 10_000;
const GRAVITY_MAG: f32 = 9.80665;
const ACCEL_GRAV_TAU_SEC: f32 = 0.03;
const ACCEL_GRAV_ERR_SCALE: f32 = 0.05;
const ACCEL_ONE_EURO_MIN_CUTOFF: f32 = 0.5;
const ACCEL_ONE_EURO_BETA: f32 = 8.0;
const ACCEL_ONE_EURO_D_CUTOFF: f32 = 1.0;
const RAD_TO_DEG: f32 = 180.0 / PI;

#[link(name = "android")]
extern "C" {
    fn ALooper_forThread() -> *mut ALooper;
    fn ALooper_prepare(opts: c_int) -> *mut ALooper;
    fn ASensorManager_getInstanceForPackage(package_name: *const c_char) -> *mut ASensorManager;
    fn ASensorManager_getDefaultSensor(manager: *mut ASensorManager, sensor_type: c_int) -> *const ASensor;
    fn ASensorManager_createEventQueue(
        manager: *mut ASensorManager,
        looper: *mut ALooper,
        ident: c_int,
        callback: Option<extern "C" fn(c_int, c_int, *mut c_void) -> c_int>,
        data: *mut c_void,
    ) -> *mut ASensorEventQueue;
    fn ASensor_getMinDelay(sensor: *const ASensor) -> c_int;
    fn ASensorEventQueue_registerSensor(
        queue: *mut ASensorEventQueue,
        sensor: *const ASensor,
        sampling_period_us: i32,
        max_batch_report_latency_us: i64,
    ) -> c_int;
    fn ASensorEventQueue_enableSensor(queue: *mut ASensorEventQueue, sensor: *const ASensor) -> c_int;
    fn ASensorEventQueue_disableSensor(queue: *mut ASensorEventQueue, sensor: *const ASensor) -> c_int;
    fn ASensorEventQueue_setEventRate(queue: *mut ASensorEventQueue, sensor: *const ASensor, usec: i32) -> c_int;
    fn ASensorEventQueue_hasEvents(queue: *mut ASensorEventQueue) -> c_int;
    fn ASensorEventQueue_getEvents(queue: *mut ASensorEventQueue, events: *mut ASensorEvent, count: usize) -> isize;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SensorAvailability {
    pub has_gyroscope: bool,
    pub has_accelerometer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SensorKind {
    Gyroscope,
    Accelerometer,
}

static AVAILABILITY: OnceCell<SensorAvailability> = OnceCell::new();

fn sensor_manager() -> *mut ASensorManager {
    let pkg = game_impl::get_package_name();
    let Ok(pkg_cstr) = CString::new(pkg) else {
        return null_mut();
    };
    unsafe { ASensorManager_getInstanceForPackage(pkg_cstr.as_ptr()) }
}

pub fn availability() -> SensorAvailability {
    *AVAILABILITY.get_or_init(|| {
        let manager = sensor_manager();
        if manager.is_null() {
            return SensorAvailability::default();
        }
        let has_gyroscope = unsafe {
            !ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_GYROSCOPE).is_null()
        };
        let has_accelerometer = unsafe {
            !ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_ACCELEROMETER).is_null()
        };
        SensorAvailability {
            has_gyroscope,
            has_accelerometer,
        }
    })
}

fn remap_to_screen(x: f32, y: f32, z: f32, orientation: ScreenOrientation) -> (f32, f32, f32) {
    match orientation {
        ScreenOrientation_LandscapeLeft => (-y, x, z),
        ScreenOrientation_LandscapeRight => (y, -x, z),
        ScreenOrientation_PortraitUpsideDown => (-x, -y, z),
        _ => (x, y, z),
    }
}

fn apply_deadzone(value: f32, threshold: f32) -> f32 {
    if value.abs() <= threshold {
        0.0
    } else if value > 0.0 {
        value - threshold
    } else {
        value + threshold
    }
}

fn smoothing_alpha(dt: f32, cutoff_hz: f32) -> f32 {
    let r = 2.0 * PI * cutoff_hz * dt;
    r / (r + 1.0)
}

struct SensorTracker {
    manager: *mut ASensorManager,
    queue: *mut ASensorEventQueue,
    gyro_sensor: *const ASensor,
    accel_sensor: *const ASensor,
    active: Option<SensorKind>,
    last_timestamp: Option<i64>,
    last_orientation: Option<ScreenOrientation>,
    accel_filtered: Option<[f32; 3]>,
    accel_prev_raw: Option<(f32, f32)>,
    accel_dx: (f32, f32),
    accel_one_euro: Option<(f32, f32)>,
    accel_prev_angles: Option<(f32, f32)>,
}

impl SensorTracker {
    const fn new() -> Self {
        Self {
            manager: null_mut(),
            queue: null_mut(),
            gyro_sensor: null(),
            accel_sensor: null(),
            active: None,
            last_timestamp: None,
            last_orientation: None,
            accel_filtered: None,
            accel_prev_raw: None,
            accel_dx: (0.0, 0.0),
            accel_one_euro: None,
            accel_prev_angles: None,
        }
    }

    fn ensure_queue(&mut self) -> bool {
        if !self.queue.is_null() {
            return true;
        }

        let manager = sensor_manager();
        if manager.is_null() {
            return false;
        }

        let mut looper = unsafe { ALooper_forThread() };
        if looper.is_null() {
            looper = unsafe { ALooper_prepare(ALOOPER_PREPARE_ALLOW_NON_CALLBACKS) };
        }

        if looper.is_null() {
            return false;
        }

        let queue = unsafe {
            ASensorManager_createEventQueue(manager, looper, LOOPER_IDENT, None, null_mut())
        };

        if queue.is_null() {
            return false;
        }

        self.manager = manager;
        self.queue = queue;
        self.gyro_sensor = unsafe { ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_GYROSCOPE) };
        self.accel_sensor = unsafe { ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_ACCELEROMETER) };
        true
    }

    fn sensor_ptr(&self, kind: SensorKind) -> *const ASensor {
        match kind {
            SensorKind::Gyroscope => self.gyro_sensor,
            SensorKind::Accelerometer => self.accel_sensor,
        }
    }

    fn drain_queue(&self) {
        if self.queue.is_null() {
            return;
        }
        let mut discard = [ASensorEvent::default(); 32];
        let mut zero_reads = 0u8;
        for _ in 0..MAX_DRAIN_CALLS {
            let count = unsafe {
                ASensorEventQueue_getEvents(self.queue, discard.as_mut_ptr(), discard.len())
            };
            if count < 0 {
                break;
            }
            if count == 0 {
                zero_reads += 1;
                if zero_reads >= MAX_ZERO_READS || unsafe { ASensorEventQueue_hasEvents(self.queue) } <= 0 {
                    break;
                }
                continue;
            }
            zero_reads = 0;
        }
    }

    fn next_dt(&mut self, timestamp: i64) -> f32 {
        let dt = match self.last_timestamp {
            Some(prev) if timestamp > prev => {
                let raw = (timestamp - prev) as f32 * 1e-9;
                if raw > MAX_EVENT_DT_SEC {
                    0.0
                } else {
                    raw
                }
            }
            _ => 0.0,
        };
        self.last_timestamp = Some(timestamp);
        dt
    }

    fn reset_accel_state(&mut self) {
        self.accel_filtered = None;
        self.accel_prev_raw = None;
        self.accel_dx = (0.0, 0.0);
        self.accel_one_euro = None;
        self.accel_prev_angles = None;
    }

    fn reset_state(&mut self) {
        self.last_timestamp = None;
        self.last_orientation = None;
        self.reset_accel_state();
    }

    fn deactivate(&mut self) {
        if let Some(prev) = self.active.take() {
            let ptr = self.sensor_ptr(prev);
            if !self.queue.is_null() && !ptr.is_null() {
                unsafe {
                    ASensorEventQueue_disableSensor(self.queue, ptr);
                }
            }
            self.drain_queue();
        }
        self.reset_state();
    }

    fn activate(&mut self, kind: SensorKind) -> bool {
        if self.active == Some(kind) {
            return true;
        }
        if !self.ensure_queue() {
            return false;
        }
        self.deactivate();
        let ptr = self.sensor_ptr(kind);
        if ptr.is_null() {
            return false;
        }

        let min_delay = unsafe { ASensor_getMinDelay(ptr) }.max(0);
        let fast_us = min_delay.max(FAST_EVENT_PERIOD_US);
        let unprivileged_us = min_delay.max(UNPRIVILEGED_EVENT_PERIOD_US);
        let fallback_us = min_delay.max(FALLBACK_EVENT_PERIOD_US);

        let registered = unsafe { ASensorEventQueue_registerSensor(self.queue, ptr, fast_us, 0) } >= 0 || (unprivileged_us > fast_us
            && unsafe { ASensorEventQueue_registerSensor(self.queue, ptr, unprivileged_us, 0) } >= 0);
        if !registered {
            let enabled = unsafe { ASensorEventQueue_enableSensor(self.queue, ptr) };
            if enabled < 0 {
                return false;
            }
            unsafe {
                if ASensorEventQueue_setEventRate(self.queue, ptr, fast_us) < 0 && ASensorEventQueue_setEventRate(self.queue, ptr, unprivileged_us) < 0 {
                    ASensorEventQueue_setEventRate(self.queue, ptr, fallback_us);
                }
            }
        }

        self.drain_queue();
        self.active = Some(kind);
        self.reset_state();
        true
    }

    fn poll(
        &mut self,
        kind: SensorKind,
        orientation: ScreenOrientation,
        sensitivity: f32,
        deadzone: f32,
        reset_baseline: bool,
    ) -> (f32, f32) {
        if !self.activate(kind) {
            return (0.0, 0.0);
        }
        if reset_baseline || self.last_orientation != Some(orientation) {
            self.reset_accel_state();
            self.last_orientation = Some(orientation);
        }

        let sens_scale = (sensitivity / 10.0).clamp(0.1, 10.0);
        let dz = deadzone.max(0.0);
        let mut events = [ASensorEvent::default(); 32];
        let mut yaw_delta = 0.0f32;
        let mut pitch_delta = 0.0f32;
        let mut accel_dt = 0.0f32;
        let mut accel_updated = false;

        let mut zero_reads = 0u8;
        for _ in 0..MAX_DRAIN_CALLS {
            let count = unsafe {
                ASensorEventQueue_getEvents(self.queue, events.as_mut_ptr(), events.len())
            };

            if count < 0 {
                break;
            }
            if count == 0 {
                zero_reads += 1;
                if zero_reads >= MAX_ZERO_READS || unsafe { ASensorEventQueue_hasEvents(self.queue) } <= 0 {
                    break;
                }
                continue;
            }
            zero_reads = 0;

            for ev in &events[..(count as usize).min(events.len())] {
                match kind {
                    SensorKind::Gyroscope if ev.sensor_type == ASENSOR_TYPE_GYROSCOPE => {
                        let dt = self.next_dt(ev.timestamp);
                        if dt <= 0.0 {
                            continue;
                        }
                        let (wx, wy, _) = remap_to_screen(ev.data[0], ev.data[1], ev.data[2], orientation);
                        let yaw_rate = apply_deadzone(wy, dz);
                        let pitch_rate = apply_deadzone(wx, dz);
                        yaw_delta += yaw_rate * dt * RAD_TO_DEG * sens_scale;
                        pitch_delta += pitch_rate * dt * RAD_TO_DEG * sens_scale;
                    }

                    SensorKind::Accelerometer if ev.sensor_type == ASENSOR_TYPE_ACCELEROMETER => {
                        let dt = self.next_dt(ev.timestamp);
                        let (sx, sy, sz) = remap_to_screen(ev.data[0], ev.data[1], ev.data[2], orientation);
                        let mag = (sx * sx + sy * sy + sz * sz).sqrt();
                        if mag < 1.0 {
                            continue;
                        }

                        let norm = [sx / mag, sy / mag, sz / mag];
                        let grav_err = (mag - GRAVITY_MAG).abs() / GRAVITY_MAG;
                        let grav_ratio = grav_err / ACCEL_GRAV_ERR_SCALE;
                        let grav_weight = 1.0 / (1.0 + grav_ratio * grav_ratio);
                        let alpha = if dt > 0.0 {
                            (dt / (ACCEL_GRAV_TAU_SEC + dt)) * grav_weight
                        } else {
                            1.0
                        };
                        let filt = match self.accel_filtered {
                            Some(prev) => [
                                prev[0] + (norm[0] - prev[0]) * alpha,
                                prev[1] + (norm[1] - prev[1]) * alpha,
                                prev[2] + (norm[2] - prev[2]) * alpha,
                            ],
                            None => norm,
                        };
                        self.accel_filtered = Some(filt);
                        accel_dt += dt;
                        accel_updated = true;
                    }
                    _ => {}
                }
            }
        }

        if kind == SensorKind::Accelerometer && accel_updated {
            if let Some(filt) = self.accel_filtered {
                let raw_roll = filt[0].atan2(filt[1].hypot(filt[2]));
                let raw_pitch = filt[2].atan2(filt[0].hypot(filt[1]));
                if accel_dt > 0.0 {
                    if let (Some((prev_raw_roll, prev_raw_pitch)), Some((oe_roll, oe_pitch))) =
                        (self.accel_prev_raw, self.accel_one_euro)
                    {
                        let d_roll = (raw_roll - prev_raw_roll) / accel_dt;
                        let d_pitch = (raw_pitch - prev_raw_pitch) / accel_dt;
                        let a_d = smoothing_alpha(accel_dt, ACCEL_ONE_EURO_D_CUTOFF);
                        self.accel_dx = (
                            self.accel_dx.0 + (d_roll - self.accel_dx.0) * a_d,
                            self.accel_dx.1 + (d_pitch - self.accel_dx.1) * a_d,
                        );
                        let speed = self.accel_dx.0.hypot(self.accel_dx.1);
                        let cutoff = ACCEL_ONE_EURO_MIN_CUTOFF + ACCEL_ONE_EURO_BETA * speed;
                        let a = smoothing_alpha(accel_dt, cutoff);
                        let filt_roll = oe_roll + (raw_roll - oe_roll) * a;
                        let filt_pitch = oe_pitch + (raw_pitch - oe_pitch) * a;
                        self.accel_one_euro = Some((filt_roll, filt_pitch));
                        self.accel_prev_raw = Some((raw_roll, raw_pitch));
                        if let Some((prev_roll, prev_pitch)) = self.accel_prev_angles {
                            let yaw_rate = apply_deadzone((filt_roll - prev_roll) / accel_dt, dz);
                            let pitch_rate = apply_deadzone((filt_pitch - prev_pitch) / accel_dt, dz);
                            yaw_delta = yaw_rate * accel_dt * RAD_TO_DEG * sens_scale;
                            pitch_delta = pitch_rate * accel_dt * RAD_TO_DEG * sens_scale;
                        }
                        self.accel_prev_angles = Some((filt_roll, filt_pitch));
                    } else {
                        self.accel_prev_raw = Some((raw_roll, raw_pitch));
                        self.accel_dx = (0.0, 0.0);
                        self.accel_one_euro = Some((raw_roll, raw_pitch));
                        self.accel_prev_angles = Some((raw_roll, raw_pitch));
                    }
                } else {
                    self.accel_prev_raw = Some((raw_roll, raw_pitch));
                    self.accel_dx = (0.0, 0.0);
                    self.accel_one_euro = Some((raw_roll, raw_pitch));
                    self.accel_prev_angles = Some((raw_roll, raw_pitch));
                }
            }
        }

        (yaw_delta, pitch_delta)
    }
}

thread_local! {
    static TRACKER: RefCell<SensorTracker> = const { RefCell::new(SensorTracker::new()) };
}

pub fn deactivate() {
    TRACKER.with(|tracker| tracker.borrow_mut().deactivate());
}

pub fn poll_look_delta(
    kind: SensorKind,
    orientation: ScreenOrientation,
    sensitivity: f32,
    deadzone: f32,
    reset_baseline: bool,
) -> (f32, f32) {
    TRACKER.with(|tracker| {
        tracker
            .borrow_mut()
            .poll(kind, orientation, sensitivity, deadzone, reset_baseline)
    })
}
