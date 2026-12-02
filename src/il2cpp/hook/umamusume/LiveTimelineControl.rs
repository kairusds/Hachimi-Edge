use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        LazyLock, Mutex,
    },
};

use crate::{
    core::{free_camera::{self, CameraScene}, game::Region, Hachimi},
    il2cpp::{
        ext::Il2CppStringExt,
        symbols::{get_field_from_name, get_method_addr, IList},
        types::*,
    },
};

use super::{
    Director, ILiveTimelineGroupDataWithName, LiveTimelineKeyObjectData,
    LiveTimelineKeyObjectDataList, LiveTimelineKeyPostFilmDataList, LiveTimelineObjectData,
    LiveTimelineWorkSheet,
};

static LIVE_TIMELINE_CONTROL: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
struct ObjectControlDebugState {
    render_enable: bool,
    attach_target: i32,
    is_attach_props: bool,
    use_screen_capture: bool,
    use_2d_background: bool,
    layer_type: i32,
    track_overlay: bool,
    suppressed: bool,
    active_key_addr: usize,
}

static OBJECT_CONTROL_DEBUG_STATE: LazyLock<Mutex<HashMap<i32, ObjectControlDebugState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static OBJECT_CONTROL_OVERLAY_TRACK_CACHE: LazyLock<Mutex<HashMap<usize, bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn clear_object_control_debug_state() {
    OBJECT_CONTROL_DEBUG_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    OBJECT_CONTROL_OVERLAY_TRACK_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn is_screen_overlay_object_track(line: *mut Il2CppObject) -> bool {
    if line.is_null() {
        return false;
    }
    let cache_key = line as usize;
    if let Some(&cached) = OBJECT_CONTROL_OVERLAY_TRACK_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
    {
        return cached;
    }

    let mut is_overlay = false;
    let keys = LiveTimelineObjectData::get_keys(line);
    if !keys.is_null() {
        let this_list = LiveTimelineKeyObjectDataList::get_thisList(keys);
        if let Some(list) = IList::new(this_list) {
            for key in list.iter() {
                if LiveTimelineKeyObjectData::is_screen_overlay_key(key) {
                    is_overlay = true;
                    break;
                }
            }
        }
    }

    OBJECT_CONTROL_OVERLAY_TRACK_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cache_key, is_overlay);
    is_overlay
}

fn log_live_object_control_change(
    line: *mut Il2CppObject,
    cur_data: *mut Il2CppObject,
    render_enable: bool,
    attach_target: i32,
    is_attach_props: bool,
    use_screen_capture: bool,
    use_2d_background: bool,
    track_overlay: bool,
    suppressed: bool,
) {
    let key = if line.is_null() {
        cur_data as usize as i32
    } else {
        ILiveTimelineGroupDataWithName::get__nameHash(line)
    };
    let layer_type = LiveTimelineKeyObjectData::get_LayerTypeValue(cur_data);
    let state = ObjectControlDebugState {
        render_enable,
        attach_target,
        is_attach_props,
        use_screen_capture,
        use_2d_background,
        layer_type,
        track_overlay,
        suppressed,
        active_key_addr: if render_enable { cur_data as usize } else { 0 },
    };

    let should_log = {
        let mut map = OBJECT_CONTROL_DEBUG_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match map.insert(key, state) {
            Some(prev) => prev != state,
            None => suppressed || track_overlay || use_screen_capture || use_2d_background,
        }
    };
    if !should_log {
        return;
    }

    let name = if line.is_null() {
        String::from("<null>")
    } else {
        let name_ptr = ILiveTimelineGroupDataWithName::get_name(line);
        if name_ptr.is_null() {
            String::from("<unnamed>")
        } else {
            unsafe { (*name_ptr).as_utf16str().to_string() }
        }
    };
    let bg_id = LiveTimelineKeyObjectData::get_BgId(cur_data);
    let bg_sub_id = LiveTimelineKeyObjectData::get_BgSubId(cur_data);
    let chara_pos = LiveTimelineKeyObjectData::get_CharacterPosition(cur_data);
    let pos = LiveTimelineKeyObjectData::get_position(cur_data);
    let scale = LiveTimelineKeyObjectData::get_scale(cur_data);

    debug!(
        "free_camera live object: name='{}' hash={} render={} attach={}(props={} chara={}) track_overlay={} capture={} bg2d={}({},{}) layer={} pos=({:.2},{:.2},{:.2}) scale=({:.2},{:.2},{:.2}) suppressed={}",
        name,
        key,
        render_enable,
        attach_target,
        is_attach_props,
        chara_pos,
        track_overlay,
        use_screen_capture,
        use_2d_background,
        bg_id,
        bg_sub_id,
        layer_type,
        pos.x,
        pos.y,
        pos.z,
        scale.x,
        scale.y,
        scale.z,
        suppressed
    );
}

