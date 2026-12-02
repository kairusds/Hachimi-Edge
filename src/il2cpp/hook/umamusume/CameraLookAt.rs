use crate::{
    core::{game::Region, free_camera::{self, CameraScene}, Hachimi},
    il2cpp::{
        symbols::get_method_addr,
        types::*,
    },
};

type UpdateCameraFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn UpdateCamera(this: *mut Il2CppObject) {
    if free_camera::is_scene_enabled(CameraScene::Live) {
        free_camera::debug_log_live_hook_once(1 << 0, "CameraLookAt::UpdateCamera");
        return;
    }
    get_orig_fn!(UpdateCamera, UpdateCameraFn)(this);
}

type LateUpdateFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn LateUpdate(this: *mut Il2CppObject) {
    if free_camera::is_scene_enabled(CameraScene::Live) {
        free_camera::debug_log_live_hook_once(1 << 1, "CameraLookAt::LateUpdate");
        return;
    }
    get_orig_fn!(LateUpdate, LateUpdateFn)(this);
}

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }
    get_class_or_return!(umamusume, "Gallop.Live", CameraLookAt);

    let update_camera_addr = get_method_addr(CameraLookAt, c"UpdateCamera", 0);
    new_hook!(update_camera_addr, UpdateCamera);

    let late_update_addr = get_method_addr(CameraLookAt, c"LateUpdate", 0);
    new_hook!(late_update_addr, LateUpdate);
}
