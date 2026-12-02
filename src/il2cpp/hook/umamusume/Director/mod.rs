use crate::{
    core::{Hachimi, free_camera::{self, CameraScene}, game::Region, gui::IS_LIVE_SCENE},
    il2cpp::{
        ext::StringExt,
        hook::UnityEngine_CoreModule::{Camera, Behaviour, Component, GameObject, Transform},
        sql,
        symbols::{
            get_assembly_image, get_class, get_field_from_name,
            get_method_addr, Array, IList, SingletonLike
        },
        types::*,
        utils::{vec3_add, vec3_sub, vec3_len_sq, vec3_dist_sq}
    },
};
use std::{
    collections::HashMap,
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering},
        LazyLock, Mutex,
    },
};
use serde::{Deserialize, Serialize};

#[cfg(target_os = "android")]
use crate::il2cpp::hook::umamusume::Screen;

pub mod LiveLoadSettings;

use LiveLoadSettings::{CharacterInfo, RaceInfo};

use super::{
    CharacterObject,
    LiveA2UController,
    LiveCameraCullingLayer_Helper,
    LiveFadeController,
    LiveFlashController,
    LiveModelController,
    ModelController,
    MultiCameraComposite,
    TransformCanceler,
};

static LAST_LIVE_TARGET_HEAD_POS: LazyLock<Mutex<Option<Vector3_t>>> = LazyLock::new(|| Mutex::new(None));

const LIVE_TELEPORT_MIN_TIME_SEC: f32 = 0.15;
const LIVE_TELEPORT_MAX_STEP_SEC: f32 = 0.25;
const LIVE_TELEPORT_JUMP_DIST_SQ: f32 = 2.25;
const LIVE_TELEPORT_SNAP_ZERO_SQ: f32 = 0.1225;
const LIVE_TELEPORT_Y_DEADZONE: f32 = 0.2;
const LIVE_TELEPORT_OWNER_MATCH_EPS_SQ: f32 = 1e-4;

struct LiveCharaTeleportEntry {
    prev_anim_delta: Vector3_t,
    comp: Vector3_t,
    applied_comp: Vector3_t,
    last_written_owner: Vector3_t,
    has_written_owner: bool,
}

struct LiveCharaTeleportState {
    director_addr: usize,
    last_live_time: Option<f32>,
    continuous_playback: bool,
    entries: HashMap<usize, LiveCharaTeleportEntry>,
}