def_field_value_accessors!(
    set set__updateMultiCameraIndexToMainCamera,
    UPDATE_MULTI_CAMERA_INDEX_FIELD,
    i32
);


#[repr(C)]
#[derive(Default)]
#[allow(dead_code)]
pub struct Vector4_t {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

#[repr(C)]
#[allow(dead_code)]
pub struct PostFilmUpdateInfo {
    pub filmMode: i32,
    pub colorType: i32,
    pub filmPower: f32,
    pub filmOffsetParam: Vector2_t,
    pub filmOptionParam: Vector4_t,
    pub color0: Color_t,
    pub color1: Color_t,
    pub color2: Color_t,
    pub color3: Color_t,
    pub depthPower: f32,
    pub DepthClip: f32,
    pub layerMode: i32,
    pub colorBlend: i32,
    pub inverseVignette: bool,
    pub colorBlendFactor: f32,
    pub movieResId: i32,
    pub movieFrameOffset: i32,
    pub movieTime: f32,
    pub movieReverse: bool,
    pub RollAngle: f32,
    pub FilmScale: Vector2_t,
}

impl Default for PostFilmUpdateInfo {
    fn default() -> Self {
        Self {
            filmMode: 0,
            colorType: 0,
            filmPower: 0.0,
            filmOffsetParam: Default::default(),
            filmOptionParam: Default::default(),
            color0: Color_t {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
            color1: Color_t {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
            color2: Color_t {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
            color3: Color_t {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
            depthPower: 0.0,
            DepthClip: 0.0,
            layerMode: 0,
            colorBlend: 0,
            inverseVignette: false,
            colorBlendFactor: 0.0,
            movieResId: 0,
            movieFrameOffset: 0,
            movieTime: 0.0,
            movieReverse: false,
            RollAngle: 0.0,
            FilmScale: Default::default(),
        }
    }
}

#[repr(C)]
#[allow(dead_code)]
struct PostEffectUpdateInfo_DOF {
    pub IsEnableDOF: bool,
    pub forcalSize: f32,
    pub blurSpread: f32,
    pub forcalPosition: Vector3_t,
    pub dofQuality: i32,
    pub dofBlurType: i32,
    pub dofForegroundSize: f32,
    pub dofFocalPoint: f32,
    pub dofSoomthness: f32,
    pub isUseFocalPoint: bool,
    pub BallBlurCurveFactor: f32,
    pub BallBlurBrightnessThreshhold: f32,
    pub BallBlurBrightnessIntensity: f32,
    pub BallBlurSpread: f32,
    pub IsPointBallBlur: bool,
}

fn clear_live_screen_effects(sheet: *mut Il2CppObject) {
    if sheet.is_null() || !free_camera::should_remove_live_screen_effects() {
        return;
    }    

    let post_film_keys = LiveTimelineWorkSheet::get_postFilmKeys(sheet);
    if !post_film_keys.is_null() {
        LiveTimelineKeyPostFilmDataList::Clear(post_film_keys);
    }

    let post_film2_keys = LiveTimelineWorkSheet::get_postFilm2Keys(sheet);
    if !post_film2_keys.is_null() {
        LiveTimelineKeyPostFilmDataList::Clear(post_film2_keys);
    }

    let post_film3_keys = LiveTimelineWorkSheet::get_postFilm3Keys(sheet);
    if !post_film3_keys.is_null() {
        LiveTimelineKeyPostFilmDataList::Clear(post_film3_keys);
    }
}

pub fn set_current(this: *mut Il2CppObject) {
    if !this.is_null() {
        LIVE_TIMELINE_CONTROL.store(this as usize, Ordering::Relaxed);
    }
}

fn clear_current_if(this: *mut Il2CppObject) {
    let _ = LIVE_TIMELINE_CONTROL.compare_exchange(
        this as usize,
        0,
        Ordering::AcqRel,
        Ordering::Relaxed,
    );
}

fn should_remove_live_camera_effects() -> bool {
    free_camera::set_live_active();
    free_camera::should_remove_camera_effects()
}

fn should_override_live_camera() -> bool {
    free_camera::set_live_active();
    free_camera::is_scene_enabled(CameraScene::Live)
}

fn apply_current_live_character_options() {
    let director = Director::instance();
    if !director.is_null() {
        Director::apply_live_character_options(director);
    }
}

type NoArgsFn = extern "C" fn(this: *mut Il2CppObject);

type LiveVoidFrameFn = extern "C" fn(this: *mut Il2CppObject, sheet: *mut Il2CppObject, current_frame: i32);
type LiveBoolFrameFn = extern "C" fn(this: *mut Il2CppObject, sheet: *mut Il2CppObject, current_frame: i32) -> bool;
type LiveVoidFrameTimeFn = extern "C" fn(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    current_time: f32,
);

type AlterUpdate_CameraPosFn = extern "C" fn(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    current_time: f32,
    sheet_index: i32,
    is_use_camera_motion: bool,
);
extern "C" fn AlterUpdate_CameraPos(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    current_time: f32,
    sheet_index: i32,
    mut is_use_camera_motion: bool,
) {
    free_camera::set_live_active();
    clear_live_screen_effects(sheet);
    let free_camera_active = free_camera::is_scene_enabled(CameraScene::Live);
    let frame = if free_camera_active {
        is_use_camera_motion = false;
        0
    } else {
        current_frame
    };
    get_orig_fn!(AlterUpdate_CameraPos, AlterUpdate_CameraPosFn)(
        this,
        sheet,
        frame,
        current_time,
        sheet_index,
        is_use_camera_motion,
    );
}

type AlterUpdate_CameraLookAtFn = extern "C" fn(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    current_time: f32,
    out_look_at: *mut Vector3_t,
);
extern "C" fn AlterUpdate_CameraLookAt(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    current_time: f32,
    out_look_at: *mut Vector3_t,
) {
    free_camera::set_live_active();
    clear_live_screen_effects(sheet);
    Director::sync_live_chara_tp_suppress(Director::for_timeline(this));
    get_orig_fn!(AlterUpdate_CameraLookAt, AlterUpdate_CameraLookAtFn)(
        this,
        sheet,
        current_frame,
        current_time,
        out_look_at,
    );

    set_current(this);
    if free_camera::is_scene_enabled(CameraScene::Live) && !out_look_at.is_null() {
        unsafe {
            *out_look_at = free_camera::camera_look_at();
        }
    }
}

extern "C" fn LiveTimelineControl_AlterLateUpdate(this: *mut Il2CppObject) {
    free_camera::set_live_active();
    free_camera::tick();
    get_orig_fn!(LiveTimelineControl_AlterLateUpdate, NoArgsFn)(this);
    if free_camera::is_scene_enabled(CameraScene::Live)
        || free_camera::should_force_live_characters_visible()
    {
        let director = Director::for_timeline(this);
        if !director.is_null() {
            Director::apply_live_character_options(director);
            Director::set_live_freecam_out(director);
        }
    }
}

extern "C" fn LiveTimelineControl_Terminate(this: *mut Il2CppObject) {
    Director::restore_live_disabled_heads(0, true);
    clear_current_if(this);
    if Director::has_other_live_timeline(this) {
        free_camera::debug_log_live_hook_once(1 << 22, "LiveTimelineControl::Terminate(kept_active_director)");
    } else {
        clear_object_control_debug_state();
        Director::reset_live_chara_tp_state();
        free_camera::end_scene(CameraScene::Live);
    }
    get_orig_fn!(LiveTimelineControl_Terminate, NoArgsFn)(this);
}

extern "C" fn AlterUpdate_RadialBlur(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
) {
    if !should_remove_live_camera_effects() {
        get_orig_fn!(AlterUpdate_RadialBlur, LiveVoidFrameFn)(this, sheet, current_frame);
    }
}

type SetupPostFilmUpdateDataInfoFn = extern "C" fn(
    this: *mut Il2CppObject,
    updateInfo: *mut PostFilmUpdateInfo,
    curData: *mut Il2CppObject,
    nextData: *mut Il2CppObject,
    currentFrame: i32,
);
extern "C" fn SetupPostFilmUpdateDataInfo(
    this: *mut Il2CppObject,
    updateInfo: *mut PostFilmUpdateInfo,
    curData: *mut Il2CppObject,
    nextData: *mut Il2CppObject,
    currentFrame: i32,
) {
    get_orig_fn!(SetupPostFilmUpdateDataInfo, SetupPostFilmUpdateDataInfoFn)(
        this, updateInfo, curData, nextData, currentFrame,
    );

    if should_remove_live_camera_effects() || free_camera::should_remove_live_screen_effects() {
        unsafe { *updateInfo = PostFilmUpdateInfo::default(); }
    }
}

type SetupDOFUpdateInfoFn = extern "C" fn(
    this: *mut Il2CppObject,
    update_info: *mut PostEffectUpdateInfo_DOF,
    cur_data: *mut Il2CppObject,
    next_data: *mut Il2CppObject,
    current_frame: i32,
    camera_look_at: Vector3_t,
);
extern "C" fn SetupDOFUpdateInfo(
    this: *mut Il2CppObject,
    update_info: *mut PostEffectUpdateInfo_DOF,
    cur_data: *mut Il2CppObject,
    next_data: *mut Il2CppObject,
    current_frame: i32,
    camera_look_at: Vector3_t,
) {
    get_orig_fn!(SetupDOFUpdateInfo, SetupDOFUpdateInfoFn)(
        this,
        update_info,
        cur_data,
        next_data,
        current_frame,
        camera_look_at,
    );

    if should_remove_live_camera_effects() {
        unsafe {
            (*update_info).IsEnableDOF = false;
            (*update_info).isUseFocalPoint = false;
            (*update_info).IsPointBallBlur = false;
        }
    }
}

type SetupRadialBlurInfoFn = extern "C" fn(
    this: *mut Il2CppObject,
    update_info: *mut Il2CppObject,
    cur_data: *mut Il2CppObject,
    next_data: *mut Il2CppObject,
    current_frame: i32,
);
extern "C" fn SetupRadialBlurInfo(
    this: *mut Il2CppObject,
    update_info: *mut Il2CppObject,
    cur_data: *mut Il2CppObject,
    next_data: *mut Il2CppObject,
    current_frame: i32,
) {
    if should_remove_live_camera_effects() {
        return;
    }
    get_orig_fn!(SetupRadialBlurInfo, SetupRadialBlurInfoFn)(
        this,
        update_info,
        cur_data,
        next_data,
        current_frame,
    );
}

macro_rules! live_skip_void_frame {
    ($hook:ident, $type:ty) => {
        extern "C" fn $hook(this: *mut Il2CppObject, sheet: *mut Il2CppObject, current_frame: i32) {
            if should_remove_live_camera_effects() {
                return;
            }
            get_orig_fn!($hook, $type)(this, sheet, current_frame);
        }
    };
}

macro_rules! live_main_camera_void_frame {
    ($hook:ident, $type:ty) => {
        extern "C" fn $hook(this: *mut Il2CppObject, sheet: *mut Il2CppObject, current_frame: i32) {
            if should_override_live_camera() {
                return;
            }
            get_orig_fn!($hook, $type)(this, sheet, current_frame);
        }
    };
}

macro_rules! live_secondary_camera_void_frame_time {
    ($hook:ident, $type:ty) => {
        extern "C" fn $hook(
            this: *mut Il2CppObject,
            sheet: *mut Il2CppObject,
            current_frame: i32,
            current_time: f32,
        ) {
            let _guard = free_camera::begin_live_secondary_camera_update();
            get_orig_fn!($hook, $type)(this, sheet, current_frame, current_time);
        }
    };
}

macro_rules! live_multicamera_effect_void_frame {
    ($hook:ident, $type:ty) => {
        extern "C" fn $hook(this: *mut Il2CppObject, sheet: *mut Il2CppObject, current_frame: i32) {
            if should_override_live_camera() || should_remove_live_camera_effects() {
                return;
            }
            get_orig_fn!($hook, $type)(this, sheet, current_frame);
        }
    };
}

live_secondary_camera_void_frame_time!(AlterUpdate_MultiCameraPosition, LiveVoidFrameTimeFn);
live_secondary_camera_void_frame_time!(AlterUpdate_MultiCameraLookAt, LiveVoidFrameTimeFn);
live_multicamera_effect_void_frame!(AlterUpdate_MultiCameraRadialBlur, LiveVoidFrameFn);
live_multicamera_effect_void_frame!(AlterUpdate_MultiCameraPostEffect_DOF, LiveVoidFrameFn);
live_multicamera_effect_void_frame!(AlterUpdate_MultiCameraPostEffect_BloomDiffusion, LiveVoidFrameFn);
live_multicamera_effect_void_frame!(AlterUpdate_MultiCameraColorCorrection, LiveVoidFrameFn);
live_multicamera_effect_void_frame!(AlterUpdate_MultiCameraTiltShift, LiveVoidFrameFn);
live_multicamera_effect_void_frame!(AlterUpdate_MultiCameraTransmittedLight, LiveVoidFrameFn);
live_secondary_camera_void_frame_time!(AlterUpdate_EyeCameraPosition, LiveVoidFrameTimeFn);
live_secondary_camera_void_frame_time!(AlterUpdate_MonitorCameraPosition, LiveVoidFrameTimeFn);
live_skip_void_frame!(AlterUpdate_PostEffect_BloomDiffusion, LiveVoidFrameFn);
live_skip_void_frame!(AlterUpdate_TiltShift, LiveVoidFrameFn);
live_skip_void_frame!(AlterUpdate_Hatching, LiveVoidFrameFn);
live_skip_void_frame!(AlterUpdate_LensDistortion, LiveVoidFrameFn);
live_skip_void_frame!(AlterUpdate_Vortex, LiveVoidFrameFn);
live_skip_void_frame!(AlterUpdate_ChromaticAberration, LiveVoidFrameFn);
live_skip_void_frame!(AlterUpdate_TransmittedLight, LiveVoidFrameFn);
live_main_camera_void_frame!(AlterUpdate_CameraLayer, LiveVoidFrameFn);
live_main_camera_void_frame!(AlterUpdate_CameraSwitcher, LiveVoidFrameFn);
live_main_camera_void_frame!(AlterUpdate_CameraMotion, LiveVoidFrameFn);
live_main_camera_void_frame!(AlterUpdate_HandShakeCamera, LiveVoidFrameFn);
live_main_camera_void_frame!(AlterUpdate_MultiCameraLayer, LiveVoidFrameFn);
live_secondary_camera_void_frame_time!(AlterUpdate_MonitorCameraLookAt, LiveVoidFrameTimeFn);
live_secondary_camera_void_frame_time!(AlterUpdate_EyeCameraLookAt, LiveVoidFrameTimeFn);

extern "C" fn AlterUpdate_MultiCamera(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    current_time: f32,
) {
    if should_override_live_camera() {
        free_camera::debug_log_live_hook_once(1 << 3, "LiveTimelineControl::AlterUpdate_MultiCamera");
        set__updateMultiCameraIndexToMainCamera(this, -1);
        return;
    }
    get_orig_fn!(AlterUpdate_MultiCamera, LiveVoidFrameTimeFn)(this, sheet, current_frame, current_time);
}

type MultiCameraPostFilmFn = extern "C" fn(
    this: *mut Il2CppObject,
    list: *mut Il2CppObject,
    current_frame: i32,
    delegate: *mut Il2CppObject,
);
extern "C" fn AlterUpdate_MultiCameraPostFilm(
    this: *mut Il2CppObject,
    list: *mut Il2CppObject,
    current_frame: i32,
    delegate: *mut Il2CppObject,
) {
    if should_override_live_camera() || should_remove_live_camera_effects() {
        return;
    }
    get_orig_fn!(AlterUpdate_MultiCameraPostFilm, MultiCameraPostFilmFn)(
        this,
        list,
        current_frame,
        delegate,
    );
}

extern "C" fn AlterUpdate_EdgeStyle(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
) {
    if should_remove_live_camera_effects() || free_camera::should_remove_live_screen_effects() {
        free_camera::debug_log_live_hook_once(1 << 4, "LiveTimelineControl::AlterUpdate_EdgeStyle");
        return;
    }
    get_orig_fn!(AlterUpdate_EdgeStyle, LiveVoidFrameFn)(this, sheet, current_frame);
}

extern "C" fn AlterUpdate_ScreenCapture(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
) {
    if should_remove_live_camera_effects() || free_camera::should_remove_live_screen_effects() {
        free_camera::debug_log_live_hook_once(1 << 5, "LiveTimelineControl::AlterUpdate_ScreenCapture");
        return;
    }
    get_orig_fn!(AlterUpdate_ScreenCapture, LiveVoidFrameFn)(this, sheet, current_frame);
}

extern "C" fn AlterUpdate_Fluctuation(
    this: *mut Il2CppObject,
    keys: *mut Il2CppObject,
    current_frame: i32,
) {
    if should_remove_live_camera_effects() {
        free_camera::debug_log_live_hook_once(1 << 6, "LiveTimelineControl::AlterUpdate_Fluctuation");
        return;
    }
    get_orig_fn!(AlterUpdate_Fluctuation, LiveVoidFrameFn)(this, keys, current_frame);
}

extern "C" fn AlterUpdate_Fade(
    this: *mut Il2CppObject,
    keys: *mut Il2CppObject,
    current_frame: i32,
) {
    if free_camera::should_remove_live_screen_effects() {
        free_camera::debug_log_live_hook_once(1 << 11, "LiveTimelineControl::AlterUpdate_Fade");
        return;
    }
    get_orig_fn!(AlterUpdate_Fade, LiveVoidFrameFn)(this, keys, current_frame);
}

type UpdateObjectControlFn = extern "C" fn(
    this: *mut Il2CppObject,
    line: *mut Il2CppObject,
    cur_data: *mut Il2CppObject,
    next_data: *mut Il2CppObject,
    current_time: f32,
);
extern "C" fn UpdateObjectControl(
    this: *mut Il2CppObject,
    line: *mut Il2CppObject,
    cur_data: *mut Il2CppObject,
    next_data: *mut Il2CppObject,
    current_time: f32,
) {
    if cur_data.is_null() {
        get_orig_fn!(UpdateObjectControl, UpdateObjectControlFn)(
            this,
            line,
            cur_data,
            next_data,
            current_time,
        );
        return;
    }

    let remove_screen_fx = free_camera::should_remove_live_screen_effects();
    let remove_cam_fx = free_camera::should_remove_camera_effects();
    let freecam_live = free_camera::is_scene_enabled(CameraScene::Live);
    if !remove_screen_fx && !remove_cam_fx && !freecam_live {
        get_orig_fn!(UpdateObjectControl, UpdateObjectControlFn)(
            this,
            line,
            cur_data,
            next_data,
            current_time,
        );
        return;
    }

    let orig_render_enable = LiveTimelineKeyObjectData::get_renderEnable(cur_data);
    let attach_target = LiveTimelineKeyObjectData::get_AttachTarget(cur_data);
    let is_attach_props = LiveTimelineKeyObjectData::get_IsAttachProps(cur_data);
    let use_screen_capture = LiveTimelineKeyObjectData::get_UseScreenCapture(cur_data);
    let use_2d_background = LiveTimelineKeyObjectData::get_Use2dBackground(cur_data);
    let is_camera_attached = attach_target == LiveTimelineKeyObjectData::ATTACH_TYPE_CAMERA;
    let is_character_backdrop =
        attach_target == LiveTimelineKeyObjectData::ATTACH_TYPE_CHARACTER && !is_attach_props;
    let track_overlay = is_screen_overlay_object_track(line);
    let suppress = orig_render_enable
        && ((remove_screen_fx
            && (track_overlay
                || is_camera_attached
                || is_character_backdrop
                || use_screen_capture
                || use_2d_background))
            || (remove_cam_fx && use_screen_capture));

    if suppress {
        free_camera::debug_log_live_hook_once(
            1 << 12,
            "LiveTimelineControl::UpdateObjectControl(suppress_screen_object)",
        );
    }

    if freecam_live {
        log_live_object_control_change(
            line,
            cur_data,
            orig_render_enable,
            attach_target,
            is_attach_props,
            use_screen_capture,
            use_2d_background,
            track_overlay,
            suppress,
        );
    }

    if suppress {
        LiveTimelineKeyObjectData::set_renderEnable(cur_data, false);
    }

    get_orig_fn!(UpdateObjectControl, UpdateObjectControlFn)(
        this,
        line,
        cur_data,
        next_data,
        current_time,
    );

    if suppress {
        LiveTimelineKeyObjectData::set_renderEnable(cur_data, orig_render_enable);
    }
}

extern "C" fn AlterLateUpdate_CameraMotion(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
) -> bool {
    if should_override_live_camera() {
        return false;
    }
    get_orig_fn!(AlterLateUpdate_CameraMotion, LiveBoolFrameFn)(this, sheet, current_frame)
}

extern "C" fn AlterUpdate_CameraFov(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
) {
    let trainer_live_landscape = Director::is_trainer_live() && Hachimi::instance().config.load().trainer_live_landscape;

    if should_override_live_camera() || trainer_live_landscape {
        return;
    }

    get_orig_fn!(AlterUpdate_CameraFov, LiveVoidFrameFn)(this, sheet, current_frame);
}

extern "C" fn AlterUpdate_CameraRoll(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
) {
    if should_override_live_camera() {
        return;
    }
    get_orig_fn!(AlterUpdate_CameraRoll, LiveVoidFrameFn)(this, sheet, current_frame);
}

extern "C" fn AlterUpdate_FormationOffset2(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
) {
    free_camera::set_live_active();
    let frame = if free_camera::should_disable_live_character_teleport() {
        0
    } else {
        current_frame
    };
    get_orig_fn!(AlterUpdate_FormationOffset2, LiveVoidFrameFn)(this, sheet, frame);
    Director::sync_live_chara_tp_suppress(Director::for_timeline(this));
}

type LiveFormationOffsetFn = extern "C" fn(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    character_object_list: *mut Il2CppObject,
    change_visibility: bool,
);
extern "C" fn AlterUpdate_FormationOffset(
    this: *mut Il2CppObject,
    sheet: *mut Il2CppObject,
    current_frame: i32,
    character_object_list: *mut Il2CppObject,
    mut change_visibility: bool,
) {
    free_camera::set_live_active();
    let disable_teleport = free_camera::should_disable_live_character_teleport();
    let frame = if disable_teleport { 0 } else { current_frame };
    if disable_teleport || free_camera::should_force_live_characters_visible() {
        change_visibility = false;
    }

    // Keep the formation-offset timeline at its initial pose when free camera
    // ignores the authored camera motion. This removes camera-directed teleports
    // without forcing character transform nodes to a shared local position.
    get_orig_fn!(AlterUpdate_FormationOffset, LiveFormationOffsetFn)(
        this,
        sheet,
        frame,
        character_object_list,
        change_visibility,
    );

    Director::apply_live_character_options_to_list(character_object_list);
    apply_current_live_character_options();
    Director::sync_live_chara_tp_suppress(Director::for_timeline(this));
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, "Gallop.Live.Cutt", LiveTimelineControl);

    unsafe {
        UPDATE_MULTI_CAMERA_INDEX_FIELD =
            get_field_from_name(LiveTimelineControl, c"_updateMultiCameraIndexToMainCamera");
    }

    let AlterUpdate_CameraPos_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_CameraPos", 5);
    new_hook!(AlterUpdate_CameraPos_addr, AlterUpdate_CameraPos);

    let AlterUpdate_CameraLookAt_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_CameraLookAt", 4);
    new_hook!(AlterUpdate_CameraLookAt_addr, AlterUpdate_CameraLookAt);

    let LiveTimelineControl_AlterLateUpdate_addr = get_method_addr(LiveTimelineControl, c"AlterLateUpdate", 0);
    new_hook!(LiveTimelineControl_AlterLateUpdate_addr, LiveTimelineControl_AlterLateUpdate);

    let LiveTimelineControl_Terminate_addr = get_method_addr(LiveTimelineControl, c"Terminate", 0);
    new_hook!(LiveTimelineControl_Terminate_addr, LiveTimelineControl_Terminate);

    let AlterUpdate_RadialBlur_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_RadialBlur", 2);
    new_hook!(AlterUpdate_RadialBlur_addr, AlterUpdate_RadialBlur);

    let SetupPostFilmUpdateDataInfo_addr = get_method_addr(LiveTimelineControl, c"SetupPostFilmUpdateDataInfo", 4);
    new_hook!(SetupPostFilmUpdateDataInfo_addr, SetupPostFilmUpdateDataInfo);

    let SetupDOFUpdateInfo_addr = get_method_addr(LiveTimelineControl, c"SetupDOFUpdateInfo", 5);
    new_hook!(SetupDOFUpdateInfo_addr, SetupDOFUpdateInfo);

    let SetupRadialBlurInfo_addr = get_method_addr(LiveTimelineControl, c"SetupRadialBlurInfo", 4);
    new_hook!(SetupRadialBlurInfo_addr, SetupRadialBlurInfo);

    let AlterUpdate_MultiCameraRadialBlur_addr = get_method_addr(
        LiveTimelineControl,
        c"AlterUpdate_MultiCameraRadialBlur",
        2,
    );
    new_hook!(AlterUpdate_MultiCameraRadialBlur_addr, AlterUpdate_MultiCameraRadialBlur);

    let AlterUpdate_EyeCameraPosition_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_EyeCameraPosition", 3);
    new_hook!(AlterUpdate_EyeCameraPosition_addr, AlterUpdate_EyeCameraPosition);

    let AlterUpdate_MonitorCameraPosition_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MonitorCameraPosition", 3);
    new_hook!(AlterUpdate_MonitorCameraPosition_addr, AlterUpdate_MonitorCameraPosition);

    let AlterUpdate_PostEffect_BloomDiffusion_addr = get_method_addr(
        LiveTimelineControl,
        c"AlterUpdate_PostEffect_BloomDiffusion",
        2,
    );
    new_hook!(AlterUpdate_PostEffect_BloomDiffusion_addr, AlterUpdate_PostEffect_BloomDiffusion);

    let AlterUpdate_TiltShift_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_TiltShift", 2);
    new_hook!(AlterUpdate_TiltShift_addr, AlterUpdate_TiltShift);

    let AlterUpdate_CameraLayer_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_CameraLayer", 2);
    new_hook!(AlterUpdate_CameraLayer_addr, AlterUpdate_CameraLayer);

    let AlterUpdate_CameraFov_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_CameraFov", 2);
    new_hook!(AlterUpdate_CameraFov_addr, AlterUpdate_CameraFov);

    let AlterUpdate_CameraRoll_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_CameraRoll", 2);
    new_hook!(AlterUpdate_CameraRoll_addr, AlterUpdate_CameraRoll);

    let AlterUpdate_CameraMotion_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_CameraMotion", 2);
    new_hook!(AlterUpdate_CameraMotion_addr, AlterUpdate_CameraMotion);

    let AlterLateUpdate_CameraMotion_addr = get_method_addr(LiveTimelineControl, c"AlterLateUpdate_CameraMotion", 2);
    new_hook!(AlterLateUpdate_CameraMotion_addr, AlterLateUpdate_CameraMotion);

    let AlterUpdate_HandShakeCamera_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_HandShakeCamera", 2);
    new_hook!(AlterUpdate_HandShakeCamera_addr, AlterUpdate_HandShakeCamera);

    let AlterUpdate_CameraSwitcher_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_CameraSwitcher", 2);
    new_hook!(AlterUpdate_CameraSwitcher_addr, AlterUpdate_CameraSwitcher);

    let AlterUpdate_MonitorCameraLookAt_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MonitorCameraLookAt", 3);
    new_hook!(AlterUpdate_MonitorCameraLookAt_addr, AlterUpdate_MonitorCameraLookAt);

    let AlterUpdate_EyeCameraLookAt_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_EyeCameraLookAt", 3);
    new_hook!(AlterUpdate_EyeCameraLookAt_addr, AlterUpdate_EyeCameraLookAt);

    let AlterUpdate_MultiCameraPosition_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraPosition", 3);
    new_hook!(AlterUpdate_MultiCameraPosition_addr, AlterUpdate_MultiCameraPosition);

    let AlterUpdate_MultiCameraLookAt_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraLookAt", 3);
    new_hook!(AlterUpdate_MultiCameraLookAt_addr, AlterUpdate_MultiCameraLookAt);

    let AlterUpdate_FormationOffset2_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_FormationOffset", 2);
    new_hook!(AlterUpdate_FormationOffset2_addr, AlterUpdate_FormationOffset2);

    let AlterUpdate_FormationOffset_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_FormationOffset", 4);
    new_hook!(AlterUpdate_FormationOffset_addr, AlterUpdate_FormationOffset);

    if Hachimi::instance().game.region != Region::Global {
        let AlterUpdate_MultiCamera_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCamera", 3);
        new_hook!(AlterUpdate_MultiCamera_addr, AlterUpdate_MultiCamera);

        let AlterUpdate_MultiCameraPostFilm_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraPostFilm", 3);
        new_hook!(AlterUpdate_MultiCameraPostFilm_addr, AlterUpdate_MultiCameraPostFilm);

        let AlterUpdate_MultiCameraPostEffect_DOF_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraPostEffect_DOF", 2);
        new_hook!(AlterUpdate_MultiCameraPostEffect_DOF_addr, AlterUpdate_MultiCameraPostEffect_DOF);

        let AlterUpdate_MultiCameraPostEffect_BloomDiffusion_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraPostEffect_BloomDiffusion", 2);
        new_hook!(AlterUpdate_MultiCameraPostEffect_BloomDiffusion_addr, AlterUpdate_MultiCameraPostEffect_BloomDiffusion);

        let AlterUpdate_MultiCameraColorCorrection_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraColorCorrection", 2);
        new_hook!(AlterUpdate_MultiCameraColorCorrection_addr, AlterUpdate_MultiCameraColorCorrection);

        let AlterUpdate_MultiCameraTiltShift_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraTiltShift", 2);
        new_hook!(AlterUpdate_MultiCameraTiltShift_addr, AlterUpdate_MultiCameraTiltShift);

        let AlterUpdate_MultiCameraTransmittedLight_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraTransmittedLight", 2);
        new_hook!(AlterUpdate_MultiCameraTransmittedLight_addr, AlterUpdate_MultiCameraTransmittedLight);

        let AlterUpdate_Fluctuation_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_Fluctuation", 2);
        new_hook!(AlterUpdate_Fluctuation_addr, AlterUpdate_Fluctuation);

        let AlterUpdate_Hatching_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_Hatching", 2);
        new_hook!(AlterUpdate_Hatching_addr, AlterUpdate_Hatching);

        let AlterUpdate_LensDistortion_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_LensDistortion", 2);
        new_hook!(AlterUpdate_LensDistortion_addr, AlterUpdate_LensDistortion);

        let AlterUpdate_Vortex_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_Vortex", 2);
        new_hook!(AlterUpdate_Vortex_addr, AlterUpdate_Vortex);

        let AlterUpdate_ChromaticAberration_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_ChromaticAberration", 2);
        new_hook!(AlterUpdate_ChromaticAberration_addr, AlterUpdate_ChromaticAberration);

        let AlterUpdate_TransmittedLight_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_TransmittedLight", 2);
        new_hook!(AlterUpdate_TransmittedLight_addr, AlterUpdate_TransmittedLight);

        let AlterUpdate_Fade_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_Fade", 2);
        new_hook!(AlterUpdate_Fade_addr, AlterUpdate_Fade);
    }

    if Hachimi::instance().game.region == Region::Japan {
        let AlterUpdate_MultiCameraLayer_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_MultiCameraLayer", 2);
        new_hook!(AlterUpdate_MultiCameraLayer_addr, AlterUpdate_MultiCameraLayer);

        let AlterUpdate_ScreenCapture_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_ScreenCapture", 2);
        new_hook!(AlterUpdate_ScreenCapture_addr, AlterUpdate_ScreenCapture);

        let AlterUpdate_EdgeStyle_addr = get_method_addr(LiveTimelineControl, c"AlterUpdate_EdgeStyle", 2);
        new_hook!(AlterUpdate_EdgeStyle_addr, AlterUpdate_EdgeStyle);

        let UpdateObjectControl_addr = get_method_addr(LiveTimelineControl, c"UpdateObjectControl", 4);
        new_hook!(UpdateObjectControl_addr, UpdateObjectControl);
    }
}
