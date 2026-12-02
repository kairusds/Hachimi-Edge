use crate::{
    core::{game::Region, free_camera::{self, CameraScene}, Hachimi},
    il2cpp::{
        symbols::get_method_addr,
        types::*,
    },
};

def_method_wrapper_fn!(set_ApplyNoise, SET_APPLY_NOISE_ADDR, (), this: *mut Il2CppObject, value: bool);

type AlterUpdateFn = extern "C" fn(this: *mut Il2CppObject, live_time: f32);
extern "C" fn AlterUpdate(this: *mut Il2CppObject, live_time: f32) {
    if free_camera::is_scene_enabled(CameraScene::Live) {
        free_camera::debug_log_live_hook_once(1 << 2, "LiveTimelineCamera::AlterUpdate");
        set_ApplyNoise(this, false);
        return;
    }
    get_orig_fn!(AlterUpdate, AlterUpdateFn)(this, live_time);
}

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }
    get_class_or_return!(umamusume, "Gallop.Live", LiveTimelineCamera);

    unsafe {
        SET_APPLY_NOISE_ADDR = get_method_addr(LiveTimelineCamera, c"set_ApplyNoise", 1);
    }

    let alter_update_addr = get_method_addr(LiveTimelineCamera, c"AlterUpdate", 1);
    new_hook!(alter_update_addr, AlterUpdate);
}
