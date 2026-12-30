use crate::{
    core::Hachimi,
    il2cpp::{
        symbols::{get_field_from_name, get_method_addr, set_static_field_value},
        types::*
    }
};

type UpdateForceFn = extern "C" fn(
    cloth_working: *mut std::ffi::c_void, stiffness_force_rate: f32, drag_force_rate: f32,
    gravity_rate: f32, wind_power: Vector3_t, wind_strength: f32,
    position_diff: Vector3_t, frame_scale: f32
);

extern "C" fn UpdateForce(
    cloth_working: *mut std::ffi::c_void, stiffness_force_rate: f32, drag_force_rate: f32,
    gravity_rate: f32, wind_power: Vector3_t, wind_strength: f32,
    position_diff: Vector3_t, mut frame_scale: f32
) {
    let config = Hachimi::instance().config.load();
    // Current game builds already implement 60 FPS integration in
    // UpdateNativeClothInternalMono and pass the frame scale they expect to
    // UpdateForce (30.0). The post-2026-12 game update also routes cloth
    // simulation through the native CySpring plugin, bypassing this hook;
    // sync_native_mode disables that path while Mode60FPS is selected.
    // 150.0 was calibrated on TW Komoe at 100 FPS and can be tuned live from
    // the config editor, since the new game's managed integration needs a
    // larger scale than the old fixed 60.0 to keep the original cloth feel.
    if config.physics_update_mode == Some(super::CySpringController::SpringUpdateMode::Mode60FPS) {
        frame_scale = config.cyspring_frame_scale.clamp(10.0, 500.0);
    }

    get_orig_fn!(UpdateForce, UpdateForceFn)(
        cloth_working, stiffness_force_rate, drag_force_rate,
        gravity_rate, wind_power, wind_strength, position_diff, frame_scale
    );
}

static mut IS_NATIVE_FIELD: *mut FieldInfo = std::ptr::null_mut();

/// Mode60FPS is implemented by Hachimi's managed UpdateForce hook. Newer game
/// builds route cloth simulation through the native CySpring plugin instead,
/// which bypasses UpdateForce. Disable the native path while Mode60FPS is
/// selected so the managed 60 FPS update mode and frame-scale hook are used.
pub(crate) fn sync_native_mode() {
    let is_native = Hachimi::instance().config.load().physics_update_mode
        != Some(super::CySpringController::SpringUpdateMode::Mode60FPS);

    unsafe {
        if !IS_NATIVE_FIELD.is_null() {
            set_static_field_value(IS_NATIVE_FIELD, is_native);
        }
    }

    super::CySpringController::sync_update_mode();
}

type CySpringNativeCctorFn = extern "C" fn();
extern "C" fn CySpringNative_Cctor() {
    get_orig_fn!(CySpringNative_Cctor, CySpringNativeCctorFn)();
    sync_native_mode();
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, CySpringNative);
    let UpdateForce_addr = get_method_addr(CySpringNative, c"UpdateForce", 8);
    new_hook!(UpdateForce_addr, UpdateForce);

    let cctor_addr = get_method_addr(CySpringNative, c".cctor", 0);
    new_hook!(cctor_addr, CySpringNative_Cctor);

    unsafe {
        IS_NATIVE_FIELD = get_field_from_name(CySpringNative, c"isNative");
    }
    sync_native_mode();
}
