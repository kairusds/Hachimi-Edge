use crate::core::free_camera::{self, CameraScene};
use crate::il2cpp::{
    api::il2cpp_resolve_icall,
    hook::umamusume::{RaceCameraManager, RaceResultScene},
    symbols::get_method_addr,
    types::*,
};

type CameraGetFloatFn = extern "C" fn(this: *mut Il2CppObject) -> f32;
type CameraSetFloatFn = extern "C" fn(this: *mut Il2CppObject, value: f32);

static mut SET_FIELD_OF_VIEW_ADDR: usize = 0;
impl_addr_wrapper_fn!(set_fieldOfView, SET_FIELD_OF_VIEW_ADDR, (), this: *mut Il2CppObject, value: f32);
def_method_wrapper_fn!(get_cullingMask, GET_CULLING_MASK_ADDR, i32, this: *mut Il2CppObject);
def_method_wrapper_fn!(set_cullingMask, SET_CULLING_MASK_ADDR, (), this: *mut Il2CppObject, value: i32);
def_method_wrapper_fn!(get_depth, GET_DEPTH_ADDR, f32, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_targetTexture, GET_TARGET_TEXTURE_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_clearFlags, GET_CLEAR_FLAGS_ADDR, i32, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_fieldOfView, GET_FIELD_OF_VIEW_ADDR, f32, this: *mut Il2CppObject);

pub fn get_fieldOfView_raw(this: *mut Il2CppObject) -> f32 {
    get_orig_fn!(Camera_get_fieldOfView, CameraGetFloatFn)(this)
}

pub fn get_nearClipPlane_raw(this: *mut Il2CppObject) -> f32 {
    get_orig_fn!(Camera_get_nearClipPlane, CameraGetFloatFn)(this)
}

pub fn set_nearClipPlane_raw(this: *mut Il2CppObject, value: f32) {
    get_orig_fn!(Camera_set_nearClipPlane, CameraSetFloatFn)(this, value);
}

pub fn get_farClipPlane_raw(this: *mut Il2CppObject) -> f32 {
    get_orig_fn!(Camera_get_farClipPlane, CameraGetFloatFn)(this)
}

pub fn set_farClipPlane_raw(this: *mut Il2CppObject, value: f32) {
    get_orig_fn!(Camera_set_farClipPlane, CameraSetFloatFn)(this, value);
}

fn should_override_camera(this: *mut Il2CppObject) -> bool {
    if free_camera::is_scene_enabled(CameraScene::Live) {
        return true;
    }
    free_camera::is_scene_enabled(CameraScene::Race)
        && !RaceResultScene::is_active()
        && RaceCameraManager::is_managed_race_camera(this)
}

extern "C" fn Camera_get_fieldOfView(this: *mut Il2CppObject) -> f32 {
    if should_override_camera(this) {
        let scene = free_camera::scene();
        if let Some(fov) = free_camera::fov_for_scene(scene) {
            return fov;
        }
    }
    get_orig_fn!(Camera_get_fieldOfView, CameraGetFloatFn)(this)
}

extern "C" fn Camera_set_nearClipPlane(this: *mut Il2CppObject, mut value: f32) {
    if should_override_camera(this) {
        value = 0.001;
    }
    get_orig_fn!(Camera_set_nearClipPlane, CameraSetFloatFn)(this, value);
}

extern "C" fn Camera_get_nearClipPlane(this: *mut Il2CppObject) -> f32 {
    if should_override_camera(this) {
        return 0.001;
    }
    get_orig_fn!(Camera_get_nearClipPlane, CameraGetFloatFn)(this)
}

extern "C" fn Camera_set_farClipPlane(this: *mut Il2CppObject, mut value: f32) {
    if should_override_camera(this) {
        value = 2500.0;
    }
    get_orig_fn!(Camera_set_farClipPlane, CameraSetFloatFn)(this, value);
}

extern "C" fn Camera_get_farClipPlane(this: *mut Il2CppObject) -> f32 {
    if should_override_camera(this) {
        return 2500.0;
    }
    get_orig_fn!(Camera_get_farClipPlane, CameraGetFloatFn)(this)
}

pub fn init(UnityEngine_CoreModule: *const Il2CppImage) {
    get_class_or_return!(UnityEngine_CoreModule, "UnityEngine", Camera);

    unsafe {
        SET_FIELD_OF_VIEW_ADDR = il2cpp_resolve_icall(c"UnityEngine.Camera::set_fieldOfView(System.Single)".as_ptr());
        GET_CULLING_MASK_ADDR = get_method_addr(Camera, c"get_cullingMask", 0);
        SET_CULLING_MASK_ADDR = get_method_addr(Camera, c"set_cullingMask", 1);
        GET_DEPTH_ADDR = get_method_addr(Camera, c"get_depth", 0);
        GET_TARGET_TEXTURE_ADDR = get_method_addr(Camera, c"get_targetTexture", 0);
        GET_CLEAR_FLAGS_ADDR = get_method_addr(Camera, c"get_clearFlags", 0);
        GET_FIELD_OF_VIEW_ADDR = get_method_addr(Camera, c"get_fieldOfView", 0);
    }

    let get_fieldOfView_addr = il2cpp_resolve_icall(c"UnityEngine.Camera::get_fieldOfView()".as_ptr());
    new_hook!(get_fieldOfView_addr, Camera_get_fieldOfView);

    let set_nearClipPlane_addr = il2cpp_resolve_icall(c"UnityEngine.Camera::set_nearClipPlane(System.Single)".as_ptr());
    new_hook!(set_nearClipPlane_addr, Camera_set_nearClipPlane);

    let get_nearClipPlane_addr = il2cpp_resolve_icall(c"UnityEngine.Camera::get_nearClipPlane()".as_ptr());
    new_hook!(get_nearClipPlane_addr, Camera_get_nearClipPlane);

    let set_farClipPlane_addr = il2cpp_resolve_icall(c"UnityEngine.Camera::set_farClipPlane(System.Single)".as_ptr());
    new_hook!(set_farClipPlane_addr, Camera_set_farClipPlane);

    let get_farClipPlane_addr = il2cpp_resolve_icall(c"UnityEngine.Camera::get_farClipPlane()".as_ptr());
    new_hook!(get_farClipPlane_addr, Camera_get_farClipPlane);
}