impl LiveCharaTeleportState {
    fn new() -> Self {
        Self {
            director_addr: 0,
            last_live_time: None,
            continuous_playback: false,
            entries: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.director_addr = 0;
        self.last_live_time = None;
        self.continuous_playback = false;
        self.entries.clear();
    }
}

static LIVE_CHARA_TELEPORT_STATE: LazyLock<Mutex<LiveCharaTeleportState>> = LazyLock::new(|| Mutex::new(LiveCharaTeleportState::new()));

fn reset_live_target_jump_state() {
    *LAST_LIVE_TARGET_HEAD_POS
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn reset_live_chara_tp_state() {
    reset_live_target_jump_state();
    LIVE_CHARA_TELEPORT_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub fn sync_live_chara_tp_suppress(director: *mut Il2CppObject) -> bool {
    if director.is_null() {
        return false;
    }

    let enabled = free_camera::should_disable_live_character_teleport();
    let mut state = LIVE_CHARA_TELEPORT_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !enabled {
        if state.entries.is_empty() {
            return false;
        }
        for &index in LIVE_CHARACTER_POSITIONS {
            let chara_object = GetCharacterObjectFromPositionId(director, index);
            if chara_object.is_null() {
                continue;
            }
            for_each_live_model_controller(chara_object, |model_controller| {
                let key = model_controller as usize;
                let Some(entry) = state.entries.get_mut(&key) else {
                    return;
                };
                if !entry.has_written_owner || vec3_len_sq(entry.applied_comp) <= 1e-8 {
                    return;
                }
                let owner = ModelController::get_OwnerObject(model_controller);
                if owner.is_null() {
                    return;
                }
                let owner_tf = GameObject::get_transform(owner);
                if owner_tf.is_null() {
                    return;
                }
                let mut cur_owner = Vector3_t::default();
                Transform::get_position_Injected(owner_tf, &mut cur_owner);
                if vec3_dist_sq(cur_owner, entry.last_written_owner) < LIVE_TELEPORT_OWNER_MATCH_EPS_SQ {
                    let mut base_owner = vec3_sub(cur_owner, entry.applied_comp);
                    Transform::set_position_Injected(owner_tf, &mut base_owner);
                }
            });
        }
        state.clear();
        return false;
    }

    let director_addr = director as usize;
    if state.director_addr != director_addr {
        state.clear();
        state.director_addr = director_addr;
    }

    let live_time = get_LiveCurrentTime(director);
    let paused = is_live_paused();
    let mut is_seek_or_init = false;
    match state.last_live_time {
        None => {
            state.last_live_time = Some(live_time);
            state.continuous_playback = false;
            is_seek_or_init = true;
        }
        Some(prev_t) => {
            let dt = live_time - prev_t;
            if dt.abs() > 1e-6 {
                state.last_live_time = Some(live_time);
                if paused
                    || prev_t <= LIVE_TELEPORT_MIN_TIME_SEC
                    || dt < -0.001
                    || dt >= LIVE_TELEPORT_MAX_STEP_SEC
                {
                    state.continuous_playback = false;
                    is_seek_or_init = true;
                } else {
                    state.continuous_playback = true;
                }
            } else if paused {
                state.continuous_playback = false;
            }
        }
    }

    let continuous_playback = state.continuous_playback;
    let mut any_comp_changed = false;

    for &index in LIVE_CHARACTER_POSITIONS {
        let chara_object = GetCharacterObjectFromPositionId(director, index);
        if chara_object.is_null() {
            continue;
        }
        for_each_live_model_controller(chara_object, |model_controller| {
            let owner = ModelController::get_OwnerObject(model_controller);
            if owner.is_null() {
                return;
            }
            let owner_tf = GameObject::get_transform(owner);
            if owner_tf.is_null() {
                return;
            }
            let mut bone_tf = LiveModelController::get_HipTransform(model_controller);
            if bone_tf.is_null() {
                bone_tf = LiveModelController::get_HeadTransform(model_controller);
            }
            if bone_tf.is_null() {
                return;
            }

            let mut cur_owner = Vector3_t::default();
            let mut cur_bone = Vector3_t::default();
            Transform::get_position_Injected(owner_tf, &mut cur_owner);
            Transform::get_position_Injected(bone_tf, &mut cur_bone);
            let anim_delta = vec3_sub(cur_bone, cur_owner);

            let key = model_controller as usize;
            let entry = state.entries.entry(key).or_insert_with(|| LiveCharaTeleportEntry {
                prev_anim_delta: anim_delta,
                comp: Vector3_t::default(),
                applied_comp: Vector3_t::default(),
                last_written_owner: cur_owner,
                has_written_owner: false,
            });

            let owner_matches_written = entry.has_written_owner
                && vec3_dist_sq(cur_owner, entry.last_written_owner)
                < LIVE_TELEPORT_OWNER_MATCH_EPS_SQ;
            let base_owner = if owner_matches_written {
                vec3_sub(cur_owner, entry.applied_comp)
            } else {
                cur_owner
            };

            if is_seek_or_init {
                if owner_matches_written && vec3_len_sq(entry.applied_comp) > 1e-8 {
                    let mut pos = base_owner;
                    Transform::set_position_Injected(owner_tf, &mut pos);
                    any_comp_changed = true;
                }
                entry.comp = Vector3_t::default();
                entry.applied_comp = Vector3_t::default();
                entry.has_written_owner = false;
                entry.prev_anim_delta = anim_delta;
                return;
            }

            if continuous_playback {
                let dx = anim_delta.x - entry.prev_anim_delta.x;
                let dy = anim_delta.y - entry.prev_anim_delta.y;
                let dz = anim_delta.z - entry.prev_anim_delta.z;
                if dx * dx + dz * dz >= LIVE_TELEPORT_JUMP_DIST_SQ {
                    let adj_dy = if dy.abs() >= LIVE_TELEPORT_Y_DEADZONE {
                        dy
                    } else {
                        0.0
                    };
                    entry.comp.x -= dx;
                    entry.comp.y -= adj_dy;
                    entry.comp.z -= dz;
                    if entry.comp.x * entry.comp.x + entry.comp.z * entry.comp.z
                        < LIVE_TELEPORT_SNAP_ZERO_SQ
                        && entry.comp.y.abs() < LIVE_TELEPORT_Y_DEADZONE
                    {
                        entry.comp = Vector3_t::default();
                    }
                    any_comp_changed = true;
                    free_camera::debug_log_live_hook_once(
                        1 << 14,
                        "Director::SuppressLiveAnimTeleport",
                    );
                    debug!(
                        "free_camera live anim teleport suppressed: slot={} time={:.2} jump=({:.2},{:.2},{:.2}) comp=({:.2},{:.2},{:.2})",
                        index,
                        live_time,
                        dx,
                        dy,
                        dz,
                        entry.comp.x,
                        entry.comp.y,
                        entry.comp.z
                    );
                }
            }
            entry.prev_anim_delta = anim_delta;

            if vec3_len_sq(entry.comp) > 1e-8 {
                let target_owner = vec3_add(base_owner, entry.comp);
                if vec3_dist_sq(cur_owner, target_owner) > 1e-8 {
                    let mut pos = target_owner;
                    Transform::set_position_Injected(owner_tf, &mut pos);
                }
                entry.applied_comp = entry.comp;
                entry.last_written_owner = target_owner;
                entry.has_written_owner = true;
            } else if entry.has_written_owner {
                if vec3_dist_sq(cur_owner, base_owner) > 1e-8 {
                    let mut pos = base_owner;
                    Transform::set_position_Injected(owner_tf, &mut pos);
                }
                entry.applied_comp = Vector3_t::default();
                entry.has_written_owner = false;
            }
        });
    }

    any_comp_changed
}

static LIVE_DISABLED_HEADS: free_camera::DisabledHeadStore = once_cell::sync::Lazy::new(free_camera::new_disabled_head_store);
static TRANSPARENT_CAMERA_PERSPECTIVE: AtomicBool = AtomicBool::new(false);
static FLASH_HIDDEN_BY_FREECAM: AtomicBool = AtomicBool::new(false);
static FADE_HIDDEN_BY_FREECAM: AtomicBool = AtomicBool::new(false);
static SAVED_MAIN_CULLING_MASK: AtomicI32 = AtomicI32::new(0);
static LAST_DEBUG_CAMERA_SIG: AtomicU64 = AtomicU64::new(0);
static ACTIVE_DIRECTOR: AtomicUsize = AtomicUsize::new(0);

def_field_object_accessors!(get__multiCameraFinalCompositeArray, set__multiCameraFinalCompositeArray, MULTI_CAMERA_FINAL_COMPOSITE_ARRAY_FIELD, Il2CppArray);
def_field_object_accessors!(get get__multiCameraCompositionArray, MULTI_CAMERA_COMPOSITION_ARRAY_FIELD, Il2CppArray);
def_field_object_accessors!(get get__cameraObjects, CAMERA_OBJECTS_FIELD, Il2CppArray);
def_field_value_accessors!(get get__activeCameraIndex, ACTIVE_CAMERA_INDEX_FIELD, i32);
def_field_value_accessors!(get get__isDestroyed, IS_DESTROYED_FIELD, bool);
def_field_object_accessors!(get get__transparentCamera, TRANSPARENT_CAMERA_FIELD, Il2CppObject);
def_field_object_accessors!(get get__transparentCameraTransform, TRANSPARENT_CAMERA_TRANSFORM_FIELD, Il2CppObject);
def_field_object_accessors!(get get__initializeCamera, INITIALIZE_CAMERA_FIELD, Il2CppObject);
def_field_object_accessors!(get get__fadeController, FADE_CONTROLLER_FIELD, Il2CppObject);

def_static_field_object_accessors!(get get_mainInstance, MAIN_INSTANCE_FIELD, Il2CppObject);
def_static_field_object_accessors!(get get_subInstance, SUB_INSTANCE_FIELD, Il2CppObject);

def_method_wrapper_fn!(get_LiveFlashController, GET_LIVE_FLASH_CONTROLLER_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_IsLiveFlashControllerValid, GET_IS_LIVE_FLASH_CONTROLLER_VALID_ADDR, bool, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_LiveTimelineControl, GET_LIVE_TIMELINE_CONTROL_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_UseSubInstance, GET_USE_SUB_INSTANCE_ADDR, bool,);
// MCFC = MultiCameraFinalComposite
static mut SET_MULTI_CAMERA_FADE_VALUE_ADDR: usize = 0;
impl_addr_wrapper_fn!(MCFC_set_fadeValue, SET_MULTI_CAMERA_FADE_VALUE_ADDR, (), this: *mut Il2CppObject, value: f32);

const LIVE_CHARACTER_POSITIONS: &[i32] = &[
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 20, 21,
];

static IS_LIVE_PAUSED: AtomicBool = AtomicBool::new(false);

pub fn is_live_paused() -> bool {
    IS_LIVE_PAUSED.load(Ordering::Acquire)
}

def_field_value_accessors!(get get__state, _STATE_FIELD, i32);

pub fn is_live_playing() -> bool {
    let director = instance();
    if director.is_null() { return false; }

    let state = get__state(director);
    // Director.State LivePlay = 6
    state == 6
}

static mut CLASS: *mut Il2CppClass = 0 as _;
pub fn class() -> *mut Il2CppClass {
    unsafe { CLASS }
}

pub fn instance() -> *mut Il2CppObject {
    let Some(singleton) = SingletonLike::new(class()) else {
        return 0 as _;
    };
    singleton.instance()
}

fn timeline_for_director(director: *mut Il2CppObject) -> *mut Il2CppObject {
    if director.is_null() {
        return null_mut();
    }
    if get__isDestroyed(director) {
        return null_mut();
    }
    get_LiveTimelineControl(director)
}

pub fn for_timeline(timeline: *mut Il2CppObject) -> *mut Il2CppObject {
    if Hachimi::instance().game.region == Region::Japan && !timeline.is_null() {
        for candidate in [get_subInstance(), get_mainInstance()] {
            if timeline_for_director(candidate) == timeline {
                return candidate;
            }
        }
    }
    active_instance()
}

pub fn has_other_live_timeline(dying_timeline: *mut Il2CppObject) -> bool {
    if Hachimi::instance().game.region == Region::Japan {
        let main = get_mainInstance();
        let sub = get_subInstance();
        if !main.is_null() || !sub.is_null() {
            for candidate in [sub, main] {
                let tl = timeline_for_director(candidate);
                if !tl.is_null() && tl != dying_timeline {
                    return true;
                }
            }
            return false;
        }
    }
    let current = instance();
    let tl = timeline_for_director(current);
    !tl.is_null() && tl != dying_timeline
}

fn active_instance() -> *mut Il2CppObject {
    let director = ACTIVE_DIRECTOR.load(Ordering::Acquire) as *mut Il2CppObject;
    if !director.is_null() && !get__isDestroyed(director) {
        if Hachimi::instance().game.region == Region::Japan {
            let sub = get_subInstance();
            let main = get_mainInstance();
            if [sub, main].contains(&director) || (sub.is_null() && main.is_null() && director == instance()) {
                return director;
            }
        } else if director == instance() {
            return director;
        }
    }
    instance()
}

#[derive(Default, Copy, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[repr(i32)]
pub enum DisplayMode {
    None = 0,
    Landscape = 1,
    #[default] Portrait = 2
}

static mut GET_LIVECURRENTTIME_ADDR: usize = 0;
impl_addr_wrapper_fn!(get_LiveCurrentTime, GET_LIVECURRENTTIME_ADDR, f32, this: *mut Il2CppObject);

static mut GET_LIVETOTALTIME_ADDR: usize = 0;
impl_addr_wrapper_fn!(get_LiveTotalTime, GET_LIVETOTALTIME_ADDR, f32, this: *mut Il2CppObject);

type PauseLiveFn = extern "C" fn(this: *mut Il2CppObject, is_pause: bool);
pub extern "C" fn PauseLive(this: *mut Il2CppObject, is_pause: bool) {
    get_orig_fn!(PauseLive, PauseLiveFn)(this, is_pause);
    IS_LIVE_PAUSED.store(is_pause, Ordering::Release);
}

static mut ISPAUSELIVE_ADDR: usize = 0;
impl_addr_wrapper_fn!(IsPauseLive, ISPAUSELIVE_ADDR, bool, this: *mut Il2CppObject);

static mut GET_LOADSETTINGS_ADDR: usize = 0;
impl_addr_wrapper_fn!(get_LoadSettings, GET_LOADSETTINGS_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);

static mut GET_LIVETIMECONTROLLER_ADDR: usize = 0;
impl_addr_wrapper_fn!(get_LiveTimeController, GET_LIVETIMECONTROLLER_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);

static mut GET_MAIN_CAMERA_OBJECT_ADDR: usize = 0;
impl_addr_wrapper_fn!(get_MainCameraObject, GET_MAIN_CAMERA_OBJECT_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);

static mut GET_MAIN_CAMERA_TRANSFORM_ADDR: usize = 0;
impl_addr_wrapper_fn!(get_MainCameraTransform, GET_MAIN_CAMERA_TRANSFORM_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);

static mut SET_DISPLAYMODE_ADDR: usize = 0;
impl_addr_wrapper_fn!(set_displayMode, SET_DISPLAYMODE_ADDR, (), this: *mut Il2CppObject, value: DisplayMode);

static mut GETPLAYSONGID_ADDR: usize = 0;
impl_addr_wrapper_fn!(GetPlaySongId, GETPLAYSONGID_ADDR, i32, this: *mut Il2CppObject);

static mut REGISTER_DOWNLOAD_EXTRA_RESOURCE_ADDR: usize = 0;
impl_addr_wrapper_fn!(
    RegisterDownloadExtraResource,
    REGISTER_DOWNLOAD_EXTRA_RESOURCE_ADDR,
    (),
    register: *mut Il2CppObject,
    extra_resource_id: i32
);

static mut GET_CHARACTER_OBJECT_FROM_POSITION_ID_ADDR: usize = 0;
impl_addr_wrapper_fn!(
    GetCharacterObjectFromPositionId, GET_CHARACTER_OBJECT_FROM_POSITION_ID_ADDR,
    *mut Il2CppObject, this: *mut Il2CppObject, id: i32
);

def_field_value_accessors!(set set__liveCurrentTime, _LIVECURRENTTIME_FIELD, f32);
def_field_value_accessors!(get__trainerCameraFovRate, set__trainerCameraFovRate, _TRAINERCAMERAFOVRATE_FIELD, f32);
def_field_value_accessors!(get__trainerCameraFovRateStart, set__trainerCameraFovRateStart, _TRAINERCAMERAFOVRATESTART_FIELD, f32);
def_field_object_accessors!(get__trainerCameraTargetCamera, set__trainerCameraTargetCamera, _TRAINERCAMERATARGETCAMERA_FIELD, Il2CppObject);
def_field_object_accessors!(
    get__trainerCameraTargetCameraTransform, set__trainerCameraTargetCameraTransform,
    _TRAINERCAMERATARGETCAMERATRANSFORM_FIELD, Il2CppObject
);

pub fn restore_live_disabled_heads(current_index: i32, force_all: bool) {
    free_camera::restore_disabled_heads(&LIVE_DISABLED_HEADS, current_index, force_all);
}

fn for_each_live_model_controller(
    chara_object: *mut Il2CppObject,
    mut callback: impl FnMut(*mut Il2CppObject),
) {
    let model_array = CharacterObject::get_LiveModelControllerArray(chara_object);
    if model_array.is_null() {
        return;
    }

    let model_array = Array::<*mut Il2CppObject>::from(model_array as *mut Il2CppArray);
    for model_controller in unsafe { model_array.as_slice() }.iter().copied() {
        if !model_controller.is_null() {
            callback(model_controller);
        }
    }
}

pub fn apply_live_character_options_to_character(chara_object: *mut Il2CppObject) {
    if chara_object.is_null() {
        return;
    }

    let force_visible = free_camera::should_force_live_characters_visible();
    if !force_visible {
        return;
    }

    if force_visible {
        CharacterObject::set_liveCharaVisible(chara_object, true);
        CharacterObject::ApplyVisible(chara_object);
    }

    for_each_live_model_controller(chara_object, |model_controller| {
        ModelController::SetVisible(model_controller, true, true);
        LiveModelController::SetMeshActive(model_controller, true);
    });
}

pub fn apply_live_character_options_to_list(character_object_list: *mut Il2CppObject) {
    let Some(character_object_list) = IList::<*mut Il2CppObject>::new(character_object_list) else {
        return;
    };

    for chara_object in &character_object_list {
        apply_live_character_options_to_character(chara_object);
    }
}

pub fn apply_live_character_options(this: *mut Il2CppObject) {
    if this.is_null() {
        return;
    }

    let force_visible = free_camera::should_force_live_characters_visible();
    if !force_visible {
        return;
    }

    for &index in LIVE_CHARACTER_POSITIONS {
        let chara_object = GetCharacterObjectFromPositionId(this, index);
        apply_live_character_options_to_character(chara_object);
    }
}

fn patch_champions_live(this: *mut Il2CppObject) {
    let config = Hachimi::instance().config.load();

    let load_settings = get_LoadSettings(this);
    if load_settings.is_null() {
        return;
    }

    let music_id = GetPlaySongId(this);
    if music_id != 1054 { // Ms. VICTORIA
        return;
    }

    let race_info = LiveLoadSettings::get_raceInfo(load_settings);
    if race_info.is_null() {
        return;
    }

    let cm_res_id = RaceInfo::get_ChampionsMeetingResourceId(race_info);
    if cm_res_id != 0 {
        return;
    }

    RaceInfo::set_ChampionsMeetingResourceId(race_info, config.champions_live_resource_id);
    RaceInfo::set_DateYear(race_info, config.champions_live_year);

    let mscorlib = match get_assembly_image(c"mscorlib.dll") {
        Ok(img) => img,
        Err(_) => return,
    };
    let string_class = match get_class(mscorlib, c"System", c"String") {
        Ok(c) => c,
        Err(_) => return,
    };
    let chara_name_array = Array::<*mut Il2CppString>::new(string_class, 9);
    let trainer_name_array = Array::<*mut Il2CppString>::new(string_class, 9);
    if chara_name_array.this.is_null() || trainer_name_array.this.is_null() {
        return;
    }

    let chara_info_list = LiveLoadSettings::get_CharacterInfoList(load_settings);

    if let Some(ilist) = IList::<*mut Il2CppObject>::new(chara_info_list) {
        for i in 0..9 {
            let mut chara_name = "".to_il2cpp_string();
            let trainer_name = "".to_il2cpp_string();

            if let Some(info) = ilist.get(i as i32) {
                let chara_id = CharacterInfo::get_CharaId(info);
                let mob_id = CharacterInfo::get_MobId(info);

                let name_str = if chara_id == 1 {
                    sql::get_master_text(59, mob_id).unwrap_or_else(|| "???".to_string())
                } else {
                    Hachimi::instance().chara_data.load().get_name(chara_id)
                };
                chara_name = name_str.to_il2cpp_string();
            }

            unsafe {
                chara_name_array.as_slice()[i as usize] = chara_name;
                trainer_name_array.as_slice()[i as usize] = trainer_name;
            }
        }
    }

    RaceInfo::set_CharacterNameArray(race_info, chara_name_array.this);
    RaceInfo::set_TrainerNameArray(race_info, trainer_name_array.this);
    RaceInfo::set_CharacterNameArrayForChampionsText(race_info, null_mut());
    RaceInfo::set_TrainerNameArrayForChampionsText(race_info, null_mut());
}

fn update_free_camera_live_availability(director: *mut Il2CppObject) {
    free_camera::set_live_music_id(GetPlaySongId(director));
}

fn force_free_camera_fullscreen(this: *mut Il2CppObject) {
    if this.is_null() || !free_camera::is_scene_enabled(CameraScene::Live) {
        return;
    }

    let composites = get__multiCameraFinalCompositeArray(this);
    if !composites.is_null() {
        let composites = Array::<*mut Il2CppObject>::from(composites);
        for composite in unsafe { composites.as_slice() }.iter().copied() {
            if !composite.is_null() {
                MCFC_set_fadeValue(composite, 0.0);
            }
        }
    }

    let compositions = get__multiCameraCompositionArray(this);
    if !compositions.is_null() {
        let compositions = Array::<*mut Il2CppObject>::from(compositions);
        for composite in unsafe { compositions.as_slice() }.iter().copied() {
            if !composite.is_null() {
                MultiCameraComposite::disable_composite(composite);
            }
        }
    }
}

fn sync_live_flash_visibility(director: *mut Il2CppObject) {
    if director.is_null() || Hachimi::instance().game.region == Region::Global {
        return;
    }
    if !get_IsLiveFlashControllerValid(director) {
        return;
    }
    let flash_ctrl = get_LiveFlashController(director);
    if flash_ctrl.is_null() {
        return;
    }
    let go = Component::get_gameObject(flash_ctrl);
    if go.is_null() {
        return;
    }

    if free_camera::should_remove_live_screen_effects() {
        LiveA2UController::set_overlay_enabled(flash_ctrl, false);
        LiveFlashController::set_overlay_enabled(flash_ctrl, false);
        if GameObject::get_activeSelf(go) {
            GameObject::SetActive(go, false);
            FLASH_HIDDEN_BY_FREECAM.store(true, Ordering::Release);
            free_camera::debug_log_live_hook_once(1 << 7, "Director::HideLiveFlashController");
        }
    } else if FLASH_HIDDEN_BY_FREECAM.swap(false, Ordering::AcqRel) {
        GameObject::SetActive(go, true);
        LiveA2UController::set_overlay_enabled(flash_ctrl, true);
        LiveFlashController::set_overlay_enabled(flash_ctrl, true);
    }
}

fn sync_live_fade_visibility(director: *mut Il2CppObject) {
    if director.is_null() {
        return;
    }
    let fade_ctrl = get__fadeController(director);
    if fade_ctrl.is_null() {
        return;
    }
    if free_camera::should_remove_live_screen_effects() {
        LiveFadeController::set_images_enabled(fade_ctrl, false);
        FADE_HIDDEN_BY_FREECAM.store(true, Ordering::Release);
    } else if FADE_HIDDEN_BY_FREECAM.swap(false, Ordering::AcqRel) {
        LiveFadeController::set_images_enabled(fade_ctrl, true);
    }
}

fn update_live_free_camera_target(this: *mut Il2CppObject) {
    let first_person = free_camera::is_live_first_person();
    let selfie_stick = free_camera::is_live_selfie_stick();
    let head_selfie = selfie_stick && free_camera::is_live_head_selfie();
    if !first_person && !selfie_stick {
        restore_live_disabled_heads(0, true);
        return;
    }

    let mut index = free_camera::live_character_position_index();
    let mut chara_object = GetCharacterObjectFromPositionId(this, index);
    if chara_object.is_null() && index > 0 {
        for fallback in (0..index).rev() {
            chara_object = GetCharacterObjectFromPositionId(this, fallback);
            if !chara_object.is_null() {
                index = fallback;
                break;
            }
        }
    }
    if chara_object.is_null() {
        restore_live_disabled_heads(index, true);
        return;
    }

    let model_array = CharacterObject::get_LiveModelControllerArray(chara_object);
    let model_controller = free_camera::first_enumerable_item(model_array);
    if model_controller.is_null() {
        restore_live_disabled_heads(index, true);
        return;
    }

    let head_transform = LiveModelController::get_HeadTransform(model_controller);
    if head_transform.is_null() {
        restore_live_disabled_heads(index, true);
        return;
    }

    let mut pos = Vector3_t::default();
    let mut rot = Quaternion_t::default();
    Transform::get_position_Injected(head_transform, &mut pos);
    Transform::get_rotation_Injected(head_transform, &mut rot);
    let forward = Transform::get_forward(head_transform);

    let mut owner_pos = pos;
    let owner = ModelController::get_OwnerObject(model_controller);
    if !owner.is_null() {
        let owner_transform = GameObject::get_transform(owner);
        if !owner_transform.is_null() {
            Transform::get_position_Injected(owner_transform, &mut owner_pos);
        }
    }

    let mut root_pos = owner_pos;
    let position_node = ModelController::get_PositionNode(model_controller);
    if !position_node.is_null() {
        Transform::get_position_Injected(position_node, &mut root_pos);
    }

    debug_log_live_target_jump(model_controller, owner_pos, pos);

    if first_person {
        free_camera::update_first_person(CameraScene::Live, pos, rot, Some(forward));
        free_camera::hide_head_parts(&LIVE_DISABLED_HEADS, model_controller, index);
        restore_live_disabled_heads(index, false);
    } else if head_selfie {
        free_camera::update_live_head_follow(pos, rot, Some(forward));
        restore_live_disabled_heads(0, true);
    } else {
        free_camera::update_live_director_follow_target(pos, root_pos, rot, Some(forward));
        restore_live_disabled_heads(0, true);
    }
}

fn debug_log_live_target_jump(
    model_controller: *mut Il2CppObject,
    owner_pos: Vector3_t,
    head_pos: Vector3_t,
) {
    let prev = {
        let mut guard = LAST_LIVE_TARGET_HEAD_POS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = *guard;
        *guard = Some(head_pos);
        prev
    };
    let Some(prev) = prev else {
        return;
    };
    let dx = head_pos.x - prev.x;
    let dy = head_pos.y - prev.y;
    let dz = head_pos.z - prev.z;
    if dx * dx + dy * dy + dz * dz < 2.25 {
        return;
    }

    let mut model_local = Vector3_t::default();
    let model_tf = Component::get_transform(model_controller);
    if !model_tf.is_null() {
        Transform::get_localPosition_Injected(model_tf, &mut model_local);
    }

    let (cx, cy, cz, rate) = if Hachimi::instance().game.region != Region::Global {
        let tc = LiveModelController::get_TransformCanceler(model_controller);
        if !tc.is_null() {
            (
                TransformCanceler::get_IsCancelX(tc),
                TransformCanceler::get_IsCancelY(tc),
                TransformCanceler::get_IsCancelZ(tc),
                TransformCanceler::get_CancelRate(tc),
            )
        } else {
            (false, false, false, 0.0)
        }
    } else {
        (false, false, false, 0.0)
    };

    debug!(
        "free_camera live target jump: disable_tp={} prev_head=({:.2},{:.2},{:.2}) head=({:.2},{:.2},{:.2}) owner=({:.2},{:.2},{:.2}) model_local=({:.2},{:.2},{:.2}) tc=({},{},{},{:.2})",
        free_camera::should_disable_live_character_teleport(),
        prev.x,
        prev.y,
        prev.z,
        head_pos.x,
        head_pos.y,
        head_pos.z,
        owner_pos.x,
        owner_pos.y,
        owner_pos.z,
        model_local.x,
        model_local.y,
        model_local.z,
        cx,
        cy,
        cz,
        rate
    );
}

fn debug_log_live_camera_state(director: *mut Il2CppObject) {
    if director.is_null() {
        return;
    }

    let music_id = free_camera::live_music_id();
    let freecam_en = free_camera::is_scene_enabled(CameraScene::Live);
    let active_idx = get__activeCameraIndex(director);
    let main_cam = get_MainCameraObject(director);
    let (main_en, main_mask, main_depth, main_rt, main_clear, main_fov) = if !main_cam.is_null() {
        (
            Behaviour::get_enabled(main_cam),
            Camera::get_cullingMask(main_cam),
            Camera::get_depth(main_cam),
            !Camera::get_targetTexture(main_cam).is_null(),
            Camera::get_clearFlags(main_cam),
            Camera::get_fieldOfView(main_cam),
        )
    } else {
        (false, 0, 0.0, false, 0, 0.0)
    };

    let cameras = get__cameraObjects(director);
    let cam_count = if cameras.is_null() {
        0
    } else {
        unsafe { Array::<*mut Il2CppObject>::from(cameras).as_slice().len() }
    };
    let mc_comp_arr = get__multiCameraCompositionArray(director);
    let mc_comp_len = if mc_comp_arr.is_null() {
        0
    } else {
        unsafe { Array::<*mut Il2CppObject>::from(mc_comp_arr).as_slice().len() }
    };
    let mc_final_arr = get__multiCameraFinalCompositeArray(director);
    let mc_final_len = if mc_final_arr.is_null() {
        0
    } else {
        unsafe { Array::<*mut Il2CppObject>::from(mc_final_arr).as_slice().len() }
    };
    let init_cam = get__initializeCamera(director);
    let init_cam_en = !init_cam.is_null() && Behaviour::get_enabled(init_cam);
    let transparent_persp = TRANSPARENT_CAMERA_PERSPECTIVE.load(Ordering::Relaxed);
    let (flash_valid, flash_active) = if Hachimi::instance().game.region != Region::Global {
        let valid = get_IsLiveFlashControllerValid(director);
        let active = if valid {
            let ctrl = get_LiveFlashController(director);
            if !ctrl.is_null() {
                let go = Component::get_gameObject(ctrl);
                !go.is_null() && GameObject::get_activeSelf(go)
            } else {
                false
            }
        } else {
            false
        };
        (valid, active)
    } else {
        (false, false)
    };
    let (is_sub, use_sub) = if Hachimi::instance().game.region == Region::Japan {
        let sub = get_subInstance();
        (!sub.is_null() && director == sub, get_UseSubInstance())
    } else {
        (false, false)
    };
    let fade_color = LiveFadeController::color(get__fadeController(director));

    let mut sig: u64 = 0xcbf29ce484222325;
    for part in [
        music_id as u64,
        u64::from(freecam_en),
        active_idx as u64,
        main_cam as usize as u64,
        u64::from(main_en),
        main_mask as u32 as u64,
        main_depth.to_bits() as u64,
        u64::from(main_rt),
        main_clear as u64,
        cam_count as u64,
        mc_comp_len as u64,
        mc_final_len as u64,
        u64::from(init_cam_en),
        u64::from(transparent_persp),
        u64::from(flash_valid),
        u64::from(flash_active),
        u64::from(is_sub),
        u64::from(use_sub),
        (fade_color.a * 100.0).round() as i32 as u64,
    ] {
        sig ^= part;
        sig = sig.wrapping_mul(0x100000001b3);
    }
    sig |= 1;

    if LAST_DEBUG_CAMERA_SIG.swap(sig, Ordering::Relaxed) != sig {
        let mut cam_summary = String::new();
        if !cameras.is_null() {
            let cameras_arr = Array::<*mut Il2CppObject>::from(cameras);
            let slice = unsafe { cameras_arr.as_slice() };
            for (idx, &cam) in slice.iter().enumerate() {
                if !cam_summary.is_empty() {
                    cam_summary.push(' ');
                }
                if cam.is_null() {
                    cam_summary.push_str(&format!("[{}]=null", idx));
                } else {
                    let en = Behaviour::get_enabled(cam);
                    let mask = Camera::get_cullingMask(cam);
                    let depth = Camera::get_depth(cam);
                    let rt = !Camera::get_targetTexture(cam).is_null();
                    cam_summary.push_str(&format!(
                        "[{}]=(en={} mask={:#x} d={:.0} rt={})",
                        idx, en, mask, depth, rt
                    ));
                }
            }
        }
        debug!(
            "free_camera live debug: music_id={} freecam={} is_sub={} use_sub={} active_cam={} main_cam={:#x}(en={} mask={:#x} d={:.0} rt={} clr={} fov={:.1}) init_cam_en={} mc_comp={} mc_final={} transparent_persp={} flash=({},{}) fade=({:.2},{:.2},{:.2},{:.2}) cams=[{}]",
            music_id,
            freecam_en,
            is_sub,
            use_sub,
            active_idx,
            main_cam as usize,
            main_en,
            main_mask,
            main_depth,
            main_rt,
            main_clear,
            main_fov,
            init_cam_en,
            mc_comp_len,
            mc_final_len,
            transparent_persp,
            flash_valid,
            flash_active,
            fade_color.r,
            fade_color.g,
            fade_color.b,
            fade_color.a,
            cam_summary
        );
    }
}

fn apply_freecam_transform(
    camera_transform: *mut Il2CppObject,
    camera: *mut Il2CppObject,
    position: Vector3_t,
    rotation: Option<Quaternion_t>,
    look_at: Vector3_t,
    fov: Option<f32>,
) {
    if camera_transform.is_null() {
        return;
    }

    let mut pos = position;
    Transform::set_position_Injected(camera_transform, &mut pos);
    if let Some(mut rot) = rotation {
        Transform::set_rotation_Injected(camera_transform, &mut rot);
    } else {
        let mut target = look_at;
        let mut world_up = Vector3_t { x: 0.0, y: 1.0, z: 0.0 };
        Transform::Internal_LookAt_Injected(camera_transform, &mut target, &mut world_up);
    }

    if !camera.is_null() {
        if let Some(fov) = fov {
            Camera::set_fieldOfView(camera, fov);
        }
    }
}

fn set_maincam_culling_mask(director: *mut Il2CppObject) {
    if director.is_null() {
        return;
    }
    let all_live_mask = LiveCameraCullingLayer_Helper::all_culling_mask();
    let main_camera = get_MainCameraObject(director);
    if !main_camera.is_null() {
        let mask = Camera::get_cullingMask(main_camera);
        let sanitized = if all_live_mask != 0 { mask & all_live_mask } else { mask };
        if mask != 0 && sanitized == mask {
            SAVED_MAIN_CULLING_MASK.store(mask, Ordering::Release);
            return;
        }
    }
    if SAVED_MAIN_CULLING_MASK.load(Ordering::Acquire) != 0 {
        return;
    }
    if all_live_mask != 0 {
        SAVED_MAIN_CULLING_MASK.store(all_live_mask, Ordering::Release);
    }
}

fn set_camera_culling_mask(camera: *mut Il2CppObject, fallback_mask: i32) {
    if camera.is_null() || fallback_mask == 0 {
        return;
    }
    let all_live_mask = LiveCameraCullingLayer_Helper::all_culling_mask();
    let mask = Camera::get_cullingMask(camera);
    if mask == 0 || (all_live_mask != 0 && (mask & !all_live_mask) != 0) {
        Camera::set_cullingMask(camera, fallback_mask);
        free_camera::debug_log_live_hook_once(1 << 10, "Director::RestoreLiveCullingMask");
    }
}

fn apply_freecam_maincam(director: *mut Il2CppObject) {
    if director.is_null() || !free_camera::is_scene_enabled(CameraScene::Live) {
        return;
    }

    set_maincam_culling_mask(director);
    let fallback_mask = SAVED_MAIN_CULLING_MASK.load(Ordering::Acquire);

    let position = free_camera::camera_pos();
    let rotation = free_camera::camera_rotation();
    let look_at = free_camera::camera_look_at();
    let fov = free_camera::fov_for_scene(CameraScene::Live);

    let main_transform = get_MainCameraTransform(director);
    let main_camera = get_MainCameraObject(director);
    set_camera_culling_mask(main_camera, fallback_mask);
    apply_freecam_transform(main_transform, main_camera, position, rotation, look_at, fov);

    let cameras = get__cameraObjects(director);
    if !cameras.is_null() {
        let cameras = Array::<*mut Il2CppObject>::from(cameras);
        for camera in unsafe { cameras.as_slice() }.iter().copied() {
            if !camera.is_null() && camera != main_camera {
                set_camera_culling_mask(camera, fallback_mask);
                let camera_transform = Component::get_transform(camera);
                apply_freecam_transform(
                    camera_transform,
                    camera,
                    position,
                    rotation,
                    look_at,
                    fov,
                );
            }
        }
    }

    if TRANSPARENT_CAMERA_PERSPECTIVE.load(Ordering::Acquire) {
        let transparent_camera = get__transparentCamera(director);
        let mut transparent_transform = get__transparentCameraTransform(director);
        if transparent_transform.is_null() && !transparent_camera.is_null() {
            transparent_transform = Component::get_transform(transparent_camera);
        }
        apply_freecam_transform(
            transparent_transform,
            transparent_camera,
            position,
            rotation,
            look_at,
            fov,
        );
    }
}

pub fn set_live_freecam_out(director: *mut Il2CppObject) {
    force_free_camera_fullscreen(director);
    apply_freecam_maincam(director);
}

pub fn apply_paused_free_camera() {
    if !is_live_paused() {
        return;
    }

    let director = active_instance();
    if director.is_null() {
        return;
    }

    free_camera::set_live_active();
    if !free_camera::is_scene_enabled(CameraScene::Live) {
        return;
    }

    update_live_free_camera_target(director);
    free_camera::refresh_paused_live_camera();
    set_live_freecam_out(director);
}

pub fn is_trainer_live() -> bool {
    let director = instance();
    if director.is_null() { return false; }
    let music_id = GetPlaySongId(director);
    // music_id = sqlite3 master.mdb "SELECT \"index\" FROM text_data WHERE text LIKE 'JPSONGNAME' AND id = 16 AND category = 16;"
    // or category "16: {}" on text_data_dict.json from translation repo
    // 1156 = meni shuki
    music_id == 1156
}

fn is_trainer_live_director(director: *mut Il2CppObject) -> bool {
    if director.is_null() { return false; }
    let music_id = GetPlaySongId(director);
    music_id == 1156
}

type AwakeFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn Awake(this: *mut Il2CppObject) {
    get_orig_fn!(Awake, AwakeFn)(this);
    IS_LIVE_SCENE.store(true, Ordering::Release);
    IS_LIVE_PAUSED.store(IsPauseLive(this), Ordering::Release);
    TRANSPARENT_CAMERA_PERSPECTIVE.store(false, Ordering::Release);
    FLASH_HIDDEN_BY_FREECAM.store(false, Ordering::Release);
    FADE_HIDDEN_BY_FREECAM.store(false, Ordering::Release);
    SAVED_MAIN_CULLING_MASK.store(0, Ordering::Release);
    LAST_DEBUG_CAMERA_SIG.store(0, Ordering::Release);
    reset_live_chara_tp_state();

    update_free_camera_live_availability(this);

    if is_trainer_live_director(this) && Hachimi::instance().config.load().trainer_live_landscape {
        set_displayMode(this, DisplayMode::Landscape);
    }

    if Hachimi::instance().config.load().champions_live_show_text {
        patch_champions_live(this);
    }
}

#[cfg(target_os = "android")]
type ApplyTrainerCameraFovFn = extern "C" fn(this: *mut Il2CppObject);
#[cfg(target_os = "android")]
extern "C" fn ApplyTrainerCameraFov(this: *mut Il2CppObject) {
    get_orig_fn!(ApplyTrainerCameraFov, ApplyTrainerCameraFovFn)(this);

    let config = Hachimi::instance().config.load();
    let force_landscape = (!Screen::get_IsVertical() && config.trainer_live_landscape)
        || config.android.force_orientation_mode == ScreenOrientation_LandscapeLeft;

    if force_landscape {
        let trainer_camera = get__trainerCameraTargetCamera(this);
        if trainer_camera.is_null() {
            return;
        }

        let base_fov = 150.0;
        let fov_rate = get__trainerCameraFovRate(this);
        let fov_rate: f32 = if fov_rate == 0.0 { 1.0 } else { fov_rate.clamp(0.1, 1.0) };
        set__trainerCameraFovRate(this, fov_rate);
        Camera::set_fieldOfView(trainer_camera, base_fov * fov_rate);
    }
}

type AlterUpdateFn = extern "C" fn(this: *mut Il2CppObject, delta_time: f32, is_update_delta_time: bool);
extern "C" fn AlterUpdate(this: *mut Il2CppObject, delta_time: f32, is_update_delta_time: bool) {
    ACTIVE_DIRECTOR.store(this as usize, Ordering::Release);
    free_camera::begin_live_director_update();
    get_orig_fn!(AlterUpdate, AlterUpdateFn)(this, delta_time, is_update_delta_time);
    #[cfg(target_os = "windows")]
    if !Hachimi::instance().config.load().free_camera.enabled && is_trainer_live_director(this) {
        if Hachimi::instance().config.load().trainer_live_landscape {
            let camera = get_MainCameraObject(this);
            if !camera.is_null() {
                Camera::set_fieldOfView(camera, 60.0);
            }
        }
    }

    free_camera::set_live_active();
    apply_live_character_options(this);
    if sync_live_chara_tp_suppress(this) {
        free_camera::begin_live_director_update();
    }
    update_live_free_camera_target(this);
    set_live_freecam_out(this);
}


#[cfg(target_os = "windows")]
type SetupOrientationFn = extern "C" fn(this: *mut Il2CppObject, display_mode: DisplayMode);
#[cfg(target_os = "windows")]
extern "C" fn SetupOrientation(this: *mut Il2CppObject, display_mode: DisplayMode) {
    let config = Hachimi::instance().config.load();
    let mut target_display_mode = display_mode;
    if config.windows.freeform_window {
        if let Some((width, height)) = crate::windows::wnd_hook::get_client_size() {
            target_display_mode = if width > height {
                DisplayMode::Landscape
            } else {
                DisplayMode::Portrait
            };
        }
    }

    if config.trainer_live_landscape && is_trainer_live_director(this) {
        target_display_mode = DisplayMode::Landscape;
    }

    get_orig_fn!(SetupOrientation, SetupOrientationFn)(this, target_display_mode)
}

type AlterLateUpdateFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn AlterLateUpdate(this: *mut Il2CppObject) {
    ACTIVE_DIRECTOR.store(this as usize, Ordering::Release);
    let teleport_updated = sync_live_chara_tp_suppress(this);
    get_orig_fn!(AlterLateUpdate, AlterLateUpdateFn)(this);
    set_maincam_culling_mask(this);
    sync_live_flash_visibility(this);
    sync_live_fade_visibility(this);
    if free_camera::is_scene_enabled(CameraScene::Live) {
        if teleport_updated {
            free_camera::begin_live_director_update();
            update_live_free_camera_target(this);
        }
        set_live_freecam_out(this);
    }
    debug_log_live_camera_state(this);
}

type UpdateMainCameraFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn UpdateMainCamera(this: *mut Il2CppObject) {
    get_orig_fn!(UpdateMainCamera, UpdateMainCameraFn)(this);
    if free_camera::is_scene_enabled(CameraScene::Live) {
        free_camera::debug_log_live_hook_once(1 << 8, "Director::UpdateMainCamera");
        apply_freecam_maincam(this);
    }
}

type UpdateTransparentCameraFn = extern "C" fn(
    this: *mut Il2CppObject,
    enabled: bool,
    orthographic: bool,
    orthographic_size: f32,
    is_default_transform: bool,
);
extern "C" fn UpdateTransparentCamera(
    this: *mut Il2CppObject,
    mut enabled: bool,
    orthographic: bool,
    orthographic_size: f32,
    is_default_transform: bool,
) {
    if enabled && free_camera::should_remove_live_screen_effects() {
        free_camera::debug_log_live_hook_once(1 << 9, "Director::UpdateTransparentCamera");
        enabled = false;
    }
    TRANSPARENT_CAMERA_PERSPECTIVE.store(enabled && !orthographic, Ordering::Release);
    get_orig_fn!(UpdateTransparentCamera, UpdateTransparentCameraFn)(
        this,
        enabled,
        orthographic,
        orthographic_size,
        is_default_transform,
    );
    if enabled && !orthographic && free_camera::is_scene_enabled(CameraScene::Live) {
        apply_freecam_maincam(this);
    }
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, "Gallop.Live", Director);

    LiveLoadSettings::init(Director);

    unsafe {
        CLASS = Director;

        GET_LIVECURRENTTIME_ADDR = get_method_addr(Director, c"get_LiveCurrentTime", 0);
        GET_LIVETOTALTIME_ADDR = get_method_addr(Director, c"get_LiveTotalTime", 0);
        ISPAUSELIVE_ADDR = get_method_addr(Director, c"IsPauseLive", 0);
        GET_LOADSETTINGS_ADDR = get_method_addr(Director, c"get_LoadSettings", 0);
        GET_LIVETIMECONTROLLER_ADDR = get_method_addr(Director, c"get_LiveTimeController", 0);
        REGISTER_DOWNLOAD_EXTRA_RESOURCE_ADDR = get_method_addr(Director, c"RegisterDownloadExtraResource", 2);
        GET_MAIN_CAMERA_OBJECT_ADDR = get_method_addr(Director, c"get_MainCameraObject", 0);
        SET_DISPLAYMODE_ADDR = get_method_addr(Director, c"set_displayMode", 1);
        GETPLAYSONGID_ADDR = get_method_addr(Director, c"GetPlaySongId", 0);
        GET_LIVE_TIMELINE_CONTROL_ADDR = get_method_addr(Director, c"get_LiveTimelineControl", 0);
        if Hachimi::instance().game.region != Region::Global {
            GET_LIVE_FLASH_CONTROLLER_ADDR = get_method_addr(Director, c"get_LiveFlashController", 0);
            GET_IS_LIVE_FLASH_CONTROLLER_VALID_ADDR = get_method_addr(Director, c"get_IsLiveFlashControllerValid", 0);
        }
        if Hachimi::instance().game.region == Region::Japan {
            GET_USE_SUB_INSTANCE_ADDR = get_method_addr(Director, c"get_UseSubInstance", 0);
            MAIN_INSTANCE_FIELD = get_field_from_name(Director, c"_mainInstance");
            SUB_INSTANCE_FIELD = get_field_from_name(Director, c"_subInstance");
        }
        IS_DESTROYED_FIELD = get_field_from_name(Director, c"_isDestroyed");
        _LIVECURRENTTIME_FIELD = get_field_from_name(Director, c"_liveCurrentTime");
        _STATE_FIELD = get_field_from_name(Director, c"_state");
        _TRAINERCAMERAFOVRATE_FIELD = get_field_from_name(Director, c"_trainerCameraFovRate");
        _TRAINERCAMERAFOVRATESTART_FIELD = get_field_from_name(Director, c"_trainerCameraFovRateStart");
        _TRAINERCAMERATARGETCAMERA_FIELD = get_field_from_name(Director, c"_trainerCameraTargetCamera");
        _TRAINERCAMERATARGETCAMERATRANSFORM_FIELD = get_field_from_name(Director, c"_trainerCameraTargetCameraTransform");

        GET_MAIN_CAMERA_TRANSFORM_ADDR = get_method_addr(Director, c"get_MainCameraTransform", 0);
        GET_CHARACTER_OBJECT_FROM_POSITION_ID_ADDR = get_method_addr(Director, c"GetCharacterObjectFromPositionId", 1);
        MULTI_CAMERA_FINAL_COMPOSITE_ARRAY_FIELD = get_field_from_name(Director, c"_multiCameraFinalCompositeArray");
        MULTI_CAMERA_COMPOSITION_ARRAY_FIELD = get_field_from_name(Director, c"_multiCameraCompositionArray");
        CAMERA_OBJECTS_FIELD = get_field_from_name(Director, c"_cameraObjects");
        ACTIVE_CAMERA_INDEX_FIELD = get_field_from_name(Director, c"_activeCameraIndex");
        TRANSPARENT_CAMERA_FIELD = get_field_from_name(Director, c"_transparentCamera");
        TRANSPARENT_CAMERA_TRANSFORM_FIELD = get_field_from_name(Director, c"_transparentCameraTransform");
        INITIALIZE_CAMERA_FIELD = get_field_from_name(Director, c"_initializeCamera");
        FADE_CONTROLLER_FIELD = get_field_from_name(Director, c"_fadeController");

        get_class_or_return!(umamusume, "Gallop.Live", MultiCameraFinalComposite);
        SET_MULTI_CAMERA_FADE_VALUE_ADDR = get_method_addr(MultiCameraFinalComposite, c"set_fadeValue", 1);
    }

    let awake_addr = get_method_addr(Director, c"Awake", 0);
    new_hook!(awake_addr, Awake);

    let pause_live_addr = if Hachimi::instance().game.region == Region::Global {
        get_method_addr(Director, c"PauseModel", 1)
    } else {
        get_method_addr(Director, c"PauseLive", 1)
    };
    
    new_hook!(pause_live_addr, PauseLive);

    #[cfg(target_os = "android")]
    {
        let ApplyTrainerCameraFov_addr = get_method_addr(Director, c"ApplyTrainerCameraFov", 0);
        new_hook!(ApplyTrainerCameraFov_addr, ApplyTrainerCameraFov);
    }

    #[cfg(target_os = "windows")]
    {
        let setup_orientation_addr = get_method_addr(Director, c"SetupOrientation", 1);
        new_hook!(setup_orientation_addr, SetupOrientation);
    }

    let AlterUpdate_addr = get_method_addr(Director, c"AlterUpdate", 2);
    new_hook!(AlterUpdate_addr, AlterUpdate);

    if Hachimi::instance().game.region != Region::Global {
        let alter_late_update_addr = get_method_addr(Director, c"AlterLateUpdate", 0);
        new_hook!(alter_late_update_addr, AlterLateUpdate);

        let update_main_camera_addr = get_method_addr(Director, c"UpdateMainCamera", 0);
        new_hook!(update_main_camera_addr, UpdateMainCamera);

        let update_transparent_camera_addr = get_method_addr(Director, c"UpdateTransparentCamera", 4);
        new_hook!(update_transparent_camera_addr, UpdateTransparentCamera);
    }
}
