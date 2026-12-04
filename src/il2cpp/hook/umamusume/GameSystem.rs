use std::sync::Arc;
use crate::{
    core::{Hachimi, live_utils, free_camera::{self, CameraScene}, gui::{GameOpts, GAME_OPTS_CACHE}, game::Region},
    il2cpp::{
        sql::{get_champions_resources, get_champions_live_max_year},
        symbols::{IEnumerator, MoveNextFn, SingletonLike, get_field_from_name, get_method_addr},
        types::*, utils::umamusume_enum_options
    }
};
use super::Director;
// use std::sync::atomic::{AtomicBool, Ordering};
// pub static GAME_INITIALIZED: AtomicBool = AtomicBool::new(false);

use super::GraphicSettings::{self, MsaaQuality};
use super::{HorseRaceInfo, RaceHorseManagerBase, RaceManagerReplayBase, RaceResultScene, SceneManager};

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

static mut SOFTWARERESET_ADDR: usize = 0;
impl_addr_wrapper_fn!(software_reset_orig, SOFTWARERESET_ADDR, (), this: *mut Il2CppObject);
pub fn SoftwareReset(this: *mut Il2CppObject) {
    RaceHorseManagerBase::clear_active();
    RaceManagerReplayBase::clear_cache();
    RaceResultScene::clear_active();
    HorseRaceInfo::refresh_race_state_cache();
    software_reset_orig(this);
}
def_field_object_accessors!(get get__sceneManagerInstance, _SCENEMANAGERINSTANCE_FIELD, Il2CppObject);

type GameSystemUpdateFn = extern "C" fn(this: *mut Il2CppObject);
fn apply_free_camera_live_pause_request() {
    if !free_camera::take_toggle_live_pause_request() {
        return;
    }
    live_utils::toggle_live_pause();
}

extern "C" fn GameSystem_Update(this: *mut Il2CppObject) {
    crate::core::gui::race_slider_drain();
    HorseRaceInfo::refresh_race_state_cache();
    free_camera::on_race_state_updated();
    RaceManagerReplayBase::refresh_playback_gated_cache();
    Hachimi::instance().drain_skill_data_desc_rebuild();

    apply_free_camera_live_pause_request();

    // Live and race normally tick from their camera LateUpdate hooks. Keep the
    // global update path only as a fallback while LiveTimelineControl is paused.
    if Director::is_live_paused() && free_camera::scene() == CameraScene::Live {
        free_camera::tick();
        apply_free_camera_live_pause_request();
    }

    get_orig_fn!(GameSystem_Update, GameSystemUpdateFn)(this);
    SceneManager::refresh_scene_id_cache(get__sceneManagerInstance(this));
}

type GameSystemLateUpdateFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn GameSystem_LateUpdate(this: *mut Il2CppObject) {
    get_orig_fn!(GameSystem_LateUpdate, GameSystemLateUpdateFn)(this);
    Director::apply_paused_free_camera();
}

fn init_game_opts() {
    let opts = GameOpts {
        champions_resources: Arc::new(get_champions_resources()),
        champions_live_max_year: get_champions_live_max_year(),
        font_color_options: Arc::new(umamusume_enum_options(c"FontColorType")),
        outline_size_options: Arc::new(umamusume_enum_options(c"OutlineSizeType")),
        outline_color_options: Arc::new(umamusume_enum_options(c"OutlineColorType")),
    };
    match GAME_OPTS_CACHE.lock() {
        Ok(mut slot) => *slot = Some(opts),
        Err(poisoned) => {
            warn!("GAME_OPTS_CACHE mutex poisoned, recovering");
            *poisoned.into_inner() = Some(opts);
        }
    }
}

// good hook for initializing values i guess
pub fn on_game_initialized() {
    Hachimi::instance().init_character_data();
    Hachimi::instance().init_live_data();
    // GAME_INITIALIZED.store(true, Ordering::Relaxed);
    let hachimi = Hachimi::instance();
    hachimi.init_skill_info();
    hachimi.init_skill_data_desc();
    init_game_opts();

    #[cfg(target_os = "android")]
    crate::android::utils::set_audio_capture_policy_all();
    #[cfg(target_os = "windows")]
    super::UIManager::apply_ui_scale();

    if Hachimi::instance().config.load().msaa != MsaaQuality::Disabled {
        let graphic_settings = GraphicSettings::instance();
        if !graphic_settings.is_null() {
            GraphicSettings::set__isMSAA(graphic_settings, true);
        }
    }

    // Invoke plugin callbacks
    let callbacks = hachimi.plugin_init_callbacks.lock().unwrap();
    for (callback, userdata) in callbacks.iter() {
        let callback_ptr = *callback;
        if callback_ptr == 0 { continue; }
        let callback: unsafe extern "C" fn(*mut std::ffi::c_void) = unsafe { std::mem::transmute(callback_ptr) };
        unsafe { callback(*userdata as *mut std::ffi::c_void); }
    }
}

extern "C" fn InitializeGame_MoveNext(enumerator: *mut Il2CppObject) -> bool {
    let moved = get_orig_fn!(InitializeGame_MoveNext, MoveNextFn)(enumerator);
    if !moved {
        // Game has finished initializing
        on_game_initialized();
    }
    moved
}

fn InitializeGameCommon(enumerator: IEnumerator) -> IEnumerator {
    if Hachimi::instance().config.load().ui_scale == 1.0 { return enumerator; }

    if let Err(e) = enumerator.hook_move_next(InitializeGame_MoveNext) {
        error!("Failed to hook InitializeGame enumerator: {}", e);
    }

    enumerator
}

type InitializeGameJpFn = extern "C" fn(this: *mut Il2CppObject, on_complete_initialize_ui: *mut Il2CppObject) -> IEnumerator;
extern "C" fn InitializeGameJp(this: *mut Il2CppObject, on_complete_initialize_ui: *mut Il2CppObject) -> IEnumerator {
    let enumerator = get_orig_fn!(InitializeGameJp, InitializeGameJpFn)(this, on_complete_initialize_ui);
    InitializeGameCommon(enumerator)
}

type InitializeGameOtherFn = extern "C" fn(this: *mut Il2CppObject) -> IEnumerator;
extern "C" fn InitializeGameOther(this: *mut Il2CppObject) -> IEnumerator {
    let enumerator = get_orig_fn!(InitializeGameOther, InitializeGameOtherFn)(this);
    InitializeGameCommon(enumerator)
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, GameSystem);

    if Hachimi::instance().game.region == Region::Japan {
        let InitializeGame_addr = get_method_addr(GameSystem, c"InitializeGame", 1);
        new_hook!(InitializeGame_addr, InitializeGameJp);
    }
    else {
        let InitializeGame_addr = get_method_addr(GameSystem, c"InitializeGame", 0);
        new_hook!(InitializeGame_addr, InitializeGameOther);
    }

    unsafe {
        CLASS = GameSystem;
        SOFTWARERESET_ADDR = get_method_addr(GameSystem, c"SoftwareReset", 0);
        _SCENEMANAGERINSTANCE_FIELD = get_field_from_name(GameSystem, c"_sceneManagerInstance");
    }

    let GameSystem_Update_addr = get_method_addr(GameSystem, c"Update", 0);
    new_hook!(GameSystem_Update_addr, GameSystem_Update);
    let GameSystem_LateUpdate_addr = get_method_addr(GameSystem, c"LateUpdate", 0);
    new_hook!(GameSystem_LateUpdate_addr, GameSystem_LateUpdate);
}
