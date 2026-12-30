use std::sync::atomic::{AtomicI32, Ordering};

use serde::{Deserialize, Serialize};

use crate::{core::Hachimi, il2cpp::{symbols::{get_field_from_name, get_field_value, get_method_addr, set_field_value}, types::*}};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[repr(i32)]
pub enum SpringUpdateMode {
    ModeNormal,
    Mode60FPS,
    SkipFrame,
    SkipFramePostAlways
}

static mut UPDATEMODE_FIELD: *mut FieldInfo = 0 as _;
static DESIRED_UPDATE_MODE: AtomicI32 = AtomicI32::new(-1);

fn set_UpdateMode(this: *mut Il2CppObject, value: &SpringUpdateMode) {
    set_field_value(this, unsafe { UPDATEMODE_FIELD }, value);
}

fn mode_from_i32(value: i32) -> Option<SpringUpdateMode> {
    match value {
        0 => Some(SpringUpdateMode::ModeNormal),
        1 => Some(SpringUpdateMode::Mode60FPS),
        2 => Some(SpringUpdateMode::SkipFrame),
        3 => Some(SpringUpdateMode::SkipFramePostAlways),
        _ => None,
    }
}

/// Cache the configured mode so already-initialized controllers pick up a
/// config change without needing a restart.
pub(crate) fn sync_update_mode() {
    let desired = Hachimi::instance().config.load().physics_update_mode
        .map(|mode| mode as i32)
        .unwrap_or(-1);
    DESIRED_UPDATE_MODE.store(desired, Ordering::Relaxed);
}

type InitFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn Init(this: *mut Il2CppObject) {
    get_orig_fn!(Init, InitFn)(this);

    if let Some(mode) = Hachimi::instance().config.load().physics_update_mode.as_ref() {
        set_UpdateMode(this, mode);
    }
}

type UpdateSpringThreadFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn UpdateSpringThread(this: *mut Il2CppObject) {
    let field = unsafe { UPDATEMODE_FIELD };
    let desired = DESIRED_UPDATE_MODE.load(Ordering::Relaxed);
    if desired >= 0 && !field.is_null() {
        let current: SpringUpdateMode = get_field_value(this, field);
        if current as i32 != desired {
            if let Some(mode) = mode_from_i32(desired) {
                set_UpdateMode(this, &mode);
            }
        }
    }

    get_orig_fn!(UpdateSpringThread, UpdateSpringThreadFn)(this);
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, CySpringController);

    let Init_addr = get_method_addr(CySpringController, c"Init", 0);

    new_hook!(Init_addr, Init);

    let UpdateSpringThread_addr = get_method_addr(CySpringController, c"UpdateSpringThread", 0);
    new_hook!(UpdateSpringThread_addr, UpdateSpringThread);

    unsafe {
        UPDATEMODE_FIELD = get_field_from_name(CySpringController, c"<UpdateMode>k__BackingField");
    }
}