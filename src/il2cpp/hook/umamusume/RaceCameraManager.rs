use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};

use once_cell::sync::Lazy;

use crate::{
    core::free_camera::{self, CameraScene},
    il2cpp::{
        hook::UnityEngine_CoreModule::{Camera, Transform},
        symbols::{get_field_from_name, get_method_addr, get_method_overload_addr},
        types::*,
    },
};

static MANAGED_RACE_CAMERAS: [AtomicUsize; 4] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];
static SAVED_RACE_CAMERA_PARAMS: Lazy<Mutex<Vec<(usize, f32, f32, f32)>>> = Lazy::new(|| Mutex::new(Vec::new()));

def_field_object_accessors!(get get__currentCamera, CURRENT_CAMERA_FIELD, Il2CppObject);
def_field_object_accessors!(get get__mainCamera, MAIN_CAMERA_FIELD, Il2CppObject);
def_field_object_accessors!(get get__raceEnvCamera, RACE_ENV_CAMERA_FIELD, Il2CppObject);
def_field_object_accessors!(get get__currentMainMultiCamera, CURRENT_MAIN_MULTI_CAMERA_FIELD, Il2CppObject);

fn race_cameras(this: *mut Il2CppObject) -> [*mut Il2CppObject; 4] {
    [
        get__currentCamera(this),
        get__mainCamera(this),
        get__raceEnvCamera(this),
        get__currentMainMultiCamera(this),
    ]
}

fn record_managed_race_cameras(cams: &[*mut Il2CppObject; 4]) {
    for (slot, &cam) in MANAGED_RACE_CAMERAS.iter().zip(cams.iter()) {
        slot.store(cam as usize, Ordering::Release);
    }
}

pub fn is_managed_race_camera(cam: *mut Il2CppObject) -> bool {
    if cam.is_null() {
        return false;
    }
    let cam_ptr = cam as usize;
    MANAGED_RACE_CAMERAS
        .iter()
        .any(|slot| slot.load(Ordering::Acquire) == cam_ptr)
}

pub fn clear_managed_race_cameras() {
    for slot in &MANAGED_RACE_CAMERAS {
        slot.store(0, Ordering::Release);
    }
    SAVED_RACE_CAMERA_PARAMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn save_race_camera_params(cams: &[*mut Il2CppObject; 4]) {
    let mut saved = SAVED_RACE_CAMERA_PARAMS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &cam in cams {
        if cam.is_null() {
            continue;
        }
        let cam_ptr = cam as usize;
        if saved.iter().any(|&(p, _, _, _)| p == cam_ptr) {
            continue;
        }
        let fov = Camera::get_fieldOfView_raw(cam);
        let near = Camera::get_nearClipPlane_raw(cam);
        let far = Camera::get_farClipPlane_raw(cam);
        saved.push((cam_ptr, fov, near, far));
    }
}

fn restore_race_camera_params(cams: &[*mut Il2CppObject; 4]) {
    let saved = {
        let mut guard = SAVED_RACE_CAMERA_PARAMS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return;
        }
        std::mem::take(&mut *guard)
    };
    for (cam_ptr, fov, near, far) in saved {
        if let Some(&cam) = cams.iter().find(|&&c| !c.is_null() && c as usize == cam_ptr) {
            Camera::set_fieldOfView(cam, fov);
            Camera::set_nearClipPlane_raw(cam, near);
            Camera::set_farClipPlane_raw(cam, far);
        }
    }
}

fn apply_race_free_camera_fov(this: *mut Il2CppObject) {
    if this.is_null() {
        return;
    }
    let Some(fov) = free_camera::fov_for_scene(CameraScene::Race) else {
        return;
    };
    for cam in race_cameras(this) {
        if !cam.is_null() {
            Camera::set_fieldOfView(cam, fov);
        }
    }
}

type NoArgsFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn RaceCameraManager_AlterLateUpdate(this: *mut Il2CppObject) {
    let cams = if this.is_null() {
        [std::ptr::null_mut(); 4]
    } else {
        race_cameras(this)
    };
    record_managed_race_cameras(&cams);
    free_camera::set_race_active();
    free_camera::tick();

    let active = free_camera::is_scene_enabled(CameraScene::Race);
    if active {
        save_race_camera_params(&cams);
    } else {
        restore_race_camera_params(&cams);
    }

    Transform::set_update_race_camera(active);
    get_orig_fn!(RaceCameraManager_AlterLateUpdate, NoArgsFn)(this);
    Transform::set_update_race_camera(false);
    if active {
        apply_race_free_camera_fov(this);
    }
}

type RaceChangeCameraModeFn = extern "C" fn(this: *mut Il2CppObject, mode: i32, is_skip: bool);
extern "C" fn RaceCameraManager_ChangeCameraMode(this: *mut Il2CppObject, mode: i32, is_skip: bool) {
    if free_camera::is_scene_enabled(CameraScene::Race) {
        return;
    }
    get_orig_fn!(RaceCameraManager_ChangeCameraMode, RaceChangeCameraModeFn)(this, mode, is_skip);
}

// public bool PlayEventCamera(int targetHorseIndex, int[] rivalHorseIndexArray, int cameraId, bool isForceInPlaying = False, bool isForceUnPlayableArea = False) { }
type RacePlayEventCameraFn = extern "C" fn(
    this: *mut Il2CppObject,
    targetHorseIndex: i32,
    rivalHorseIndexArray: *mut Il2CppArray,
    cameraId: i32,
    isForceInPlaying: bool,
    isForceUnPlayableArea: bool,
) -> bool;
extern "C" fn RaceCameraManager_PlayEventCamera(
    this: *mut Il2CppObject,
    targetHorseIndex: i32,
    rivalHorseIndexArray: *mut Il2CppArray,
    cameraId: i32,
    isForceInPlaying: bool,
    isForceUnPlayableArea: bool,
) -> bool {
    if free_camera::is_scene_enabled(CameraScene::Race) {
        return false;
    }
    get_orig_fn!(RaceCameraManager_PlayEventCamera, RacePlayEventCameraFn)(this, targetHorseIndex, rivalHorseIndexArray, cameraId, isForceInPlaying, isForceUnPlayableArea)
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, "Gallop", RaceCameraManager);

    unsafe {
        CURRENT_CAMERA_FIELD = get_field_from_name(RaceCameraManager, c"_currentCamera");
        MAIN_CAMERA_FIELD = get_field_from_name(RaceCameraManager, c"_mainCamera");
        RACE_ENV_CAMERA_FIELD = get_field_from_name(RaceCameraManager, c"_raceEnvCamera");
        CURRENT_MAIN_MULTI_CAMERA_FIELD = get_field_from_name(RaceCameraManager, c"_currentMainMultiCamera");
    }

    let RaceCameraManager_AlterLateUpdate_addr = get_method_addr(RaceCameraManager, c"AlterLateUpdate", 0);
    new_hook!(RaceCameraManager_AlterLateUpdate_addr, RaceCameraManager_AlterLateUpdate);

    let RaceCameraManager_ChangeCameraMode_addr = get_method_addr(RaceCameraManager, c"ChangeCameraMode", 2);
    new_hook!(RaceCameraManager_ChangeCameraMode_addr, RaceCameraManager_ChangeCameraMode);

    let RaceCameraManager_PlayEventCamera_addr = get_method_overload_addr(
        RaceCameraManager,
        "PlayEventCamera",
        &[
            Il2CppTypeEnum_IL2CPP_TYPE_I4, // int targetHorseIndex
            Il2CppTypeEnum_IL2CPP_TYPE_SZARRAY, // int[] rivalHorseIndexArray
            Il2CppTypeEnum_IL2CPP_TYPE_I4, // int cameraId
            Il2CppTypeEnum_IL2CPP_TYPE_BOOLEAN, // bool isForceInPlaying
            Il2CppTypeEnum_IL2CPP_TYPE_BOOLEAN // bool isForceUnPlayableArea
        ]
    );
    new_hook!(RaceCameraManager_PlayEventCamera_addr, RaceCameraManager_PlayEventCamera);
}
