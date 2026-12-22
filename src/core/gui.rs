use std::{
    borrow::Cow,
    collections::HashMap,
    fmt::Write as _,
    ops::RangeInclusive,
    os::raw::c_void,
    panic::{self, AssertUnwindSafe},
    path::Path,
    sync::{atomic::{self, AtomicBool, AtomicI32, AtomicU32, AtomicUsize}, Arc, Mutex},
    thread,
    time::{Duration, Instant}
};

use egui::emath::GuiRounding as _;
use egui_scale::EguiScale;
use fnv::FnvHashSet;
use once_cell::sync::{Lazy, OnceCell};
use rust_i18n::t;
use serde_json::Value;
use size::{Base, Size, Style};
use chrono::{Utc, Datelike};

use crate::il2cpp::{
    ext::StringExt,
    hook::{
        umamusume::{
            CameraData::ShadowResolution,
            CySpringController::SpringUpdateMode,
            Director,
            GameSystem,
            GraphicSettings::{GraphicsQuality, MsaaQuality},
            HorseRaceInfo,
            Localize,
            GameDefine::BgSeason,
            AudioManager,
            RaceHorseManagerBase,
            RaceHorseManagerReplay,
            RaceManager,
            RaceManagerReplayBase,
            RaceSimulateData,
            RaceSimulateReader,
            RaceSimulateEventData,
            RaceDefine::{HorsePhase, LaneType},
            SimulateEventType,
            SkillManager,
            StoryTimelineBg3DClipData::ShadowType3d,
            TemptationMode,
            SceneManager as UmaSceneManager
        },
        UnityEngine_CoreModule::{Application, Texture::AnisoLevel},
        Unity_RenderPipelines_Universal_Runtime::SoftShadowQuality
    },
    symbols::{IList, Thread, Array},
    types::{Il2CppObject, Il2CppString}
};

#[cfg(target_os = "android")]
use crate::il2cpp::{
    ext::Il2CppStringExt,
    hook::{umamusume::WebViewManager, UnityEngine_CoreModule::{TouchScreenKeyboard, TouchScreenKeyboardType}},
    symbols::GCHandle,
    types::*
};

#[cfg(target_os = "windows")]
use crate::il2cpp::hook::UnityEngine_CoreModule::QualitySettings;

use super::{
    free_camera::{self, FreeCameraMode},
    game::Region,
    hachimi::{self, Language, ShortcutOption, CHANGELOG_REPO_ENDPOINT, REPO_PATH, WEBSITE_URL, RACE_MECHANICS_URL},
    http::{ureq_config, AsyncRequest},
    live_utils,
    tl_repo::{self, RepoInfo, LocalRepoInfo},
    utils::{self, SendPtr},
    Hachimi
};

macro_rules! add_font {
    ($fonts:expr, $family_fonts:expr, $filename:literal) => {
        $fonts.font_data.insert(
            $filename.to_owned(),
            egui::FontData::from_static(include_bytes!(concat!("../../assets/fonts/", $filename))).into()
        );
        $family_fonts.push($filename.to_owned());
    };
}

static PENDING_THEME: Mutex<Option<hachimi::Config>> = Mutex::new(None);

pub fn enqueue_theme_preview(config: hachimi::Config) {
    if let Ok(mut lock) = PENDING_THEME.lock() {
        *lock = Some(config);
    }
}

#[derive(Debug)]
pub enum NotificationRequest {
    ConfigLoadError,
    TLRepoChanged,
    TLFolderMissing,
    Custom(String),
}

static NOTIFICATION_REQUESTS: Lazy<Mutex<Vec<NotificationRequest>>> = Lazy::new(|| Mutex::new(Vec::new()));

pub fn request_notification(request: NotificationRequest) {
    if let Ok(mut queue) = NOTIFICATION_REQUESTS.lock() {
        queue.push(request);
    }
}

fn take_notification_requests() -> Vec<NotificationRequest> {
    if let Ok(mut queue) = NOTIFICATION_REQUESTS.lock() {
        std::mem::take(&mut *queue)
    }
    else {
        Vec::new()
    }
}

static PREV_MENU_WIDTH: Mutex<f32> = Mutex::new(200.0);
static REQUESTED_WIDTH: Mutex<Option<f32>> = Mutex::new(None);

pub fn get_menu_width() -> f32 {
    *PREV_MENU_WIDTH.lock().unwrap()
}

pub fn set_menu_width(width: f32) {
    if let Ok(mut lock) = REQUESTED_WIDTH.lock() {
        *lock = Some(width);
    }
}

#[cfg(target_os = "windows")]
static PENDING_TITLE: Mutex<Option<Option<String>>> = Mutex::new(None);

static REMOVING_TLREPO: atomic::AtomicBool = atomic::AtomicBool::new(false);
static REMOVED_TLREPO_ID: atomic::AtomicU32 = atomic::AtomicU32::new(u32::MAX);

type BoxedWindow = Box<dyn Window + Send + Sync>;
pub struct Gui {
    pub context: egui::Context,
    config: hachimi::Config,
    pub input: egui::RawInput,
    default_style: egui::Style,
    pub gui_scale: f32,

    pub finalized_scale: f32,
    pub start_time: Instant,
    pub prev_main_axis_size: i32,
    last_fps_update: Instant,
    tmp_frame_count: u32,
    fps_text: String,
    last_focused: Option<egui::Id>,
    #[cfg(target_os = "android")]
    ime_cooldown: Option<Instant>,

    show_menu: bool,

    splash_visible: bool,
    splash_tween: TweenInOutWithDelay,
    splash_sub_str: String,

    menu_visible: bool,
    menu_anim_time: Option<Instant>,
    menu_fps_value: i32,

    #[cfg(target_os = "windows")]
    menu_vsync_value: i32,

    pub update_progress_visible: bool,

    live_slider_text: String,
    race_slider_text: String,
    update_progress_text: String,

    notifications: Vec<Notification>,
    next_notification_id: u32,
    windows: Vec<BoxedWindow>,
}

const PIXELS_PER_POINT_RATIO: f32 = 3.0/1080.0;

static INSTANCE: OnceCell<Mutex<Gui>> = OnceCell::new();
pub static IS_CONSUMING_INPUT: AtomicBool = AtomicBool::new(false);
pub static GUI_INPUT_ACTIVE: AtomicBool = AtomicBool::new(false);
pub static WANTS_INPUT: AtomicBool = AtomicBool::new(false);
pub static EGUI_TYPING: AtomicBool = AtomicBool::new(false);
pub static IS_LIVE_SCENE: AtomicBool = AtomicBool::new(false);
pub static IS_LIVE_SLIDER_ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "android")]
static FREE_CAMERA_TOUCH_CONTROLS_OPEN: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "android")]
static FREE_CAMERA_TOUCH_RIGHT_TOP: AtomicU32 = AtomicU32::new(0);

static RACE_SLIDER_DRAGGING: AtomicBool = AtomicBool::new(false);

static RACE_SLIDER_PENDING: AtomicBool = AtomicBool::new(false);
static RACE_SLIDER_TARGET_TIME: AtomicU32 = AtomicU32::new(0);
static RACE_SLIDER_END_REQUESTED: AtomicBool = AtomicBool::new(false);
static RACE_SLIDER_PAUSE_DEPTH: AtomicI32 = AtomicI32::new(0);
pub static RACE_SLIDER_LAST_APPLIED: AtomicU32 = AtomicU32::new(0);
pub static RACE_SLIDER_DRAG_START_TIME: AtomicU32 = AtomicU32::new(0);
static RACE_SLIDER_SEEK_FAULTED: AtomicBool = AtomicBool::new(false);
pub static RACE_SLIDER_MUSIC_TIME: AtomicU32 = AtomicU32::new(0);
pub static RACE_SLIDER_MUSIC_VALID: AtomicBool = AtomicBool::new(false);

pub fn race_slider_drain() {
    let end_requested = RACE_SLIDER_END_REQUESTED.swap(false, atomic::Ordering::AcqRel);
    let seek_pending = RACE_SLIDER_PENDING.swap(false, atomic::Ordering::AcqRel);

    let race_manager = RaceManager::instance();
    if race_manager.is_null() {
        RACE_SLIDER_PAUSE_DEPTH.swap(0, atomic::Ordering::AcqRel);
        return;
    }

    if !end_requested && !seek_pending { return; }

    if RaceManagerReplayBase::IsCutInPlayingOrReserved(race_manager) {
        if seek_pending { RACE_SLIDER_PENDING.store(true, atomic::Ordering::Release); }
        if end_requested { RACE_SLIDER_END_REQUESTED.store(true, atomic::Ordering::Release); }
        return;
    }

    let mut settle_target: Option<f32> = None;
    if seek_pending {
        let mut target_time = f32::from_bits(RACE_SLIDER_TARGET_TIME.load(atomic::Ordering::Acquire));
        if let Some(max_time) = RaceSimulateReader::replay_max_seek_time(race_manager) {
            target_time = target_time.clamp(0.0, max_time);
        }
        if RaceManagerReplayBase::seek_sync(target_time) {
            RACE_SLIDER_LAST_APPLIED.store(target_time.to_bits(), atomic::Ordering::Release);
            RACE_SLIDER_SEEK_FAULTED.store(false, atomic::Ordering::Release);
            settle_target = Some(target_time);
        } else {
            RACE_SLIDER_SEEK_FAULTED.store(true, atomic::Ordering::Release);
        }
    } else if !RACE_SLIDER_SEEK_FAULTED.load(atomic::Ordering::Acquire) {
        settle_target = Some(f32::from_bits(RACE_SLIDER_LAST_APPLIED.load(atomic::Ordering::Acquire)));
    }

    if end_requested {
        let pause_depth = RACE_SLIDER_PAUSE_DEPTH.swap(0, atomic::Ordering::AcqRel);
        if pause_depth > 0 {
            if RACE_SLIDER_SEEK_FAULTED.swap(false, atomic::Ordering::AcqRel) {
            } else {
                let start_time = f32::from_bits(RACE_SLIDER_DRAG_START_TIME.load(atomic::Ordering::Acquire));
                if AudioManager::resync_race_music(race_manager, settle_target.unwrap_or(start_time)) {
                    RaceManagerReplayBase::ResumeRace(race_manager);
                }
            }
        }
    }
}

static TOGGLE_RACE_STAT_HUD_REQUESTED: AtomicBool = AtomicBool::new(false);
static TOGGLE_RACE_STAT_HUD_CLONE_REQUESTED: AtomicUsize = AtomicUsize::new(usize::MAX);
static PENDING_CLONE_KEYBIND: Lazy<Mutex<Option<(u32, i32)>>> = Lazy::new(|| Mutex::new(None));
static RACE_STAT_HUD: Lazy<Mutex<RaceStatHud>> = Lazy::new(|| Mutex::new(RaceStatHud::new()));
static RACE_STAT_HUD_CLONE_SEQ: AtomicU32 = AtomicU32::new(1);
const RACE_STAT_HUD_CLONE_STAGGER: f32 = 24.0;

pub fn toggle_race_stat_hud() {
    TOGGLE_RACE_STAT_HUD_REQUESTED.store(true, atomic::Ordering::Release);
}

impl ShortcutOption {
    pub fn label(self) -> Cow<'static, str> {
        match self {
            ShortcutOption::ThemeEditor => t!("theme_editor.title"),
            ShortcutOption::FreeCamera => t!("free_camera.settings_title"),
            ShortcutOption::LiveVocalsSwap => t!("config_editor.live_vocals_swap")
        }
    }

    pub fn is_available(self) -> bool {
        true
    }
}

pub fn update_shortcut(shortcuts: &mut Vec<hachimi::ShortcutEntry>, option: ShortcutOption, key: i32) {
    match shortcuts.iter_mut().find(|s| s.option == option) {
        Some(entry) => entry.key = key,
        None => shortcuts.push(hachimi::ShortcutEntry { option, key })
    }
}

fn toggle_shortcut_window(option: ShortcutOption) {
    thread::spawn(move || {
        let mut gui = match Gui::instance().map(|m| m.lock()) {
            Some(Ok(gui)) => gui,
            Some(Err(poisoned)) => {
                warn!("[gui] Gui mutex poisoned, recovering");
                poisoned.into_inner()
            },
            None => return,
        };

        if close_shortcut_window(&mut gui, option) {
            return;
        }

        match option {
            ShortcutOption::ThemeEditor => {
                gui.show_window(Box::new(ThemeEditorWindow::new()));
            },
            ShortcutOption::FreeCamera => {
                gui.show_window(Box::new(FreeCameraSettingsWindow::new()));
            },
            ShortcutOption::LiveVocalsSwap => {
                gui.show_window(Box::new(LiveVocalsSwapWindow::new()));
            },
        }
    });
}

fn close_shortcut_window(gui: &mut Gui, option: ShortcutOption) -> bool {
    let mut closed = false;
    gui.windows.retain_mut(|w| {
        if w.shortcut_window_option() == Some(option) {
            closed = true;
            false
        } else {
            true
        }
    });
    closed
}

pub fn handle_shortcut_key(key: i32) -> bool {
    if key == 0 { return false; }

    let option = {
        let config = Hachimi::instance().config.load();
        match config.shortcuts.iter().find(|s| s.key == key) {
            Some(entry) if entry.option.is_available() => entry.option,
            _ => return false
        }
    };

    toggle_shortcut_window(option);
    true
}

pub fn toggle_race_stat_hud_clone(index: usize) {
    TOGGLE_RACE_STAT_HUD_CLONE_REQUESTED.store(index, atomic::Ordering::Release);
}

// portrait: full width, fixed at 38% of the screen height
#[cfg(target_os = "android")]
const RACE_STAT_HUD_PORTRAIT_HEIGHT_RATIO: f32 = 0.38;
// landscape: fixed at 40% of the screen width and 55% of the screen height
#[cfg(target_os = "android")]
const RACE_STAT_HUD_LANDSCAPE_WIDTH_RATIO: f32 = 0.4;
#[cfg(target_os = "android")]
const RACE_STAT_HUD_LANDSCAPE_HEIGHT_RATIO: f32 = 0.55;

#[cfg(target_os = "windows")]
const RACE_STAT_HUD_SPLIT_LEFT_RATIO: f32 = 148.0 / 1920.0;
#[cfg(target_os = "windows")]
const RACE_STAT_HUD_SPLIT_CENTER_RATIO: f32 = 810.0 / 1920.0;
#[cfg(target_os = "windows")]
const RACE_STAT_HUD_FIXED_LANDSCAPE: (f32, f32) = (320.0, 198.0);
#[cfg(target_os = "windows")]
const RACE_STAT_HUD_FIXED_PORTRAIT: (f32, f32) = (360.0, 304.0);

const RACE_STAT_HUD_WIDTH_SCALE_MIN: f32 = 0.5;
const RACE_STAT_HUD_WIDTH_SCALE_MAX: f32 = 3.0;
const RACE_STAT_HUD_HEIGHT_SCALE_MIN: f32 = 0.3;
const RACE_STAT_HUD_HEIGHT_SCALE_MAX: f32 = 3.0;
const RACE_STAT_HUD_OPACITY_SCALE_MIN: f32 = 0.0;
const RACE_STAT_HUD_OPACITY_SCALE_MAX: f32 = 1.0;

const RACE_STAT_HUD_DRAG_SAVE_THRESHOLD: f32 = 6.0;

#[cfg(target_os = "windows")]
fn windows_split_game_view(screen: egui::Rect, ppp: f32) -> Option<(egui::Rect, &'static str)> {
    use crate::il2cpp::hook::umamusume::{LandscapeUIManager, Screen as GallopScreen};

    if !GallopScreen::get_IsSplitWindow() {
        return None;
    }

    let window = egui::vec2(screen.width() * ppp, screen.height() * ppp);

    let mut source = "constants";
    let mut rect_px = split_rect_constants(window);

    if let Some((x, y, w, h)) = LandscapeUIManager::game_screen_info() {
        let physical = (h - window.y).abs() <= window.y * 0.02;
        let rate = LandscapeUIManager::get_WindowScaleRate();
        let (r, src) = if physical {
            (egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h)), "gamescreeninfo")
        } else {
            (
                egui::Rect::from_min_size(egui::pos2(x * rate, y * rate), egui::vec2(w * rate, h * rate)),
                "gamescreeninfo+rate",
            )
        };

        if split_rect_sane(r, window) {
            rect_px = r;
            source = src;
        }
    }

    let game_view = egui::Rect::from_min_size(
        egui::pos2(rect_px.min.x / ppp, rect_px.min.y / ppp),
        egui::vec2(rect_px.width() / ppp, rect_px.height() / ppp),
    );
    Some((game_view, source))
}

#[cfg(target_os = "windows")]
fn split_rect_constants(window: egui::Vec2) -> egui::Rect {
    let x = window.x * RACE_STAT_HUD_SPLIT_LEFT_RATIO;
    let w = window.x * RACE_STAT_HUD_SPLIT_CENTER_RATIO;
    egui::Rect::from_min_size(egui::pos2(x, 0.0), egui::vec2(w, window.y))
}

#[cfg(target_os = "windows")]
fn split_rect_sane(rect: egui::Rect, window: egui::Vec2) -> bool {
    rect.width() > 0.0
        && rect.height() > 0.0
        && rect.min.x >= -1.0
        && rect.min.y >= -1.0
        && rect.max.x <= window.x * 1.02
        && rect.max.y <= window.y * 1.02
        && rect.width() * rect.height() >= window.x * window.y * 0.15
}

// evenly spaced hues for the skill chips, so adjacent ones always differ
const SKILL_CHIP_HUES: [f32; 10] = [0.05, 0.15, 0.25, 0.35, 0.45, 0.55, 0.65, 0.75, 0.85, 0.95];
// semantic hues for the state chips
const STATE_CHIP_HUE_GOOD: f32 = 0.33;
const STATE_CHIP_HUE_BAD: f32 = 0.02;
const STATE_CHIP_HUE_CONTEST: f32 = 0.09;
// neutral hue for the stamina keep chip (conserving hp instead of fighting)
const STATE_CHIP_HUE_INFO: f32 = 0.58;
// distinctive hue for the zenkai spurt chip (5th anniversary mechanic)
const STATE_CHIP_HUE_ZENKAI: f32 = 0.75;

const VALUE_CHIP_HUE_SPEED: f32 = 0.50;
const VALUE_CHIP_HUE_DISTANCE: f32 = 0.42;
const VALUE_CHIP_HUE_PHASE: f32 = 0.18;
const VALUE_CHIP_HUE_ORDER: f32 = 0.24;
const VALUE_CHIP_HUE_START_DELAY: f32 = 0.90;
const VALUE_CHIP_HUE_FINISH: f32 = 0.13;
const VALUE_CHIP_HUE_LANE: f32 = 0.66;
const VALUE_CHIP_HUE_PLAYER_NAME: f32 = 0.78;

// glint sweep period seconds for the zenkai spurt effect on the speed and stamina visualizers
const ZENKAI_GLINT_PERIOD: f32 = 1.2;

#[derive(Eq, PartialEq, Clone, Copy)]
enum RaceStatHudTab {
    Stats,
    UsedSkills,
    UnusedSkills
}

impl RaceStatHudTab {
    fn display_list() -> [(RaceStatHudTab, Cow<'static, str>); 3] {
        [
            (RaceStatHudTab::Stats, t!("race_stat_hud.stats")),
            (RaceStatHudTab::UsedSkills, t!("race_stat_hud.used_skills")),
            (RaceStatHudTab::UnusedSkills, t!("race_stat_hud.unused_skills"))
        ]
    }
}

struct CharacterStats {
    name: String,
    player_name: String,
    speed: f32,
    accel: Option<f32>,
    min_speed: f32,
    max_speed_in_race: f32,
    hp: f32,
    max_hp: f32,
    hp_drain: Option<f32>,
    phase: HorsePhase,
    cur_order: i32,
    distance: f32,
    lane: LaneType,
    lane_distance: f32,
    delay_time: f32,
    is_good_start: bool,
    is_bad_start: bool,
    is_start_dash: bool,
    is_clog: bool,
    is_compete_fight: bool,
    compete_fight_count: i32,
    is_compete_top: bool,
    compete_top_count: i32,
    compete_top_remain_time: f32,
    temptation_mode: TemptationMode,
    temptation_count: i32,
    is_last_spurt: bool,
    last_spurt_start_distance: f32,
    finish_order: i32,
    finish_time_scaled: f32,
    finish_time_diff: f32,
    sim_events: SimEventStates,
    used_skill_ids: Vec<i32>,
    all_skill_ids: Vec<i32>
}

impl Default for CharacterStats {
    fn default() -> CharacterStats {
        CharacterStats {
            name: String::new(),
            player_name: String::new(),
            speed: 0.0,
            accel: None,
            min_speed: 0.0,
            max_speed_in_race: 0.0,
            hp: 0.0,
            max_hp: 0.0,
            hp_drain: None,
            phase: HorsePhase::RunUp,
            cur_order: 0,
            distance: 0.0,
            lane: LaneType::Uti,
            lane_distance: 0.0,
            delay_time: 0.0,
            is_good_start: false,
            is_bad_start: false,
            is_start_dash: false,
            is_clog: false,
            is_compete_fight: false,
            compete_fight_count: 0,
            is_compete_top: false,
            compete_top_count: 0,
            compete_top_remain_time: 0.0,
            temptation_mode: TemptationMode::Null,
            temptation_count: 0,
            is_last_spurt: false,
            last_spurt_start_distance: 0.0,
            finish_order: 0,
            finish_time_scaled: 0.0,
            finish_time_diff: 0.0,
            sim_events: SimEventStates::default(),
            used_skill_ids: Vec::new(),
            all_skill_ids: Vec::new()
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct SimEvent {
    kind: SimulateEventType,
    start_distance: f32,
    finish_distance: f32
}

#[derive(Clone, Copy, Default, PartialEq)]
struct SimEventStates {
    release_conserve_power: bool,
    stamina_limit_break: bool,
    stamina_keep: bool,
    run_at_full_speed: bool,
    compete_before_spurt: bool,
    compete_before_spurt_count: i32,
    secure_lead: bool,
    secure_lead_count: i32
}

struct RaceCourseInfo {
    course_distance: f32,
    phase_middle: f32,
    phase_end: f32,
    phase_last: f32
}

#[derive(Clone, Copy, Default)]
struct SimRates {
    accel: Option<f32>,
    hp_drain: Option<f32>
}

// accel gauge range (m/s^2), typical values stay well within it
const ACCEL_GAUGE_MAX: f32 = 5.0;

// fallback scale (m/s) for the speed bar when the uma's max speed in race
// is not available yet, the race mechanics doc caps target speed at 30 m/s
const SPEED_BAR_MAX_FALLBACK: f32 = 30.0;

// delta indicator colors, shared by the accel gauge and the hp drain rate
const DELTA_UP_COLOR: egui::Color32 = egui::Color32::from_rgb(90, 200, 110);
const DELTA_DOWN_COLOR: egui::Color32 = egui::Color32::from_rgb(225, 85, 85);

struct RaceStatHud {
    visible: bool,
    elements_showing: bool,
    selected_character: usize,
    selected_character_dirty: bool,
    select_player_on_race_start: bool,
    current_tab: RaceStatHudTab,
    drag_pos: Option<(f32, f32)>,
    drag_travel: f32,
    drag_save_pending: bool,
    entry_index: Option<usize>,
    toggle_key: Option<i32>,
    resize_scale: Option<(f32, f32)>,
    resize_dirty: bool,
    config: hachimi::Config,
    last_used_skills: Vec<i32>,
    last_unused_skills: Vec<i32>,
    skill_name_cache: HashMap<i32, String>,
    stats_buf: Vec<CharacterStats>,
    sim_rates_buf: Vec<SimRates>,
    sim_events_buf: Vec<Vec<SimEvent>>,
    unused_skills_buf: Vec<i32>,
    chip_text: String,
    clones: Vec<RaceStatHud>,
    clone_seq: u32,
    spawn_clone: bool
}

impl RaceStatHud {
    fn new() -> RaceStatHud {
        RaceStatHud {
            visible: false,
            elements_showing: false,
            selected_character: 0,
            selected_character_dirty: false,
            select_player_on_race_start: false,
            current_tab: RaceStatHudTab::Stats,
            drag_pos: None,
            drag_travel: 0.0,
            drag_save_pending: false,
            entry_index: None,
            toggle_key: None,
            resize_scale: None,
            resize_dirty: false,
            config: (**Hachimi::instance().config.load()).clone(),
            last_used_skills: Vec::new(),
            last_unused_skills: Vec::new(),
            skill_name_cache: HashMap::new(),
            stats_buf: Vec::new(),
            sim_rates_buf: Vec::new(),
            sim_events_buf: Vec::new(),
            unused_skills_buf: Vec::new(),
            chip_text: String::new(),
            clones: Vec::new(),
            clone_seq: 0,
            spawn_clone: false
        }
    }

    fn is_clone(&self) -> bool {
        self.clone_seq != 0
    }

    fn new_clone(seq: u32, selected: usize, tab: RaceStatHudTab, drag_pos: Option<(f32, f32)>) -> RaceStatHud {
        RaceStatHud {
            visible: true,
            elements_showing: true,
            selected_character: selected,
            selected_character_dirty: false,
            select_player_on_race_start: false,
            current_tab: tab,
            drag_pos,
            drag_travel: 0.0,
            drag_save_pending: false,
            entry_index: None,
            toggle_key: None,
            resize_scale: None,
            resize_dirty: false,
            config: (**Hachimi::instance().config.load()).clone(),
            last_used_skills: Vec::new(),
            last_unused_skills: Vec::new(),
            skill_name_cache: HashMap::new(),
            stats_buf: Vec::new(),
            sim_rates_buf: Vec::new(),
            sim_events_buf: Vec::new(),
            unused_skills_buf: Vec::new(),
            chip_text: String::new(),
            clones: Vec::new(),
            clone_seq: seq,
            spawn_clone: false
        }
    }

    fn set_visible(&mut self, visible: bool) {
        if visible && !self.visible {
            self.config = (**Hachimi::instance().config.load()).clone();
            self.drag_pos = Self::saved_drag_pos(&self.config);
            self.drag_travel = 0.0;
            self.resize_scale = None;
            self.resize_dirty = false;
        }
        if !visible && self.visible {
            self.save_autoscroll_config();
        }
        self.visible = visible;
    }

    // stored drag position from the config, ignored unless both axes are
    // normalized within [0, 1] (negative = unset / reset)
    fn saved_drag_pos(config: &hachimi::Config) -> Option<(f32, f32)> {
        let (x, y) = (config.race_stat_hud_drag_x, config.race_stat_hud_drag_y);
        if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
            Some((x, y))
        } else {
            None
        }
    }

    fn save_autoscroll_config(&mut self) {
        let live = (**Hachimi::instance().config.load()).clone();
        if live.race_stat_had_autoscroll_0 == self.config.race_stat_had_autoscroll_0
            && live.race_stat_had_autoscroll_1 == self.config.race_stat_had_autoscroll_1 {
            return;
        }

        let mut new_config = live;
        new_config.race_stat_had_autoscroll_0 = self.config.race_stat_had_autoscroll_0;
        new_config.race_stat_had_autoscroll_1 = self.config.race_stat_had_autoscroll_1;
        save_and_reload_config(new_config);
    }

    fn save_hud_state_config(&mut self) {
        let mut live = (**Hachimi::instance().config.load()).clone();
        let persist_clones = live.race_stat_hud_persist_clones;
        let drag_save = live.race_stat_hud_draggable_save;
        let mut entries = if persist_clones {
            std::mem::take(&mut live.race_stat_hud_clones)
        } else {
            Vec::new()
        };
        let mut clones_changed = false;
        if persist_clones {
            for c in self.clones.iter_mut() {
                let (drag_x, drag_y) = if drag_save { c.drag_pos.unwrap_or((-1.0, -1.0)) } else { (-1.0, -1.0) };
                let entry = hachimi::RaceStatHudCloneConfig {
                    drag_x,
                    drag_y,
                    selected_character: c.selected_character,
                    toggle_key: c.toggle_key,
                    open: c.visible
                };
                match c.entry_index {
                    Some(i) if i < entries.len() => {
                        if entries[i] != entry {
                            clones_changed = true;
                        }
                        entries[i] = entry;
                    }
                    _ => {
                        entries.push(entry);
                        c.entry_index = Some(entries.len() - 1);
                        clones_changed = true;
                    }
                }
            }
        }
        let selected_character = if live.race_stat_hud_persist_selected_index && self.selected_character_dirty {
            Some(self.selected_character)
        } else {
            live.race_stat_hud_selected_character
        };
        let selected_changed = live.race_stat_hud_selected_character != selected_character;
        let main_open_changed = live.race_stat_hud_main_open != self.visible;
        if !clones_changed && !selected_changed && !main_open_changed {
            return;
        }
        let mut new_config = live;
        if persist_clones {
            new_config.race_stat_hud_clones = entries;
        }
        new_config.race_stat_hud_selected_character = selected_character;
        new_config.race_stat_hud_main_open = self.visible;
        save_and_reload_config(new_config);
    }

    fn elements_showing() -> bool {
        if TOGGLE_RACE_STAT_HUD_REQUESTED.load(atomic::Ordering::Acquire) {
            return true;
        }

        Self::elements_showing_locked(&RACE_STAT_HUD.lock().unwrap())
    }

    fn elements_showing_locked(hud: &RaceStatHud) -> bool {
        if !matches!(Hachimi::instance().game.region, Region::Japan | Region::Global) {
            return false;
        }

        let config = Hachimi::instance().config.load();
        if !config.race_stat_hud {
            return false;
        }

        if !RaceHorseManagerBase::is_race_active() {
            return false;
        }

        if Hachimi::instance().game.region == Region::Global
            && HorseRaceInfo::is_finished_cached() {
            return false;
        }

        hud.visible || !hud.clones.is_empty() || config.race_stat_hud_toggle_button
    }

    fn is_active() -> bool {
        RACE_STAT_HUD.lock().unwrap().elements_showing
    }

    fn run(ctx: &egui::Context) {
        let mut hud = RACE_STAT_HUD.lock().unwrap();

        if TOGGLE_RACE_STAT_HUD_REQUESTED.swap(false, atomic::Ordering::AcqRel) {
            let visible = !hud.visible;
            hud.set_visible(visible);
        }

        let clone_toggle_requested = TOGGLE_RACE_STAT_HUD_CLONE_REQUESTED.swap(usize::MAX, atomic::Ordering::AcqRel);
        if clone_toggle_requested != usize::MAX {
            if let Some(clone) = hud.clones.iter_mut().find(|c| c.entry_index == Some(clone_toggle_requested)) {
                clone.visible = !clone.visible;
            }
        }

        let was_showing = hud.elements_showing;
        hud.elements_showing = Self::elements_showing_locked(&hud);
        if was_showing && !hud.elements_showing {
            hud.save_autoscroll_config();
            hud.save_hud_state_config();
            hud.clones.clear();
        } else if !was_showing && hud.elements_showing {
            hud.config = (**Hachimi::instance().config.load()).clone();
            hud.last_used_skills.clear();
            hud.last_unused_skills.clear();
            hud.select_player_on_race_start = true;
            hud.selected_character_dirty = false;
            if !hud.visible {
                let main_open = hud.config.race_stat_hud_main_open;
                hud.set_visible(main_open);
            }
        }
        if !hud.elements_showing {
            return;
        }

        let toggle_button = Hachimi::instance().config.load().race_stat_hud_toggle_button;
        let scale = get_scale(ctx);
        let screen = ctx.viewport_rect();
        let (game_view, split, source) = Self::game_view(ctx, screen);
        let is_vertical = game_view.width() <= game_view.height();
        let (width_scale, height_scale) = {
            let config = Hachimi::instance().config.load();
            hud.resize_scale.unwrap_or((config.race_stat_hud_width_scale, config.race_stat_hud_height_scale))
        };
        let hud_scale = scale;
        let panel = Self::panel_size(game_view, is_vertical, hud_scale, width_scale, height_scale);
        Self::log_game_view(split, game_view, source, panel, hud_scale);

        let need_stats = hud.visible || !hud.clones.is_empty();
        let (all_stats, course_info) = if need_stats {
            hud.collect_stats()
        } else {
            (Vec::new(), None)
        };

        if hud.clones.is_empty() && hud.config.race_stat_hud_persist_clones {
            let entries: Vec<hachimi::RaceStatHudCloneConfig> = hud.config.race_stat_hud_clones.iter().copied().collect();
            let persist_selected = hud.config.race_stat_hud_persist_selected_index;
            let selected_default = hud.selected_character;
            let current_tab = hud.current_tab;
            let mut open_count = 0usize;
            for (i, entry) in entries.iter().enumerate() {
                let visible = entry.open && open_count < 18;
                open_count += visible as usize;
                let selected = if persist_selected { entry.selected_character } else { selected_default };
                let pos = entry.drag_pos().or_else(|| Self::clamped_spawn_pos(game_view, panel, is_vertical, None, hud_scale, i));
                let seq = RACE_STAT_HUD_CLONE_SEQ.fetch_add(1, atomic::Ordering::Relaxed);
                let mut clone = RaceStatHud::new_clone(seq, selected, current_tab, pos);
                clone.visible = visible;
                clone.entry_index = Some(i);
                clone.toggle_key = entry.toggle_key;
                hud.clones.push(clone);
            }
        }

        if let Some((seq, key)) = PENDING_CLONE_KEYBIND.lock().unwrap().take() {
            if let Some(idx) = hud.clones.iter().position(|c| c.clone_seq == seq) {
                hud.clones[idx].toggle_key = Some(key);
                if (**Hachimi::instance().config.load()).race_stat_hud_persist_clones {
                    hud.save_hud_state_config();
                } else {
                    let selected_character = hud.clones[idx].selected_character;
                    let entry_index = hud.clones[idx].entry_index;
                    let mut new_config = (**Hachimi::instance().config.load()).clone();
                    match entry_index {
                        Some(i) if i < new_config.race_stat_hud_clones.len() => {
                            new_config.race_stat_hud_clones[i].toggle_key = Some(key);
                        }
                        _ => {
                            new_config.race_stat_hud_clones.push(hachimi::RaceStatHudCloneConfig {
                                drag_x: -1.0,
                                drag_y: -1.0,
                                selected_character,
                                toggle_key: Some(key),
                                open: true
                            });
                            hud.clones[idx].entry_index = Some(new_config.race_stat_hud_clones.len() - 1);
                        }
                    }
                    save_and_reload_config(new_config);
                }
            }
        }

        let can_add_clone = hud.clones.iter().filter(|c| c.visible).count() < 18;

        if !all_stats.is_empty() {
            hud.run_hud(ctx, screen, game_view, panel, hud_scale, width_scale, height_scale, toggle_button, can_add_clone, &all_stats, course_info.as_ref());
            for clone in hud.clones.iter_mut() {
                if clone.selected_character >= all_stats.len() {
                    clone.selected_character = all_stats.len() - 1;
                }
                clone.run_hud(ctx, screen, game_view, panel, hud_scale, width_scale, height_scale, toggle_button, can_add_clone, &all_stats, course_info.as_ref());
            }
        }
        hud.stats_buf = all_stats;

        if (hud.config.race_stat_hud_persist_selected_index && hud.selected_character_dirty)
            || (hud.config.race_stat_hud_persist_clones && hud.clones.iter().any(|c| c.selected_character_dirty)) {
            hud.save_hud_state_config();
            hud.selected_character_dirty = false;
            for c in hud.clones.iter_mut() {
                c.selected_character_dirty = false;
            }
        }

        if hud.clones.iter().any(|c| c.drag_save_pending) {
            for c in hud.clones.iter_mut() {
                c.drag_save_pending = false;
            }
            hud.save_hud_state_config();
        }

        let clone_requested = hud.spawn_clone || hud.clones.iter().any(|c| c.spawn_clone);
        if clone_requested {
            let (parent_pos, parent_selected, parent_tab) = if hud.spawn_clone {
                (hud.drag_pos, hud.selected_character, hud.current_tab)
            } else if let Some(c) = hud.clones.iter().find(|c| c.spawn_clone) {
                (c.drag_pos, c.selected_character, c.current_tab)
            } else {
                (hud.drag_pos, hud.selected_character, hud.current_tab)
            };
            hud.spawn_clone = false;
            for c in hud.clones.iter_mut() {
                c.spawn_clone = false;
            }
            if hud.clones.iter().filter(|c| c.visible).count() < 18 {
                let pos = Self::clamped_spawn_pos(game_view, panel, is_vertical, parent_pos, hud_scale, hud.clones.len());
                let seq = RACE_STAT_HUD_CLONE_SEQ.fetch_add(1, atomic::Ordering::Relaxed);
                let mut clone = RaceStatHud::new_clone(seq, parent_selected, parent_tab, pos);
                if hud.config.race_stat_hud_persist_clones {
                    clone.entry_index = Some(hud.clones.len());
                }
                hud.clones.push(clone);
            }
        }
        if toggle_button && !hud.visible {
            hud.run_button(ctx, game_view, hud_scale);
        }
    }

    fn clamped_spawn_pos(game_view: egui::Rect, panel: egui::Vec2, vertical: bool, parent: Option<(f32, f32)>, scale: f32, existing: usize) -> Option<(f32, f32)> {
        let base = Self::panel_base_min(game_view, panel, vertical);
        let panel_center = base + panel / 2.0;
        let dir = egui::vec2(
            (game_view.center().x - panel_center.x).signum(),
            (game_view.center().y - panel_center.y).signum(),
        );
        let stagger = dir * RACE_STAT_HUD_CLONE_STAGGER * scale * (existing + 1) as f32;
        let base_offset = Self::drag_offset_from_pos(game_view, panel, vertical, parent);
        let offset = Self::clamped_drag_offset(game_view, panel, vertical, base_offset + stagger);
        Some(Self::drag_pos_from_offset(game_view, panel, vertical, offset))
    }

    #[cfg(target_os = "windows")]
    fn game_view(ctx: &egui::Context, screen: egui::Rect) -> (egui::Rect, bool, &'static str) {
        Self::game_view_windows(screen, ctx.pixels_per_point())
    }

    #[cfg(target_os = "android")]
    fn game_view(_ctx: &egui::Context, screen: egui::Rect) -> (egui::Rect, bool, &'static str) {
        (screen, false, "window")
    }

    fn clamp_size_scale(v: f32, min: f32, max: f32) -> f32 {
        if v.is_finite() { v.clamp(min, max) } else { 1.0 }
    }

    fn panel_size(game_view: egui::Rect, vertical: bool, scale: f32, width_scale: f32, height_scale: f32) -> egui::Vec2 {
        let ws = Self::clamp_size_scale(width_scale, RACE_STAT_HUD_WIDTH_SCALE_MIN, RACE_STAT_HUD_WIDTH_SCALE_MAX);
        let hs = Self::clamp_size_scale(height_scale, RACE_STAT_HUD_HEIGHT_SCALE_MIN, RACE_STAT_HUD_HEIGHT_SCALE_MAX);

        #[cfg(target_os = "windows")]
        let base = if vertical {
            let (w, h) = RACE_STAT_HUD_FIXED_PORTRAIT;
            egui::vec2(w, h)
        } else {
            let (w, h) = RACE_STAT_HUD_FIXED_LANDSCAPE;
            egui::vec2(w, h)
        };
        #[cfg(target_os = "android")]
        let base = if vertical {
            // portrait: full width at the bottom of the game view
            egui::vec2(game_view.width(), game_view.height() * RACE_STAT_HUD_PORTRAIT_HEIGHT_RATIO)
        } else {
            // landscape: bottom right corner of the game view
            egui::vec2(game_view.width() * RACE_STAT_HUD_LANDSCAPE_WIDTH_RATIO, game_view.height() * RACE_STAT_HUD_LANDSCAPE_HEIGHT_RATIO)
        };

        let panel = egui::vec2(base.x * scale * ws, base.y * scale * hs);

        egui::vec2(
            panel.x.min(game_view.width().max(0.0)),
            panel.y.min(game_view.height().max(0.0)),
        )
    }

    #[cfg(target_os = "windows")]
    fn game_view_windows(screen: egui::Rect, ppp: f32) -> (egui::Rect, bool, &'static str) {
        if !Hachimi::instance().config.load().windows.race_stat_hud_landscapeui_portrait {
            return (screen, false, "window");
        }

        match windows_split_game_view(screen, ppp) {
            Some((game_view, source)) => (game_view, true, source),
            None => (screen, false, "window")
        }
    }

    fn log_game_view(split: bool, rect: egui::Rect, source: &'static str, panel: egui::Vec2, scale: f32) {
        static LAST: Lazy<Mutex<Option<(bool, [i64; 4], &'static str, [i64; 2], i64)>>> =
            Lazy::new(|| Mutex::new(None));

        let key = (
            split,
            [
                rect.min.x.round() as i64,
                rect.min.y.round() as i64,
                rect.width().round() as i64,
                rect.height().round() as i64,
            ],
            source,
            [panel.x.round() as i64, panel.y.round() as i64],
            (scale * 100.0).round() as i64,
        );
        let mut last = LAST.lock().unwrap();
        if *last != Some(key) {
            *last = Some(key);
            info!(
                "race stat hud game view: {}x{} at ({}, {}) [{}] (split: {}, panel {}x{}, scale {:.2})",
                key.1[2], key.1[3], key.1[0], key.1[1], source, split, key.3[0], key.3[1], scale
            );
        }
    }

    fn panel_base_min(game_view: egui::Rect, panel: egui::Vec2, vertical: bool) -> egui::Pos2 {
        if vertical {
            egui::pos2(game_view.left(), game_view.bottom() - panel.y)
        } else {
            egui::pos2(game_view.right() - panel.x, game_view.bottom() - panel.y)
        }
    }

    // panel top-left clamped so the panel stays inside the game view
    fn clamp_panel_min(game_view: egui::Rect, panel: egui::Vec2, min: egui::Pos2) -> egui::Pos2 {
        let max_x = (game_view.right() - panel.x).max(game_view.left());
        let max_y = (game_view.bottom() - panel.y).max(game_view.top());
        egui::pos2(min.x.clamp(game_view.left(), max_x), min.y.clamp(game_view.top(), max_y))
    }

    // a drag offset clamped back inside the game view
    fn clamped_drag_offset(game_view: egui::Rect, panel: egui::Vec2, vertical: bool, offset: egui::Vec2) -> egui::Vec2 {
        let base = Self::panel_base_min(game_view, panel, vertical);
        Self::clamp_panel_min(game_view, panel, base + offset) - base
    }

    // offset for a stored normalized top-left position; unlike interactive
    // movement this is not size-clamped, so resizing keeps that corner fixed
    fn drag_offset_from_pos(game_view: egui::Rect, panel: egui::Vec2, vertical: bool, pos: Option<(f32, f32)>) -> egui::Vec2 {
        let Some((nx, ny)) = pos else {
            return egui::Vec2::ZERO;
        };
        let base = Self::panel_base_min(game_view, panel, vertical);
        let desired = egui::pos2(
            game_view.left() + nx.clamp(0.0, 1.0) * game_view.width(),
            game_view.top() + ny.clamp(0.0, 1.0) * game_view.height(),
        );
        desired - base
    }

    // normalized position for a drag offset (what gets stored in the config)
    fn drag_pos_from_offset(game_view: egui::Rect, panel: egui::Vec2, vertical: bool, offset: egui::Vec2) -> (f32, f32) {
        let base = Self::panel_base_min(game_view, panel, vertical);
        let min = Self::clamp_panel_min(game_view, panel, base + offset);
        if game_view.width() <= 0.0 || game_view.height() <= 0.0 {
            return (0.0, 0.0);
        }
        (
            (min.x - game_view.left()) / game_view.width(),
            (min.y - game_view.top()) / game_view.height(),
        )
    }

    fn run_hud(
        &mut self,
        ctx: &egui::Context,
        screen: egui::Rect,
        game_view: egui::Rect,
        panel: egui::Vec2,
        scale: f32,
        width_scale: f32,
        height_scale: f32,
        toggle_button: bool,
        can_add_clone: bool,
        all_stats: &[CharacterStats],
        course_info: Option<&RaceCourseInfo>,
    ) {
        if !self.visible {
            return;
        }

        if all_stats.is_empty() {
            return;
        }

        let is_vertical = game_view.width() <= game_view.height();

        let anchor = if is_vertical { egui::Align2::LEFT_BOTTOM } else { egui::Align2::RIGHT_BOTTOM };
        let offset = if is_vertical {
            egui::vec2(game_view.left() - screen.left(), game_view.bottom() - screen.bottom())
        } else {
            egui::vec2(game_view.right() - screen.right(), game_view.bottom() - screen.bottom())
        };

        let config = Hachimi::instance().config.load();
        let draggable = config.race_stat_hud_draggable;
        let drag_save = config.race_stat_hud_draggable_save;
        let resizable = config.race_stat_hud_resizable;
        let opacity_scale = config.race_stat_hud_opacity_scale
            .clamp(RACE_STAT_HUD_OPACITY_SCALE_MIN, RACE_STAT_HUD_OPACITY_SCALE_MAX);
        drop(config);

        let mut drag_offset = Self::drag_offset_from_pos(game_view, panel, is_vertical, self.drag_pos);
        let mut drag_active = false;
        let mut drag_travel = self.drag_travel;

        let area_id = if self.clone_seq == 0 {
            egui::Id::new("race_stat_hud_overlay").with(is_vertical)
        } else {
            egui::Id::new("race_stat_hud_overlay").with(self.clone_seq).with(is_vertical)
        };
        egui::Area::new(area_id)
            .anchor(anchor, offset + drag_offset)
            .show(ctx, |ui| {
                // the whole panel is also a drag handle, registered BELOW the contents so widgets and the scroll area keep their own
                // input: drags that start on non-interactive panel space (header, margins, empty rows) move the HUD
                let drag_response = if draggable {
                    let handle = egui::Rect::from_min_size(
                        Self::panel_base_min(game_view, panel, is_vertical) + drag_offset,
                        panel,
                    );
                    Some(ui.interact(handle, area_id.with("drag"), egui::Sense::drag()))
                } else {
                    None
                };

                let frame = egui::Frame::NONE
                    .fill(ui.visuals().window_fill.linear_multiply(opacity_scale))
                    .stroke(egui::Stroke::new(
                        ui.visuals().window_stroke.width,
                        ui.visuals().window_stroke.color.linear_multiply(opacity_scale),
                    ))
                    .corner_radius(ui.visuals().window_corner_radius)
                    .inner_margin(egui::Margin::same((8.0 * scale).min(120.0) as i8))
                    .show(ui, |ui| {
                        // let the fixed egui interaction minimums shrink with the HUD scale so small
                        // layouts keep their ratios
                        let style = ui.style_mut();
                        style.spacing.interact_size.y = style.spacing.interact_size.y.min(20.0 * scale);
                        // egui labels are drag-selectable by default, which
                        // lets row text steal drags from the scroll area
                        style.interaction.selectable_labels = false;
                        // commit to the panel size so rows wrap inside it and short pages pad to it, 
                        // so the size stays identical across tabs and content
                        let inner = panel - egui::vec2(16.0 * scale, 16.0 * scale);
                        ui.set_min_width(inner.x);
                        ui.set_max_width(inner.x);
                        ui.set_min_height(inner.y);

                        self.hud_contents(ui, all_stats, course_info, scale, inner.y, toggle_button, can_add_clone, draggable);
                    });

                if resizable && !self.is_clone() {
                    let handle_size = 16.0 * scale;
                    let handle_rect = egui::Rect::from_min_size(
                        frame.response.rect.right_bottom() - egui::Vec2::splat(handle_size),
                        egui::Vec2::splat(handle_size),
                    );
                    let resize_response = ui.interact(handle_rect, area_id.with("resize"), egui::Sense::drag());
                    let resize_stroke = ui.style().interact(&resize_response).fg_stroke;
                    for inset in [3.0, 7.0, 11.0] {
                        let inset = inset * scale;
                        let points = [
                            egui::pos2(handle_rect.right() - inset, handle_rect.bottom()),
                            egui::pos2(handle_rect.right(), handle_rect.bottom() - inset),
                        ];
                        ui.painter().line_segment(points, resize_stroke);
                    }

                    if resize_response.hovered() || resize_response.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                    }
                    if resize_response.drag_started() {
                        self.drag_pos = Some(Self::drag_pos_from_offset(
                            game_view,
                            panel,
                            is_vertical,
                            drag_offset,
                        ));
                        self.resize_dirty = false;
                    }
                    if resize_response.dragged() && panel.x > 0.0 && panel.y > 0.0 {
                        let delta = resize_response.drag_delta();
                        let desired_width = (panel.x + delta.x).max(1.0);
                        let desired_height = (panel.y + delta.y).max(1.0);
                        let new_scale = (
                            Self::clamp_size_scale(
                                width_scale * desired_width / panel.x,
                                RACE_STAT_HUD_WIDTH_SCALE_MIN,
                                RACE_STAT_HUD_WIDTH_SCALE_MAX,
                            ),
                            Self::clamp_size_scale(
                                height_scale * desired_height / panel.y,
                                RACE_STAT_HUD_HEIGHT_SCALE_MIN,
                                RACE_STAT_HUD_HEIGHT_SCALE_MAX,
                            ),
                        );
                        self.resize_scale = Some(new_scale);
                        self.resize_dirty = true;
                    }
                    if resize_response.drag_stopped() && self.resize_dirty {
                        if let Some((width_scale, height_scale)) = self.resize_scale {
                            self.config.race_stat_hud_width_scale = width_scale;
                            self.config.race_stat_hud_height_scale = height_scale;
                            let mut new_config = (**Hachimi::instance().config.load()).clone();
                            new_config.race_stat_hud_width_scale = width_scale;
                            new_config.race_stat_hud_height_scale = height_scale;
                            if let Some((x, y)) = self.drag_pos {
                                new_config.race_stat_hud_drag_x = x;
                                new_config.race_stat_hud_drag_y = y;
                            }
                            save_and_reload_config(new_config);
                        }
                        self.resize_dirty = false;
                    }
                }

                // process the whole-panel drag handle registered above
                if let Some(resp) = drag_response {
                    if resp.dragged() {
                        drag_active = true;
                        if resp.drag_started() {
                            drag_travel = 0.0;
                        }
                        drag_travel += resp.drag_delta().length();
                        drag_offset += resp.drag_delta();
                        drag_offset = Self::clamped_drag_offset(game_view, panel, is_vertical, drag_offset);
                    }

                    if resp.drag_stopped() {
                        drag_active = true;
                        // a click (press + release without movement) is not a drag:
                        // egui marks drag-only widgets as dragged from the press on, so gate the save on real travel
                        if drag_save && drag_travel >= RACE_STAT_HUD_DRAG_SAVE_THRESHOLD * scale {
                            if self.is_clone() {
                                self.drag_save_pending = true;
                            } else {
                                let pos = Self::drag_pos_from_offset(game_view, panel, is_vertical, drag_offset);
                                let mut new_config = (**Hachimi::instance().config.load()).clone();
                                new_config.race_stat_hud_drag_x = pos.0;
                                new_config.race_stat_hud_drag_y = pos.1;
                                save_and_reload_config(new_config);
                            }
                        }
                        drag_travel = 0.0;
                    }
                }
            });

        self.drag_travel = drag_travel;
        if draggable && drag_active {
            self.drag_pos = Some(Self::drag_pos_from_offset(game_view, panel, is_vertical, drag_offset));
        }
    }

    fn run_button(&mut self, ctx: &egui::Context, game_view: egui::Rect, scale: f32) {
        let btn_size = 20.0 * scale;
        let margin = 4.0 * scale;
        let is_vertical = game_view.width() <= game_view.height();
        let x = if is_vertical {
            game_view.right() - btn_size - margin
        } else {
            // margin for Android navigation bars
            game_view.right() - btn_size - 48.0 * scale
        };
        let default_y = game_view.center().y - btn_size / 2.0;
        #[cfg(target_os = "android")]
        let y = {
            let touch_top_bits = FREE_CAMERA_TOUCH_RIGHT_TOP.load(atomic::Ordering::Acquire);
            if touch_top_bits != 0 {
                let touch_top = f32::from_bits(touch_top_bits);
                default_y
                    .min(touch_top - btn_size - 8.0 * scale)
                    .max(game_view.top() + margin)
            } else {
                default_y
            }
        };
        #[cfg(target_os = "windows")]
        let y = default_y;
        let btn_pos = egui::Pos2::new(x, y);

        egui::Area::new(egui::Id::new("race_stat_hud_toggle_btn"))
            .fixed_pos(btn_pos)
            .show(ctx, |ui| {
                let btn = egui::Button::new(
                    egui::RichText::new("\u{f0d9}").size(14.0 * scale)
                ).min_size(egui::Vec2::new(btn_size, btn_size));

                if ui.add(btn).clicked() {
                    self.set_visible(true);
                }
            });
    }

    fn toggle_keybind_label(&self) -> String {
        if self.is_clone() {
            let Some(key) = self.toggle_key else {
                return "\u{f11c}".to_owned();
            };
            #[cfg(target_os = "android")]
            return crate::android::gui_impl::keymap::keycode_display_label(key);
            #[cfg(target_os = "windows")]
            return crate::windows::utils::vk_to_display_label(key as u16);
            #[cfg(not(any(target_os = "android", target_os = "windows")))]
            return key.to_string();
        }
        let raw = {
            #[cfg(target_os = "android")]
            { Hachimi::instance().config.load().android.race_stat_hud_toggle_key }
            #[cfg(target_os = "windows")]
            { Hachimi::instance().config.load().windows.race_stat_hud_toggle_key }
            #[cfg(not(any(target_os = "android", target_os = "windows")))]
            { 0 }
        };
        if raw == 0 {
            return "\u{f11c}".to_owned();
        }
        #[cfg(target_os = "android")]
        return crate::android::gui_impl::keymap::keycode_display_label(raw);
        #[cfg(target_os = "windows")]
        return crate::windows::utils::vk_to_display_label(raw as u16);
        #[cfg(not(any(target_os = "android", target_os = "windows")))]
        return raw.to_string();
    }

    fn open_toggle_keybind_window(&self) {
        let clone_seq = self.clone_seq;
        thread::spawn(move || {
            let Some(gui_mutex) = Gui::instance() else { return };
            let mut gui = gui_mutex.lock().unwrap();
            gui.show_window(Box::new(SetKeybindWindow::new(move |result| {
                let Some(raw) = result else { return };

                if clone_seq == 0 {
                    let hachimi = Hachimi::instance();
                    let mut new_config = hachimi.config.load().as_ref().clone();

                    #[cfg(target_os = "windows")]
                    { new_config.windows.race_stat_hud_toggle_key = raw; }
                    #[cfg(target_os = "android")]
                    { new_config.android.race_stat_hud_toggle_key = raw; }

                    save_and_reload_config(new_config);
                } else {
                    PENDING_CLONE_KEYBIND.lock().unwrap().replace((clone_seq, raw as i32));
                }
            })));
        });
    }

    fn hud_contents(&mut self, ui: &mut egui::Ui, all_stats: &[CharacterStats], course: Option<&RaceCourseInfo>, scale: f32, panel_h: f32, toggle_button: bool, can_add_clone: bool, draggable_page: bool) {
        let mut selected = self.selected_character;
        let mut visible = self.visible;
        let current_tab = self.current_tab;

        // character select
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                if self.is_clone() {
                    let btn_size = 20.0 * scale;
                    let btn = egui::Button::new(
                        egui::RichText::new("\u{f00d}").size(14.0 * scale)
                    ).min_size(egui::Vec2::new(btn_size, btn_size));

                    if ui.add(btn).clicked() {
                        visible = false;
                    }
                } else if toggle_button {
                    let btn_size = 20.0 * scale;
                    let btn = egui::Button::new(
                        egui::RichText::new("\u{f0da}").size(14.0 * scale)
                    ).min_size(egui::Vec2::new(btn_size, btn_size));

                    if ui.add(btn).clicked() {
                        visible = false;
                    }
                }

                // cap the combo to half the row so long uma names ellipsize
                // instead of growing the header past the fixed panel width
                let combo_cap = (ui.available_width() * 0.5).max(60.0 * scale);
                let combo_text = Self::ellipsized(ui, &all_stats[selected].name, combo_cap, 13.0 * scale);
                egui::ComboBox::new(ui.id().with("character_select"), "")
                    .selected_text(combo_text)
                    .show_ui(ui, |combo_ui| {
                        for (i, stats) in all_stats.iter().enumerate() {
                            combo_ui.selectable_value(&mut selected, i, &stats.name);
                        }
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if !self.is_clone() && ui.button(" \u{f29c} ").clicked() {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(SimpleYesNoDialog::new(&t!("confirm_dialog_title"), &t!("race_stat_hud.open_race_mechanics_confirm"), |ok| {
                                if !ok { return; }
                                Thread::main_thread().schedule(|| {
                                    Application::OpenURL(RACE_MECHANICS_URL.to_il2cpp_string());
                                });
                            })));
                        });
                    }

                    if can_add_clone {
                        let btn_size = 20.0 * scale;
                        let btn = egui::Button::new(
                            egui::RichText::new("\u{f067}").size(14.0 * scale)
                        ).min_size(egui::Vec2::new(btn_size, btn_size));

                        if ui.add(btn).clicked() {
                            self.spawn_clone = true;
                        }
                    }

                    if current_tab != RaceStatHudTab::Stats {
                        let mut autoscroll = match current_tab {
                            RaceStatHudTab::UsedSkills => self.config.race_stat_had_autoscroll_0,
                            RaceStatHudTab::UnusedSkills => self.config.race_stat_had_autoscroll_1,
                            _ => false
                        };
                        if ui.checkbox(&mut autoscroll, t!("race_stat_hud.autoscroll")).changed() {
                            match current_tab {
                                RaceStatHudTab::UsedSkills => self.config.race_stat_had_autoscroll_0 = autoscroll,
                                RaceStatHudTab::UnusedSkills => self.config.race_stat_had_autoscroll_1 = autoscroll,
                                _ => {}
                            }
                            self.save_autoscroll_config();
                        }
                    }
                });
            });
        });
        if selected != self.selected_character {
            self.selected_character_dirty = true;
        }
        self.selected_character = selected;
        self.set_visible(visible);

        ui.add_space(4.0 * scale);

        let mut current_tab = self.current_tab;
        ui.horizontal_wrapped(|ui| {
            let style = ui.style_mut();
            style.spacing.button_padding = egui::vec2(8.0 * scale, 5.0 * scale);
            style.spacing.item_spacing = egui::vec2(0.0, 4.0 * scale);
            let widgets = &mut style.visuals.widgets;
            widgets.inactive.corner_radius = egui::CornerRadius::ZERO;
            widgets.hovered.corner_radius = egui::CornerRadius::ZERO;
            widgets.active.corner_radius = egui::CornerRadius::ZERO;

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                for (tab, label) in RaceStatHudTab::display_list() {
                    if ui.selectable_label(current_tab == tab, egui::RichText::new(label).size(13.0 * scale)).clicked() {
                        current_tab = tab;
                    }
                }
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let keybind_label = self.toggle_keybind_label();
                let btn_size = 20.0 * scale;
                let btn = egui::Button::new(
                    egui::RichText::new(keybind_label).size(13.0 * scale)
                ).min_size(egui::Vec2::new(btn_size, btn_size));

                if ui.add(btn).clicked() {
                    self.open_toggle_keybind_window();
                }
            });
        });
        self.current_tab = current_tab;

        ui.add_space(4.0 * scale);

        let used_h = ui.next_widget_position().y - ui.min_rect().min.y;
        let page_h = (panel_h - used_h).max(24.0 * scale);

        let tab = self.current_tab;
        let page_base = match tab {
            RaceStatHudTab::Stats => "race_stat_hud_page_stats",
            RaceStatHudTab::UsedSkills => "race_stat_hud_page_used",
            RaceStatHudTab::UnusedSkills => "race_stat_hud_page_unused"
        };
        let page_id = if self.clone_seq == 0 {
            egui::Id::new(page_base)
        } else {
            egui::Id::new(page_base).with(self.clone_seq)
        };
        let stats = &all_stats[selected];

        let unused_ids = if tab == RaceStatHudTab::UnusedSkills {
            let mut unused = std::mem::take(&mut self.unused_skills_buf);
            unused.clear();
            for id in &stats.all_skill_ids {
                if !stats.used_skill_ids.contains(id) {
                    unused.push(*id);
                }
            }
            unused
        } else {
            Vec::new()
        };

        let used_changed = tab == RaceStatHudTab::UsedSkills && self.last_used_skills != stats.used_skill_ids;
        let unused_changed = tab == RaceStatHudTab::UnusedSkills && self.last_unused_skills != unused_ids;

        let mut scroll_to_bottom = false;
        if used_changed {
            scroll_to_bottom = self.config.race_stat_had_autoscroll_0;
        } else if unused_changed {
            scroll_to_bottom = self.config.race_stat_had_autoscroll_1;
        }

        egui::ScrollArea::vertical()
            .id_salt(page_id)
            .auto_shrink([false, false])
            .max_height(page_h)
            .min_scrolled_height(24.0 * scale)
            .scroll_source(egui::containers::scroll_area::ScrollSource {
                drag: if cfg!(target_os = "android") { true } else { !draggable_page },
                ..Default::default()
            })
            .show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                match tab {
                    RaceStatHudTab::Stats => self.stats_page(ui, stats, course, scale),
                    RaceStatHudTab::UsedSkills => self.skills_page(ui, &stats.used_skill_ids, scale),
                    RaceStatHudTab::UnusedSkills => {
                        self.skills_page(ui, &unused_ids, scale);
                    }
                };

                if scroll_to_bottom {
                    ui.scroll_to_cursor_animation(
                        Some(egui::Align::BOTTOM),
                        egui::style::ScrollAnimation::none()
                    );
                }
            });

        if tab == RaceStatHudTab::UsedSkills {
            if used_changed {
                self.last_used_skills.clear();
                self.last_used_skills.extend_from_slice(&stats.used_skill_ids);
            }
        } else if tab == RaceStatHudTab::UnusedSkills {
            if unused_changed {
                self.last_unused_skills.clear();
                self.last_unused_skills.extend_from_slice(&unused_ids);
            }
            self.unused_skills_buf = unused_ids;
        }
    }

    fn stats_page(&mut self, ui: &mut egui::Ui, stats: &CharacterStats, course: Option<&RaceCourseInfo>, scale: f32) {
        if !stats.player_name.is_empty() {
            ui.horizontal_wrapped(|ui| {
                Self::value_chip(ui, &stats.player_name, VALUE_CHIP_HUE_PLAYER_NAME, scale);
            });
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t!("race_stat_hud.speed")).size(13.0 * scale));
            self.chip_text.clear();
            let _ = write!(self.chip_text, "{:.1}", stats.speed);
            Self::value_chip(ui, &self.chip_text, VALUE_CHIP_HUE_SPEED, scale);
            self.chip_text.clear();
            let _ = write!(self.chip_text, "{} {:.1}", t!("race_stat_hud.min_speed"), stats.min_speed);
            ui.label(egui::RichText::new(self.chip_text.as_str()).size(11.0 * scale).color(ui.visuals().weak_text_color()));

            // speed bar: 0..max scale, fill up to the current speed, min
            // speed marked with a tick on top of the fill
            let bar_w = 100.0 * scale;
            let bar_h = 10.0 * scale;
            let (bar_rect, _) = ui.allocate_exact_size(egui::vec2(bar_w, bar_h), egui::Sense::hover());
            let bar_max = if stats.max_speed_in_race > stats.min_speed {
                stats.max_speed_in_race
            } else {
                SPEED_BAR_MAX_FALLBACK
            };
            let speed_ratio = (stats.speed / bar_max).clamp(0.0, 1.0);
            let min_ratio = (stats.min_speed / bar_max).clamp(0.0, 1.0);

            ui.painter().rect_filled(bar_rect, 0.0, egui::Color32::from_gray(60));
            ui.painter().rect_filled(
                egui::Rect::from_min_max(
                    bar_rect.min,
                    egui::pos2(bar_rect.min.x + bar_rect.width() * speed_ratio, bar_rect.max.y),
                ),
                0.0,
                egui::Color32::from_gray(170)
            );
            // min speed floor tick
            let tick_w = 1.0 * scale;
            let min_x = bar_rect.min.x + bar_rect.width() * min_ratio;
            ui.painter().rect_filled(
                egui::Rect::from_min_max(egui::pos2(min_x - tick_w / 2.0, bar_rect.min.y), egui::pos2(min_x + tick_w / 2.0, bar_rect.max.y)),
                0.0,
                egui::Color32::from_gray(220)
            );
            // zenkai spurt glint while the uma is still running
            if Self::glint_active(stats) {
                Self::zenkai_glint(ui, bar_rect, scale);
            }
        });

        // acceleration
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t!("race_stat_hud.accel")).size(13.0 * scale));

            let gauge_w = 100.0 * scale;
            let gauge_h = 10.0 * scale;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(gauge_w, gauge_h), egui::Sense::hover());
            let center_x = rect.center().x;

            let ratio = (stats.accel.unwrap_or(0.0) / ACCEL_GAUGE_MAX).clamp(-1.0, 1.0);
            let half = gauge_w / 2.0 * ratio.abs();
            let tick_w = 1.0 * scale;

            ui.painter().rect_filled(rect, 0.0, egui::Color32::from_gray(60));
            // center tick marking zero accel
            ui.painter().rect_filled(
                egui::Rect::from_min_max(egui::pos2(center_x - tick_w / 2.0, rect.min.y), egui::pos2(center_x + tick_w / 2.0, rect.max.y)),
                0.0,
                egui::Color32::from_gray(90)
            );
            if half > 0.0 {
                let color = if ratio > 0.0 { DELTA_UP_COLOR } else { DELTA_DOWN_COLOR };
                let fill_rect = if ratio > 0.0 {
                    egui::Rect::from_min_max(egui::pos2(center_x, rect.min.y), egui::pos2(center_x + half, rect.max.y))
                } else {
                    egui::Rect::from_min_max(egui::pos2(center_x - half, rect.min.y), egui::pos2(center_x, rect.max.y))
                };
                ui.painter().rect_filled(fill_rect, 0.0, color);
            }

            let color = match stats.accel {
                Some(v) => {
                    self.chip_text.clear();
                    let _ = write!(self.chip_text, "{:+.1} m/s\u{00b2}", v);
                    if v > 0.05 { DELTA_UP_COLOR } else if v < -0.05 { DELTA_DOWN_COLOR } else { egui::Color32::from_gray(140) }
                }
                None => {
                    self.chip_text.clear();
                    self.chip_text.push('-');
                    egui::Color32::from_gray(140)
                }
            };
            ui.label(egui::RichText::new(self.chip_text.as_str()).size(13.0 * scale).color(color));
        });

        // stamina (hp bar), with the drain rate
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t!("race_stat_hud.stamina")).size(13.0 * scale));
            let hp_ratio = if stats.max_hp > 0.0 { stats.hp / stats.max_hp } else { 0.0 };
            self.chip_text.clear();
            let _ = write!(self.chip_text, "{:.0}/{:.0}", stats.hp, stats.max_hp);
            Self::value_chip(ui, &self.chip_text, Self::hp_chip_hue(hp_ratio), scale);
            let bar_width = 100.0 * scale;
            let bar_height = 10.0 * scale;
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(bar_width, bar_height),
                egui::Sense::hover(),
            );
            let bar_color = if hp_ratio > 0.5 {
                egui::Color32::GREEN
            } else if hp_ratio > 0.25 {
                egui::Color32::YELLOW
            } else {
                egui::Color32::RED
            };
            ui.painter().rect_filled(rect, 0.0, egui::Color32::from_gray(60));
            let filled_rect = egui::Rect::from_min_max(
                rect.min,
                egui::pos2(rect.min.x + rect.width() * hp_ratio, rect.max.y),
            );
            ui.painter().rect_filled(filled_rect, 0.0, bar_color);
            if Self::glint_active(stats) {
                Self::zenkai_glint(ui, rect, scale);
            }

            let color = match stats.hp_drain {
                // hp drain
                Some(v) => {
                    self.chip_text.clear();
                    let _ = write!(self.chip_text, "{:+.1}/s", -v);
                    if v > 0.05 { DELTA_DOWN_COLOR } else if v < -0.05 { DELTA_UP_COLOR } else { egui::Color32::from_gray(140) }
                }
                None => {
                    self.chip_text.clear();
                    self.chip_text.push('-');
                    egui::Color32::from_gray(140)
                }
            };
            ui.label(egui::RichText::new(self.chip_text.as_str()).size(11.0 * scale).color(color));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t!("race_stat_hud.phase")).size(13.0 * scale));
            Self::value_chip(ui, &Self::phase_name(stats.phase), VALUE_CHIP_HUE_PHASE, scale);
            ui.label(egui::RichText::new(t!("race_stat_hud.order")).size(13.0 * scale));
            if stats.cur_order >= 0 {
                Self::ordinal_into(stats.cur_order + 1, &mut self.chip_text);
            } else {
                self.chip_text.clear();
                self.chip_text.push('-');
            }
            Self::value_chip(ui, &self.chip_text, VALUE_CHIP_HUE_ORDER, scale);
        });

        // distance
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t!("race_stat_hud.distance")).size(13.0 * scale));
            self.chip_text.clear();
            match course {
                Some(c) => { let _ = write!(self.chip_text, "{:.0} / {:.0} m", stats.distance.clamp(0.0, c.course_distance), c.course_distance); }
                None => { let _ = write!(self.chip_text, "{:.0} m", stats.distance); }
            }
            Self::value_chip(ui, &self.chip_text, VALUE_CHIP_HUE_DISTANCE, scale);
        });
        if let Some(course) = course {
            Self::distance_bar(ui, stats, course, scale);
        }

        // lane (11.25m per course width, same as the world transform)
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t!("race_stat_hud.lane")).size(13.0 * scale));
            self.chip_text.clear();
            let _ = write!(self.chip_text, "{} ({:.1} m)", Self::lane_name(stats.lane), stats.lane_distance * 11.25);
            Self::value_chip(ui, &self.chip_text, VALUE_CHIP_HUE_LANE, scale);
        });

        // start delay
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t!("race_stat_hud.start_delay")).size(13.0 * scale));
            self.chip_text.clear();
            let _ = write!(self.chip_text, "{:+.2} s", stats.delay_time);
            Self::value_chip(ui, &self.chip_text, VALUE_CHIP_HUE_START_DELAY, scale);
        });

        // live state chips
        self.state_chips(ui, stats, scale);

        if stats.phase == HorsePhase::Finished {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(t!("race_stat_hud.finish")).size(13.0 * scale));
                self.chip_text.clear();
                Self::ordinal_into(stats.finish_order + 1, &mut self.chip_text);
                if stats.finish_time_diff > 0.0 {
                    let _ = write!(self.chip_text, " - {:.2} s (+{:.2})", stats.finish_time_scaled, stats.finish_time_diff);
                } else {
                    let _ = write!(self.chip_text, " - {:.2} s", stats.finish_time_scaled);
                }
                Self::value_chip(ui, &self.chip_text, VALUE_CHIP_HUE_FINISH, scale);
            });
        }
    }

    fn distance_bar(ui: &mut egui::Ui, stats: &CharacterStats, course: &RaceCourseInfo, scale: f32) {
        let bar_height = 8.0 * scale;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), bar_height), egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, egui::Color32::from_gray(60));
        let total = course.course_distance;
        if total <= 0.0 {
            return;
        }

        let progress = (stats.distance / total).clamp(0.0, 1.0);
        let filled_rect = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.min.x + rect.width() * progress, rect.max.y),
        );
        ui.painter().rect_filled(filled_rect, 0.0, egui::Color32::from_gray(170));

        // ticks at the phase boundaries (early | mid | late | final)
        let tick_width = 1.0 * scale;
        for tick in [course.phase_middle, course.phase_end, course.phase_last] {
            let x = rect.min.x + rect.width() * (tick / total).clamp(0.0, 1.0);
            ui.painter().rect_filled(
                egui::Rect::from_min_max(egui::pos2(x - tick_width / 2.0, rect.min.y), egui::pos2(x + tick_width / 2.0, rect.max.y)),
                0.0,
                egui::Color32::from_gray(220)
            );
        }

        // last spurt start
        if stats.is_last_spurt && stats.last_spurt_start_distance >= 0.0 {
            let x = rect.min.x + rect.width() * (stats.last_spurt_start_distance / total).clamp(0.0, 1.0);
            ui.painter().rect_filled(
                egui::Rect::from_min_max(egui::pos2(x - tick_width, rect.min.y), egui::pos2(x + tick_width, rect.max.y)),
                0.0,
                egui::Color32::GREEN
            );
        }
    }

    fn state_chips(&mut self, ui: &mut egui::Ui, stats: &CharacterStats, scale: f32) {
        if stats.phase == HorsePhase::Finished {
            return;
        }

        let se = &stats.sim_events;
        if !stats.is_good_start && !stats.is_start_dash && !stats.is_last_spurt
            && !stats.is_bad_start && !stats.is_clog && stats.temptation_mode == 0
            && !stats.is_compete_fight && !stats.is_compete_top
            && !se.release_conserve_power && !se.stamina_limit_break
            && !se.stamina_keep && !se.run_at_full_speed
            && !se.compete_before_spurt && !se.secure_lead {
            return;
        }

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0 * scale, 4.0 * scale);
            if stats.is_good_start {
                Self::state_chip(ui, &t!("race_stat_hud.good_start"), STATE_CHIP_HUE_GOOD, scale);
            }
            if stats.is_start_dash {
                Self::state_chip(ui, &t!("race_stat_hud.start_dash"), STATE_CHIP_HUE_GOOD, scale);
            }
            if stats.is_last_spurt {
                Self::state_chip(ui, &t!("race_stat_hud.last_spurt"), STATE_CHIP_HUE_GOOD, scale);
            }
            if stats.is_bad_start {
                Self::state_chip(ui, &t!("race_stat_hud.bad_start"), STATE_CHIP_HUE_BAD, scale);
            }
            if stats.is_clog {
                Self::state_chip(ui, &t!("race_stat_hud.clog"), STATE_CHIP_HUE_BAD, scale);
            }
            if stats.temptation_mode != 0 {
                self.chip_text.clear();
                let _ = write!(self.chip_text, "{} ({}, x{})", t!("race_stat_hud.rushed"), Self::temptation_mode_name(stats.temptation_mode), stats.temptation_count + 1);
                Self::state_chip(ui, &self.chip_text, STATE_CHIP_HUE_BAD, scale);
            }
            if stats.is_compete_fight {
                self.chip_text.clear();
                let _ = write!(self.chip_text, "{} ({})", t!("race_stat_hud.compete_fight"), stats.compete_fight_count + 1);
                Self::state_chip(ui, &self.chip_text, STATE_CHIP_HUE_CONTEST, scale);
            }
            if stats.is_compete_top {
                self.chip_text.clear();
                let _ = write!(self.chip_text, "{} ({}, {:.1}s)", t!("race_stat_hud.compete_top"), stats.compete_top_count + 1, stats.compete_top_remain_time);
                Self::state_chip(ui, &self.chip_text, STATE_CHIP_HUE_CONTEST, scale);
            }
            if se.run_at_full_speed {
                Self::state_chip(ui, &t!("race_stat_hud.run_at_full_speed"), STATE_CHIP_HUE_ZENKAI, scale);
            }
            if se.release_conserve_power {
                Self::state_chip(ui, &t!("race_stat_hud.conserve_release"), STATE_CHIP_HUE_GOOD, scale);
            }
            if se.stamina_limit_break {
                Self::state_chip(ui, &t!("race_stat_hud.stamina_limit_break"), STATE_CHIP_HUE_GOOD, scale);
            }
            if se.stamina_keep {
                Self::state_chip(ui, &t!("race_stat_hud.stamina_keep"), STATE_CHIP_HUE_INFO, scale);
            }
            if se.compete_before_spurt {
                self.chip_text.clear();
                let _ = write!(self.chip_text, "{} ({})", t!("race_stat_hud.compete_before_spurt"), se.compete_before_spurt_count + 1);
                Self::state_chip(ui, &self.chip_text, STATE_CHIP_HUE_CONTEST, scale);
            }
            if se.secure_lead {
                self.chip_text.clear();
                let _ = write!(self.chip_text, "{} ({})", t!("race_stat_hud.secure_lead"), se.secure_lead_count + 1);
                Self::state_chip(ui, &self.chip_text, STATE_CHIP_HUE_CONTEST, scale);
            }
        });
    }

    fn state_chip(ui: &mut egui::Ui, text: &str, hue: f32, scale: f32) {
        let (bg, border, text_color) = Self::chip_colors(ui, hue);
        Gui::run_chip(ui, text, bg, border, text_color, scale);
    }

    fn value_chip(ui: &mut egui::Ui, text: &str, hue: f32, scale: f32) {
        let (bg, border, text_color) = Self::chip_colors(ui, hue);
        Gui::run_chip(ui, text, bg, border, text_color, scale);
    }

    fn hp_chip_hue(hp_ratio: f32) -> f32 {
        if hp_ratio > 0.5 {
            0.33
        } else if hp_ratio > 0.25 {
            0.16
        } else {
            0.02
        }
    }

    fn ellipsized<'a>(ui: &egui::Ui, text: &'a str, cap: f32, font_size: f32) -> Cow<'a, str> {
        let font = egui::FontId::proportional(font_size);
        let width = |s: &str| {
            ui.painter()
                .layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
                .size()
                .x
        };

        if width(text) <= cap || text.is_empty() {
            return Cow::Borrowed(text);
        }

        let est = ((text.chars().count() as f32) * (cap / width(text))).floor() as usize;
        let mut truncated: String = text.chars().take(est.saturating_sub(1)).collect();
        truncated.push('\u{2026}');
        while truncated.chars().count() > 1 && width(&truncated) > cap {
            truncated = truncated.chars().take(truncated.chars().count().saturating_sub(2)).collect();
            truncated.push('\u{2026}');
        }

        Cow::Owned(truncated)
    }

    fn glint_active(stats: &CharacterStats) -> bool {
        stats.sim_events.run_at_full_speed && stats.phase != HorsePhase::Finished
    }

    // zenkai spurt effect on the speed/hp visualizers
    fn zenkai_glint(ui: &mut egui::Ui, rect: egui::Rect, scale: f32) {
        let time = ui.input(|i| i.time) as f32;
        let phase = time.rem_euclid(ZENKAI_GLINT_PERIOD) / ZENKAI_GLINT_PERIOD;
        let band_w = (rect.width() * 0.3).max(6.0 * scale);
        let slope = rect.height() * 1.6;
        let travel = rect.width() + band_w + slope * 2.0;
        let lead = rect.min.x - band_w - slope + phase * travel;

        let painter = ui.painter_at(rect);
        let halo = egui::Color32::from(egui::ecolor::Hsva::new(STATE_CHIP_HUE_ZENKAI, 0.70, 0.60, 0.45));
        let core = egui::Color32::from(egui::ecolor::Hsva::new(STATE_CHIP_HUE_ZENKAI, 0.30, 1.00, 0.85));

        let band = |x: f32, w: f32| vec![
            egui::pos2(x, rect.max.y),
            egui::pos2(x + w, rect.max.y),
            egui::pos2(x + w + slope, rect.min.y),
            egui::pos2(x + slope, rect.min.y)
        ];

        painter.add(egui::Shape::convex_polygon(
            band(lead - band_w * 0.6, band_w * 1.6),
            halo,
            egui::Stroke::NONE
        ));
        painter.add(egui::Shape::convex_polygon(
            band(lead, band_w),
            core,
            egui::Stroke::NONE
        ));
    }

    fn phase_name(phase: HorsePhase) -> Cow<'static, str> {
        match phase {
            HorsePhase::RunUp => t!("race_stat_hud.phase_runup"),
            HorsePhase::Start => t!("race_stat_hud.phase_start"),
            HorsePhase::MiddleRun => t!("race_stat_hud.phase_middle"),
            HorsePhase::End => t!("race_stat_hud.phase_end"),
            HorsePhase::Last => t!("race_stat_hud.phase_last"),
            HorsePhase::Finished => t!("race_stat_hud.phase_finished"),
        }
    }

    fn lane_name(lane: LaneType) -> Cow<'static, str> {
        match lane {
            LaneType::Uti => t!("race_stat_hud.lane_inner"),
            LaneType::Naka => t!("race_stat_hud.lane_middle"),
            LaneType::Soto => t!("race_stat_hud.lane_outer"),
            LaneType::Oosoto => t!("race_stat_hud.lane_outermost"),
        }
    }

    fn temptation_mode_name(mode: TemptationMode) -> Cow<'static, str> {
        match mode {
            TemptationMode::PositionSashi => t!("race_stat_hud.temptation_sashi"),
            TemptationMode::PositionSenko => t!("race_stat_hud.temptation_senko"),
            TemptationMode::PositionNige => t!("race_stat_hud.temptation_nige"),
            TemptationMode::Boost => t!("race_stat_hud.temptation_boost"),
            _ => Cow::Borrowed("")
        }
    }

    fn ordinal_into(n: i32, out: &mut String) {
        let suffix = if n.abs() / 10 % 10 == 1 {
            "th"
        } else {
            match n.abs() % 10 {
                1 => "st",
                2 => "nd",
                3 => "rd",
                _ => "th"
            }
        };

        out.clear();
        out.push_str(&t!("ordinal", n = n, suffix = suffix));
    }

    fn skills_page(&mut self, ui: &mut egui::Ui, skill_ids: &[i32], scale: f32) {
        if skill_ids.is_empty() {
            ui.label(egui::RichText::new("-").size(12.0 * scale));
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0 * scale, 4.0 * scale);
            for (i, &skill_id) in skill_ids.iter().enumerate() {
                let (bg, border, text_color) = Self::skill_chip_colors(ui, i);
                Gui::run_chip(ui, &self.skill_name(skill_id), bg, border, text_color, scale);
            }
        });
    }

    fn skill_chip_colors(ui: &egui::Ui, index: usize) -> (egui::Color32, egui::Color32, egui::Color32) {
        Self::chip_colors(ui, SKILL_CHIP_HUES[index % SKILL_CHIP_HUES.len()])
    }

    fn chip_colors(ui: &egui::Ui, hue: f32) -> (egui::Color32, egui::Color32, egui::Color32) {
        let (bg, border, text) = if ui.visuals().dark_mode {
            (
                egui::ecolor::Hsva::new(hue, 0.40, 0.28, 1.0),
                egui::ecolor::Hsva::new(hue, 0.55, 0.65, 1.0),
                egui::ecolor::Hsva::new(hue, 0.04, 0.79, 1.0)
            )
        } else {
            (
                egui::ecolor::Hsva::new(hue, 0.50, 0.94, 1.0),
                egui::ecolor::Hsva::new(hue, 0.65, 0.55, 1.0),
                egui::ecolor::Hsva::new(hue, 0.25, 0.35, 1.0)
            )
        };
        (
            egui::Color32::from(bg),
            egui::Color32::from(border),
            egui::Color32::from(text)
        )
    }

    fn skill_name(&mut self, skill_id: i32) -> &str {
        use crate::il2cpp::{
            ext::Il2CppStringExt,
            hook::umamusume::MasterDataUtil,
            sql::TextDataQuery
        };

        self.skill_name_cache
            .entry(skill_id)
            .or_insert_with(|| {
                let to_s = |ptr: *mut Il2CppString| unsafe {
                    ptr.as_ref().map(|s| s.as_utf16str().to_string())
                };
    
                to_s(TextDataQuery::get_skill_name(skill_id).unwrap_or(0 as _))
                    .or_else(|| to_s(MasterDataUtil::GetSkillName(skill_id)))
                    .unwrap_or_else(|| format!("Skill {}", skill_id))
            })
    }

    fn collect_stats(&mut self) -> (Vec<CharacterStats>, Option<RaceCourseInfo>) {
        let mut all_stats = std::mem::take(&mut self.stats_buf);

        let race_manager = RaceManager::instance();
        if race_manager.is_null() {
            all_stats.clear();
            return (all_stats, None);
        }

        let horse_manager = RaceManager::get__horseManager(race_manager);
        if horse_manager.is_null() {
            all_stats.clear();
            return (all_stats, None);
        }

        let horse_infos = RaceHorseManagerBase::GetHorseRaceInfos(horse_manager);
        if horse_infos.is_null() {
            all_stats.clear();
            return (all_stats, None);
        }

        let arr: Array<*mut Il2CppObject> = Array::from(horse_infos);
        let character_count = arr.len();
        if character_count == 0 {
            all_stats.clear();
            return (all_stats, None);
        }

        Self::collect_sim_rates(horse_manager, character_count, &mut self.sim_rates_buf);
        Self::collect_sim_events(horse_manager, character_count, &mut self.sim_events_buf);
        let sim_rates = self.sim_rates_buf.as_slice();
        let sim_events = self.sim_events_buf.as_slice();

        let mut valid_count = 0usize;
        for i in 0..character_count {
            let race_info = unsafe { arr.as_slice()[i] };
            if valid_count == all_stats.len() {
                all_stats.push(CharacterStats::default());
            }
            if Self::fill_character_stats(
                race_info,
                sim_rates.get(i).copied().unwrap_or_default(),
                sim_events.get(i).map(Vec::as_slice).unwrap_or(&[]),
                &mut all_stats[valid_count]
            ) {
                valid_count += 1;
            }
        }
        all_stats.truncate(valid_count);

        if !all_stats.is_empty() {
            let player_idx = HorseRaceInfo::player_horse_index(horse_manager, character_count);

            if self.select_player_on_race_start {
                self.select_player_on_race_start = false;
                self.selected_character = if self.config.race_stat_hud_persist_selected_index {
                    match self.config.race_stat_hud_selected_character {
                        Some(i) => i.min(all_stats.len() - 1),
                        None => player_idx.min(all_stats.len() - 1)
                    }
                } else {
                    player_idx.min(all_stats.len() - 1)
                };
            } else if self.selected_character >= all_stats.len() {
                self.selected_character = player_idx.min(all_stats.len() - 1);
            }
        }

        (all_stats, Self::collect_course_info())
    }

    fn collect_course_info() -> Option<RaceCourseInfo> {
        use crate::il2cpp::hook::umamusume::{RaceInfo, RacePhaseCalculator};

        let race_info = RaceManager::get_RaceInfo();
        if race_info.is_null() {
            return None;
        }

        if Hachimi::instance().game.region == Region::Global {
            let phase_calc = RaceInfo::get_PhaseCalc(race_info);
            if phase_calc.is_null() {
                return None;
            }

            return Some(RaceCourseInfo {
                course_distance: RaceInfo::get_CourseDistance(race_info) as f32,
                phase_middle: RacePhaseCalculator::get_PhaseMiddleStartDistance(phase_calc),
                phase_end: RacePhaseCalculator::get_PhaseEndStartDistance(phase_calc),
                phase_last: RacePhaseCalculator::get_PhaseLastStartDistance(phase_calc)
            });
        }

        Some(RaceCourseInfo {
            // the umas start at the gate, so the bar total includes the run up
            course_distance: (RaceInfo::get_CourseOnlyDistance(race_info) + RaceInfo::get_RunUpDistance(race_info)) as f32,
            phase_middle: RaceInfo::get_PhaseMiddleStartDistance(race_info),
            phase_end: RaceInfo::get_PhaseEndStartDistance(race_info),
            phase_last: RaceInfo::get_PhaseLastStartDistance(race_info)
        })
    }

    fn collect_sim_rates(horse_manager: *mut Il2CppObject, horse_count: usize, rates: &mut Vec<SimRates>) {
        use crate::il2cpp::{
            hook::umamusume::{
                RaceSimulateFrameData,
                RaceSimulateHorseFrameData
            }
        };

        rates.clear();
        rates.resize_with(horse_count, SimRates::default);

        if !RaceHorseManagerReplay::is_replay_manager(horse_manager) {
            return;
        }

        let reader = RaceHorseManagerReplay::get__reader(horse_manager);
        if reader.is_null() {
            return;
        }

        let sim_data = RaceSimulateReader::get__simData(reader);
        if sim_data.is_null() {
            return;
        }

        let frame_list = RaceSimulateData::get_FrameDataList(sim_data);
        let Some(frames) = IList::<*mut Il2CppObject>::new(frame_list) else {
            return;
        };

        let frame_count = frames.count();
        if frame_count < 2 {
            return;
        }

        // binary search for the newest frame whose time is <= the reader's
        // current time (frames are stored in ascending time order)
        let cur_time = RaceSimulateReader::get__curTime(reader);
        let mut lo = 0;
        let mut hi = frame_count - 1;
        let mut idx = -1;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let Some(frame) = frames.get(mid) else { break };
            if !frame.is_null() && RaceSimulateFrameData::get_Time(frame) <= cur_time {
                idx = mid;
                lo = mid + 1;
            } else {
                hi = mid - 1;
            }
        }
        if idx < 1 {
            // first frame or before the race start: no previous frame to
            // compare against yet
            return;
        }

        let Some(cur_frame) = frames.get(idx) else { return };
        let Some(prev_frame) = frames.get(idx - 1) else { return };
        if cur_frame.is_null() || prev_frame.is_null() {
            return;
        }
        let dt = RaceSimulateFrameData::get_Time(cur_frame) - RaceSimulateFrameData::get_Time(prev_frame);
        if dt <= 0.0 {
            return;
        }

        let cur_arr_ptr = RaceSimulateFrameData::get_HorseDataArray(cur_frame);
        let prev_arr_ptr = RaceSimulateFrameData::get_HorseDataArray(prev_frame);
        if cur_arr_ptr.is_null() || prev_arr_ptr.is_null() {
            return;
        }
        let cur_arr: Array<*mut Il2CppObject> = Array::from(cur_arr_ptr);
        let prev_arr: Array<*mut Il2CppObject> = Array::from(prev_arr_ptr);
        for i in 0..horse_count.min(cur_arr.len()).min(prev_arr.len()) {
            let cur_horse = unsafe { cur_arr.as_slice()[i] };
            let prev_horse = unsafe { prev_arr.as_slice()[i] };
            if cur_horse.is_null() || prev_horse.is_null() {
                continue;
            }

            rates[i] = SimRates {
                accel: Some((RaceSimulateHorseFrameData::get_Speed(cur_horse) - RaceSimulateHorseFrameData::get_Speed(prev_horse)) / dt),
                hp_drain: Some((RaceSimulateHorseFrameData::get_Hp(prev_horse) - RaceSimulateHorseFrameData::get_Hp(cur_horse)) / dt)
            };
        }
    }

    fn collect_sim_events(horse_manager: *mut Il2CppObject, horse_count: usize, events: &mut Vec<Vec<SimEvent>>) {
        for ev in events.iter_mut() {
            ev.clear();
        }
        if events.len() < horse_count {
            events.resize_with(horse_count, Vec::new);
        } else {
            events.truncate(horse_count);
        }

        if Hachimi::instance().game.region != Region::Japan {
            return;
        }

        if !RaceHorseManagerReplay::is_replay_manager(horse_manager) {
            return;
        }

        let reader = RaceHorseManagerReplay::get__reader(horse_manager);
        if reader.is_null() {
            return;
        }

        let sim_data = RaceSimulateReader::get__simData(reader);
        if sim_data.is_null() {
            return;
        }

        let ev_list = RaceSimulateData::get__simEvDataList(sim_data);
        let Some(ev_list) = IList::<*mut Il2CppObject>::new(ev_list) else {
            return;
        };

        for ev in ev_list.iter() {
            if ev.is_null() {
                continue;
            }

            let kind = RaceSimulateEventData::get_type(ev);

            let param_ptr = RaceSimulateEventData::get_param(ev);
            if param_ptr.is_null() {
                continue;
            }
            let param: Array<i32> = Array::from(param_ptr);
            let param_slice = unsafe { param.as_slice() };
            if param_slice.is_empty() {
                continue;
            }
            let horse_idx = param_slice[0];
            if horse_idx < 0 || horse_idx as usize >= horse_count {
                continue;
            }

            let distance_data = RaceSimulateEventData::get_distanceData(ev);
            if distance_data.is_null() {
                continue;
            }

            events[horse_idx as usize].push(SimEvent {
                kind,
                start_distance: RaceSimulateEventData::DistanceData::get_startDistance(distance_data),
                finish_distance: RaceSimulateEventData::DistanceData::get_finishDistance(distance_data)
            });
        }
    }

    fn sim_event_active(event: &SimEvent, cur_distance: f32) -> bool {
        if cur_distance < event.start_distance {
            return false;
        }
        event.finish_distance <= 0.0 || cur_distance <= event.finish_distance
    }

    fn eval_sim_events(events: &[SimEvent], cur_distance: f32) -> SimEventStates {
        let mut states = SimEventStates::default();
        for event in events {
            let active = Self::sim_event_active(event, cur_distance);
            match event.kind {
                SimulateEventType::ReleaseConservePower => states.release_conserve_power |= active,
                SimulateEventType::StaminaLimitBreakBuff => states.stamina_limit_break |= active,
                SimulateEventType::StaminaKeep => states.stamina_keep |= active,
                SimulateEventType::RunAtFullSpeed => states.run_at_full_speed |= active,
                SimulateEventType::CompeteBeforeSpurt => {
                    // 2s bursts with a 1s cooldown: count every burst that
                    // already fired, show the chip while one is running
                    if event.start_distance <= cur_distance {
                        states.compete_before_spurt_count += 1;
                    }
                    states.compete_before_spurt |= active;
                }
                SimulateEventType::SecureLead => {
                    if event.start_distance <= cur_distance {
                        states.secure_lead_count += 1;
                    }
                    states.secure_lead |= active;
                }
                _ => {}
            }
        }
        states
    }

    fn fill_character_stats(race_info: *mut Il2CppObject, sim_rates: SimRates, sim_events: &[SimEvent], stats: &mut CharacterStats) -> bool {
        use crate::il2cpp::{
            ext::Il2CppStringExt,
            hook::umamusume::{HorseData, HorseRaceInfoReplay, SkillBase},
        };

        if race_info.is_null() {
            return false;
        }

        // name from HorseRaceInfo, fallback to HorseData
        let horse_data = HorseRaceInfo::get_HorseData(race_info);
        let name_ptr = HorseRaceInfo::get_CharaName(race_info);
        if !name_ptr.is_null() {
            let s = unsafe { (*name_ptr).as_utf16str() };
            stats.name.clear();
            stats.name.extend(s.chars());
        } else {
            let hd_name = if !horse_data.is_null() { HorseData::get_charaName(horse_data) } else { 0 as _ };
            if !hd_name.is_null() {
                let s = unsafe { (*hd_name).as_utf16str() };
                stats.name.clear();
                stats.name.extend(s.chars());
            } else {
                stats.name.clear();
                stats.name.push('?');
            }
        }

        stats.player_name.clear();
        let trainer_name_ptr = if !horse_data.is_null() { HorseData::get_TrainerName(horse_data) } else { 0 as _ };
        if !trainer_name_ptr.is_null() {
            let s = unsafe { (*trainer_name_ptr).as_utf16str() };
            stats.player_name.extend(s.chars());
        }

        stats.speed = HorseRaceInfo::get__lastSpeed(race_info);
        stats.min_speed = HorseRaceInfo::get__minSpeed(race_info);
        if Hachimi::instance().game.region != Region::Global {
            stats.max_speed_in_race = HorseRaceInfo::get__maxSpeedInRace(race_info);
        }
        stats.hp = HorseRaceInfo::get__hp(race_info);
        stats.max_hp = HorseRaceInfo::get__maxHp(race_info);

        stats.phase = HorseRaceInfo::get__phase(race_info);
        stats.cur_order = HorseRaceInfo::get_CurOrder(race_info);
        stats.distance = HorseRaceInfo::get__distance(race_info);

        stats.sim_events = Self::eval_sim_events(sim_events, stats.distance);
        stats.lane = HorseRaceInfo::get_Lane(race_info);
        stats.lane_distance = HorseRaceInfo::get__laneDistance(race_info);
        stats.delay_time = HorseRaceInfo::get_DelayTime(race_info);
        stats.is_good_start = HorseRaceInfo::get_IsGoodStart(race_info);
        stats.is_bad_start = HorseRaceInfo::get_IsBadStart(race_info);
        stats.is_start_dash = HorseRaceInfo::get_IsStartDash(race_info);
        stats.is_clog = HorseRaceInfo::get_IsClog(race_info);
        stats.is_compete_fight = HorseRaceInfo::get_IsCompeteFight(race_info);
        stats.compete_fight_count = HorseRaceInfo::get_CompeteFightCount(race_info);
        stats.is_compete_top = HorseRaceInfo::get_IsCompeteTop(race_info);
        stats.compete_top_count = HorseRaceInfo::get_CompeteTopCount(race_info);
        stats.compete_top_remain_time = HorseRaceInfo::get_CompeteTopRemainTime(race_info);

        stats.temptation_mode = HorseRaceInfoReplay::get__temptationMode(race_info);
        stats.temptation_count = HorseRaceInfoReplay::get__temptationCount(race_info);
        stats.is_last_spurt = HorseRaceInfoReplay::get_IsLastSpurt(race_info);
        stats.last_spurt_start_distance = HorseRaceInfoReplay::get__lastSpurtStartDistance(race_info);
        stats.finish_order = HorseRaceInfoReplay::get_FinishOrder(race_info);
        stats.finish_time_scaled = HorseRaceInfoReplay::get_FinishTimeScaled(race_info);
        stats.finish_time_diff = HorseRaceInfoReplay::get_FinishTimeDiffFromPrevHorse(race_info);

        stats.accel = sim_rates.accel;
        stats.hp_drain = sim_rates.hp_drain;

        let skill_manager = HorseRaceInfo::get__skillManager(race_info);
        stats.used_skill_ids.clear();
        stats.all_skill_ids.clear();

        if !skill_manager.is_null() {
            if let Some(list) = IList::<i32>::new(SkillManager::GetUsedSkillIdList(skill_manager)) {
                for skill_id in list.iter() {
                    stats.used_skill_ids.push(skill_id);
                }
            }

            let skills_array = SkillManager::GetSkills(skill_manager);
            if !skills_array.is_null() {
                let arr: Array<*mut Il2CppObject> = Array::from(skills_array);
                for i in 0..arr.len() {
                    let skill_obj = unsafe { arr.as_slice()[i] };
                    if !skill_obj.is_null() {
                        stats.all_skill_ids.push(SkillBase::get_SkillMasterId(skill_obj));
                    }
                }
            }
        }

        true
    }
}

static DISABLED_GAME_UIS: Lazy<Mutex<FnvHashSet<SendPtr>>> =
    Lazy::new(|| Mutex::new(FnvHashSet::default()));
static PLUGIN_MENU_ITEMS: Lazy<Mutex<Vec<PluginMenuItem>>> = Lazy::new(|| Mutex::new(Vec::new()));
static PLUGIN_MENU_SECTIONS: Lazy<Mutex<Vec<PluginMenuSection>>> = Lazy::new(|| Mutex::new(Vec::new()));
static PLUGIN_MENU_ICONS: Lazy<Mutex<HashMap<String, PluginMenuIcon>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static PLUGIN_WINDOWS_TO_SHOW: Lazy<Mutex<Vec<PluginWindow>>> = Lazy::new(|| Mutex::new(Vec::new()));
static PLUGIN_WINDOWS_TO_CLOSE: Lazy<Mutex<Vec<i32>>> = Lazy::new(|| Mutex::new(Vec::new()));
static PLUGIN_WINDOW_CLOSE_CALLBACKS: Lazy<Mutex<HashMap<i32, Option<PluginWindowCloseCallback>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub type PluginMenuCallback = extern "C" fn(userdata: *mut c_void);
pub type PluginMenuSectionCallback = extern "C" fn(ui: *mut c_void, userdata: *mut c_void);
pub type PluginWindowCallback = extern "C" fn(ui: *mut c_void, userdata: *mut c_void);
pub type PluginWindowCloseCallback = extern "C" fn(userdata: *mut c_void);

#[derive(Clone)]
struct PluginMenuItem {
    label: String,
    callback: Option<PluginMenuCallback>,
    userdata: usize
}

#[derive(Clone)]
struct PluginMenuIcon {
    uri: String,
    bytes: Arc<[u8]>,
}

#[derive(Clone)]
struct PluginMenuSection {
    title: Option<String>,
    icon: Option<PluginMenuIcon>,
    callback: PluginMenuSectionCallback,
    userdata: usize
}

struct PluginWindow {
    id: i32,
    title: String,
    contents_callback: Option<PluginWindowCallback>,
    bottom_callback: Option<PluginWindowCallback>,
    close_callback: Option<PluginWindowCloseCallback>,
    userdata: usize,
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        if let Some(callback) = self.close_callback.take() {
            if panic::catch_unwind(AssertUnwindSafe(|| {
                callback(self.userdata as *mut c_void);
            })).is_err() {
                error!("plugin window close callback panicked");
            }
        }
    }
}

unsafe impl Send for PluginWindow {}
unsafe impl Sync for PluginWindow {}

pub fn register_plugin_menu_item(label: String, callback: Option<PluginMenuCallback>, userdata: *mut c_void) {
    PLUGIN_MENU_ITEMS.lock().unwrap().push(PluginMenuItem {
        label,
        callback,
        userdata: userdata as usize
    });
}

pub fn register_plugin_menu_section(callback: PluginMenuSectionCallback, userdata: *mut c_void) {
    PLUGIN_MENU_SECTIONS.lock().unwrap().push(PluginMenuSection {
        title: None,
        icon: None,
        callback,
        userdata: userdata as usize
    });
}

pub fn register_plugin_menu_section_with_icon(
    title: String,
    uri: String,
    bytes: Vec<u8>,
    callback: PluginMenuSectionCallback,
    userdata: *mut c_void
) -> bool {
    if title.is_empty() || uri.is_empty() || bytes.is_empty() {
        return false;
    }
    PLUGIN_MENU_SECTIONS.lock().unwrap().push(PluginMenuSection {
        title: Some(title),
        icon: Some(PluginMenuIcon { uri, bytes: bytes.into() }),
        callback,
        userdata: userdata as usize
    });
    true
}

pub fn register_plugin_menu_icon(label: String, uri: String, bytes: Vec<u8>) -> bool {
    if label.is_empty() || uri.is_empty() || bytes.is_empty() {
        return false;
    }
    PLUGIN_MENU_ICONS.lock().unwrap().insert(label, PluginMenuIcon {
        uri,
        bytes: bytes.into(),
    });
    true
}

pub fn enqueue_plugin_notification(message: String) {
    request_notification(NotificationRequest::Custom(message));
}

fn get_plugin_menu_items() -> Vec<PluginMenuItem> {
    PLUGIN_MENU_ITEMS.lock().unwrap().clone()
}

fn get_plugin_menu_sections() -> Vec<PluginMenuSection> {
    PLUGIN_MENU_SECTIONS.lock().unwrap().clone()
}

fn get_plugin_menu_icon(label: &str) -> Option<PluginMenuIcon> {
    PLUGIN_MENU_ICONS.lock().unwrap().get(label).cloned()
}

impl Window for PluginWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let id = egui::Id::new("plugin_window").with(self.id);

        new_window(ctx, id, &self.title)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

                simple_window_layout(ui, id,
                    |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            if let Some(callback) = self.contents_callback {
                                let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                                    callback(ui as *mut _ as *mut c_void, self.userdata as *mut c_void);
                                })).inspect_err(|_| error!("plugin window contents callback panicked"));
                            }
                        });
                    },
                    |ui| {
                        if let Some(callback) = self.bottom_callback {
                            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                                callback(ui as *mut _ as *mut c_void, self.userdata as *mut c_void);
                            })).inspect_err(|_| error!("plugin window bottom callback panicked"));
                        }
                    }
                );
            });

        open
    }

    fn plugin_window_id(&self) -> Option<i32> { Some(self.id) }

    fn set_plugin_window_close_callback(&mut self, callback: Option<PluginWindowCloseCallback>) {
        self.close_callback = callback;
    }
}

pub fn show_plugin_window(
    id: i32,
    title: String,
    contents_callback: Option<PluginWindowCallback>,
    bottom_callback: Option<PluginWindowCallback>,
    userdata: usize,
) {
    let close_callback = PLUGIN_WINDOW_CLOSE_CALLBACKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)
        .flatten();
    let window = PluginWindow {
        id,
        title,
        contents_callback,
        bottom_callback,
        close_callback,
        userdata,
    };

    PLUGIN_WINDOWS_TO_SHOW
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(window);
}

pub fn set_plugin_window_close_callback(id: i32, callback: Option<PluginWindowCloseCallback>) {
    let updated_pending = {
        let mut pending = PLUGIN_WINDOWS_TO_SHOW
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(window) = pending.iter_mut().rev().find(|w| w.id == id) {
            window.close_callback = callback;
            true
        } else {
            false
        }
    };

    let mut callbacks = PLUGIN_WINDOW_CLOSE_CALLBACKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if updated_pending {
        callbacks.remove(&id);
    } else {
        callbacks.insert(id, callback);
    }
}

pub fn close_plugin_window(id: i32) {
    PLUGIN_WINDOWS_TO_CLOSE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(id);
}

fn drain_plugin_windows_to_show() -> Vec<PluginWindow> {
    let mut windows = PLUGIN_WINDOWS_TO_SHOW.lock().unwrap();
    std::mem::take(&mut *windows)
}

fn take_plugin_windows_to_close() -> Vec<i32> {
    let mut ids = PLUGIN_WINDOWS_TO_CLOSE.lock().unwrap();
    std::mem::take(&mut *ids)
}

fn apply_plugin_window_close_callbacks(windows: &mut [BoxedWindow]) {
    let mut callbacks = PLUGIN_WINDOW_CLOSE_CALLBACKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if callbacks.is_empty() {
        return;
    }

    for window in windows.iter_mut() {
        if let Some(id) = window.plugin_window_id() {
            if let Some(callback) = callbacks.remove(&id) {
                window.set_plugin_window_close_callback(callback);
            }
        }
    }

    callbacks.retain(|_, cb| cb.is_some());
}

#[cfg(target_os = "windows")]
pub type RawKeybind = u16;
#[cfg(target_os = "android")]
pub type RawKeybind = i32;

static KEYBIND_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static KEYBIND_CAPTURED: Lazy<Mutex<Option<(RawKeybind, String)>>> =
    Lazy::new(|| Mutex::new(None));

pub fn start_keybind_capture() {
    *KEYBIND_CAPTURED.lock().unwrap() = None;
    KEYBIND_CAPTURE_ACTIVE.store(true, atomic::Ordering::Relaxed);
}

pub fn is_keybind_capture_active() -> bool {
    KEYBIND_CAPTURE_ACTIVE.load(atomic::Ordering::Relaxed)
}

pub fn report_keybind_capture(raw: RawKeybind, display: String) {
    KEYBIND_CAPTURE_ACTIVE.store(false, atomic::Ordering::Relaxed);
    *KEYBIND_CAPTURED.lock().unwrap() = Some((raw, display));
}

fn take_keybind_capture() -> Option<(RawKeybind, String)> {
    KEYBIND_CAPTURED.lock().unwrap().take()
}

#[cfg(target_os = "android")]
static PENDING_KB_TYPE: atomic::AtomicI32 = atomic::AtomicI32::new(0);
#[cfg(target_os = "android")]
static PENDING_KEYBOARD_TEXT: atomic::AtomicPtr<Il2CppString> = atomic::AtomicPtr::new(std::ptr::null_mut());
#[cfg(target_os = "android")]
static ACTIVE_KEYBOARD: atomic::AtomicPtr<Il2CppObject> = atomic::AtomicPtr::new(std::ptr::null_mut());
#[cfg(target_os = "android")]
pub static KEYBOARD_GC_HANDLE: Lazy<Mutex<Option<GCHandle>>> = Lazy::new(|| Mutex::default());
#[cfg(target_os = "android")]
static KEYBOARD_SELECTION: Lazy<Mutex<RangeInt>> = Lazy::new(|| {
    Mutex::new(RangeInt::new(0, 1))
});
#[cfg(target_os = "android")]
pub static KEYBOARD_OWNER: Lazy<Mutex<Option<KeyboardOwner>>> =
    Lazy::new(|| Mutex::new(None));
#[cfg(target_os = "android")]
#[derive(PartialEq)]
pub enum KeyboardOwner {
    JNI(egui::Id),
    Unity(egui::Id)
}

fn get_scale_salt(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(egui::Id::new("gui_scale_salt"))).unwrap_or(1.0)
}

pub fn get_scale(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(egui::Id::new("gui_scale"))).unwrap_or(1.0)
}

#[cfg(target_os = "android")]
fn is_ime_visible() -> bool {
    let kb_ptr = ACTIVE_KEYBOARD.load(atomic::Ordering::Acquire);
    let unity_visible = if !kb_ptr.is_null() {
        TouchScreenKeyboard::get_status(kb_ptr) == TouchScreenKeyboard::Status::Visible
    } else {
        false
    };
    let jni_visible = crate::android::utils::IS_IME_VISIBLE.load(atomic::Ordering::Acquire);

    unity_visible || jni_visible
}

#[cfg(target_os = "android")]
fn ime_scroll_padding(ctx: &egui::Context) -> f32 {
    if !is_ime_visible() {
        return 0.0;
    }
    ctx.input(|i| i.viewport_rect().height() * 0.35)
}

#[cfg(target_os = "android")]
pub fn handle_android_keyboard<T: 'static>(res: &egui::Response, val: &mut T) {
    {
        let Ok(mut owner_lock) = KEYBOARD_OWNER.try_lock() else { return; };
        if let Some(KeyboardOwner::JNI(_)) = *owner_lock {
            return;
        }

        if res.lost_focus() {
            if let Some(KeyboardOwner::Unity(id)) = *owner_lock {
                if id == res.id {
                    let kb_ptr = ACTIVE_KEYBOARD.load(atomic::Ordering::Acquire);
                    if !kb_ptr.is_null() {
                        TouchScreenKeyboard::set_active(kb_ptr, false);
                        ACTIVE_KEYBOARD.store(std::ptr::null_mut(), atomic::Ordering::Release);
                        *KEYBOARD_GC_HANDLE.lock().unwrap() = None;
                    }
                    *owner_lock = None;
                }
            }
            return;
        }
    }

    if !res.has_focus() {
        return;
    }

    use utils::{char_to_utf16_index, utf16_to_char_index};
    use egui::{text::{CCursor, CCursorRange}, widgets::text_edit::TextEditState};

    let val_any = val as &dyn std::any::Any;
    PENDING_KB_TYPE.store(TouchScreenKeyboardType::Default as i32, atomic::Ordering::Release);

    let text = if let Some(s) = val_any.downcast_ref::<String>() {
        s.clone()
    } else if let Some(f) = val_any.downcast_ref::<f32>() {
        PENDING_KB_TYPE.store(TouchScreenKeyboardType::DecimalPad as i32, atomic::Ordering::Release);
        if f.fract() == 0.0 { format!("{:.1}", f) } else { f.to_string() }
    } else if let Some(i) = val_any.downcast_ref::<i32>() {
        PENDING_KB_TYPE.store(TouchScreenKeyboardType::NumberPad as i32, atomic::Ordering::Release);
        i.to_string()
    } else {
        String::new()
    };

    if res.gained_focus() {
        {
            let mut owner_lock = KEYBOARD_OWNER.lock().unwrap();
            *owner_lock = Some(KeyboardOwner::Unity(res.id));
        }

        res.scroll_to_me(Some(egui::Align::Center));

        let ptr = text.to_il2cpp_string();
        PENDING_KEYBOARD_TEXT.store(ptr, atomic::Ordering::Release);

        let initial_selection = res.ctx.data(|data| {
            data.get_temp::<TextEditState>(res.id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| {
                let start_char = range.primary.index.min(range.secondary.index);
                let end_char = range.primary.index.max(range.secondary.index);

                let start_u16 = char_to_utf16_index(&text, start_char);
                let end_u16 = char_to_utf16_index(&text, end_char);

                RangeInt::new(start_u16, end_u16 - start_u16)
            })
            .unwrap_or(RangeInt::new(char_to_utf16_index(&text, text.chars().count()), 0))
        });
        *KEYBOARD_SELECTION.lock().unwrap() = initial_selection;

        Thread::main_thread().schedule(|| {
            let ptr = PENDING_KEYBOARD_TEXT.swap(std::ptr::null_mut(), atomic::Ordering::AcqRel);
            let typ: TouchScreenKeyboardType = unsafe { *(&PENDING_KB_TYPE.load(atomic::Ordering::Acquire) as *const i32 as *const TouchScreenKeyboardType) };

            if !ptr.is_null() {
                let keyboard = TouchScreenKeyboard::Open(ptr, typ, false, false, false);
                TouchScreenKeyboard::set_selection(keyboard, *KEYBOARD_SELECTION.lock().unwrap());
                let handle = GCHandle::new(keyboard, false);
                *KEYBOARD_GC_HANDLE.lock().unwrap() = Some(handle);
                ACTIVE_KEYBOARD.store(keyboard, atomic::Ordering::Release);
            }
        });
    }

    let kb_ptr = ACTIVE_KEYBOARD.load(atomic::Ordering::Acquire);
    if !kb_ptr.is_null() {
        let status = TouchScreenKeyboard::get_status(kb_ptr);

        if status == TouchScreenKeyboard::Status::Visible {
            let unity_range = TouchScreenKeyboard::get_selection(kb_ptr);

            let kb_txt_ptr = TouchScreenKeyboard::get_text(kb_ptr);
            if let Some(kb_ref) = unsafe { kb_txt_ptr.as_ref() } {
                let kb_txt_str = kb_ref.as_utf16str().to_string();

                let val_any_mut = val as &mut dyn std::any::Any;

                if let Some(s) = val_any_mut.downcast_mut::<String>() {
                    if *s != kb_txt_str { *s = kb_txt_str.clone(); }
                } else if let Some(f) = val_any_mut.downcast_mut::<f32>() {
                    if let Ok(parsed) = kb_txt_str.parse::<f32>() {
                        let changed = !egui::emath::almost_equal(*f, parsed, 1e-6);
                        let drafting = kb_txt_str.ends_with('.') || (kb_txt_str.contains('.') && kb_txt_str.ends_with('0'));

                        if changed && !drafting {
                            *f = parsed;
                        }
                    }
                } else if let Some(i) = val_any_mut.downcast_mut::<i32>() {
                    if let Ok(parsed) = kb_txt_str.parse::<i32>() {
                        if *i != parsed { *i = parsed; }
                    }
                }

                let kb_txt_clone = kb_txt_str.clone();
                res.ctx.data_mut(|data| {
                    if let Some(mut state) = data.get_temp::<TextEditState>(res.id) {
                        let start_char = utf16_to_char_index(&kb_txt_clone, unity_range.start as usize);
                        let end_char = utf16_to_char_index(&kb_txt_clone, (unity_range.start + unity_range.length) as usize);

                        let new_range = CCursorRange::two(CCursor::new(start_char), CCursor::new(end_char));

                        if state.cursor.char_range() != Some(new_range) {
                            state.cursor.set_char_range(Some(new_range));
                            data.insert_temp(res.id, state);
                        }
                    }
                });
            }
            res.ctx.request_repaint();
        }

        if status != TouchScreenKeyboard::Status::Visible {
            res.surrender_focus();
            res.ctx.memory_mut(|mem| mem.stop_text_input());
            res.ctx.data_mut(|data| {
                data.remove::<egui::widgets::text_edit::TextEditState>(res.id);
            });

            ACTIVE_KEYBOARD.store(std::ptr::null_mut(), atomic::Ordering::Release);
            *KEYBOARD_GC_HANDLE.lock().unwrap() = None;
            res.ctx.request_repaint();
        }
    }
}

impl Gui {
    fn base_style() -> egui::Style {
        let mut style = egui::Style::default();
        style.spacing.button_padding = egui::Vec2::new(8.0, 5.0);
        style.spacing.interact_size = egui::Vec2::new(40.0, 26.0);
        style.spacing.icon_width = 20.0;
        style.spacing.icon_width_inner = 10.0;
        style.spacing.icon_spacing = 6.0;
        style.interaction.selectable_labels = false;
        style
    }

    pub fn apply_theme(ctx: &egui::Context, style: &mut egui::Style, config: &hachimi::Config) {
        let mut visuals = egui::Visuals::dark(); // Base theme

        visuals.window_fill = config.ui_window_fill;
        visuals.panel_fill = config.ui_panel_fill;
        visuals.extreme_bg_color = config.ui_extreme_bg_color;
        visuals.window_corner_radius = config.ui_window_rounding.into();

        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, config.ui_text_color);

        visuals.widgets.active.bg_fill = config.ui_accent_color;
        visuals.widgets.hovered.bg_fill = config.ui_accent_color.linear_multiply(0.8);
        visuals.selection.bg_fill = config.ui_accent_color.linear_multiply(0.5);

        visuals.override_text_color = Some(config.ui_text_color);

        style.visuals = visuals.clone();
        ctx.set_visuals(visuals);
    }

    // Call this from the render thread!
    pub fn instance_or_init(
        #[cfg_attr(target_os = "windows", allow(unused))] open_key_id: &str
    ) -> &Mutex<Gui> {
        if let Some(instance) = INSTANCE.get() {
            return instance;
        }

        let hachimi = Hachimi::instance();
        let config = (**Hachimi::instance().config.load()).clone();

        let context = egui::Context::default();
        egui_extras::install_image_loaders(&context);

        context.set_fonts(Self::get_font_definitions());

        let mut style = Self::base_style();

        Self::apply_theme(&context, &mut style, &config);

        context.set_style(style.clone());

        let default_style = style.clone();

        let mut fps_value = hachimi.target_fps.load(atomic::Ordering::Relaxed);
        if fps_value == -1 {
            fps_value = 30;
        }

        let mut windows: Vec<BoxedWindow> = Vec::new();
        if !config.skip_first_time_setup {
            windows.push(Box::new(FirstTimeSetupWindow::new()));
        }

        let now = Instant::now();
        let instance = Gui {
            context,
            config,
            input: egui::RawInput::default(),
            gui_scale: 1.0,
            finalized_scale: 1.0,
            default_style,
            start_time: now,
            prev_main_axis_size: 1,
            last_fps_update: now,
            tmp_frame_count: 0,
            fps_text: "FPS: 0".to_string(),
            last_focused: None,
            #[cfg(target_os = "android")]
            ime_cooldown: None,

            show_menu: false,

            splash_visible: true,
            splash_tween: TweenInOutWithDelay::new(0.8, 3.0, Easing::OutQuad),
            splash_sub_str: {
                #[cfg(target_os = "windows")]
                {
                    let key_label = crate::windows::utils::vk_to_display_label(hachimi.config.load().windows.menu_open_key);
                    t!("splash_sub", open_key_str = key_label).into_owned()
                }
                #[cfg(target_os = "android")]
                {
                    let key_label = crate::android::gui_impl::keymap::keycode_display_label(hachimi.config.load().android.menu_open_key);
                    let open_key_m = format!("{} / {}", t!(open_key_id), key_label);
                    t!("splash_sub", open_key_str = &*open_key_m).into_owned()
                }
            },

            menu_visible: false,
            menu_anim_time: None,
            menu_fps_value: fps_value,

            #[cfg(target_os = "windows")]
            menu_vsync_value: hachimi.vsync_count.load(atomic::Ordering::Relaxed),

            update_progress_visible: false,

            live_slider_text: String::new(),
            race_slider_text: String::new(),
            update_progress_text: String::new(),

            notifications: Vec::new(),
            next_notification_id: 0,
            windows,
        };

        unsafe {
            INSTANCE.set(Mutex::new(instance)).unwrap_unchecked();

            // Doing auto update check here to ensure that the updater can access the gui
            hachimi.run_auto_update_check();

            INSTANCE.get().unwrap_unchecked()
        }
    }

    pub fn instance() -> Option<&'static Mutex<Gui>> {
        INSTANCE.get()
    }

    fn get_font_definitions() -> egui::FontDefinitions {
        let mut fonts = egui::FontDefinitions::default();
        let proportional_fonts = fonts.families.get_mut(&egui::FontFamily::Proportional).unwrap();

        add_font!(fonts, proportional_fonts, "FontAwesome.otf");
        add_font!(fonts, proportional_fonts, "Inter_24pt-Regular.ttf");
        add_font!(fonts, proportional_fonts, "AlibabaPuHuiTi-3-45-Light.otf");
        add_font!(fonts, proportional_fonts, "MPLUS1-Regular.ttf");
        add_font!(fonts, proportional_fonts, "Pretendard-Regular.ttf");

        fonts
    }

    pub fn set_screen_size(&mut self, width: i32, height: i32) {
        let is_landscape = width > height;
        let main_axis_size = if is_landscape { height } else { width.min(height) };

        let orientation_scale = {
            #[cfg(target_os = "windows")]
            {
                let config = Hachimi::instance().config.load();
                let orientation_ratio = if is_landscape { height as f32 / width as f32 } else { 1.0 };
                if is_landscape && config.windows.enable_gui_landscape_ratio { orientation_ratio * config.windows.gui_landscape_ratio } else { 1.0 }
            }

            #[cfg(target_os = "android")]
            { 1.0 }
        };

        let pixels_per_point = main_axis_size as f32 * PIXELS_PER_POINT_RATIO * orientation_scale;
        self.context.set_pixels_per_point(pixels_per_point);

        self.input.screen_rect = Some(egui::Rect {
            min: egui::Pos2::default(),
            max: egui::Pos2::new(
                width as f32 / self.context.pixels_per_point(),
                height as f32 / self.context.pixels_per_point()
            )
        });

        self.prev_main_axis_size = main_axis_size;
    }

    fn take_input(&mut self) -> egui::RawInput {
        self.input.time = Some(self.start_time.elapsed().as_secs_f64());
        self.input.take()
    }

    fn update_fps(&mut self) {
        let delta = self.last_fps_update.elapsed().as_secs_f64();
        if delta > 0.5 {
            let fps = (self.tmp_frame_count as f64 * (0.5 / delta) * 2.0).round();
            self.fps_text = t!("menu.fps_text", fps = fps).into_owned();
            self.tmp_frame_count = 1;
            self.last_fps_update = Instant::now();
        } else {
            self.tmp_frame_count += 1;
        }
    }

    fn process_notification_requests(&mut self) {
        for req in take_notification_requests() {
            match req {
                NotificationRequest::ConfigLoadError => {
                    self.show_notification(&t!("notification.config_error"));
                }
                NotificationRequest::TLRepoChanged => {
                    self.show_notification(&t!("notification.tl_repo_changed"));
                }
                NotificationRequest::TLFolderMissing => {
                    self.show_notification(&t!("notification.tl_repo_folder_missing"));
                }
                NotificationRequest::Custom(msg) => {
                    self.show_notification(&msg);
                }
            }
        }
    }

    fn process_plugin_windows(&mut self) {
        let new_windows = drain_plugin_windows_to_show();
        let new_ids: Vec<i32> = new_windows.iter().map(|w| w.id).collect();
        let close_ids = take_plugin_windows_to_close();

        if !new_ids.is_empty() || !close_ids.is_empty() {
            self.windows.retain_mut(|w| {
                if let Some(id) = w.plugin_window_id() {
                    !new_ids.contains(&id) && !close_ids.contains(&id)
                } else {
                    true
                }
            });
        }

        for window in new_windows {
            self.show_window(Box::new(window));
        }

        apply_plugin_window_close_callbacks(&mut self.windows);
    }

    fn run_live_slider(&mut self, ctx: &egui::Context) {
        if !IS_LIVE_SCENE.load(atomic::Ordering::Acquire) {
            return;
        }

        let config = Hachimi::instance().config.load();

        use crate::il2cpp::{ext::Il2CppStringExt, hook::UnityEngine_CoreModule::{SceneManager, Scene}};

        let sm = UmaSceneManager::instance();
        let in_photo_mode = if !sm.is_null() {
            let photo_check = UmaSceneManager::get_PhotoCheckObject(sm);
            let photo_library = UmaSceneManager::get_PhotoLibraryObject(sm);
            !photo_check.is_null() || !photo_library.is_null()
        } else {
            false
        };
        if in_photo_mode {
            return;
        }

        let scene = SceneManager::GetActiveScene();
        let name_ptr = Scene::GetNameInternal(scene.handle);
        let is_live_scene = if !name_ptr.is_null() {
            unsafe { (*name_ptr).as_utf16str() == "Live" }
        } else {
            false
        };

        if !is_live_scene {
            if IS_LIVE_SLIDER_ACTIVE.load(atomic::Ordering::Acquire) {
                ctx.input(|_i| {});
            }
            IS_LIVE_SCENE.store(false, atomic::Ordering::Release);
            IS_LIVE_SLIDER_ACTIVE.store(false, atomic::Ordering::Release);
            live_utils::reset_live_drag_state();
            return;
        }

        IS_LIVE_SCENE.store(true, atomic::Ordering::Release);

        let director = Director::instance();
        if director.is_null() { return; }

        let mut current = Director::get_LiveCurrentTime(director);
        let total = Director::get_LiveTotalTime(director);
        if total <= 0.0 { return; }

        if config.live_playback_loop && current >= total - 0.1 {
            if live_utils::should_loop_restart(current, total) {
                live_utils::begin_live_drag();
                live_utils::move_live_playback(0.0);
                live_utils::end_live_drag();
                current = 0.0;
            }
        }

        if !Director::is_live_playing() || !config.live_slider {
            IS_LIVE_SLIDER_ACTIVE.store(false, atomic::Ordering::Release);
            live_utils::reset_live_drag_state();
            return;
        }

        let is_paused = Director::is_live_paused();
        if !config.live_slider_always_show && !is_paused {
            IS_LIVE_SLIDER_ACTIVE.store(false, atomic::Ordering::Release);
            return;
        }

        IS_LIVE_SLIDER_ACTIVE.store(true, atomic::Ordering::Release);

        let scale = get_scale(ctx);
        egui::Area::new(egui::Id::new("live_slider_area"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -40.0 * scale))
            .show(ctx, |ui| {
                egui::Frame::window(&ctx.style())
                    .fill(egui::Color32::from_black_alpha(150))
                    .inner_margin(egui::Margin::symmetric((16.0 * scale) as i8, (8.0 * scale) as i8))
                    .corner_radius(10.0 * scale)
                    .show(ui, |ui| {
                        ui.set_width(ctx.content_rect().width() * 0.7);
                        ui.horizontal(|ui| {
                            let curr_m = (current / 60.0).floor() as i32;
                            let curr_s = (current % 60.0).floor() as i32;
                            let tot_m = (total / 60.0).floor() as i32;
                            let tot_s = (total % 60.0).floor() as i32;
                            self.live_slider_text.clear();
                            let _ = write!(self.live_slider_text, "{:02}:{:02} / {:02}:{:02}", curr_m, curr_s, tot_m, tot_s);
                            ui.label(&self.live_slider_text);

                            let available_w = ui.available_width();

                            ui.scope(|ui| {
                                ui.spacing_mut().slider_width = available_w - (16.0 * scale);

                                let res = ui.add(
                                    egui::Slider::new(&mut current, 0.0..=total)
                                        .show_value(false)
                                        .trailing_fill(true)
                                );

                                if res.drag_started() {
                                    live_utils::begin_live_drag();
                                }

                                if res.changed() {
                                    live_utils::move_live_playback(current);
                                }

                                if res.drag_stopped() {
                                    live_utils::end_live_drag();
                                }
                            });
                        });
                    });
            });
    }

    fn race_slider_showing() -> bool {
        use crate::il2cpp::hook::umamusume::RaceInfo;

        let config = Hachimi::instance().config.load();
        let is_dragging = RACE_SLIDER_DRAGGING.load(atomic::Ordering::Acquire);

        if !config.race_playback_slider
            || !RaceHorseManagerBase::is_race_active()
            || !RaceManagerReplayBase::is_in_race()
            || (HorseRaceInfo::is_start_dash_cached() && !is_dragging)
            || HorseRaceInfo::is_finished_cached() {
            return false;
        }

        if !UmaSceneManager::is_race_scene_family() {
            return false;
        }
        let race_manager = RaceManager::instance();
        if race_manager.is_null()
            || RaceManager::get__horseManager(race_manager).is_null() {
            return false;
        }

        let race_info = RaceManager::get_RaceInfo();
        if !race_info.is_null() && RaceInfo::get_IsStoryRace(race_info) {
            return false;
        }

        if !config.race_playback_slider_always && !is_dragging {
            let race_manager = RaceManager::instance();
            if race_manager.is_null() || !RaceManagerReplayBase::IsPaused(race_manager) {
                return false;
            }
        }

        true
    }

    fn run_race_slider(&mut self, ctx: &egui::Context) {
        if !Self::race_slider_showing() {
            let was_dragging = RACE_SLIDER_DRAGGING.swap(false, atomic::Ordering::AcqRel);
            RACE_SLIDER_PENDING.store(false, atomic::Ordering::Release);
            if was_dragging {
                RACE_SLIDER_END_REQUESTED.store(true, atomic::Ordering::Release);
            } else if !RACE_SLIDER_END_REQUESTED.load(atomic::Ordering::Acquire) {
                RACE_SLIDER_PAUSE_DEPTH.store(0, atomic::Ordering::Release);
                RACE_SLIDER_LAST_APPLIED.store(0, atomic::Ordering::Release);
                RACE_SLIDER_DRAG_START_TIME.store(0, atomic::Ordering::Release);
                RACE_SLIDER_SEEK_FAULTED.store(false, atomic::Ordering::Release);
                RACE_SLIDER_MUSIC_TIME.store(0, atomic::Ordering::Release);
                RACE_SLIDER_MUSIC_VALID.store(false, atomic::Ordering::Release);
            }
            return;
        }

        let race_manager = RaceManager::instance();
        if race_manager.is_null() { return; }

        let horse_manager = RaceManager::get__horseManager(race_manager);
        if horse_manager.is_null() { return; }

        if !RaceHorseManagerReplay::is_replay_manager(horse_manager) { return; }

        let reader = RaceHorseManagerReplay::get__reader(horse_manager);
        if reader.is_null() { return; }

        let total = RaceSimulateReader::max_seek_time(reader);
        if total <= 0.0 { return; }

        let cut_in_playing = RaceManagerReplayBase::get_IsPlayingCutIn(race_manager);
        let interactable = !cut_in_playing;

        if RACE_SLIDER_DRAGGING.load(atomic::Ordering::Acquire) && !interactable {
            RACE_SLIDER_END_REQUESTED.store(true, atomic::Ordering::Release);
            RACE_SLIDER_DRAGGING.store(false, atomic::Ordering::Release);
        }

        // while a seek is queued but not yet applied on the game thread,
        // show the pending target so the thumb doesn't snap back a frame
        let mut current = if RACE_SLIDER_PENDING.load(atomic::Ordering::Acquire) {
            f32::from_bits(RACE_SLIDER_TARGET_TIME.load(atomic::Ordering::Acquire))
        } else {
            RaceSimulateReader::get__curTime(reader)
        };
        if !current.is_finite() || current < 0.0 {
            current = 0.0;
        }
        if current > total {
            current = total;
        }

        let scale = get_scale(ctx);
        egui::Area::new(egui::Id::new("race_slider_area"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -40.0 * scale))
            .show(ctx, |ui| {
                egui::Frame::window(&ctx.style())
                    .fill(egui::Color32::from_black_alpha(150))
                    .inner_margin(egui::Margin::symmetric((16.0 * scale) as i8, (8.0 * scale) as i8))
                    .corner_radius(10.0 * scale)
                    .show(ui, |ui| {
                        ui.set_width(ctx.content_rect().width() * 0.7);
                        ui.horizontal(|ui| {
                            let curr_m = (current / 60.0).floor() as i32;
                            let curr_s = (current % 60.0).floor() as i32;
                            let tot_m = (total / 60.0).floor() as i32;
                            let tot_s = (total % 60.0).floor() as i32;
                            self.race_slider_text.clear();
                            let _ = write!(self.race_slider_text, "{:02}:{:02} / {:02}:{:02}", curr_m, curr_s, tot_m, tot_s);
                            ui.label(&self.race_slider_text);

                            let available_w = ui.available_width();

                            ui.scope(|ui| {
                                ui.spacing_mut().slider_width = available_w - (16.0 * scale);

                                let slider = egui::Slider::new(&mut current, 0.0..=total)
                                    .show_value(false)
                                    .trailing_fill(true);
                                let res = if interactable {
                                    ui.add(slider)
                                } else {
                                    ui.add_enabled(false, slider)
                                };

                                if res.drag_started() {
                                    let race_manager = RaceManager::instance();
                                    if race_manager.is_null() { return; }
                                    let start_time = RaceSimulateReader::replay_cur_time(race_manager).unwrap_or(0.0);

                                    RACE_SLIDER_DRAG_START_TIME.store(start_time.to_bits(), atomic::Ordering::Release);
                                    RACE_SLIDER_LAST_APPLIED.store(start_time.to_bits(), atomic::Ordering::Release);
                                    RACE_SLIDER_MUSIC_VALID.store(
                                        AudioManager::race_slider_music_base(),
                                        atomic::Ordering::Release
                                    );

                                    if !RaceManagerReplayBase::IsPaused(race_manager) {
                                        RaceManagerReplayBase::PauseRace(race_manager);
                                        RACE_SLIDER_PAUSE_DEPTH.fetch_add(1, atomic::Ordering::AcqRel);
                                    }
                                    RACE_SLIDER_DRAGGING.store(true, atomic::Ordering::Release);
                                }

                                if res.changed() {
                                    RACE_SLIDER_TARGET_TIME.store(current.to_bits(), atomic::Ordering::Release);
                                    RACE_SLIDER_PENDING.store(true, atomic::Ordering::Release);
                                }

                                if res.drag_stopped() && RACE_SLIDER_DRAGGING.swap(false, atomic::Ordering::AcqRel) {
                                    RACE_SLIDER_END_REQUESTED.store(true, atomic::Ordering::Release);
                                }
                            });
                        });
                    });
            });
    }

    fn race_playback_button_showing() -> bool {
        Hachimi::instance().config.load().race_playback_button
        && UmaSceneManager::is_race_scene_family()
        && RaceHorseManagerBase::is_race_active()
        && RaceManagerReplayBase::is_in_race()
        && !HorseRaceInfo::is_start_dash_cached()
        && !HorseRaceInfo::is_finished_cached()
    }

    fn run_race_playback_button(ctx: &egui::Context) {
        if !Self::race_playback_button_showing() {
            return;
        }

        let scale = get_scale(ctx);
        let screen = ctx.viewport_rect();

        // split-window mode: keep the button inside the portrait game window
        #[cfg(target_os = "windows")]
        let game_view = match windows_split_game_view(screen, ctx.pixels_per_point()) {
            Some((rect, _)) => rect,
            None => screen
        };
        #[cfg(target_os = "android")]
        let game_view = screen;

        let paused = RaceManagerReplayBase::is_paused();
        let interactable = paused || !RaceManagerReplayBase::playback_gated_cached();

        let btn_size = 24.0 * scale;
        let margin = 12.0 * scale;
        let btn_pos = egui::Pos2::new(
            game_view.left() + margin,
            game_view.center().y - btn_size / 2.0
        );

        // fa-play when paused (resume), fa-pause while running (pause)
        let icon = if paused { "\u{f04b}" } else { "\u{f04c}" };

        egui::Area::new(egui::Id::new("race_playback_button_area"))
            .fixed_pos(btn_pos)
            .show(ctx, |ui| {
                let btn = egui::Button::new(
                    egui::RichText::new(icon).size(16.0 * scale)
                ).min_size(egui::Vec2::new(btn_size, btn_size));

                let res = if interactable {
                    ui.add(btn)
                } else {
                    ui.add_enabled(false, btn)
                };

                if res.clicked() {
                    Thread::main_thread().schedule(RaceManagerReplayBase::toggle_playback);
                }
            });
    }

    pub fn run(&mut self) -> egui::FullOutput {
        if let Ok(mut lock) = PENDING_THEME.lock() {
            if let Some(config) = lock.take() {
                self.config = config.clone();
                Self::apply_theme(&self.context, &mut self.default_style, &config);

                let mut style = self.default_style.clone();
                style.scale(self.gui_scale);
                self.context.set_style(style)
            }
        }

        self.update_fps();
        let input = self.take_input();

        let live_scale = Hachimi::instance().config.load().gui_scale;
        if self.gui_scale != live_scale {
            self.gui_scale = live_scale;
            if !self.context.is_using_pointer() {
                self.finalized_scale = live_scale;
            }

            let mut style = self.default_style.clone();
            if live_scale != 1.0 {
                style.scale(live_scale);
            }
            self.context.set_style(style);
        }

        self.context.data_mut(|d| {
            d.insert_temp(egui::Id::new("gui_scale"), live_scale);
            d.insert_temp(egui::Id::new("gui_scale_salt"), self.finalized_scale);
        });

        let mut style = self.default_style.clone();
        if live_scale != 1.0 {
            style.scale(live_scale);
        }
        self.context.set_style(style);

        self.context.begin_pass(input);

        if self.menu_visible { self.run_menu(); }
        if self.update_progress_visible { self.run_update_progress(); }

        self.process_plugin_windows();
        self.run_windows();
        self.process_notification_requests();
        self.run_notifications();
        self.run_free_camera_overlay();

        if self.splash_visible { self.run_splash(); }

        #[cfg(target_os = "windows")]
        {
            use crate::il2cpp::hook::UnityEngine_InputLegacyModule::Input::set_imeCompositionMode;

            let focused = self.context.memory(|m| m.focused());
            let wants_kb = self.context.wants_keyboard_input();

            if focused != self.last_focused {
                if wants_kb {
                    Thread::main_thread().schedule(|| {
                        set_imeCompositionMode(1);
                    });
                } else if self.last_focused.is_some() {
                    Thread::main_thread().schedule(|| {
                        set_imeCompositionMode(0);
                    });
                }
            }
            self.last_focused = focused;
        }
        #[cfg(target_os = "android")]
        {
            use crate::android::utils::{set_keyboard_visible, check_keyboard_status, BACK_BUTTON_PRESSED, IS_IME_VISIBLE};

            let focused = self.context.memory(|m| m.focused());
            let wants_kb = self.context.wants_keyboard_input();

            if let Ok(mut owner_lock) = KEYBOARD_OWNER.try_lock() {
                if focused.is_some() && focused != self.last_focused && wants_kb {
                    if owner_lock.is_none() {
                        if !IS_IME_VISIBLE.load(atomic::Ordering::Acquire) {
                            set_keyboard_visible(true);
                            if let Some(id) = focused {
                                *owner_lock = Some(KeyboardOwner::JNI(id));
                            }
                            self.ime_cooldown = Some(Instant::now() + Duration::from_millis(500));
                        }
                    }
                } else if focused.is_none() && self.last_focused.is_some() {
                    if let Some(KeyboardOwner::JNI(_)) = *owner_lock {
                        set_keyboard_visible(false);
                        *owner_lock = None;
                    }
                }

                if let Some(KeyboardOwner::JNI(_)) = *owner_lock {
                    if BACK_BUTTON_PRESSED.swap(false, atomic::Ordering::AcqRel) {
                        *owner_lock = None;
                        set_keyboard_visible(false);
                        self.context.memory_mut(|mem| mem.stop_text_input());
                        IS_IME_VISIBLE.store(false, atomic::Ordering::Release);
                        self.last_focused = None;
                        self.ime_cooldown = None;
                    }
                }
            }

            // zombie check
            if self.tmp_frame_count % 20 == 0 {
                let should_check = if let Some(until) = self.ime_cooldown {
                    Instant::now() > until
                } else {
                    true
                };

                if should_check && IS_IME_VISIBLE.load(atomic::Ordering::Acquire) {
                    if !check_keyboard_status() {
                        self.context.memory_mut(|mem| mem.stop_text_input());
                        IS_IME_VISIBLE.store(false, atomic::Ordering::Release);

                        if let Ok(mut lock) = KEYBOARD_OWNER.try_lock() {
                            if let Some(KeyboardOwner::JNI(_)) = *lock {
                                *lock = None;
                            }
                        }
                        self.last_focused = None;
                        self.ime_cooldown = None;
                    }
                }
            }

            self.last_focused = focused;
        }

        let ctx = self.context.clone();
        self.run_live_slider(&ctx);
        self.run_race_slider(&ctx);
        Self::run_race_playback_button(&ctx);
        #[cfg(target_os = "android")]
        self.run_freecam_touch_controls(&ctx);
        RaceStatHud::run(&ctx);

        let has_interactive_widgets = IS_LIVE_SCENE.load(atomic::Ordering::Relaxed);
        let race_slider_input = Self::race_slider_showing();
        let race_playback_button_input = Self::race_playback_button_showing();
        let race_stat_hud_input = RaceStatHud::is_active();
        let free_camera_input_capture = free_camera::wants_input_capture();

        // Store these as atomic values so the input thread can check them without locking the gui
        GUI_INPUT_ACTIVE.store(self.menu_visible || !self.windows.is_empty(), atomic::Ordering::Release);
        IS_CONSUMING_INPUT.store(
            self.is_consuming_input() || has_interactive_widgets || race_slider_input || race_playback_button_input || race_stat_hud_input || free_camera_input_capture,
            atomic::Ordering::Release
        );

        WANTS_INPUT.store(
            self.context.wants_pointer_input() ||
            self.context.is_pointer_over_area() ||
            self.context.wants_keyboard_input() ||
            free_camera_input_capture,
            atomic::Ordering::Release
        );

        EGUI_TYPING.store(
            self.context.wants_keyboard_input(),
            atomic::Ordering::Release
        );

        self.context.end_pass()
    }

    const ICON_IMAGE: egui::ImageSource<'static> = egui::include_image!("../../assets/icon.png");
    fn icon<'a>(ctx: &egui::Context) -> egui::Image<'a> {
        let scale = get_scale(ctx);
        egui::Image::new(Self::ICON_IMAGE)
            .fit_to_exact_size(egui::Vec2::new(24.0 * scale, 24.0 * scale))
    }

    fn icon_2x<'a>(ctx: &egui::Context) -> egui::Image<'a> {
        let scale = get_scale(ctx);
        egui::Image::new(Self::ICON_IMAGE)
            .fit_to_exact_size(egui::Vec2::new(48.0 * scale, 48.0 * scale))
    }

    fn run_splash(&mut self) {
        let ctx = &self.context;
        let scale = get_scale(ctx);

        let id = egui::Id::from("splash");
        let Some(tween_val) = self.splash_tween.run(ctx, id.with("tween")) else {
            self.splash_visible = false;
            return;
        };

        egui::Area::new(id)
        .fixed_pos(egui::Pos2 {
            x: (-250.0 * scale) * (1.0 - tween_val),
            y: 16.0 * scale
        })
        .show(ctx, |ui| {
            egui::Frame::NONE
            .fill(self.config.ui_panel_fill)
            .inner_margin(egui::Margin::same((10.0 * scale) as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(Self::icon(ctx));
                    ui.heading("Hachimi");
                    ui.label(env!("HACHIMI_DISPLAY_VERSION"));
                });
                ui.label(&self.splash_sub_str);
            });
        });
    }

    fn run_menu(&mut self) {
        let hachimi = Hachimi::instance();
        let localized_data = hachimi.localized_data.load();
        let localize_dict_count = localized_data.localize_dict.len().to_string();
        let hashed_dict_count = localized_data.hashed_dict.len().to_string();

        let mut show_notification: Option<Cow<'_, str>> = None;
        let mut show_window: Option<BoxedWindow> = None;
        {
            let ctx = &self.context;
            let scale = get_scale(ctx);
            let salt = self.finalized_scale;

            let mut min_w = 96.0 * scale;
            let mut max_w = f32::INFINITY;

            if let Ok(mut lock) = REQUESTED_WIDTH.lock() {
                if let Some(w) = lock.take() {
                    min_w = w;
                    max_w = w;
                }
            }

            let panel_res = egui::SidePanel::left(egui::Id::new("hachimi_menu").with(salt.to_bits()))
                .min_width(min_w)
                .max_width(max_w)
                .default_width(200.0 * scale)
                .show_animated(ctx, self.show_menu, |ui| {
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::TOP), |ui| {
                    #[cfg(target_os = "windows")]
                    {
                        ui.horizontal(|ui| {
                            ui.add(Self::icon(ctx));
                            ui.heading(t!("hachimi"));
                            if ui.button(" \u{f29c} ").clicked() {
                                show_window = Some(Box::new(AboutWindow::new()));
                            }
                        });
                        ui.label(env!("HACHIMI_DISPLAY_VERSION"));
                        if ui.button(t!("menu.close_menu")).clicked() {
                            self.show_menu = false;
                            self.menu_anim_time = None;
                        }
                    }
                    // did this because android phones have a notch
                    #[cfg(target_os = "android")]
                    {
                        ui.horizontal(|ui| {
                            ui.add(Self::icon(ctx));
                            ui.heading(t!("hachimi"));
                        });
                        ui.label(env!("HACHIMI_DISPLAY_VERSION"));
                        ui.horizontal(|ui| {
                            if ui.button(t!("menu.close_menu")).clicked() {
                                self.show_menu = false;
                                self.menu_anim_time = None;
                            }
                            if ui.button(" \u{f29c} ").clicked() {
                                show_window = Some(Box::new(AboutWindow::new()));
                            }
                        });
                    }
                    if ui.button(t!("menu.check_for_updates")).clicked() {
                        Hachimi::instance().updater.clone().check_for_updates(|_| {});
                    }
                    ui.separator();

                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.heading(t!("menu.stats_heading"));
                        ui.label(&self.fps_text);
                        ui.label(t!("menu.localize_dict_entries", count = localize_dict_count));
                        ui.label(t!("menu.hashed_dict_entries", count = hashed_dict_count));
                        ui.separator();

                        ui.heading(t!("menu.config_heading"));
                        if ui.button(t!("menu.open_config_editor")).clicked() {
                            show_window = Some(Box::new(ConfigEditor::new()));
                        }
                        if ui.button(t!("menu.reload_config")).clicked() {
                            hachimi.reload_config();
                            show_notification = Some(t!("notification.config_reloaded"));
                        }
                        if ui.button(t!("menu.open_first_time_setup")).clicked() {
                            show_window = Some(Box::new(FirstTimeSetupWindow::new()));
                        }
                        ui.separator();

                        ui.heading(t!("menu.graphics_heading"));
                        ui.horizontal(|ui| {
                            ui.label(t!("menu.fps_label"));
                            let res = ui.add(egui::Slider::new(&mut self.menu_fps_value, 30..=690));
                            if res.lost_focus() || res.drag_stopped() {
                                hachimi.target_fps.store(self.menu_fps_value, atomic::Ordering::Relaxed);
                                Thread::main_thread().schedule(|| {
                                    Application::set_targetFrameRate(30);
                                });
                            }
                        });
                        #[cfg(target_os = "windows")]
                        {
                            use crate::windows::{discord, utils::set_window_topmost, wnd_hook};

                            ui.horizontal(|ui| {
                                let prev_value = self.menu_vsync_value;

                                ui.label(t!("menu.vsync_label"));
                                Self::run_vsync_combo(ui, &mut self.menu_vsync_value);

                                if prev_value != self.menu_vsync_value {
                                    hachimi.vsync_count.store(self.menu_vsync_value, atomic::Ordering::Relaxed);
                                    Thread::main_thread().schedule(|| {
                                        QualitySettings::set_vSyncCount(1);
                                    });
                                }
                            });
                            ui.horizontal(|ui| {
                                let mut value = hachimi.window_always_on_top.load(atomic::Ordering::Relaxed);

                                ui.label(t!("menu.stay_on_top"));
                                if ui.checkbox(&mut value, "").changed() {
                                    hachimi.window_always_on_top.store(value, atomic::Ordering::Relaxed);
                                    Thread::main_thread().schedule(|| {
                                        let topmost = Hachimi::instance().window_always_on_top.load(atomic::Ordering::Relaxed);
                                        unsafe { _ = set_window_topmost(wnd_hook::get_target_hwnd(), topmost); }
                                    });
                                }
                            });
                            ui.horizontal(|ui| {
                                let mut value = hachimi.discord_rpc.load(atomic::Ordering::Relaxed);

                                ui.label(t!("menu.discord_rpc"));
                                if ui.checkbox(&mut value, "").changed() {
                                    hachimi.discord_rpc.store(value, atomic::Ordering::Relaxed);
                                    if let Err(e) = if value { discord::start_rpc() } else { discord::stop_rpc() } {
                                        error!("{}", e);
                                    }
                                }
                            });

                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(t!("config_editor.enable_smtc"));
                                });
                                let mut enable_smtc = hachimi.config.load().windows.enable_smtc;
                                if ui.checkbox(&mut enable_smtc, "").changed() {
                                    use crate::windows::{smtc, wnd_hook::get_target_hwnd};
                                    let mut config = hachimi.config.load().as_ref().clone();
                                    config.windows.enable_smtc = enable_smtc;
                                    save_and_reload_config(config);
                                    self.config.windows.enable_smtc = enable_smtc;
                                    if UmaSceneManager::is_home_init() {
                                        if enable_smtc {
                                            smtc::init(get_target_hwnd());
                                        } else {
                                            smtc::unregister();
                                        }
                                    }
                                }
                            });
                            ui.end_row();
                        }
                        ui.separator();

                        ui.heading(t!("menu.translation_heading"));
                        if ui.button(t!("menu.change_translation_repo")).clicked() {
                            show_window = Some(Box::new(ChangeTranslationRepoWindow::new()));
                        }
                        if ui.button(t!("menu.reload_localized_data")).clicked() {
                            hachimi.load_localized_data();
                            show_notification = Some(t!("notification.localized_data_reloaded"));
                        }
                        if ui.button(t!("menu.tl_check_for_updates")).clicked() {
                            hachimi.tl_updater.skip_update(None);
                            hachimi.tl_updater.clone().check_for_updates(false, false);
                        }
                        if ui.button(t!("menu.tl_check_for_updates_pedantic")).clicked() {
                            hachimi.tl_updater.skip_update(None);
                            hachimi.tl_updater.clone().check_for_updates(true, false);
                        }
                        if hachimi.config.load().translator_mode {
                            if ui.button(t!("menu.dump_localize_dict")).clicked() {
                                Thread::main_thread().schedule(|| {
                                    let data = Localize::dump_strings();
                                    let dict_path = Hachimi::instance().get_data_path("localize_dump.json");
                                    let mut gui = Gui::instance().unwrap().lock().unwrap();
                                    if let Err(e) = utils::write_json_file(&data, dict_path) {
                                        gui.show_notification(&e.to_string())
                                    }
                                    else {
                                        gui.show_notification(&t!("notification.saved_localize_dump"))
                                    }
                                })
                            }
                        }
                        if ui.button(t!("menu.edit_excludes")).clicked() {
                            show_window = Some(Box::new(ExcludesEditorWindow::new()));
                        }
                        ui.separator();

                        ui.heading(t!("menu.shortcuts_heading"));
                        {
                            let shortcuts: Vec<(ShortcutOption, i32)> = hachimi.config.load().shortcuts.iter()
                                .map(|s| (s.option, s.key))
                                .collect();
                            let mut any = false;
                            for option in ShortcutOption::ALL {
                                if !option.is_available() { continue; }
                                let Some(&(_, key)) = shortcuts.iter().find(|(o, _)| *o == option) else { continue };
                                any = true;
                                let button_text = if key != 0 {
                                    let key_label = {
                                        #[cfg(target_os = "android")]
                                        { crate::android::gui_impl::keymap::keycode_display_label(key) }
                                        #[cfg(target_os = "windows")]
                                        { crate::windows::utils::vk_to_display_label(key as u16) }
                                    };
                                    format!("{} ({})", option.label(), key_label)
                                } else {
                                    option.label().into_owned()
                                };
                                if ui.add(egui::Button::new(button_text)).clicked() {
                                    toggle_shortcut_window(option);
                                }
                            }
                            if !any {
                                ui.vertical(|ui| {
                                    ui.label(t!("menu.no_shortcuts_saved"));
                                });
                            }
                        }
                        if ui.add(egui::Button::new(t!("menu.edit_shortcuts"))).clicked() {
                            show_window = Some(Box::new(ShortcutsEditWindow::new()));
                        }                        
                        ui.separator();

                        let plugin_items = get_plugin_menu_items();
                        if !plugin_items.is_empty() {
                            ui.heading("Plugins");
                            for item in plugin_items {
                                let icon = get_plugin_menu_icon(&item.label);
                                let clicked = if let Some(icon) = icon {
                                    let size = 18.0 * scale;
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::Image::new((icon.uri, icon.bytes))
                                                .fit_to_exact_size(egui::Vec2::splat(size))
                                        );
                                        ui.button(&item.label).clicked()
                                    })
                                    .inner
                                }
                                else {
                                    ui.button(&item.label).clicked()
                                };
                                if clicked {
                                    if let Some(callback) = item.callback {
                                        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                                            callback(item.userdata as *mut c_void);
                                        }))
                                        .inspect_err(|_| {
                                            error!("plugin menu item callback panicked: {}", item.label);
                                        });
                                    }
                                }
                            }
                            ui.separator();
                        }

                        let plugin_sections = get_plugin_menu_sections();
                        if !plugin_sections.is_empty() {
                            for section in plugin_sections {
                                if let Some(title) = section.title.clone() {
                                    let icon = section.icon.clone();
                                    let size = 18.0 * scale;
                                    ui.horizontal(|ui| {
                                        if let Some(icon) = icon {
                                            ui.add(
                                                egui::Image::new((icon.uri, icon.bytes))
                                                    .fit_to_exact_size(egui::Vec2::splat(size))
                                            );
                                        }
                                        ui.heading(title);
                                    });
                                }
                                let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                                    (section.callback)(ui as *mut _ as *mut c_void, section.userdata as *mut c_void);
                                }))
                                .inspect_err(|_| {
                                    error!("plugin menu section callback panicked");
                                });
                            }
                            ui.separator();
                        }

                        ui.heading(t!("menu.danger_zone_heading"));
                        ui.vertical(|ui| {
                            ui.label(t!("menu.danger_zone_warning"));
                        });
                        if ui.button(t!("menu.soft_restart")).clicked() {
                            show_window = Some(Box::new(SimpleYesNoDialog::new(&t!("confirm_dialog_title"), &t!("soft_restart_confirm_content"), |ok| {
                                if !ok { return; }
                                Thread::main_thread().schedule(|| {
                                    GameSystem::SoftwareReset(GameSystem::instance());
                                });
                            })));
                        }
                        #[cfg(not(target_os = "windows"))]
                        if ui.button(t!("menu.open_in_game_browser")).clicked() {
                            show_window = Some(Box::new(SimpleYesNoDialog::new(&t!("confirm_dialog_title"), &t!("in_game_browser_confirm_content"), |ok| {
                                if !ok { return; }
                                Thread::main_thread().schedule(|| {
                                    WebViewManager::quick_open(&t!("browser_dialog_title"), &Hachimi::instance().config.load().open_browser_url);
                                });
                            })));
                        }
                        if ui.button(t!("menu.toggle_game_ui")).clicked() {
                            Thread::main_thread().schedule(Self::toggle_game_ui);
                        }

                        #[cfg(target_os = "android")]
                        {
                            let padding = ime_scroll_padding(ui.ctx());
                            if padding > 0.0 {
                                ui.add_space(padding);
                            }
                        }
                    });
                });
            });

            if let Some(inner) = &panel_res {
                let current_width = inner.response.rect.width();
                if let Ok(mut prev_lock) = PREV_MENU_WIDTH.lock() {
                    *prev_lock = current_width;
                }
            }
        }

        if !self.show_menu {
            if let Some(time) = self.menu_anim_time {
                if time.elapsed().as_secs_f32() >= self.context.style().animation_time {
                    self.menu_visible = false;
                }
            } else {
                self.menu_anim_time = Some(Instant::now());
            }
        }

        if let Some(content) = show_notification {
            self.show_notification(content.as_ref());
        }

        if let Some(window) = show_window {
            self.show_window(window);
        }
    }

    pub fn toggle_game_ui() {
        use crate::il2cpp::hook::{
            UnityEngine_CoreModule::{Object, Behaviour, GameObject},
            UnityEngine_UIModule::Canvas,
            Plugins::AnimateToUnity::AnRoot
        };

        let canvas_array = Object::FindObjectsOfType(Canvas::type_object(), true);
        let an_root_array = Object::FindObjectsOfType(AnRoot::type_object(), true);
        let canvas_iter = unsafe { canvas_array.as_slice().iter() };
        let an_root_iter = unsafe { an_root_array.as_slice().iter() };

        let mut disabled_uis = DISABLED_GAME_UIS.lock().unwrap();

        if disabled_uis.is_empty() {
            for canvas in canvas_iter {
                if Behaviour::get_enabled(*canvas) {
                    Behaviour::set_enabled(*canvas, false);
                    disabled_uis.insert(SendPtr(*canvas));
                }
            }
            for an_root in an_root_iter {
                let top_object = AnRoot::get__topObject(*an_root);
                if GameObject::get_activeSelf(top_object) {
                    GameObject::SetActive(top_object, false);
                    disabled_uis.insert(SendPtr(top_object));
                }
            }
        } else {
            for canvas in canvas_iter {
                if disabled_uis.contains(&SendPtr(*canvas)) {
                    Behaviour::set_enabled(*canvas, true);
                }
            }
            for an_root in an_root_iter {
                let top_object = AnRoot::get__topObject(*an_root);
                if disabled_uis.contains(&SendPtr(top_object)) {
                    GameObject::SetActive(top_object, true);
                }
            }
            disabled_uis.clear();
        }
    }

    #[cfg(target_os = "windows")]
    fn run_vsync_combo(ui: &mut egui::Ui, value: &mut i32) {
        Self::run_combo(ui, "vsync_combo", value, &[
            (-1, &t!("default")),
            (0, &t!("off")),
            (1, &t!("on")),
            (2, "1/2"),
            (3, "1/3"),
            (4, "1/4")
        ]);
    }

    fn run_combo<T: PartialEq + Copy>(
        ui: &mut egui::Ui,
        id_child: impl std::hash::Hash,
        value: &mut T,
        choices: &[(T, &str)]
    ) -> bool {
        let mut selected = "Unknown";
        for choice in choices.iter() {
            if *value == choice.0 {
                selected = choice.1;
            }
        }

        let mut changed = false;
        egui::ComboBox::new(ui.id().with(id_child), "")
        .wrap_mode(egui::TextWrapMode::Wrap)
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for choice in choices.iter() {
                changed |= ui.selectable_value(value, choice.0, choice.1).changed();
            }
        });

        changed
    }

    fn run_chip(
        ui: &mut egui::Ui,
        name: &str,
        bg: egui::Color32,
        border: egui::Color32,
        text_color:
        egui::Color32,
        scale: f32
    ) {
        let font = egui::FontId::proportional(12.0 * scale);
        let padding = egui::vec2(6.0 * scale, 3.0 * scale);
        let wrap_w = (ui.max_rect().width() - padding.x * 2.0).max(24.0 * scale);
        let natural = ui.painter().layout_no_wrap(name.to_owned(), font.clone(), text_color);
        let galley = if natural.size().x <= wrap_w {
            natural
        } else {
            ui.painter().layout(name.to_owned(), font, text_color, wrap_w)
        };
        let size = galley.size() + padding * 2.0;
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let radius = egui::CornerRadius::same((3.0 * scale) as u8);
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0 * scale, border), egui::StrokeKind::Inside);
        ui.painter().galley(rect.min + padding, galley, text_color);
    }

    fn run_combo_menu<T: PartialEq + Copy>(
        ui: &mut egui::Ui,
        id_salt: impl std::hash::Hash,
        value: &mut T,
        choices: &[(T, &str)],
        search_term: &mut String,
    ) -> bool {
        let mut changed = false;
        let scale = get_scale(ui.ctx());
        let fixed_width = 145.0 * scale;
        let row_height = 24.0 * scale;
        let padding = ui.spacing().button_padding;

        let button_id = ui.make_persistent_id(id_salt);
        let popup_id = button_id.with("popup");

        let selected_text = choices.iter()
            .find(|(v, _)| v == value)
            .map(|(_, s)| *s)
            .unwrap_or("Unknown");

        let icon_size = 12.0 * scale;
        let wrap_width = (fixed_width - padding.x * 2.0 - icon_size - 4.0 * scale).max(16.0 * scale);
        let galley = ui.painter().layout(
            selected_text.to_owned(),
            egui::TextStyle::Button.resolve(ui.style()),
            egui::Color32::PLACEHOLDER,
            wrap_width
        );

        let height = row_height.max(galley.size().y + padding.y * 2.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(fixed_width, height), egui::Sense::hover());
        let button_res = ui.interact(rect, button_id, egui::Sense::click());

        if ui.is_rect_visible(rect) {
            let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
            let visuals = if is_open {
                &ui.visuals().widgets.open
            } else {
                ui.style().interact(&button_res)
            };

            ui.painter().rect(
                rect.expand(visuals.expansion),
                visuals.corner_radius,
                visuals.weak_bg_fill,
                visuals.bg_stroke,
                egui::epaint::StrokeKind::Inside
            );

            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(rect.right() - padding.x - icon_size / 2.0, rect.center().y),
                egui::vec2(icon_size, icon_size)
            );
            Self::down_triangle_icon(ui.painter(), icon_rect, visuals);

            let text_pos = egui::pos2(
                rect.left() + padding.x,
                rect.center().y - galley.size().y / 2.0
            );
            ui.painter().galley(text_pos, galley, visuals.text_color());
        }

        egui::Popup::menu(&button_res)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(fixed_width);
            ui.set_max_width(fixed_width);

            ui.horizontal(|ui| {
                let _res = ui.add_sized(
                    [ui.available_width() - 30.0 * scale, row_height],
                    egui::TextEdit::singleline(search_term).hint_text(t!("search_filter"))
                );
                #[cfg(target_os = "android")]
                handle_android_keyboard(&_res, search_term);

                if ui.button("\u{f00d}").clicked() {
                    search_term.clear();
                }
            });

            ui.separator();

            egui::ScrollArea::vertical()
            .max_height(250.0 * scale)
            .hscroll(false)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

                ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                    let search_lower = search_term.to_lowercase();
                    for (choice_val, label) in choices {
                        if !search_lower.is_empty() && !label.to_lowercase().contains(&search_lower) {
                            continue;
                        }

                        let is_selected = value == choice_val;
                        if ui.add(egui::Button::selectable(is_selected, *label)).clicked() {
                            *value = *choice_val;
                            changed = true;
                            egui::Popup::close_id(ui.ctx(), popup_id);
                            search_term.clear();
                        }
                    }
                });
            });
        });

        changed
    }

    // egui's code originally (https://github.com/emilk/egui/blob/main/crates/egui/src/containers/combo_box.rs)
    pub fn down_triangle_icon(painter: &egui::Painter, rect: egui::Rect, visuals: &egui::style::WidgetVisuals) {
        let rect = egui::Rect::from_center_size(
            rect.center(),
            egui::vec2(rect.width() * 0.7, rect.height() * 0.45)
        );

        painter.add(egui::Shape::convex_polygon(
            vec![
                rect.left_top(),
                rect.right_top(),
                rect.center_bottom()
            ],
            visuals.fg_stroke.color,
            visuals.fg_stroke
        ));
    }

    fn run_update_progress(&mut self) {
        let ctx = &self.context;
        let scale = get_scale(ctx);

        let progress = Hachimi::instance().tl_updater.progress().unwrap_or_else(|| {
            // Assume that update is complete
            self.update_progress_visible = false;
            tl_repo::UpdateProgress::new(1, 1, tl_repo::UpdatePhase::Checking)
        });
        let ratio = progress.current as f32 / progress.total as f32;

        egui::Area::new("update_progress".into())
        .fixed_pos(egui::Pos2 {
            x: 4.0 * scale,
            y: 4.0 * scale
        })
        .show(ctx, |ui| {
            egui::Frame::NONE
            .fill(self.config.ui_panel_fill)
            .inner_margin(egui::Margin::same((4.0 * scale) as i8))
            .corner_radius(4.0 * scale)
            .show(ui, |ui| {
                ui.set_width(168.0 * scale);
                ui.set_max_height((ctx.content_rect().height() - 8.0 * scale).max(0.0));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    self.update_progress_text.clear();
                    let _ = write!(self.update_progress_text, "{:.2}%", ratio * 100.0);
                    ui.label(self.update_progress_text.as_str());
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        ui.label(t!("tl_updater.title"));
                    });
                });
                progress_bar(ui, ratio, ui.available_width());
                if matches!(progress.phase, tl_repo::UpdatePhase::Downloading | tl_repo::UpdatePhase::Extracting) {
                    self.update_progress_text.clear();
                    if progress.total > 0 {
                        let _ = write!(
                            self.update_progress_text,
                            "{}/{}",
                            Size::from_bytes(progress.current).format().with_base(Base::Base10).with_style(Style::Abbreviated),
                            Size::from_bytes(progress.total).format().with_base(Base::Base10).with_style(Style::Abbreviated)
                        );
                    } else {
                        let _ = write!(
                            self.update_progress_text,
                            "{}",
                            Size::from_bytes(progress.current).format().with_base(Base::Base10).with_style(Style::Abbreviated)
                        );
                    }
                    ui.label(self.update_progress_text.as_str());
                }
                ui.label(
                    egui::RichText::new(t!("tl_updater.warning"))
                    .font(egui::FontId::proportional(10.0 * scale))
                );
            });
        });
    }

    fn run_notifications(&mut self) {
        let mut offset: f32 = -16.0;
        self.notifications.retain_mut(|n| n.run(&self.context, &mut offset));
    }

    fn run_free_camera_overlay(&mut self) {
        let Some((content, alpha)) = free_camera::overlay_message() else {
            return;
        };

        let ctx = &self.context;
        let scale = get_scale(ctx);
        let fill = egui::Color32::from_black_alpha((170.0 * alpha) as u8);
        let text = self.config.ui_text_color.linear_multiply(alpha);

        egui::Area::new(egui::Id::new("free_camera_overlay"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0 * scale, 16.0 * scale))
        .show(ctx, |ui| {
            egui::Frame::NONE
            .fill(fill)
            .inner_margin(egui::Margin::symmetric((10.0 * scale) as i8, (6.0 * scale) as i8))
            .corner_radius(6.0 * scale)
            .show(ui, |ui| {
                ui.set_min_width(260.0 * scale);
                ui.visuals_mut().override_text_color = Some(text);
                ui.label(content);
            });
        });
    }

    #[cfg(target_os = "android")]
    fn icon_touch_button(
        ui: &mut egui::Ui,
        icon: &str,
        size: egui::Vec2,
        icon_size: f32,
        held: bool,
    ) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let visuals = ui.style().interact(&response);
            let fill = if held {
                ui.visuals().widgets.active.bg_fill.gamma_multiply(0.80)
            } else {
                visuals.bg_fill.gamma_multiply(0.65)
            };
            let stroke = if held {
                egui::Stroke::new(
                    visuals.bg_stroke.width.max(1.0),
                    visuals.bg_stroke.color.gamma_multiply(0.85),
                )
            } else {
                egui::Stroke::new(
                    visuals.bg_stroke.width.max(1.0),
                    visuals.fg_stroke.color.gamma_multiply(0.45),
                )
            };
            ui.painter().rect(
                rect,
                visuals.corner_radius,
                fill,
                stroke,
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                icon,
                egui::FontId::proportional(icon_size),
                visuals.text_color().gamma_multiply(0.92),
            );
        }
        response
    }

    #[cfg(target_os = "android")]
    fn run_freecam_touch_controls(&self, ctx: &egui::Context) {
        if !free_camera::is_android_touch_controls_enabled()
            || self.menu_visible
            || !self.windows.is_empty()
        {
            FREE_CAMERA_TOUCH_RIGHT_TOP.store(0, atomic::Ordering::Release);
            free_camera::set_touch_control_rects(free_camera::TouchControlRects::default());
            free_camera::set_touch_hold_state(free_camera::TouchHoldState::default());
            return;
        }

        let scene = free_camera::scene();
        let live_scene = IS_LIVE_SCENE.load(atomic::Ordering::Acquire);
        if live_scene {
            let sm = UmaSceneManager::instance();
            if !sm.is_null() {
                let photo_check = UmaSceneManager::get_PhotoCheckObject(sm);
                let photo_library = UmaSceneManager::get_PhotoLibraryObject(sm);
                if !photo_check.is_null() || !photo_library.is_null() {
                    FREE_CAMERA_TOUCH_RIGHT_TOP.store(0, atomic::Ordering::Release);
                    free_camera::set_touch_control_rects(free_camera::TouchControlRects::default());
                    free_camera::set_touch_hold_state(free_camera::TouchHoldState::default());
                    return;
                }
            }
        } else if scene == free_camera::CameraScene::Race {
            let race_manager = RaceManager::instance();
            if race_manager.is_null()
                || RaceManager::get__horseManager(race_manager).is_null()
            {
                FREE_CAMERA_TOUCH_RIGHT_TOP.store(0, atomic::Ordering::Release);
                free_camera::set_touch_control_rects(free_camera::TouchControlRects::default());
                free_camera::set_touch_hold_state(free_camera::TouchHoldState::default());
                return;
            }
        }

        let scale = get_scale(ctx);
        let touch_scale = scale.clamp(0.85, 1.35);
        let screen = ctx.viewport_rect();
        let short_side = screen.width().min(screen.height());
        let is_landscape = screen.width() > screen.height();
        let top_margin = 10.0 * touch_scale;
        let side_margin = if is_landscape {
            (screen.width() * 0.065).clamp(24.0 * touch_scale, 64.0 * touch_scale)
        } else {
            (screen.width() * 0.045).clamp(14.0 * touch_scale, 28.0 * touch_scale)
        };

        let mut controls_open = FREE_CAMERA_TOUCH_CONTROLS_OPEN.load(atomic::Ordering::Acquire);

        egui::Area::new(egui::Id::new("free_camera_touch_toggle_btn"))
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, top_margin))
            .show(ctx, |ui| {
                let mut btn = egui::Button::new(
                    egui::RichText::new(t!("free_camera.touch_controls_toggle")).size(15.0 * touch_scale)
                )
                .min_size(egui::vec2(0.0, 32.0 * touch_scale))
                .selected(controls_open);
                if !controls_open {
                    btn = btn.fill(ui.visuals().widgets.inactive.bg_fill.gamma_multiply(0.65));
                }
                if ui.add(btn).clicked() {
                    controls_open = !controls_open;
                    FREE_CAMERA_TOUCH_CONTROLS_OPEN.store(controls_open, atomic::Ordering::Release);
                }
            });

        if !controls_open {
            FREE_CAMERA_TOUCH_RIGHT_TOP.store(0, atomic::Ordering::Release);
            free_camera::set_touch_control_rects(free_camera::TouchControlRects::default());
            free_camera::set_touch_hold_state(free_camera::TouchHoldState::default());
            return;
        }

        let config = Hachimi::instance().config.load();
        let slider_visible = IS_LIVE_SLIDER_ACTIVE.load(atomic::Ordering::Acquire)
            || Self::race_slider_showing()
            || (live_scene && config.live_slider && config.live_slider_always_show);

        let base_bottom = if is_landscape {
            (screen.height() * 0.11).clamp(36.0 * touch_scale, 56.0 * touch_scale)
        } else {
            (screen.height() * 0.11).clamp(44.0 * touch_scale, 96.0 * touch_scale)
        };
        let slider_clearance = if is_landscape { 104.0 * scale } else { 108.0 * scale };
        let bottom_margin = if slider_visible {
            base_bottom.max(slider_clearance)
        } else {
            base_bottom
        };

        let dpad_side = (46.0 * touch_scale).min(short_side * 0.135);
        let dpad_btn_size = egui::vec2(dpad_side, dpad_side);
        let dpad_icon_size = dpad_side * 0.44;
        let action_btn_size = egui::vec2(
            (42.0 * touch_scale).min(short_side * 0.125),
            (38.0 * touch_scale).min(short_side * 0.115),
        );
        let action_icon_size = action_btn_size.y * 0.48;
        let gap = (5.0 * touch_scale).max(4.0);
        let top_safe_y = screen.top() + top_margin + 44.0 * touch_scale;

        let dpad_w = dpad_btn_size.x * 3.0 + gap * 2.0;
        let dpad_h = dpad_btn_size.y * 3.0 + gap * 2.0;
        let dpad_top = (screen.bottom() - bottom_margin - dpad_h).max(top_safe_y);
        let dpad_center_y = dpad_top + dpad_h * 0.5;
        let dpad_left = screen.left() + side_margin;

        let hold = free_camera::touch_hold_state();
        let to_rect = |r: egui::Rect| {
            free_camera::TouchRect::new(r.min.x, r.min.y, r.max.x, r.max.y)
        };
        let mut rects = free_camera::TouchControlRects {
            visible: true,
            dpad_bounds: Some(free_camera::TouchRect::new(
                dpad_left,
                dpad_top,
                dpad_left + dpad_w,
                dpad_top + dpad_h,
            )),
            ..Default::default()
        };

        egui::Area::new(egui::Id::new("free_camera_touch_dpad"))
            .fixed_pos(egui::pos2(dpad_left, dpad_top))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.allocate_space(dpad_btn_size);
                        let res = Self::icon_touch_button(
                            ui,
                            "\u{f077}",
                            dpad_btn_size,
                            dpad_icon_size,
                            hold.forward,
                        );
                        rects.forward = Some(to_rect(res.rect));
                        ui.allocate_space(dpad_btn_size);
                    });
                    ui.horizontal(|ui| {
                        let res_left = Self::icon_touch_button(
                            ui,
                            "\u{f053}",
                            dpad_btn_size,
                            dpad_icon_size,
                            hold.left,
                        );
                        rects.left = Some(to_rect(res_left.rect));
                        ui.allocate_space(dpad_btn_size);
                        let res_right = Self::icon_touch_button(
                            ui,
                            "\u{f054}",
                            dpad_btn_size,
                            dpad_icon_size,
                            hold.right,
                        );
                        rects.right = Some(to_rect(res_right.rect));
                    });
                    ui.horizontal(|ui| {
                        ui.allocate_space(dpad_btn_size);
                        let res = Self::icon_touch_button(
                            ui,
                            "\u{f078}",
                            dpad_btn_size,
                            dpad_icon_size,
                            hold.back,
                        );
                        rects.back = Some(to_rect(res.rect));
                        ui.allocate_space(dpad_btn_size);
                    });
                });
            });

        let up_down_w = dpad_btn_size.x * 2.0 + gap;
        let up_down_top = (dpad_center_y - dpad_btn_size.y * 0.5).max(top_safe_y);
        let up_down_pos = egui::pos2(screen.right() - side_margin - up_down_w, up_down_top);
        egui::Area::new(egui::Id::new("free_camera_touch_vertical"))
            .fixed_pos(up_down_pos)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                ui.horizontal(|ui| {
                    let res_up = Self::icon_touch_button(
                        ui,
                        "\u{f148}",
                        dpad_btn_size,
                        dpad_icon_size,
                        hold.up,
                    );
                    rects.up = Some(to_rect(res_up.rect));
                    let res_down = Self::icon_touch_button(
                        ui,
                        "\u{f149}",
                        dpad_btn_size,
                        dpad_icon_size,
                        hold.down,
                    );
                    rects.down = Some(to_rect(res_down.rect));
                });
            });

        let left_stack_vert_h = action_btn_size.y * 2.0 + gap;
        let left_compact_horiz = dpad_top - top_safe_y < left_stack_vert_h + 10.0 * touch_scale;
        let left_stack_h = if left_compact_horiz {
            action_btn_size.y
        } else {
            left_stack_vert_h
        };
        let left_stack_y = (dpad_top - left_stack_h - 12.0 * touch_scale).max(top_safe_y);
        let mut left_stack_x = dpad_left;
        if Self::race_playback_button_showing() && !is_landscape {
            let playback_mid = screen.center().y;
            if left_stack_y < playback_mid + 24.0 * scale
                && left_stack_y + left_stack_h > playback_mid - 24.0 * scale
            {
                left_stack_x += 36.0 * scale;
            }
        }
        egui::Area::new(egui::Id::new("free_camera_touch_left_actions"))
            .fixed_pos(egui::pos2(left_stack_x, left_stack_y))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                if left_compact_horiz {
                    ui.horizontal(|ui| {
                        if Self::icon_touch_button(
                            ui,
                            "\u{f0e2}",
                            action_btn_size,
                            action_icon_size,
                            false,
                        ).clicked() {
                            free_camera::touch_reset();
                        }
                        if Self::icon_touch_button(
                            ui,
                            "\u{f03d}",
                            action_btn_size,
                            action_icon_size,
                            false,
                        ).clicked() {
                            free_camera::touch_cycle_mode();
                        }
                    });
                } else {
                    ui.vertical(|ui| {
                        if Self::icon_touch_button(
                            ui,
                            "\u{f0e2}",
                            action_btn_size,
                            action_icon_size,
                            false,
                        ).clicked() {
                            free_camera::touch_reset();
                        }
                        if Self::icon_touch_button(
                            ui,
                            "\u{f03d}",
                            action_btn_size,
                            action_icon_size,
                            false,
                        ).clicked() {
                            free_camera::touch_cycle_mode();
                        }
                    });
                }
            });

        let mode = free_camera::mode();
        let is_follow = mode == FreeCameraMode::SelfieStick;
        let show_targets = scene == free_camera::CameraScene::Race || mode != FreeCameraMode::Free;
        let show_parts = scene == free_camera::CameraScene::Live && is_follow;
        let mut right_cluster_top = up_down_top;

        if is_follow || show_targets || show_parts {
            let full_rows = usize::from(is_follow) + usize::from(show_targets) + usize::from(show_parts);
            let full_h = full_rows as f32 * action_btn_size.y + (full_rows.saturating_sub(1)) as f32 * gap;
            let avail_right_h = up_down_top - 10.0 * touch_scale - top_safe_y;
            let merge_flip_with_targets = is_follow && show_targets && avail_right_h < full_h;
            let effective_rows = if merge_flip_with_targets {
                full_rows - 1
            } else {
                full_rows
            };
            let right_h = effective_rows as f32 * action_btn_size.y
                + (effective_rows.saturating_sub(1)) as f32 * gap;
            let right_cols: usize = if merge_flip_with_targets {
                3
            } else if show_targets || show_parts {
                2
            } else {
                1
            };
            let right_w = right_cols as f32 * action_btn_size.x
                + (right_cols.saturating_sub(1)) as f32 * gap;
            let right_x = screen.right() - side_margin - right_w;
            let right_gap_above_updown = if is_landscape {
                14.0 * touch_scale
            } else {
                24.0 * touch_scale
            };
            let right_y = (up_down_top - right_h - right_gap_above_updown).max(top_safe_y);
            right_cluster_top = right_cluster_top.min(right_y);

            egui::Area::new(egui::Id::new("free_camera_touch_right_actions"))
                .fixed_pos(egui::pos2(right_x, right_y))
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                    ui.vertical(|ui| {
                        if is_follow && !merge_flip_with_targets {
                            ui.horizontal(|ui| {
                                if right_cols > 1 {
                                    let spacer_w = (right_cols - 1) as f32 * action_btn_size.x
                                        + (right_cols - 2) as f32 * gap;
                                    ui.allocate_space(egui::vec2(spacer_w, action_btn_size.y));
                                }
                                if Self::icon_touch_button(
                                    ui,
                                    "\u{f0ec}",
                                    action_btn_size,
                                    action_icon_size,
                                    false,
                                ).clicked() {
                                    free_camera::touch_reverse();
                                }
                            });
                        }
                        if show_targets {
                            ui.horizontal(|ui| {
                                if merge_flip_with_targets {
                                    if Self::icon_touch_button(
                                        ui,
                                        "\u{f0ec}",
                                        action_btn_size,
                                        action_icon_size,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        free_camera::touch_reverse();
                                    }
                                }
                                if Self::icon_touch_button(
                                    ui,
                                    "\u{f053}",
                                    action_btn_size,
                                    action_icon_size,
                                    false,
                                ).clicked() {
                                    free_camera::touch_previous_target();
                                }
                                if Self::icon_touch_button(
                                    ui,
                                    "\u{f054}",
                                    action_btn_size,
                                    action_icon_size,
                                    false,
                                ).clicked() {
                                    free_camera::touch_next_target();
                                }
                            });
                        }
                        if show_parts {
                            ui.horizontal(|ui| {
                                if right_cols > 2 {
                                    let spacer_w = (right_cols - 2) as f32 * action_btn_size.x
                                        + (right_cols - 3) as f32 * gap;
                                    ui.allocate_space(egui::vec2(spacer_w, action_btn_size.y));
                                }
                                if Self::icon_touch_button(
                                    ui,
                                    "\u{f100}",
                                    action_btn_size,
                                    action_icon_size,
                                    false,
                                ).clicked() {
                                    free_camera::touch_previous_live_part();
                                }
                                if Self::icon_touch_button(
                                    ui,
                                    "\u{f101}",
                                    action_btn_size,
                                    action_icon_size,
                                    false,
                                ).clicked() {
                                    free_camera::touch_next_live_part();
                                }
                            });
                        }
                    });
                });
        }

        FREE_CAMERA_TOUCH_RIGHT_TOP.store(right_cluster_top.to_bits(), atomic::Ordering::Release);
        free_camera::set_touch_control_rects(rects);
    }

    fn run_windows(&mut self) {
        self.windows.retain_mut(|w| w.run(&self.context));
    }

    pub fn is_empty(&self) -> bool {
        if NOTIFICATION_REQUESTS.lock().map(|queue| !queue.is_empty()).unwrap_or(false) {
            return false;
        }
        !self.splash_visible && !self.menu_visible && !self.update_progress_visible &&
        self.notifications.is_empty() && self.windows.is_empty() &&
        !IS_LIVE_SCENE.load(atomic::Ordering::Acquire) &&
        !Self::race_slider_showing() &&
        !Self::race_playback_button_showing() &&
        !free_camera::has_overlay_message() &&
        !free_camera::has_android_touch_controls() &&
        !RaceStatHud::elements_showing() && !RaceStatHud::is_active() &&
        !IS_CONSUMING_INPUT.load(atomic::Ordering::Acquire) &&
        !GUI_INPUT_ACTIVE.load(atomic::Ordering::Acquire)
    }

    pub fn is_consuming_input(&self) -> bool {
        self.menu_visible || !self.windows.is_empty() || IS_LIVE_SLIDER_ACTIVE.load(atomic::Ordering::Acquire)
    }

    pub fn is_consuming_input_atomic() -> bool {
        IS_CONSUMING_INPUT.load(atomic::Ordering::Acquire)
    }

    pub fn is_gui_input_active_atomic() -> bool {
        GUI_INPUT_ACTIVE.load(atomic::Ordering::Acquire)
    }

    pub fn is_egui_typing_atomic() -> bool {
        EGUI_TYPING.load(atomic::Ordering::Acquire)
    }

    pub fn set_consuming_input(&mut self, val: bool) {
        if !self.windows.is_empty() && !val {
            self.windows.clear();
        }

        self.menu_visible = val;
        IS_CONSUMING_INPUT.store(val, atomic::Ordering::Release);
        GUI_INPUT_ACTIVE.store(val, atomic::Ordering::Release);
    }

    pub fn wants_input_atomic() -> bool {
        WANTS_INPUT.load(atomic::Ordering::Acquire)
    }

    pub fn toggle_menu(&mut self) {
        self.show_menu = !self.show_menu;
        // Menu is always visible on show, but not immediately invisible on hide
        if self.show_menu {
            self.menu_visible = true;
            free_camera::on_window_input_lost();
        } else {
            self.menu_anim_time = None;
        }
    }

    pub fn show_notification(&mut self, content: &str) {
        self.add_notification(content, false);
    }

    pub fn show_persistent_notification(&mut self, content: &str) -> u32 {
        self.add_notification(content, true)
    }

    fn add_notification(&mut self, content: &str, persistent: bool) -> u32 {
        let id = self.next_notification_id;
        self.notifications.push(Notification::new(id, content.to_owned(), persistent));        
        self.next_notification_id = self.next_notification_id.wrapping_add(1);
        id
    }

    pub fn close_notification(&mut self, id: u32) {
        self.notifications.retain(|n| n.id != id);
    }

    pub fn show_window(&mut self, window: BoxedWindow) {
        self.windows.push(window);
    }
}

struct TweenInOutWithDelay {
    tween_time: f32,
    delay_duration: f32,
    easing: Easing,

    started: bool,
    delay_start: Option<Instant>
}

enum Easing {
    //Linear,
    //InQuad,
    OutQuad
}

impl TweenInOutWithDelay {
    fn new(tween_time: f32, delay_duration: f32, easing: Easing) -> TweenInOutWithDelay {
        TweenInOutWithDelay {
            tween_time,
            delay_duration,
            easing,

            started: false,
            delay_start: None
        }
    }

    fn run(&mut self, ctx: &egui::Context, id: egui::Id) -> Option<f32> {
        let anim_dir = if let Some(start) = self.delay_start {
            // Hold animation at peak position until duration passes
            start.elapsed().as_secs_f32() < self.delay_duration
        } else {
            // On animation start, initialize to 0.0. Next calls will start tweening to 1.0
            let v = self.started;
            self.started = true;
            v
        };
        let tween_val = ctx.animate_bool_with_time(id, anim_dir, self.tween_time);

        // Switch on delay when animation hits peak (next call makes tween_val < 1.0)
        if tween_val == 1.0 && self.delay_start.is_none() {
            self.delay_start = Some(Instant::now());
        }
        // Check if everything's done
        else if tween_val == 0.0 && self.delay_start.is_some() {
            return None;
        }

        Some(
            match self.easing {
                //Easing::Linear => tween_val,
                //Easing::InQuad => tween_val * tween_val,
                Easing::OutQuad => 1.0 - (1.0 - tween_val) * (1.0 - tween_val)
            }
        )
    }
}

// quick n dirty random id generator
fn random_id() -> egui::Id {
    egui::Id::new(egui::epaint::ahash::RandomState::new().hash_one(0))
}

pub struct NotificationGuard(pub u32); 

impl Drop for NotificationGuard {
    fn drop(&mut self) {
        if let Some(mutex) = Gui::instance() {
            if let Ok(mut gui) = mutex.lock() {
                gui.close_notification(self.0);
            }
        }
    }
}

struct Notification {
    id: u32,
    content: String,
    config: hachimi::Config,
    tween: TweenInOutWithDelay,
    egui_id: egui::Id
}

impl Notification {
    fn new(id: u32, content: String, persistent: bool) -> Notification {
        Notification {
            id,
            content,
            config: (**Hachimi::instance().config.load()).clone(),
            tween: TweenInOutWithDelay::new(
                0.2, 
                if persistent { f32::MAX } else { 3.0 }, 
                Easing::OutQuad
            ),
            egui_id: random_id()
        }
    }

    const WIDTH: f32 = 150.0;

    fn run(&mut self, ctx: &egui::Context, offset: &mut f32) -> bool {
        let scale = get_scale(ctx);

        let Some(tween_val) = self.tween.run(ctx, self.egui_id.with("tween")) else {
            return false;
        };

        let frame_rect = egui::Area::new(self.egui_id)
        .anchor(
            egui::Align2::RIGHT_BOTTOM,
            egui::Vec2::new(
                (Self::WIDTH * scale) * (1.0 - tween_val),
                *offset
            )
        )
        .show(ctx, |ui| {
            egui::Frame::NONE
            .fill(self.config.ui_panel_fill)
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(Self::WIDTH * scale);
                ui.label(&self.content);
            }).response.rect
        }).inner;

        *offset -= (2.0 * scale) + frame_rect.height() * tween_val;
        true
    }
}

pub trait Window {
    fn run(&mut self, ctx: &egui::Context) -> bool;
    fn plugin_window_id(&self) -> Option<i32> { None }
    fn set_plugin_window_close_callback(&mut self, _callback: Option<PluginWindowCloseCallback>) {}
    fn shortcut_window_option(&self) -> Option<ShortcutOption> { None }
}

// Shared window creation function
fn new_window<'a>(ctx: &egui::Context, id: egui::Id, title: impl Into<egui::WidgetText>) -> egui::Window<'a> {
    let scale = get_scale(ctx);
    let salt = get_scale_salt(ctx);

    egui::Window::new(title)
    .id(id.with(salt.to_bits()))
    .pivot(egui::Align2::CENTER_CENTER)
    .fixed_pos(ctx.viewport_rect().max / 2.0)
    .min_width(96.0 * scale)
    .max_width(320.0 * scale)
    .max_height(250.0 * scale)
    .collapsible(false)
    .resizable(false)
    .constrain(false)
}

fn new_setup_window<'a>(ctx: &egui::Context, id: egui::Id, title: impl Into<egui::WidgetText>) -> egui::Window<'a> {
    let scale = get_scale(ctx);
    let salt = get_scale_salt(ctx);
    let viewport_width = ctx.viewport_rect().width();

    let max_width = (320.0 * scale).min((viewport_width - 24.0 * scale).max(96.0 * scale));
    let title = fit_window_title(ctx, title.into(), (viewport_width - 24.0 * scale).max(96.0 * scale), scale);

    egui::Window::new(title)
    .id(id.with(salt.to_bits()))
    .pivot(egui::Align2::CENTER_CENTER)
    .fixed_pos(ctx.viewport_rect().max / 2.0)
    .min_width(96.0 * scale)
    .max_width(max_width)
    .max_height(250.0 * scale)
    .collapsible(false)
    .resizable(false)
    .constrain(false)
}

fn fit_window_title(ctx: &egui::Context, title: egui::WidgetText, budget_width: f32, scale: f32) -> egui::WidgetText {
    let style = ctx.style();
    let heading_size = style.text_styles.get(&egui::TextStyle::Heading).map_or(20.0, |font| font.size);
    let inner_height = ctx.fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(heading_size))).max(style.spacing.interact_size.y);
    let button = style.spacing.icon_width.min(inner_height);
    let left_pad = ((inner_height - button) / 2.0).round();
    let budget = budget_width - 2.0 * (left_pad + button + style.spacing.item_spacing.x) - 4.0 * scale;
    if budget <= 0.0 {
        return title;
    }
    let text = title.text().to_owned();
    let color = style.visuals.text_color();
    let measure = |s: &str| {
        let font_id = egui::FontId::proportional(heading_size);
        ctx.fonts_mut(|fonts| fonts.layout_no_wrap(s.to_string(), font_id, color).size().x)
    };
    if measure(text.as_str()) <= budget {
        return title;
    }
    let mut fitted = String::new();
    for ch in text.chars() {
        fitted.push(ch);
        fitted.push('\u{2026}');
        if measure(fitted.as_str()) > budget {
            fitted.pop();
            fitted.pop();
            break;
        }
        fitted.pop();
    }
    if fitted.is_empty() {
        return title;
    }
    fitted.push('\u{2026}');
    fitted.into()
}

fn simple_window_layout(ui: &mut egui::Ui, id: egui::Id, add_contents: impl FnOnce(&mut egui::Ui), add_buttons: impl FnOnce(&mut egui::Ui)) {
    let builder = egui::UiBuilder::new()
        .id(id)
        .layout(egui::Layout::top_down(egui::Align::Center).with_cross_justify(true));

    ui.scope_builder(builder, |ui| {
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), add_contents);

        ui.separator();

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), add_buttons);
    });
}

fn centered_and_wrapped_text(ui: &mut egui::Ui, text: &str) {
    let rect = ui.available_rect_before_wrap();

    let text_style = egui::TextStyle::Body;
    let text_font = ui.style().text_styles.get(&text_style).cloned().unwrap_or_default();
    let text_color = ui.style().visuals.text_color();

    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        text_font,
        text_color,
        rect.width()
    );
    job.halign = egui::Align::Center;

    let galley = ui.painter().layout_job(job);

    let text_rect = galley.rect;
    let text_size = text_rect.size();

    let center_pos = rect.min + (rect.size() - text_size) / 2.0;

    let paint_pos = center_pos - text_rect.min.to_vec2();
    ui.painter().galley(paint_pos, galley, text_color);
}

fn paginated_window_layout(
    ui: &mut egui::Ui,
    id: egui::Id,
    i: &mut usize,
    page_count: usize,
    allow_next: bool,
    add_page_content: impl FnOnce(&mut egui::Ui, usize)
) -> bool {
    let mut open = true;

    let builder = egui::UiBuilder::new()
        .id(id)
        .layout(egui::Layout::top_down(egui::Align::Center).with_cross_justify(true));

    ui.scope_builder(builder, |ui| {
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            add_page_content(ui, *i);
        });

        ui.separator();

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if *i < page_count - 1 {
                if allow_next && ui.button(t!("next")).clicked() {
                    *i += 1;
                }
            } else {
                if ui.button(t!("done")).clicked() {
                    open = false;
                }
            }
            if *i > 0 && ui.button(t!("previous")).clicked() {
                *i -= 1;
            }
        });
    });

    open
}

fn tl_repo_list_ui(
    ui: &mut egui::Ui,
    request: &Arc<AsyncRequest<Vec<RepoInfo>>>,
    on_retry: impl FnOnce(),
    current_tl_repo: &mut Option<String>,
    has_auto_selected: &mut bool,
    current_lang_str: &str,
    show_skip: bool,
    check_already_downloaded: bool,
) {
    let Some(result) = &**request.result.load() else {
        if !request.running() {
            request.clone().call();
        }
        ui.centered_and_justified(|ui| {
            ui.label(t!("loading_label"));
        });
        return;
    };

    let repo_list = match result {
        Ok(v) => v,
        Err(e) => {
            let rect = ui.available_rect_before_wrap();
            let text_style = egui::TextStyle::Body;
            let text_font = ui.style().text_styles.get(&text_style).cloned().unwrap_or_default();
            let text_color = ui.visuals().text_color();
            let mut text_job = egui::text::LayoutJob::simple(e.to_string(), text_font, text_color, rect.width());
            text_job.halign = egui::Align::Center;
            let text_galley = ui.painter().layout_job(text_job.clone());
            let text_height = text_galley.size().y;
            let btn_text = t!("retry");
            let btn_style = egui::TextStyle::Button;
            let btn_font = ui.style().text_styles.get(&btn_style).cloned().unwrap_or_default();
            let btn_job = egui::text::LayoutJob::simple(btn_text.to_string(), btn_font, text_color, f32::INFINITY);
            let btn_galley = ui.painter().layout_job(btn_job);
            let btn_padding = ui.style().spacing.button_padding;
            let btn_height = btn_galley.size().y + btn_padding.y * 2.0;
            let spacing = ui.spacing().item_spacing.y;
            let total_height = text_height + spacing + btn_height;
            let center_y = rect.center().y;
            let top_y = (center_y - total_height / 2.0).max(rect.top());
            let content_rect = egui::Rect::from_min_size(
                egui::pos2(rect.left(), top_y),
                egui::vec2(rect.width(), total_height)
            );
            let builder = egui::UiBuilder::new().max_rect(content_rect);
            ui.scope_builder(builder, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(text_job);
                    if ui.button(btn_text).clicked() {
                        on_retry();
                    }
                });
            });
            return;
        }
    };

    let hachimi = Hachimi::instance();
    let mut filtered_repos: Vec<_> = repo_list.iter()
        .filter(|repo| repo.region == "All" || repo.region == hachimi.game.region.as_str())
        .collect();

    if !*has_auto_selected && current_tl_repo.is_none() {
        if let Some(matched) = filtered_repos.iter().find(|r| r.is_recommended(current_lang_str)) {
            *current_tl_repo = Some(matched.index.clone());
        }
        *has_auto_selected = true;
    }

    filtered_repos.sort_by_key(|repo| !repo.is_recommended(current_lang_str));

    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(8, 0))
            .show(ui, |ui| {
                if filtered_repos.is_empty() {
                    ui.label(t!("first_time_setup.no_compatible_repo"));
                    return;
                }

                if show_skip {
                    ui.radio_value(current_tl_repo, None, t!("first_time_setup.skip_translation"));
                }

                let mut last_section: Option<bool> = None;

                for repo in filtered_repos.iter() {
                    let is_matched = repo.is_recommended(current_lang_str);
                    let is_selected = current_tl_repo.as_ref() == Some(&repo.index);

                    if let Some(prev_matched) = last_section {
                        if prev_matched != is_matched {
                            ui.separator();
                        }
                    }

                    let repo_label = if check_already_downloaded {
                        let manager = hachimi.tl_repo_manager.lock().unwrap();
                        let already_downloaded = manager.find_by_index(&repo.index).is_some();
                        drop(manager);

                        if already_downloaded {
                            format!("{} {}",
                                if is_matched && is_selected {
                                    format!("★ {}", repo.name)
                                } else {
                                    repo.name.clone()
                                },
                                t!("add_translation_repo.already_downloaded")
                            )
                        } else if is_matched && is_selected {
                            format!("★ {}", repo.name)
                        } else {
                            repo.name.clone()
                        }
                    } else if is_matched && is_selected {
                        format!("★ {}", repo.name)
                    } else {
                        repo.name.clone()
                    };

                    ui.radio_value(current_tl_repo, Some(repo.index.clone()), &repo_label);

                    if let Some(short_desc) = &repo.short_desc {
                        ui.label(egui::RichText::new(short_desc).small());
                    }

                    last_section = Some(is_matched);
                }
            });

        #[cfg(target_os = "android")]
        {
            let padding = ime_scroll_padding(ui.ctx());
            if padding > 0.0 {
                ui.add_space(padding);
            }
        }
    });
}

pub struct SimpleYesNoDialog {
    title: String,
    content: String,
    callback: Option<Box<dyn FnOnce(bool) + Send + Sync>>,
    id: egui::Id
}

impl SimpleYesNoDialog {
    pub fn new(title: &str, content: &str, callback: impl FnOnce(bool) + Send + Sync + 'static) -> SimpleYesNoDialog {
        SimpleYesNoDialog {
            title: title.to_owned(),
            content: content.to_owned(),
            callback: Some(Box::new(callback)),
            id: random_id()
        }
    }
}

impl Window for SimpleYesNoDialog {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut open2 = true;
        let mut result = false;

        new_window(ctx, self.id, &self.title)
        .open(&mut open)
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom(self.id.with("bottom_panel"))
            .show_inside(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.button(t!("no")).clicked() {
                        open2 = false;
                    }
                    if ui.button(t!("yes")).clicked() {
                        result = true;
                        open2 = false;
                    }
                })
            });

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show_inside(ui, |ui| {
                centered_and_wrapped_text(ui, &self.content);
            });
        });

        if open && open2 {
            true
        } else {
            if let Some(cb) = self.callback.take() {
                cb(result);
            }
            false
        }
    }
}

pub struct SimpleOkDialog {
    title: String,
    content: String,
    scrollable: bool,
    callback: Option<Box<dyn FnOnce() + Send + Sync>>,
    id: egui::Id
}

impl SimpleOkDialog {
    pub fn new(title: &str, content: &str, scrollable: bool, callback: impl FnOnce() + Send + Sync + 'static) -> SimpleOkDialog {
        SimpleOkDialog {
            title: title.to_owned(),
            content: content.to_owned(),
            scrollable,
            callback: Some(Box::new(callback)),
            id: random_id()
        }
    }
}

impl Window for SimpleOkDialog {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut open2 = true;

        new_window(ctx, self.id, &self.title)
        .open(&mut open)
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom(self.id.with("bottom_panel"))
            .show_inside(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.button(t!("ok")).clicked() {
                        open2 = false;
                    }
                })
            });
 
            if self.scrollable {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(&self.content);
                });
            } else {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show_inside(ui, |ui| {
                        centered_and_wrapped_text(ui, &self.content);
                    });
            }
        });

        if open && open2 {
            true
        } else {
            if let Some(cb) = self.callback.take() {
                cb();
            }
            false
        }
    }
}

#[derive(Clone)]
pub struct GameOpts {
    pub champions_resources: Arc<Vec<String>>,
    pub champions_live_max_year: i32,
    pub font_color_options: Arc<Vec<String>>,
    pub outline_size_options: Arc<Vec<String>>,
    pub outline_color_options: Arc<Vec<String>>
}

pub static GAME_OPTS_CACHE: Lazy<Mutex<Option<GameOpts>>> = Lazy::new(|| Mutex::new(None));

struct HachifontScan {
    signature: Vec<(String, u64, u64)>,
    fonts: Arc<Vec<String>>
}

static HACHIFONT_CACHE: Lazy<Mutex<Option<HachifontScan>>> = Lazy::new(|| Mutex::new(None));
const HACHIFONT_STAT_INTERVAL: Duration = Duration::from_secs(3);
const HACHIFONT_EXTENSION: &str = "hachifont";

fn stat_hachifonts(dir: &Path) -> Vec<(String, u64, u64)> {
    let mut signature = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return signature;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().ends_with(&format!(".{HACHIFONT_EXTENSION}")) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        signature.push((name, meta.len(), mtime));
    }
    signature.sort();
    signature
}

fn scan_hachifonts(dir: &Path) -> HachifontScan {
    let signature = stat_hachifonts(dir);
    let mut fonts = Vec::with_capacity(signature.len());
    for (name, _, _) in &signature {
        match crate::il2cpp::utils::read_font_pack(&dir.join(name)) {
            Ok(_) => fonts.push(name.clone()),
            Err(reason) => warn!("Ignoring font pack {name}: {reason}")
        }
    }
    HachifontScan { signature, fonts: Arc::new(fonts) }
}

fn merge_json_diff(draft: &mut Value, old_base: &Value, new_base: Value) {
    if old_base == &new_base {
        return;
    }
    match (draft, old_base, new_base) {
        (Value::Object(draft_map), Value::Object(old_map), Value::Object(new_map)) => {
            for key in old_map.keys() {
                if !new_map.contains_key(key) {
                    draft_map.remove(key);
                }
            }
            for (key, new_val) in new_map {
                match old_map.get(&key) {
                    Some(old_val) if old_val == &new_val => {}
                    Some(old_val) => match draft_map.get_mut(&key) {
                        Some(draft_val) => merge_json_diff(draft_val, old_val, new_val),
                        None => {
                            draft_map.insert(key, new_val);
                        }
                    },
                    None => {
                        draft_map.insert(key, new_val);
                    }
                }
            }
        }
        (draft_slot, _, new_val) => {
            *draft_slot = new_val;
        }
    }
}

fn merge_config_diff(
    draft: &mut hachimi::Config,
    old_base: &hachimi::Config,
    new_base: &hachimi::Config,
) {
    let Ok(mut draft_val) = serde_json::to_value(&*draft) else { return };
    let Ok(old_val) = serde_json::to_value(old_base) else { return };
    let Ok(new_val) = serde_json::to_value(new_base) else { return };
    merge_json_diff(&mut draft_val, &old_val, new_val);
    if let Ok(merged) = serde_json::from_value(draft_val) {
        *draft = merged;
    }
}

struct ConfigEditor {
    base_config: Arc<hachimi::Config>,
    config: hachimi::Config,
    pending_keybinds: Arc<Mutex<Vec<(fn(&mut hachimi::Config, RawKeybind), RawKeybind)>>>,
    id: egui::Id,
    current_tab: ConfigEditorTab,
    search_term: String,
    swipe_gesture: Option<SwipeGesture>,
    swipe_anim: Option<SwipeAnim>,
    swipe_body_rect: Option<egui::Rect>,
    swipe_scroll_area_id: Option<egui::Id>,
    swipe_scroll_state_id: Option<egui::Id>,
    swipe_locked_scroll_y: Option<f32>,
    swipe_prewarm: u8,
    champions_resources: Arc<Vec<String>>,
    champions_live_max_year: i32,
    font_color_options: Arc<Vec<String>>,
    outline_size_options: Arc<Vec<String>>,
    outline_color_options: Arc<Vec<String>>,
    hachifont_items: Arc<Vec<String>>,
    hachifont_signature: Vec<(String, u64, u64)>,
    hachifont_result: Option<Arc<Mutex<Option<HachifontScan>>>>,
    hachifont_last_stat: Instant,
}

#[derive(Eq, PartialEq, Clone, Copy)]
enum ConfigEditorTab {
    General,
    Graphics,
    Gameplay
}

impl ConfigEditorTab {
    fn display_list() -> [(ConfigEditorTab, Cow<'static, str>); 3] {
        [
            (ConfigEditorTab::General, t!("config_editor.general_tab")),
            (ConfigEditorTab::Graphics, t!("config_editor.graphics_tab")),
            (ConfigEditorTab::Gameplay, t!("config_editor.gameplay_tab"))
        ]
    }

    fn next(self) -> ConfigEditorTab {
        match self {
            ConfigEditorTab::General => ConfigEditorTab::Graphics,
            ConfigEditorTab::Graphics => ConfigEditorTab::Gameplay,
            ConfigEditorTab::Gameplay => ConfigEditorTab::General,
        }
    }

    fn prev(self) -> ConfigEditorTab {
        match self {
            ConfigEditorTab::General => ConfigEditorTab::Gameplay,
            ConfigEditorTab::Graphics => ConfigEditorTab::General,
            ConfigEditorTab::Gameplay => ConfigEditorTab::Graphics,
        }
    }

    fn index(self) -> usize {
        match self {
            ConfigEditorTab::General => 0,
            ConfigEditorTab::Graphics => 1,
            ConfigEditorTab::Gameplay => 2,
        }
    }

    fn scroll_salt(self) -> &'static str {
        match self {
            ConfigEditorTab::General => "body_scroll_general",
            ConfigEditorTab::Graphics => "body_scroll_graphics",
            ConfigEditorTab::Gameplay => "body_scroll_gameplay",
        }
    }
}

#[derive(Clone, Copy)]
struct SwipeGesture {
    origin: egui::Pos2,
    last_pos: egui::Pos2,
    base_offset: f32,
    locked: bool,
    dead: bool,
}

#[derive(Clone, Copy)]
struct SwipeAnim<T = ConfigEditorTab> {
    offset: f32,
    from: f32,
    to: f32,
    target: Option<T>,
    start_t: f64,
    duration: f32,
}

const CONFIG_EDITOR_SWIPE_SLOP: f32 = 18.0;

fn swipe_anim_duration(from: f32, to: f32, width: f32) -> f32 {
    if width <= 0.0 {
        return 0.16;
    }
    (((to - from).abs() / width) * 0.42).clamp(0.08, 0.24)
}

fn swipe_fresh_offset(dx: f32) -> f32 {
    if dx > 0.0 {
        (dx - CONFIG_EDITOR_SWIPE_SLOP).max(0.0)
    } else if dx < 0.0 {
        (dx + CONFIG_EDITOR_SWIPE_SLOP).min(0.0)
    } else {
        0.0
    }
}

fn should_show_option(search: &str, label: &str) -> bool {
    search.is_empty() || label.to_lowercase().contains(&search.to_lowercase())
}

impl ConfigEditor {
    pub fn new() -> ConfigEditor {
        let base_config = Hachimi::instance().config.load_full();
        let mut champions_resources = Arc::new(Vec::new());
        let mut champions_live_max_year = Utc::now().year();
        let mut font_color_options = Arc::new(Vec::new());
        let mut outline_size_options = Arc::new(Vec::new());
        let mut outline_color_options = Arc::new(Vec::new());
        let game_opts = match GAME_OPTS_CACHE.lock() {
            Ok(opts) => opts.as_ref().cloned(),
            Err(poisoned) => {
                warn!("[gui] GAME_OPTS_CACHE mutex poisoned, recovering");
                poisoned.into_inner().as_ref().cloned()
            }
        };
        if let Some(opts) = game_opts {
            champions_resources = opts.champions_resources;
            champions_live_max_year = opts.champions_live_max_year;
            font_color_options = opts.font_color_options;
            outline_size_options = opts.outline_size_options;
            outline_color_options = opts.outline_color_options;
        }

        let (hachifont_items, hachifont_signature, hachifont_result) = {
            let cache = HACHIFONT_CACHE.lock().unwrap();
            if let Some(summary) = cache.as_ref() {
                (summary.fonts.clone(), summary.signature.clone(), None)
            } else {
                drop(cache);
                let result = Arc::new(Mutex::new(None));
                let result_clone = result.clone();
                let dir = Hachimi::instance().game.data_dir.clone();
                thread::spawn(move || {
                    let summary = scan_hachifonts(&dir);
                    *result_clone.lock().unwrap() = Some(summary);
                });
                (Arc::new(Vec::new()), Vec::new(), Some(result))
            }
        };

        ConfigEditor {
            base_config,
            config: (**Hachimi::instance().config.load()).clone(),
            pending_keybinds: Arc::new(Mutex::new(Vec::new())),
            id: random_id(),
            current_tab: ConfigEditorTab::General,
            search_term: String::new(),
            swipe_gesture: None,
            swipe_anim: None,
            swipe_body_rect: None,
            swipe_scroll_area_id: None,
            swipe_scroll_state_id: None,
            swipe_locked_scroll_y: None,
            swipe_prewarm: 2,
            champions_resources,
            champions_live_max_year,
            font_color_options,
            outline_size_options,
            outline_color_options,
            hachifont_items,
            hachifont_signature,
            hachifont_result,
            hachifont_last_stat: Instant::now(),
        }
    }

    fn restore_defaults(&mut self) {
        let current_language = self.config.language;
        self.config = hachimi::Config::default();
        self.config.language = current_language;
    }

    fn open_keybind_window(&self, setter: fn(&mut hachimi::Config, RawKeybind)) {
        let pending = Arc::clone(&self.pending_keybinds);
        thread::spawn(move || {
            let Some(gui_mutex) = Gui::instance() else { return };
            let mut gui = match gui_mutex.lock() {
                Ok(guard) => guard,
                Err(poisoned) => {
                    warn!("[gui] Gui mutex poisoned, recovering");
                    poisoned.into_inner()
                }
            };
            gui.show_window(Box::new(SetKeybindWindow::new(move |result| {
                let Some(raw) = result else { return };

                let hachimi = Hachimi::instance();
                let mut new_config = hachimi.config.load().as_ref().clone();
                setter(&mut new_config, raw);
                save_and_reload_config(new_config);

                match pending.lock() {
                    Ok(mut binds) => binds.push((setter, raw)),
                    Err(poisoned) => {
                        warn!("[gui] ConfigEditor pending_keybinds mutex poisoned, recovering");
                        poisoned.into_inner().push((setter, raw));
                    }
                }
            })));
        });
    }

    fn option_slider<Num: egui::emath::Numeric>(ui: &mut egui::Ui, label: &str, value: &mut Option<Num>, range: RangeInclusive<Num>) {
        let mut checked = value.is_some();
        ui.label(label);
        ui.checkbox(&mut checked, t!("enable"));
        ui.end_row();

        if checked && value.is_none() {
            *value = Some(*range.start())
        } else if !checked && value.is_some() {
            *value = None;
        }

        if let Some(num) = value.as_mut() {
            ui.label("");
            ui.add(egui::Slider::new(num, range));
            ui.end_row();
        }
    }

    fn spawn_hachifont_scan(&mut self) {
        let result = Arc::new(Mutex::new(None));
        self.hachifont_result = Some(result.clone());
        let dir = Hachimi::instance().game.data_dir.clone();
        thread::spawn(move || {
            let summary = scan_hachifonts(&dir);
            *result.lock().unwrap() = Some(summary);
        });
    }

    fn poll_hachifonts(&mut self) {
        if let Some(result) = self.hachifont_result.take() {
            let drained = result.try_lock().ok().and_then(|mut lock| lock.take());
            match drained {
                Some(summary) => {
                    self.hachifont_signature = summary.signature.clone();
                    self.hachifont_items = summary.fonts.clone();
                    *HACHIFONT_CACHE.lock().unwrap() = Some(summary);
                }
                None => {
                    self.hachifont_result = Some(result);
                }
            }
        }

        if self.hachifont_result.is_none()
            && self.hachifont_last_stat.elapsed() >= HACHIFONT_STAT_INTERVAL {
            self.hachifont_last_stat = Instant::now();
            let signature = stat_hachifonts(&Hachimi::instance().game.data_dir);
            if signature != self.hachifont_signature {
                self.spawn_hachifont_scan();
            }
        }
    }

    fn run_options_grid(&self, config: &mut hachimi::Config, ui: &mut egui::Ui, tab: ConfigEditorTab, search: &str) {
        let scale = get_scale(ui.ctx());
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let show_all = !search.is_empty();

        // General tab
        if show_all || tab == ConfigEditorTab::General {
            if should_show_option(search, &t!("config_editor.language")) {
                ui.label(t!("config_editor.language"));
                let lang_changed = Gui::run_combo(ui, "language", &mut config.language, Language::CHOICES);
                if lang_changed {
                    config.language.set_locale();
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.disable_overlay")) {
                ui.label(t!("config_editor.disable_overlay"));
                if ui.checkbox(&mut config.disable_gui, "").clicked() {
                    if config.disable_gui {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(SimpleOkDialog::new(
                                &t!("warning"),
                                &t!("config_editor.disable_overlay_warning"),
                                false,
                                || {}
                            )));
                        });
                    }
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.ipv4_only")) {
                ui.label(t!("config_editor.ipv4_only"));
                ui.checkbox(&mut config.ipv4_only, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.meta_index_url")) {
                ui.label(t!("config_editor.meta_index_url"));
                let res = {
                    let w = ui.available_width();
                    let res = ui.add_sized(
                        [w, 24.0 * scale],
                        egui::TextEdit::singleline(&mut config.meta_index_url).lock_focus(true)
                    );
                    #[cfg(target_os = "android")]
                    handle_android_keyboard(&res, &mut config.meta_index_url);
                    #[cfg(target_os = "windows")]
                    if res.has_focus() {
                        ui.memory_mut(|mem| mem.set_focus_lock_filter(
                            res.id,
                            egui::EventFilter {
                                tab: true,
                                horizontal_arrows: true,
                                vertical_arrows: true,
                                escape: true,
                                ..Default::default()
                            }
                        ));
                    }
                    res
                };
                ui.end_row();
                if res.lost_focus() && config.meta_index_url.trim().is_empty() {
                    config.meta_index_url = hachimi::Config::default().meta_index_url;
                }
            }

            if should_show_option(search, &t!("config_editor.custom_font_file")) {
                ui.label(t!("config_editor.custom_font_file"));
                if self.hachifont_items.is_empty() {
                    ui.add_enabled_ui(false, |ui| {
                        egui::ComboBox::new(ui.id().with("custom_font_file"), "")
                            .selected_text(t!("config_editor.custom_font_none_found"))
                            .wrap_mode(egui::TextWrapMode::Wrap)
                            .show_ui(ui, |_| {});
                    });
                } else {
                    let selected_text = {
                        let selected = config.custom_font_file.get_or_insert_default();
                        if selected.is_empty() {
                            t!("default").into_owned()
                        } else {
                            selected.clone()
                        }
                    };
                    egui::ComboBox::new(ui.id().with("custom_font_file"), "")
                        .wrap_mode(egui::TextWrapMode::Wrap)
                        .selected_text(selected_text.as_str())
                        .show_ui(ui, |ui| {
                            let selected = config.custom_font_file.get_or_insert_default();
                            ui.selectable_value(selected, String::new(), t!("default"));
                            for name in self.hachifont_items.iter() {
                                ui.selectable_value(selected, name.clone(), name.clone());
                            }
                        });
                    if config.custom_font_file.as_deref() == Some("") {
                        config.custom_font_file = None;
                    }
                    if !config.custom_font_file_warning
                        && config.custom_font_file.as_deref().is_some_and(|v| !v.is_empty())
                        && config.custom_font_file.as_deref() != Some(selected_text.as_str())
                    {
                        config.custom_font_file_warning = true;
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(SimpleOkDialog::new(
                                &t!("warning"),
                                &t!("config_editor.custom_font_file_warning"),
                                false,
                                || {}
                            )));
                        });
                    }
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.gui_scale")) {
                ui.label(t!("config_editor.gui_scale"));
                ui.add(egui::Slider::new(&mut config.gui_scale, 0.25..=2.0).step_by(0.05));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.old_config_editor")) {
                ui.label(t!("config_editor.old_config_editor"));
                ui.checkbox(&mut config.old_config_editor, "");
                ui.end_row();
            }

            #[cfg(target_os = "windows")]
            {
                if should_show_option(search, &t!("config_editor.gui_landscape_ratio")) {
                    ui.label(t!("config_editor.gui_landscape_ratio"));
                    ui.checkbox(&mut config.windows.enable_gui_landscape_ratio, t!("enable"));
                    ui.end_row();

                    if config.windows.enable_gui_landscape_ratio {
                        ui.label("");
                        ui.add(egui::Slider::new(&mut config.windows.gui_landscape_ratio, 0.25..=1.0).step_by(0.05).fixed_decimals(2));
                        ui.end_row();
                    }
                }
            }

            if should_show_option(search, &t!("theme_editor.title")) {
                ui.label(t!("theme_editor.title"));
                ui.horizontal(|ui| {
                    if ui.button(t!("open")).clicked() {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(ThemeEditorWindow::new()));
                        });
                    }
                });
                ui.end_row();
            }

            #[cfg(target_os = "windows")]
            {
                if should_show_option(search, &t!("config_editor.discord_rpc")) {
                    ui.label(t!("config_editor.discord_rpc"));
                    ui.checkbox(&mut config.windows.discord_rpc, "");
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.menu_open_key")) {
                ui.label(t!("config_editor.menu_open_key"));
                ui.horizontal(|ui| {
                    if ui.button(t!("bind_key")).clicked() {
                        self.open_keybind_window(|config, raw| {
                            #[cfg(target_os = "windows")]
                            { config.windows.menu_open_key = raw; }
                            #[cfg(target_os = "android")]
                            { config.android.menu_open_key = raw; }
                        });
                    }

                    #[cfg(target_os = "android")]
                    ui.label(crate::android::gui_impl::keymap::keycode_display_label(config.android.menu_open_key));
                    #[cfg(target_os = "windows")]
                    ui.label(crate::windows::utils::vk_to_display_label(config.windows.menu_open_key));
                });
                ui.end_row();
                ui.label("");
                if ui.button(t!("reset")).clicked() {
                    #[cfg(target_os = "windows")]
                    { config.windows.menu_open_key = crate::windows::hachimi_impl::Config::default_menu_open_key(); }
                    #[cfg(target_os = "android")]
                    { config.android.menu_open_key = crate::android::hachimi_impl::Config::default_menu_open_key(); }
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.debug_mode")) {
                ui.label(t!("config_editor.debug_mode"));
                ui.checkbox(&mut config.debug_mode, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.enable_file_logging")) {
                ui.label(t!("config_editor.enable_file_logging"));
                ui.checkbox(&mut config.enable_file_logging, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.apply_atlas_workaround")) {
                ui.label(t!("config_editor.apply_atlas_workaround"));
                ui.checkbox(&mut config.apply_atlas_workaround, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.translator_mode")) {
                ui.label(t!("config_editor.translator_mode"));
                ui.checkbox(&mut config.translator_mode, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.skip_first_time_setup")) {
                ui.label(t!("config_editor.skip_first_time_setup"));
                ui.checkbox(&mut config.skip_first_time_setup, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.lazy_translation_updates")) {
                ui.label(t!("config_editor.lazy_translation_updates"));
                ui.checkbox(&mut config.lazy_translation_updates, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.etag_translation_updates")) {
                ui.label(t!("config_editor.etag_translation_updates"));
                ui.checkbox(&mut config.etag_translation_updates, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.disable_auto_update_check")) {
                ui.label(t!("config_editor.disable_auto_update_check"));
                ui.checkbox(&mut config.disable_auto_update_check, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.tl_auto_updater_mode")) {
                ui.label(t!("config_editor.tl_auto_updater_mode"));
                Gui::run_combo(ui, "tl_auto_updater_mode", &mut config.tl_auto_updater_mode, &[
                    (hachimi::TLAutoUpdaterMode::Disabled, &t!("disabled")),
                    (hachimi::TLAutoUpdaterMode::Periodic, &t!("config_editor.tl_auto_updater_periodic")),
                    (hachimi::TLAutoUpdaterMode::Silent, &t!("config_editor.tl_auto_updater_silent"))
                ]);
                ui.end_row();
            }

            if config.tl_auto_updater_mode != hachimi::TLAutoUpdaterMode::Disabled {
                if should_show_option(search, &t!("config_editor.tl_auto_updater_interval")) {
                    ui.label(t!("config_editor.tl_auto_updater_interval"));
                    let mut minutes = (config.tl_auto_updater_interval_sec / 60) as i32;
                    ui.horizontal(|ui| {
                        ui.label(t!("minutes"));
                        ui.add(egui::DragValue::new(&mut minutes).speed(1.0).range(1..=10080));
                    });
                    config.tl_auto_updater_interval_sec = (minutes as u64) * 60;
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.disable_translations")) {
                ui.label(t!("config_editor.disable_translations"));
                ui.checkbox(&mut config.disable_translations, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.enable_ipc")) {
                ui.label(t!("config_editor.enable_ipc"));
                ui.checkbox(&mut config.enable_ipc, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.ipc_listen_all")) {
                ui.label(t!("config_editor.ipc_listen_all"));
                ui.checkbox(&mut config.ipc_listen_all, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.hide_now_loading")) {
                ui.label(t!("config_editor.hide_now_loading"));
                ui.checkbox(&mut config.hide_now_loading, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.replace_to_builtin_font")) {
                ui.label(t!("config_editor.replace_to_builtin_font"));
                ui.checkbox(&mut config.replace_to_builtin_font, "");
                ui.end_row();
            }

            #[cfg(target_os = "windows")]
            {
                if should_show_option(search, &t!("config_editor.ui_loading_show_orientation_guide")) {
                    ui.label(t!("config_editor.ui_loading_show_orientation_guide"));
                    ui.checkbox(&mut config.windows.ui_loading_show_orientation_guide, "");
                    ui.end_row();
                }
                
                if should_show_option(search, &t!("config_editor.custom_title_name")) {
                    ui.label(t!("config_editor.custom_title_name"));
                    let w = ui.available_width();
                    let mut title_val = config.windows.custom_title_name.clone().unwrap_or_default();
                    let _ = ui.add_sized(
                        [w, 24.0 * scale],
                        egui::TextEdit::singleline(&mut title_val).hint_text(t!("default"))
                    );
                    config.windows.custom_title_name = if title_val.is_empty() { None } else { Some(title_val) };
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.auto_translate_stories")) {
                ui.label(t!("config_editor.auto_translate_stories"));
                if ui.checkbox(&mut config.auto_translate_stories, "").clicked() {
                    if config.auto_translate_stories {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(SimpleOkDialog::new(
                                &t!("warning"),
                                &t!("config_editor.auto_tl_warning"),
                                false,
                                || {}
                            )));
                        });
                    }
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.auto_translate_ui")) {
                ui.label(t!("config_editor.auto_translate_ui"));
                if ui.checkbox(&mut config.auto_translate_localize, "").clicked() {
                    if config.auto_translate_localize {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(SimpleOkDialog::new(
                                &t!("warning"),
                                &t!("config_editor.auto_tl_warning"),
                                false,
                                || {}
                            )));
                        });
                    }
                }
                ui.end_row();
            }

            #[cfg(target_os = "windows")]
            {
                if should_show_option(search, &t!("config_editor.taskbar_show_progress_on_download")) {
                    ui.label(t!("config_editor.taskbar_show_progress_on_download"));
                    ui.checkbox(&mut config.windows.taskbar_show_progress_on_download, "");
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.taskbar_show_progress_on_connecting")) {
                    ui.label(t!("config_editor.taskbar_show_progress_on_connecting"));
                    ui.checkbox(&mut config.windows.taskbar_show_progress_on_connecting, "");
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.taskbar_show_progress_on_schedule_book")) {
                    ui.label(t!("config_editor.taskbar_show_progress_on_schedule_book"));
                    ui.checkbox(&mut config.windows.taskbar_show_progress_on_schedule_book, "");
                    ui.end_row();
                }
            }

            #[cfg(target_os = "windows")]
            {
                if Hachimi::instance().game.region == Region::Japan
                    && crate::windows::webview::has_available_webview()
                    && should_show_option(search,&t!("config_editor.ingame_webview")) {
                    ui.label(t!("config_editor.ingame_webview"));
                    ui.checkbox(&mut config.windows.ingame_webview, "");
                    ui.end_row();
                }
            }
        }
        // General tab end

        // Graphics tab
        if show_all || tab == ConfigEditorTab::Graphics {
            if should_show_option(search, &t!("config_editor.target_fps")) {
                Self::option_slider(ui, &t!("config_editor.target_fps"), &mut config.target_fps, 30..=690);
            }

            #[cfg(target_os = "windows")]
            if should_show_option(search, &t!("config_editor.target_fps_unfocused")) {
                Self::option_slider(ui, &t!("config_editor.target_fps_unfocused"), &mut config.windows.target_fps_unfocused, 10..=30);
            }

            if should_show_option(search, &t!("config_editor.virtual_resolution_multiplier")) {
                ui.label(t!("config_editor.virtual_resolution_multiplier"));
                ui.add(egui::Slider::new(&mut config.virtual_res_mult, 1.0..=4.0).step_by(0.1));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.ui_scale")) {
                ui.label(t!("config_editor.ui_scale"));
                ui.add(egui::Slider::new(&mut config.ui_scale, 0.1..=10.0).step_by(0.05));
                ui.end_row();
            }

            #[cfg(target_os = "android")]
            {
                if should_show_option(search, &t!("config_editor.recommended_ui_scale"))
                    && config.android.force_orientation_mode == ScreenOrientation_LandscapeLeft {
                    ui.label("");
                    if ui.button(t!("config_editor.recommended_ui_scale")).clicked() {
                        config.ui_scale = 0.6;
                        request_notification(NotificationRequest::Custom(t!("notification.recommended_ui_scale_applied").to_string()));
                    }
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.force_orientation_mode")) {
                    ui.label(t!("config_editor.force_orientation_mode"));
                    Gui::run_combo(ui, "force_orientation_mode", &mut config.android.force_orientation_mode, &[
                        (ScreenOrientation_Unknown, &t!("disabled")),
                        (ScreenOrientation_LandscapeLeft, &t!("landscape")),
                        (ScreenOrientation_Portrait, &t!("portrait")),
                    ]);
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.ui_animation_scale")) {
                ui.label(t!("config_editor.ui_animation_scale"));
                ui.add(egui::Slider::new(&mut config.ui_animation_scale, 0.1..=10.0).step_by(0.1));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.render_scale")) {
                ui.label(t!("config_editor.render_scale"));
                ui.add(egui::Slider::new(&mut config.render_scale, 0.1..=10.0).step_by(0.1));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.msaa")) {
                ui.label(t!("config_editor.msaa"));
                Gui::run_combo(ui, "msaa", &mut config.msaa, &[
                    (MsaaQuality::Disabled, &t!("default")),
                    (MsaaQuality::_2x, "2x"),
                    (MsaaQuality::_4x, "4x"),
                    (MsaaQuality::_8x, "8x")
                ]);
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.aniso_level")) {
                ui.label(t!("config_editor.aniso_level"));
                Gui::run_combo(ui, "aniso_level", &mut config.aniso_level, &[
                    (AnisoLevel::Default, &t!("default")),
                    (AnisoLevel::_2x, "2x"),
                    (AnisoLevel::_4x, "4x"),
                    (AnisoLevel::_8x, "8x"),
                    (AnisoLevel::_16x, "16x")
                ]);
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.shadow_resolution")) {
                ui.label(t!("config_editor.shadow_resolution"));
                Gui::run_combo(ui, "shadow_resolution", &mut config.shadow_resolution, &[
                    (ShadowResolution::Default, &t!("default")),
                    (ShadowResolution::_256, "256x"),
                    (ShadowResolution::_512, "512x"),
                    (ShadowResolution::_1024, "1K"),
                    (ShadowResolution::_2048, "2K"),
                    (ShadowResolution::_4096, "4K")
                ]);
                ui.end_row();
            }

            if Hachimi::instance().game.region == Region::Japan {
                if should_show_option(search, &t!("config_editor.shadow_distance")) {
                    ui.label(t!("config_editor.shadow_distance"));
                    ui.add(egui::Slider::new(&mut config.shadow_distance, 0.0..=1000.0).step_by(10.0));
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.soft_shadows")) {
                    ui.label(t!("config_editor.soft_shadows"));
                    ui.checkbox(&mut config.soft_shadows, "");
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.soft_shadow_quality")) {
                    ui.label(t!("config_editor.soft_shadow_quality"));
                    Gui::run_combo(ui, "soft_shadow_quality", &mut config.soft_shadow_quality, &[
                        (SoftShadowQuality::UsePipelineSettings, &t!("default")),
                        (SoftShadowQuality::Low, &t!("low")),
                        (SoftShadowQuality::Medium, &t!("medium")),
                        (SoftShadowQuality::High, &t!("high"))
                    ]);
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.shadow_depth_bias")) {
                    Self::option_slider(ui, &t!("config_editor.shadow_depth_bias"), &mut config.shadow_depth_bias, 0.0..=5.0);
                }

                if should_show_option(search, &t!("config_editor.shadow_normal_bias")) {
                    Self::option_slider(ui, &t!("config_editor.shadow_normal_bias"), &mut config.shadow_normal_bias, 0.0..=10.0);
                }

                if should_show_option(search, &t!("config_editor.force_chara_shadows")) {
                    ui.label(t!("config_editor.force_chara_shadows"));
                    ui.checkbox(&mut config.force_chara_shadows, "");
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.story_shadow_type")) {
                    ui.label(t!("config_editor.story_shadow_type"));
                    Gui::run_combo(ui, "story_shadow_type", &mut config.story_shadow_type, &[
                        (ShadowType3d::Default, &t!("default")),
                        (ShadowType3d::None, "None"),
                        (ShadowType3d::CircleShadow, &t!("circle")),
                        (ShadowType3d::HardShadow, &t!("hard")),
                        (ShadowType3d::SoftShadow, &t!("soft"))
                    ]);
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.graphics_quality")) {
                ui.label(t!("config_editor.graphics_quality"));
                Gui::run_combo(ui, "graphics_quality", &mut config.graphics_quality, &[
                    (GraphicsQuality::Default, &t!("default")),
                    (GraphicsQuality::Toon1280, "Toon1280"),
                    (GraphicsQuality::Toon1280x2, "Toon1280x2"),
                    (GraphicsQuality::Toon1280x4, "Toon1280x4"),
                    (GraphicsQuality::ToonFull, "ToonFull"),
                    (GraphicsQuality::Max, "Max")
                ]);
                ui.end_row();
            }

            #[cfg(target_os = "windows")]
            {
                use crate::windows::hachimi_impl::{FullScreenMode, ResolutionScaling};
                let supports_freeform_window = Hachimi::instance().game.region != Region::Global;

                if should_show_option(search, &t!("config_editor.vsync")) {
                    ui.label(t!("config_editor.vsync"));
                    Gui::run_vsync_combo(ui, &mut config.windows.vsync_count);
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.auto_full_screen")) {
                    ui.label(t!("config_editor.auto_full_screen"));
                    ui.checkbox(&mut config.windows.auto_full_screen, "");
                    ui.end_row();
                }

                if supports_freeform_window &&
                    should_show_option(search, &t!("config_editor.freeform_window"))
                {
                    ui.label(t!("config_editor.freeform_window"));
                    ui.checkbox(&mut config.windows.freeform_window, "");
                    ui.end_row();
                }

                if supports_freeform_window && config.windows.freeform_window {
                    if should_show_option(search, &t!("config_editor.freeform_ui_scale_auto")) {
                        ui.label(t!("config_editor.freeform_ui_scale_auto"));
                        ui.checkbox(&mut config.windows.freeform_ui_scale_auto, "");
                        ui.end_row();
                    }

                    if config.windows.freeform_ui_scale_auto &&
                        should_show_option(search, &t!("config_editor.freeform_ui_scale_auto_ratio"))
                    {
                        ui.label(t!("config_editor.freeform_ui_scale_auto_ratio"));
                        ui.add(
                            egui::Slider::new(
                                &mut config.windows.freeform_ui_scale_auto_ratio,
                                0.25..=3.0
                            )
                                .step_by(0.05)
                                .fixed_decimals(2)
                        );
                        ui.end_row();
                    }
                }

                if should_show_option(search, &t!("config_editor.full_screen_mode")) {
                    ui.label(t!("config_editor.full_screen_mode"));
                    Gui::run_combo(ui, "full_screen_mode", &mut config.windows.full_screen_mode, &[
                        (FullScreenMode::ExclusiveFullScreen, &t!("config_editor.full_screen_mode_exclusive")),
                        (FullScreenMode::FullScreenWindow, &t!("config_editor.full_screen_mode_borderless"))
                    ]);
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.block_minimize_in_full_screen")) {
                    ui.label(t!("config_editor.block_minimize_in_full_screen"));
                    ui.checkbox(&mut config.windows.block_minimize_in_full_screen, "");
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.resolution_scaling")) {
                    ui.label(t!("config_editor.resolution_scaling"));
                    Gui::run_combo(ui, "resolution_scaling", &mut config.windows.resolution_scaling, &[
                        (ResolutionScaling::Default, &t!("config_editor.resolution_scaling_default")),
                        (ResolutionScaling::ScaleToScreenSize, &t!("config_editor.resolution_scaling_ssize")),
                        (ResolutionScaling::ScaleToWindowSize, &t!("config_editor.resolution_scaling_wsize"))
                    ]);
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.window_always_on_top")) {
                    ui.label(t!("config_editor.window_always_on_top"));
                    ui.checkbox(&mut config.windows.window_always_on_top, "");
                    ui.end_row();
                }
            }
        }
        // Graphics tab end

        // Gameplay tab
        if show_all || tab == ConfigEditorTab::Gameplay {
            if should_show_option(search, &t!("config_editor.physics_update_mode")) {
                ui.label(t!("config_editor.physics_update_mode"));
                Gui::run_combo(ui, "physics_update_mode", &mut config.physics_update_mode, &[
                    (None, &t!("default")),
                    (SpringUpdateMode::ModeNormal.into(), "ModeNormal"),
                    (SpringUpdateMode::Mode60FPS.into(), "Mode60FPS"),
                    (SpringUpdateMode::SkipFrame.into(), "SkipFrame"),
                    (SpringUpdateMode::SkipFramePostAlways.into(), "SkipFramePostAlways")
                ]);
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.cyspring_mono_uncap_frame_scale")) {
                ui.label(t!("config_editor.cyspring_mono_uncap_frame_scale"));
                ui.checkbox(&mut config.cyspring_mono_uncap_frame_scale, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.story_choice_auto_select_delay")) {
                ui.label(t!("config_editor.story_choice_auto_select_delay"));
                ui.add(egui::Slider::new(&mut config.story_choice_auto_select_delay, 0.1..=10.0).step_by(0.05));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.story_text_speed_multiplier")) {
                ui.label(t!("config_editor.story_text_speed_multiplier"));
                ui.add(egui::Slider::new(&mut config.story_tcps_multiplier, 0.1..=10.0).step_by(0.1));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.force_allow_dynamic_camera")) {
                ui.label(t!("config_editor.force_allow_dynamic_camera"));
                ui.checkbox(&mut config.force_allow_dynamic_camera, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.free_camera")) && Hachimi::instance().game.region != Region::Global {
                ui.label(t!("config_editor.free_camera"));
                ui.checkbox(&mut config.free_camera.enabled, "");
                ui.end_row();

                if config.free_camera.enabled {
                    ui.label("");
                    if ui.button(t!("free_camera.settings_title")).clicked() {
                        thread::spawn(|| {
                            let Some(gui_mutex) = Gui::instance() else { return };
                            let mut gui = match gui_mutex.lock() {
                                Ok(guard) => guard,
                                Err(poisoned) => {
                                    warn!("[gui] Gui mutex poisoned, recovering");
                                    poisoned.into_inner()
                                }
                            };
                            gui.show_window(Box::new(FreeCameraSettingsWindow::new()));
                        });
                    }
                    ui.end_row();

                    ui.label("");
                    if ui.button(t!("free_camera.cheatsheet_title")).clicked() {
                        thread::spawn(move || {
                            let Some(gui_mutex) = Gui::instance() else { return };
                            let mut gui = match gui_mutex.lock() {
                                Ok(guard) => guard,
                                Err(poisoned) => {
                                    warn!("[gui] Gui mutex poisoned, recovering");
                                    poisoned.into_inner()
                                }
                            };
                            gui.show_window(Box::new(SimpleMarkdownDialog::new_with_height(
                                &t!("free_camera.cheatsheet_title"),
                                &t!("free_camera.cheatsheet_contents"),
                                400.0,
                                500.0
                            )));
                        });
                    }
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.live_theater_allow_same_chara")) {
                ui.label(t!("config_editor.live_theater_allow_same_chara"));
                ui.checkbox(&mut config.live_theater_allow_same_chara, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.trainer_live_landscape")) {
                ui.label(t!("config_editor.trainer_live_landscape"));
                ui.checkbox(&mut config.trainer_live_landscape, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.live_vocals_swap")) {
                ui.label(t!("config_editor.live_vocals_swap"));
                ui.horizontal(|ui| {
                    if ui.button(t!("open")).clicked() {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(LiveVocalsSwapWindow::new()));
                        });
                    }
                });
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.skill_info_dialog")) && Hachimi::instance().game.region == Region::Japan {
                ui.label(t!("config_editor.skill_info_dialog"));
                ui.checkbox(&mut config.skill_info_dialog, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.homescreen_bgseason")) {
                ui.label(t!("config_editor.homescreen_bgseason"));
                let localized_data = Hachimi::instance().localized_data.load();
                let get = |k, default| localized_data.localize_dict.get(k).map_or(default, |s| s.as_str());

                Gui::run_combo(ui, "homescreen_bgseason", &mut config.homescreen_bgseason, &[
                    (BgSeason::None, t!("default").as_ref()),
                    (BgSeason::Spring, get("Common0108", t!("spring").as_ref())),
                    (BgSeason::Summer, get("Common0109", t!("summer").as_ref())),
                    (BgSeason::Fall, get("Common0110", t!("fall").as_ref())),
                    (BgSeason::Winter, get("Common0111", t!("winter").as_ref())),
                    (BgSeason::CherryBlossom, get("Common0112", t!("cherry_blossom").as_ref())),
                ]);
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.disable_skill_name_translation")) {
                ui.label(t!("config_editor.disable_skill_name_translation"));
                ui.checkbox(&mut config.disable_skill_name_translation, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.disable_factor_name_translation")) {
                ui.label(t!("config_editor.disable_factor_name_translation"));
                ui.checkbox(&mut config.disable_factor_name_translation, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.skill_data_desc")) {
                ui.label(t!("config_editor.skill_data_desc"));
                ui.checkbox(&mut config.skill_data_desc, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.hide_ingame_ui_hotkey")) {
                ui.label(t!("config_editor.hide_ingame_ui_hotkey"));
                if ui.checkbox(&mut config.hide_ingame_ui_hotkey, "").clicked() {
                    if config.hide_ingame_ui_hotkey {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(SimpleOkDialog::new(
                                &t!("info"),
                                &t!("config_editor.hide_ingame_ui_hotkey_info"),
                                false,
                                || {}
                            )));
                        });
                    }
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.hide_ingame_ui_hotkey_bind")) && config.hide_ingame_ui_hotkey {
                ui.label(t!("config_editor.hide_ingame_ui_hotkey_bind"));
                ui.horizontal(|ui| {
                    if ui.button(t!("bind_key")).clicked() {
                        self.open_keybind_window(|config, raw| {
                            #[cfg(target_os = "windows")]
                            { config.windows.hide_ingame_ui_hotkey_bind = raw; }
                            #[cfg(target_os = "android")]
                            { config.android.hide_ingame_ui_hotkey_bind = raw; }
                        });
                    }

                    #[cfg(target_os = "android")]
                    ui.label(crate::android::gui_impl::keymap::keycode_display_label(config.android.hide_ingame_ui_hotkey_bind));
                    #[cfg(target_os = "windows")]
                    ui.label(crate::windows::utils::vk_to_display_label(config.windows.hide_ingame_ui_hotkey_bind));
                });
                ui.end_row();
                ui.label("");
                if ui.button(t!("reset")).clicked() {
                    #[cfg(target_os = "windows")]
                    { config.windows.hide_ingame_ui_hotkey_bind = crate::windows::hachimi_impl::Config::default_hide_ingame_ui_hotkey_bind(); }
                    #[cfg(target_os = "android")]
                    { config.android.hide_ingame_ui_hotkey_bind = crate::android::hachimi_impl::Config::default_hide_ingame_ui_hotkey_bind(); }
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global) {
                ui.label(t!("config_editor.race_stat_hud"));
                ui.checkbox(&mut config.race_stat_hud, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_toggle_button")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_toggle_button"));
                ui.checkbox(&mut config.race_stat_hud_toggle_button, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_toggle_key")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_toggle_key"));
                ui.horizontal(|ui| {
                    if ui.button(t!("bind_key")).clicked() {
                        self.open_keybind_window(|config, raw| {
                            #[cfg(target_os = "windows")]
                            { config.windows.race_stat_hud_toggle_key = raw; }
                            #[cfg(target_os = "android")]
                            { config.android.race_stat_hud_toggle_key = raw; }
                        });
                    }

                    #[cfg(target_os = "android")]
                    ui.label(crate::android::gui_impl::keymap::keycode_display_label(config.android.race_stat_hud_toggle_key));
                    #[cfg(target_os = "windows")]
                    ui.label(crate::windows::utils::vk_to_display_label(config.windows.race_stat_hud_toggle_key));
                });
                ui.end_row();
                ui.label("");
                if ui.button(t!("reset")).clicked() {
                    #[cfg(target_os = "windows")]
                    { config.windows.race_stat_hud_toggle_key = crate::windows::hachimi_impl::Config::default_race_stat_hud_toggle_key(); }
                    #[cfg(target_os = "android")]
                    { config.android.race_stat_hud_toggle_key = crate::android::hachimi_impl::Config::default_race_stat_hud_toggle_key(); }
                }
                ui.end_row();
            }

            #[cfg(target_os = "windows")]
            if should_show_option(search, &t!("config_editor.race_stat_hud_landscapeui_portrait")) && Hachimi::instance().game.region == Region::Japan
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_landscapeui_portrait"));
                ui.checkbox(&mut config.windows.race_stat_hud_landscapeui_portrait, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_draggable")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_draggable"));
                ui.horizontal(|ui| {
                    if ui.button(t!("reset")).clicked() {
                        config.race_stat_hud_drag_x = -1.0;
                        config.race_stat_hud_drag_y = -1.0;
                        let mut new_config = Hachimi::instance().config.load().as_ref().clone();
                        new_config.race_stat_hud_drag_x = -1.0;
                        new_config.race_stat_hud_drag_y = -1.0;
                        save_and_reload_config(new_config);
                        if let Ok(mut hud) = RACE_STAT_HUD.lock() {
                            hud.drag_pos = None;
                        }
                    }
                    ui.checkbox(&mut config.race_stat_hud_draggable, "");
                });
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_draggable_save")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud && config.race_stat_hud_draggable {
                ui.label(t!("config_editor.race_stat_hud_draggable_save"));
                ui.checkbox(&mut config.race_stat_hud_draggable_save, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_resizable")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_resizable"));
                ui.checkbox(&mut config.race_stat_hud_resizable, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_width_scale")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_width_scale"));
                ui.add(egui::Slider::new(&mut config.race_stat_hud_width_scale,
                    RACE_STAT_HUD_WIDTH_SCALE_MIN..=RACE_STAT_HUD_WIDTH_SCALE_MAX
                ).step_by(0.05).fixed_decimals(2));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_height_scale")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_height_scale"));
                ui.add(egui::Slider::new(&mut config.race_stat_hud_height_scale,
                    RACE_STAT_HUD_HEIGHT_SCALE_MIN..=RACE_STAT_HUD_HEIGHT_SCALE_MAX
                ).step_by(0.05).fixed_decimals(2));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_opacity_scale")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_opacity_scale"));
                ui.add(egui::Slider::new(&mut config.race_stat_hud_opacity_scale,
                    RACE_STAT_HUD_OPACITY_SCALE_MIN..=RACE_STAT_HUD_OPACITY_SCALE_MAX
                ).step_by(0.05).fixed_decimals(2));
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_persist_clones")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_persist_clones"));
                ui.checkbox(&mut config.race_stat_hud_persist_clones, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_stat_hud_persist_selected_index")) && matches!(Hachimi::instance().game.region, Region::Japan | Region::Global)
                && config.race_stat_hud {
                ui.label(t!("config_editor.race_stat_hud_persist_selected_index"));
                ui.checkbox(&mut config.race_stat_hud_persist_selected_index, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_playback_slider")) {
                ui.label(t!("config_editor.race_playback_slider"));
                ui.checkbox(&mut config.race_playback_slider, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_playback_slider_always")) {
                ui.label(t!("config_editor.race_playback_slider_always"));
                ui.checkbox(&mut config.race_playback_slider_always, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_playback_button")) {
                ui.label(t!("config_editor.race_playback_button"));
                ui.checkbox(&mut config.race_playback_button, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_playback_key_enable")) {
                ui.label(t!("config_editor.race_playback_key_enable"));
                ui.checkbox(&mut config.race_playback_key_enable, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.race_playback_key")) && config.race_playback_key_enable {
                ui.label(t!("config_editor.race_playback_key"));
                ui.horizontal(|ui| {
                    if ui.button(t!("bind_key")).clicked() {
                        self.open_keybind_window(|config, raw| {
                            #[cfg(target_os = "windows")]
                            { config.windows.race_playback_key = raw; }
                            #[cfg(target_os = "android")]
                            { config.android.race_playback_key = raw; }
                        });
                    }

                    #[cfg(target_os = "android")]
                    ui.label(crate::android::gui_impl::keymap::keycode_display_label(config.android.race_playback_key));
                    #[cfg(target_os = "windows")]
                    ui.label(crate::windows::utils::vk_to_display_label(config.windows.race_playback_key));
                });
                ui.end_row();
                ui.label("");
                if ui.button(t!("reset")).clicked() {
                    #[cfg(target_os = "windows")]
                    { config.windows.race_playback_key = crate::windows::hachimi_impl::Config::default_race_playback_key(); }
                    #[cfg(target_os = "android")]
                    { config.android.race_playback_key = crate::android::hachimi_impl::Config::default_race_playback_key(); }
                }
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.live_slider")) {
                ui.label(t!("config_editor.live_slider"));
                ui.checkbox(&mut config.live_slider, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.live_slider_always_show")) && config.live_slider {
                ui.label(t!("config_editor.live_slider_always_show"));
                ui.checkbox(&mut config.live_slider_always_show, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.live_playback_loop")) {
                ui.label(t!("config_editor.live_playback_loop"));
                ui.checkbox(&mut config.live_playback_loop, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("config_editor.champions_live_show_text")) {
                ui.label(t!("config_editor.champions_live_show_text"));
                ui.checkbox(&mut config.champions_live_show_text, "");
                ui.end_row();
            }

            if config.champions_live_show_text {
                if should_show_option(search, &t!("config_editor.champions_live_resource_id")) {
                    ui.label(t!("config_editor.champions_live_resource_id"));
                    let mut choices: Vec<(i32, &str)> = Vec::new();
                    for (i, name) in self.champions_resources.iter().enumerate() {
                        choices.push(((i + 1) as i32, name.as_str()));
                    }
                    Gui::run_combo(ui, "champions_live_resource_id", &mut config.champions_live_resource_id, &choices);
                    ui.end_row();
                    ui.label(t!("config_editor.champions_live_year"));
                    let year_choices: Vec<(i32, String)> = (2022..=self.champions_live_max_year).rev()
                        .map(|year| (year, year.to_string()))
                        .collect();
                    let year_choices: Vec<(i32, &str)> = year_choices.iter()
                        .map(|(year, label)| (*year, label.as_str()))
                        .collect();
                    Gui::run_combo(ui, "champions_live_year", &mut config.champions_live_year, &year_choices);
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.captions")) {
                ui.label(t!("config_editor.captions"));
                ui.checkbox(&mut config.caption.caption_enable, "");
                ui.end_row();
            }

            if config.caption.caption_enable {
                if should_show_option(search, &t!("config_editor.caption_lines_char_count")) {
                    ui.label(t!("config_editor.caption_lines_char_count"));
                    ui.add(egui::Slider::new(&mut config.caption.caption_lines_char_count, 10..=100));
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.caption_font_size")) {
                    ui.label(t!("config_editor.caption_font_size"));
                    ui.add(egui::Slider::new(&mut config.caption.caption_font_size, 10..=128));
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.caption_pos_x")) {
                    ui.label(t!("config_editor.caption_pos_x"));
                    ui.add(egui::Slider::new(&mut config.caption.caption_pos_x, -10.0..=10.0));
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.caption_pos_y")) {
                    ui.label(t!("config_editor.caption_pos_y"));
                    ui.add(egui::Slider::new(&mut config.caption.caption_pos_y, -10.0..=10.0));
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.caption_bg_alpha")) {
                    ui.label(t!("config_editor.caption_bg_alpha"));
                    ui.add(egui::Slider::new(&mut config.caption.caption_bg_alpha, 0.0..=1.0));
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.caption_color")) {
                    ui.label(t!("config_editor.caption_color"));
                    egui::ComboBox::new(ui.id().with("caption_color"), "")
                        .selected_text(&config.caption.caption_color)
                        .show_ui(ui, |ui| {
                            for option in self.font_color_options.iter() {
                                ui.selectable_value(&mut config.caption.caption_color, option.clone(), option);
                            }
                        });
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.caption_outline_size")) {
                    ui.label(t!("config_editor.caption_outline_size"));
                    egui::ComboBox::new(ui.id().with("caption_outline_size"), "")
                        .selected_text(&config.caption.caption_outline_size)
                        .show_ui(ui, |ui| {
                            for option in self.outline_size_options.iter() {
                                ui.selectable_value(&mut config.caption.caption_outline_size, option.clone(), option);
                            }
                        });
                    ui.end_row();
                }

                if should_show_option(search, &t!("config_editor.caption_outline_color")) {
                    ui.label(t!("config_editor.caption_outline_color"));
                    egui::ComboBox::new(ui.id().with("caption_outline_color"), "")
                        .selected_text(&config.caption.caption_outline_color)
                        .show_ui(ui, |ui| {
                            for option in self.outline_color_options.iter() {
                                ui.selectable_value(&mut config.caption.caption_outline_color, option.clone(), option);
                            }
                        });
                    ui.end_row();
                }
            }

            if should_show_option(search, &t!("config_editor.disable_tap_effect")) {
                ui.label(t!("config_editor.disable_tap_effect"));
                ui.checkbox(&mut config.disable_tap_effect, "");
                ui.end_row();
            }
        }
        // Gameplay tab end
    }
}

impl ConfigEditor {
    fn window_rect(screen: egui::Rect, scale: f32) -> egui::Rect {
        let clearance = 33.0 * scale;
        let (min, max) = if Self::is_portrait(screen) {
            (
                screen.min + egui::Vec2::new(0.0, clearance),
                screen.max - egui::Vec2::new(0.0, clearance),
            )
        } else {
            (
                screen.min + egui::Vec2::splat(clearance),
                screen.max - egui::Vec2::new(clearance, 0.0),
            )
        };
        egui::Rect::from_min_max(min, max.max(min))
    }

    fn dialog_rect(screen: egui::Rect, scale: f32) -> egui::Rect {
        let avail = Self::window_rect(screen, scale);
        let size = egui::vec2(
            avail.width().min(540.0 * scale),
            avail.height()
        );
        egui::Rect::from_center_size(avail.center(), size)
    }

    fn is_portrait(screen: egui::Rect) -> bool {
        screen.height() > screen.width()
    }

    fn content_rect(ctx: &egui::Context, window_rect: egui::Rect) -> egui::Rect {
        let style = ctx.style();
        let window_frame = egui::Frame::window(&style);
        let frame_margin = window_frame.inner_margin.sum();
        let frame_stroke = window_frame.stroke.width;
        let chrome = frame_margin + egui::Vec2::splat(2.0 * frame_stroke);
        let content_size = (window_rect.size() - chrome).max(egui::Vec2::ZERO);
        egui::Rect::from_min_size(window_rect.min, content_size)
    }

    fn editor_body(&mut self, ui: &mut egui::Ui, config: &mut hachimi::Config, scale: f32, column_spacing: f32, _label_frac: Option<f32>) {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui.button("\u{f00d}").clicked() {
                    self.search_term.clear();
                }
                let _search_res = ui.add_sized(
                    [ui.available_width(), 24.0 * scale],
                    egui::TextEdit::singleline(&mut self.search_term).hint_text(t!("search_filter"))
                );
                #[cfg(target_os = "android")]
                handle_android_keyboard(&_search_res, &mut self.search_term);
            });
        });
        ui.add_space(4.0);

        if self.search_term.is_empty() {
            ui.horizontal(|ui| {
                let style = ui.style_mut();
                style.spacing.button_padding = egui::vec2(8.0, 5.0);
                style.spacing.item_spacing = egui::Vec2::ZERO;
                let widgets = &mut style.visuals.widgets;
                widgets.inactive.corner_radius = egui::CornerRadius::ZERO;
                widgets.hovered.corner_radius = egui::CornerRadius::ZERO;
                widgets.active.corner_radius = egui::CornerRadius::ZERO;

                let tabs = ConfigEditorTab::display_list();
                let tab_w = ui.available_width() / tabs.len() as f32;
                for (tab, label) in tabs {
                    if ui.add_sized(
                        [tab_w, 24.0 * scale],
                        egui::Button::selectable(self.current_tab == tab, label)
                    ).clicked() {
                        self.current_tab = tab;
                    }
                }
            });
        }

        ui.add_space(4.0);

        let offset = self.swipe_visual_offset();
        let swipe_scroll_lock = self.swipe_gesture.is_some_and(|g| g.locked) || self.swipe_anim.is_some();
        let mut body_rect_out = egui::Rect::NOTHING;
        let mut scroll_area_id_out: Option<egui::Id> = None;
        let mut scroll_state_id_out: Option<egui::Id> = None;
        ui.scope(|ui| {
            ui.set_width(ui.available_width());
            let body_rect = ui.max_rect();
            body_rect_out = body_rect;
            let width = body_rect.width();
            let clamped = offset.clamp(-width, width);
            let current_tab = self.current_tab;
            let cur_rect = egui::Rect::from_min_size(body_rect.min + egui::vec2(clamped, 0.0), body_rect.size());
            let restore_clip = ui.clip_rect();
            if clamped != 0.0 {
                ui.set_clip_rect(restore_clip.intersect(body_rect));
            }

            let mut cur_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id(self.id.with("swipe_page").with(current_tab.index() as u32))
                    .max_rect(cur_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            let out = egui::ScrollArea::vertical()
                .id_salt(current_tab.scroll_salt())
                .auto_shrink([false, false])
                .scroll_source(egui::containers::scroll_area::ScrollSource {
                    drag: !swipe_scroll_lock,
                    ..Default::default()
                })
                .show(&mut cur_ui, |ui| {
                    self.options_page(ui, config, current_tab, scale, column_spacing);
                });
            scroll_area_id_out = Some(out.id.with("area"));
            scroll_state_id_out = Some(out.id);
            drop(cur_ui);

            if clamped != 0.0 {
                let target_tab = if clamped > 0.0 { current_tab.prev() } else { current_tab.next() };
                let tgt_rect = egui::Rect::from_min_size(body_rect.min + egui::vec2(clamped - clamped.signum() * width, 0.0), body_rect.size());
                let mut tgt_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id(self.id.with("swipe_page").with(target_tab.index() as u32))
                        .max_rect(tgt_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt(target_tab.scroll_salt())
                    .auto_shrink([false, false])
                    .scroll_source(egui::containers::scroll_area::ScrollSource {
                        drag: !swipe_scroll_lock,
                        ..Default::default()
                    })
                    .show(&mut tgt_ui, |ui| {
                        self.options_page(ui, config, target_tab, scale, column_spacing);
                    });
                drop(tgt_ui);

                ui.set_clip_rect(restore_clip);
            }

            if self.swipe_prewarm > 0 && clamped == 0.0 && self.search_term.is_empty() {
                let prewarm_tab = if self.swipe_prewarm == 2 {
                    current_tab.next()
                } else {
                    current_tab.prev()
                };
                let prewarm_x = if self.swipe_prewarm == 2 { width } else { -width };
                let prewarm_rect = egui::Rect::from_min_size(
                    body_rect.min + egui::vec2(prewarm_x, 0.0),
                    body_rect.size(),
                );
                ui.set_clip_rect(restore_clip.intersect(body_rect));
                let mut prewarm_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id(self.id.with("swipe_page").with(prewarm_tab.index() as u32))
                        .max_rect(prewarm_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt(prewarm_tab.scroll_salt())
                    .auto_shrink([false, false])
                    .scroll_source(egui::containers::scroll_area::ScrollSource {
                        drag: !swipe_scroll_lock,
                        ..Default::default()
                    })
                    .show(&mut prewarm_ui, |ui| {
                        self.options_page(ui, config, prewarm_tab, scale, column_spacing);
                    });
                drop(prewarm_ui);
                ui.set_clip_rect(restore_clip);
                self.swipe_prewarm -= 1;
            }
        });
        self.swipe_body_rect = Some(body_rect_out);
        self.swipe_scroll_area_id = scroll_area_id_out;
        self.swipe_scroll_state_id = scroll_state_id_out;
    }

    fn options_page(&self, ui: &mut egui::Ui, config: &mut hachimi::Config, tab: ConfigEditorTab, scale: f32, column_spacing: f32) {
        ui.set_width(ui.available_width());
        egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, 0))
        .show(ui, |ui| {
            let label_w = ui.available_width() * 0.47;
            let grid_id = self.id.with("options_grid").with(tab.index() as u32).with(label_w.round() as i32);
            let avail = ui.available_width();
            let widget_col = (avail - label_w - column_spacing).max(60.0);
            ui.spacing_mut().slider_width = (widget_col - 64.0 * scale).max(60.0);
            egui::Grid::new(grid_id)
                .striped(true)
                .num_columns(2)
                .spacing([column_spacing, 4.0 * scale])
                .min_col_width(label_w)
                .show(ui, |ui| {
                    self.run_options_grid(config, ui, tab, &self.search_term);
                });
        });
        #[cfg(target_os = "android")]
        {
            let padding = ime_scroll_padding(ui.ctx());
            if padding > 0.0 {
                ui.add_space(padding);
            }
        }
    }

    fn swipe_visual_offset(&self) -> f32 {
        if let Some(g) = self.swipe_gesture {
            if g.locked {
                return g.base_offset + swipe_fresh_offset(g.last_pos.x - g.origin.x);
            }
            return g.base_offset;
        }
        if let Some(anim) = self.swipe_anim {
            anim.offset
        } else {
            0.0
        }
    }

    fn begin_swipe_anim_from(&mut self, ctx: &egui::Context, to: f32, from: f32) {
        let width = self.swipe_body_rect.map_or(0.0, |r| r.width());
        let now = ctx.input(|i| i.time);
        self.swipe_anim = Some(SwipeAnim {
            offset: from,
            from,
            to,
            target: None,
            start_t: now,
            duration: swipe_anim_duration(from, to, width),
        });
    }

    fn swipe_commit_anim(&mut self, ctx: &egui::Context, raw_total: f32, from: f32) {
        let width = self.swipe_body_rect.map_or(0.0, |r| r.width());
        let target = if raw_total > 0.0 { self.current_tab.prev() } else { self.current_tab.next() };
        let to = width * raw_total.signum();
        let now = ctx.input(|i| i.time);
        self.swipe_anim = Some(SwipeAnim {
            offset: from,
            from,
            to,
            target: Some(target),
            start_t: now,
            duration: swipe_anim_duration(from, to, width),
        });
    }

    fn swipe_freeze_scroll(&self, ctx: &egui::Context) {
        if let (Some(id), Some(y)) = (self.swipe_scroll_state_id, self.swipe_locked_scroll_y) {
            if let Some(mut state) = egui::containers::scroll_area::State::load(ctx, id) {
                state.offset.y = y;
                state.store(ctx, id);
            }
        }
    }

    fn swipe_compensate_press_teleport(&self, ctx: &egui::Context) {
        let owner = ctx.interaction_snapshot(|i| i.dragged);
        if owner != self.swipe_scroll_area_id {
            return;
        }
        let dy = ctx.input(|i| i.pointer.delta().y);
        if dy != 0.0 {
            if let Some(id) = self.swipe_scroll_state_id {
                if let Some(mut state) = egui::containers::scroll_area::State::load(ctx, id) {
                    state.offset.y += dy;
                    state.store(ctx, id);
                }
            }
        }
    }

    fn swipe_reset_scroll_kinetic(&self, ctx: &egui::Context) {
        if let Some(id) = self.swipe_scroll_state_id {
            let offset = egui::containers::scroll_area::State::load(ctx, id)
                .map_or(egui::Vec2::ZERO, |s| s.offset);
            let mut clean = egui::containers::scroll_area::State::default();
            clean.offset = offset;
            clean.store(ctx, id);
        }
    }

    fn swipe_layer_id(&self, ctx: &egui::Context) -> egui::LayerId {
        egui::LayerId::new(egui::Order::Middle, self.id.with(get_scale_salt(ctx).to_bits()))
    }

    fn process_swipe(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if let Some(anim) = &mut self.swipe_anim {
            let t = if anim.duration > 0.0 {
                ((now - anim.start_t) as f32 / anim.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let eased = 1.0 - (1.0 - t) * (1.0 - t);
            anim.offset = anim.from + (anim.to - anim.from) * eased;
            if t >= 1.0 {
                if let Some(target) = anim.target {
                    self.current_tab = target;
                }
                self.swipe_anim = None;
            } else {
                ctx.request_repaint();
            }
        }

        let (pressed, released, down, origin, latest, velocity, has_pointer) = ctx.input(|i| (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.primary_down(),
            i.pointer.press_origin(),
            i.pointer.latest_pos(),
            i.pointer.velocity(),
            i.pointer.has_pointer(),
        ));

        if released || (!down && !has_pointer && self.swipe_gesture.is_some()) {
            if let Some(mut g) = self.swipe_gesture.take() {
                if !pressed {
                    if let Some(p) = latest {
                        g.last_pos = p;
                    }
                }
                if g.locked {
                    self.swipe_reset_scroll_kinetic(ctx);
                    let dx = g.last_pos.x - g.origin.x;
                    let raw_total = g.base_offset + dx;
                    let visual = g.base_offset + swipe_fresh_offset(dx);
                    let width = self.swipe_body_rect.map_or(0.0, |r| r.width());
                    let commit = raw_total.abs() >= (width * 0.3).max(CONFIG_EDITOR_SWIPE_SLOP * 2.0)
                        || velocity.x.abs() >= 800.0;
                    if commit && width > 0.0 {
                        self.swipe_commit_anim(ctx, raw_total, visual);
                    } else {
                        self.begin_swipe_anim_from(ctx, 0.0, visual);
                    }
                } else if g.base_offset != 0.0 {
                    self.begin_swipe_anim_from(ctx, 0.0, g.base_offset);
                }
            }
        }

        if pressed {
            self.swipe_compensate_press_teleport(ctx);
            if self.swipe_gesture.is_some() {
                let visual = self.swipe_visual_offset();
                self.swipe_gesture = None;
                if visual != 0.0 {
                    self.begin_swipe_anim_from(ctx, 0.0, visual);
                }
            } else {
                let in_body = self.swipe_body_rect.is_some_and(|r| latest.is_some_and(|p| r.contains(p)));
                let owns_layer = latest.is_some_and(|p| ctx.layer_id_at(p) == Some(self.swipe_layer_id(ctx)));
                if in_body && owns_layer {
                    let base = self.swipe_anim.map_or(0.0, |a| a.offset);
                    self.swipe_anim = None;
                    let pos = latest.unwrap_or_else(|| origin.unwrap_or(egui::Pos2::ZERO));
                    self.swipe_gesture = Some(SwipeGesture {
                        origin: pos,
                        last_pos: pos,
                        base_offset: base,
                        locked: false,
                        dead: false,
                    });
                }
            }
        }

        if let Some(g) = &mut self.swipe_gesture {
            if !g.dead {
                if latest.is_some() && (down || released) {
                    g.last_pos = latest.unwrap();
                }
                if !g.locked {
                    let dx = g.last_pos.x - g.origin.x;
                    let dy = g.last_pos.y - g.origin.y;
                    if dy.abs() >= CONFIG_EDITOR_SWIPE_SLOP && dy.abs() > dx.abs() {
                        g.dead = true;
                    } else if dx.abs() >= CONFIG_EDITOR_SWIPE_SLOP && dx.abs() > dy.abs() {
                        let owner = ctx.interaction_snapshot(|i| i.dragged);
                        let free = match owner {
                            None => true,
                            Some(o) => self.swipe_scroll_area_id == Some(o),
                        };
                        if free {
                            g.locked = true;
                            ctx.stop_dragging();
                            self.swipe_locked_scroll_y = self.swipe_scroll_state_id
                                .and_then(|id| egui::containers::scroll_area::State::load(ctx, id))
                                .map(|s| s.offset.y);
                        } else {
                            g.dead = true;
                        }
                    }
                }
                if g.locked {
                    self.swipe_freeze_scroll(ctx);
                }
            }
        }

        if let Some(g) = self.swipe_gesture {
            if g.dead {
                let visual = g.base_offset + swipe_fresh_offset(g.last_pos.x - g.origin.x);
                self.swipe_gesture = None;
                if visual != 0.0 {
                    self.begin_swipe_anim_from(ctx, 0.0, visual);
                }
            }
        }
    }
}

impl Window for ConfigEditor {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);

        let mut open = true;
        let mut open2 = true;
        let global_handle = Hachimi::instance().config.load();
        // sync config between diff windows
        if !Arc::ptr_eq(&global_handle, &self.base_config) {
            merge_config_diff(&mut self.config, &self.base_config, &global_handle);
            self.base_config = Arc::clone(&global_handle);
        }

        match self.pending_keybinds.lock() {
            Ok(mut binds) => {
                for (setter, raw) in binds.drain(..) {
                    setter(&mut self.config, raw);
                }
            }
            Err(poisoned) => {
                warn!("[gui] ConfigEditor pending_keybinds mutex poisoned, recovering");
                for (setter, raw) in poisoned.into_inner().drain(..) {
                    setter(&mut self.config, raw);
                }
            }
        }
        let mut config = std::mem::take(&mut self.config);
        self.poll_hachifonts();
        let mut reset_clicked = false;
        let mut save_clicked = false;

        let classic = config.old_config_editor;

        if classic || !self.search_term.is_empty() {
            self.swipe_gesture = None;
            self.swipe_anim = None;
        } else {
            self.process_swipe(ctx);
        }

        if classic {
            new_window(ctx, self.id, t!("config_editor.title"))
            .max_height(270.0 * scale + {
                #[cfg(target_os = "android")]
                { ime_scroll_padding(ctx) }
                #[cfg(target_os = "windows")]
                { 0.0 }
                #[cfg(not(any(target_os = "android", target_os = "windows")))]
                { 0.0 }
            })
            .open(&mut open)
            .show(ctx, |ui| {
                simple_window_layout(ui, self.id,
                    |ui| {
                        ui.horizontal(|ui| {
                            let _search_res = ui.add_sized(
                                [ui.available_width() - 30.0 * scale, 24.0 * scale],
                                egui::TextEdit::singleline(&mut self.search_term).hint_text(t!("search_filter"))
                            );
                            #[cfg(target_os = "android")]
                            handle_android_keyboard(&_search_res, &mut self.search_term);

                            if ui.button("\u{f00d}").clicked() {
                                self.search_term.clear();
                            }
                        });
                        ui.add_space(4.0);

                        if self.search_term.is_empty() {
                            tab_bar(ui, "tabs_scroll", |ui| {
                                for (tab, label) in ConfigEditorTab::display_list() {
                                    if ui.selectable_label(self.current_tab == tab, label.as_ref()).clicked() {
                                        self.current_tab = tab;
                                    }
                                }
                            });
                        }

                        ui.add_space(4.0);

                        ui.scope(|ui| {
                            ui.set_width(ui.available_width());
                            egui::ScrollArea::vertical()
                            .id_salt("body_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                egui::Frame::NONE
                                .inner_margin(egui::Margin::symmetric(8, 0))
                                .show(ui, |ui| {
                                    egui::Grid::new(self.id.with("options_grid"))
                                    .striped(true)
                                    .num_columns(2)
                                    .min_col_width(95.0 * scale)
                                    .spacing([40.0 * scale, 4.0 * scale])
                                    .show(ui, |ui| {
                                        self.run_options_grid(&mut config, ui, self.current_tab, &self.search_term);
                                    });
                                });
                                #[cfg(target_os = "android")]
                                {
                                    let padding = ime_scroll_padding(ui.ctx());
                                    if padding > 0.0 {
                                        ui.add_space(padding);
                                    }
                                }
                            });
                        });
                    },
                    |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                            if ui.button(t!("config_editor.restore_defaults")).clicked() {
                                reset_clicked = true;
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                if ui.button(t!("cancel")).clicked() {
                                    open2 = false;
                                }
                                if ui.button(t!("save")).clicked() {
                                    save_clicked = true;
                                    open2 = false;
                                }
                            });
                        });
                    }
                );
            });
        } else {
            let screen = ctx.viewport_rect();
            let portrait = Self::is_portrait(screen);
            let window_rect = if portrait {
                Self::window_rect(screen, scale)
            } else {
                Self::dialog_rect(screen, scale)
            };
            let content_rect = Self::content_rect(ctx, window_rect);
            let column_spacing = if portrait { 16.0 * scale } else { 40.0 * scale };

            new_window(ctx, self.id, t!("config_editor.title"))
            .title_bar(false)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_rect(content_rect)
            .constrain_to(window_rect)
            .fade_in(false)
            .open(&mut open)
            .show(ctx, |ui| {
                let builder = egui::UiBuilder::new()
                    .id(self.id)
                    .layout(egui::Layout::top_down(egui::Align::Center).with_cross_justify(true));

                ui.scope_builder(builder, |ui| {
                    egui::TopBottomPanel::bottom(self.id.with("config_editor_footer"))
                        .frame(egui::Frame::NONE)
                        .show_inside(ui, |ui| {
                            ui.separator();
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
                                if ui.button(t!("config_editor.restore_defaults")).clicked() {
                                    reset_clicked = true;
                                }

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                    if ui.button(t!("cancel")).clicked() {
                                        open2 = false;
                                    }
                                    if ui.button(t!("save")).clicked() {
                                        save_clicked = true;
                                        open2 = false;
                                    }
                                });
                            });
                        });

                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        ui.horizontal(|ui| {
                            ui.heading(t!("config_editor.title"));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let bar_rect = ui.max_rect();
                                let button_size = egui::Vec2::splat(ui.spacing().icon_width);
                                let center = egui::Align2::RIGHT_CENTER
                                    .align_size_within_rect(button_size, bar_rect)
                                    .center();
                                let button_rect = egui::Rect::from_center_size(center, button_size)
                                    .round_to_pixels(ui.pixels_per_point());
                                let close_id = ui.id().with("window_close_button");
                                let response = ui.interact(button_rect, close_id, egui::Sense::click());
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        ui.is_enabled(),
                                        "Close window",
                                    )
                                });
                                ui.expand_to_include_rect(response.rect);
                                let visuals = ui.style().interact(&response);
                                let rect = button_rect.shrink(2.0).expand(visuals.expansion);
                                let stroke = visuals.fg_stroke;
                                ui.painter().line_segment([rect.left_top(), rect.right_bottom()], stroke);
                                ui.painter().line_segment([rect.right_top(), rect.left_bottom()], stroke);
                                if response.clicked() {
                                    open2 = false;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        self.editor_body(ui, &mut config, scale, column_spacing, Some(0.45));
                    });
                });
            });
        }

        self.config = config;

        if save_clicked {
            #[cfg(target_os = "windows")]
            {
                *PENDING_TITLE.lock().unwrap() = Some(self.config.windows.custom_title_name.clone());
                use windows::{core::HSTRING, Win32::UI::WindowsAndMessaging::SetWindowTextW};
                Thread::main_thread().schedule(move || {
                    let hwnd = crate::windows::wnd_hook::get_target_hwnd();
                    let title = PENDING_TITLE.lock().unwrap().take().flatten();
                    if let Some(t) = title {
                        let _ = unsafe { SetWindowTextW(hwnd, &HSTRING::from(t.as_str())) };
                    } else {
                        let hachimi = Hachimi::instance();
                        let default_title = match hachimi.game.region {
                            Region::Global => HSTRING::from("Umamusume"),
                            Region::Taiwan => HSTRING::from("賽馬娘Pretty Derby"),
                            Region::Japan if hachimi.game.is_steam_release => HSTRING::from("UmamusumePrettyDerby_Jpn"),
                            _ => HSTRING::from("umamusume")
                        };
                        let _ = unsafe { SetWindowTextW(hwnd, &default_title) };
                    }
                });
            }
            save_and_reload_config(self.config.clone());
        }

        if reset_clicked {
            self.restore_defaults();
        }

        open &= open2;
        if !open {
            if self.config.custom_font_file_warning {
                let mut live = (**Hachimi::instance().config.load()).clone();
                if !live.custom_font_file_warning {
                    live.custom_font_file_warning = true;
                    let _ = Hachimi::instance().save_and_reload_config(live);
                }
            }
            let config_locale = Hachimi::instance().config.load().language.locale_str();
            if config_locale != &*rust_i18n::locale() {
                rust_i18n::set_locale(config_locale);
            }
        }

        open
    }
}

fn save_and_reload_config(config: hachimi::Config) {
    let notif = match Hachimi::instance().save_and_reload_config(config) {
        Ok(_) => {
            if Hachimi::instance().game.region != Region::Global {
                #[cfg(target_os = "windows")]
                crate::windows::wnd_hook::apply_freeform_window_config();
                free_camera::reload_runtime_config();
            }
            t!("notification.config_saved").into_owned()
        },
        Err(e) => e.to_string()
    };

    // workaround since we can't get a mutable ref to the Gui and
    // locking the mutex on the current thread would cause a deadlock
    thread::spawn(move || {
        Gui::instance().unwrap()
        .lock().unwrap()
        .show_notification(&notif);
    });
}

struct FirstTimeSetupWindow {
    id: egui::Id,
    meta_index_url: String,
    config: hachimi::Config,
    index_request: Arc<AsyncRequest<Vec<RepoInfo>>>,
    current_page: usize,
    current_tl_repo: Option<String>,
    has_auto_selected: bool,
    pending_keybind: Arc<Mutex<Option<RawKeybind>>>
}

impl FirstTimeSetupWindow {
    fn new() -> FirstTimeSetupWindow {
        let config = (**Hachimi::instance().config.load()).clone();
        FirstTimeSetupWindow {
            id: random_id(),
            meta_index_url: config.meta_index_url.clone(),
            config,
            index_request: Arc::new(tl_repo::new_meta_index_request()),
            current_page: 0,
            current_tl_repo: None,
            has_auto_selected: false,
            pending_keybind: Arc::new(Mutex::new(None))
        }
    }
}

impl Window for FirstTimeSetupWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut page_open = true;

        if let Some(raw) = self.pending_keybind.lock().unwrap().take() {
            #[cfg(target_os = "windows")]
            { self.config.windows.menu_open_key = raw; }
            #[cfg(target_os = "android")]
            { self.config.android.menu_open_key = raw; }
        }

        new_setup_window(ctx, self.id, t!("first_time_setup.title"))
        .open(&mut open)
        .show(ctx, |ui| {
            let allow_next = match self.current_page {
                1 => {
                    (**self.index_request.result.load()).as_ref().map_or(false, |r| r.is_ok())
                },
                _ => true
            };

            page_open = paginated_window_layout(ui, self.id, &mut self.current_page, 4, allow_next, |ui, i| {
                match i {
                    0 => {
                        ui.heading(t!("first_time_setup.welcome_heading"));
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label(t!("config_editor.language"));
                            let mut language = self.config.language;
                            let lang_changed = Gui::run_combo(ui, "language", &mut language, Language::CHOICES);
                            if lang_changed {
                                self.config.language = language;
                                save_and_reload_config(self.config.clone());
                                self.current_tl_repo = None;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label(t!("config_editor.meta_index_url"));
                            let res = ui.add(egui::TextEdit::singleline(&mut self.meta_index_url).lock_focus(true));
                            #[cfg(target_os = "android")]
                            handle_android_keyboard(&res, &mut self.meta_index_url);
                            #[cfg(target_os = "windows")]
                            if res.has_focus() {
                                ui.memory_mut(|mem| mem.set_focus_lock_filter(
                                    res.id,
                                    egui::EventFilter {
                                        tab: true,
                                        horizontal_arrows: true,
                                        vertical_arrows: true,
                                        escape: true,
                                        ..Default::default()
                                    }
                                ));
                            }

                            if res.lost_focus() {
                                if self.meta_index_url.trim().is_empty() {
                                    self.meta_index_url = hachimi::Config::default().meta_index_url;
                                }
                                if self.meta_index_url != self.config.meta_index_url {
                                    self.config.meta_index_url = self.meta_index_url.clone();
                                    save_and_reload_config(self.config.clone());
                                    self.index_request = Arc::new(tl_repo::new_meta_index_request());
                                }
                            }
                        });
                        ui.separator();
                        ui.label(t!("first_time_setup.welcome_content"));
                    }
                    1 => {
                        ui.heading(t!("first_time_setup.translation_repo_heading"));
                        ui.separator();
                        ui.label(t!("first_time_setup.select_translation_repo"));
                        ui.add_space(4.0);

                        let mut retry_clicked = false;

                        tl_repo_list_ui(
                            ui,
                            &self.index_request,
                            || retry_clicked = true,
                            &mut self.current_tl_repo,
                            &mut self.has_auto_selected,
                            self.config.language.locale_str(),
                            true,
                            false
                        );

                        if retry_clicked {
                            self.index_request = Arc::new(tl_repo::new_meta_index_request());
                        }
                    }
                    2 => {
                        ui.heading(t!("first_time_setup.common_settings_heading"));
                        ui.separator();
                        ui.label(t!("first_time_setup.common_settings_content"));
                        ui.add_space(4.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.label(t!("config_editor.target_fps"));
                            let mut enabled = self.config.target_fps.is_some();
                            if ui.checkbox(&mut enabled, t!("enable")).changed() {
                                if enabled {
                                    self.config.target_fps = Some(60);
                                } else {
                                    self.config.target_fps = None;
                                }
                            }
                        });
                        if let Some(ref mut fps) = self.config.target_fps {
                            ui.horizontal(|ui| {
                                ui.label("");
                                let _ = ui.add(egui::Slider::new(fps, 30..=690));
                            });
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t!("config_editor.disable_skill_name_translation"));
                            let _ = ui.checkbox(&mut self.config.disable_skill_name_translation, "");
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t!("config_editor.disable_factor_name_translation"));
                            let _ = ui.checkbox(&mut self.config.disable_factor_name_translation, "");
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t!("config_editor.skill_data_desc"));
                            let _ = ui.checkbox(&mut self.config.skill_data_desc, "");
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t!("config_editor.menu_open_key"));
                            #[cfg(target_os = "windows")]
                            ui.label(crate::windows::utils::vk_to_display_label(self.config.windows.menu_open_key));
                            #[cfg(target_os = "android")]
                            ui.label(crate::android::gui_impl::keymap::keycode_display_label(self.config.android.menu_open_key));

                            if ui.button(t!("bind_key")).clicked() {
                                let keybind_slot = self.pending_keybind.clone();
                                std::thread::spawn(move || {
                                    let Some(gui_mutex) = Gui::instance() else { return };
                                    let mut gui = gui_mutex.lock().unwrap();
                                    gui.show_window(Box::new(SetKeybindWindow::new(move |result| {
                                        let Some(raw) = result else { return };

                                        let hachimi = Hachimi::instance();
                                        let mut new_config = hachimi.config.load().as_ref().clone();

                                        #[cfg(target_os = "windows")]
                                        { new_config.windows.menu_open_key = raw; }
                                        #[cfg(target_os = "android")]
                                        { new_config.android.menu_open_key = raw; }

                                        save_and_reload_config(new_config);

                                        *keybind_slot.lock().unwrap() = Some(raw);
                                    })));
                                });
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t!("config_editor.ui_animation_scale"));
                        });
                        let _ = ui.add(egui::Slider::new(&mut self.config.ui_animation_scale, 0.1..=10.0).step_by(0.1));
                    }
                    3 => {
                        ui.heading(t!("first_time_setup.complete_heading"));
                        ui.separator();
                        ui.label(t!("first_time_setup.complete_content"));
                    }
                    _ => {}
                }
            });
        });

        let open_res = open && page_open;
        if !open_res {
            self.config.skip_first_time_setup = true;

            if !page_open {
                // user selected a tl repo (or skipped)
                if let Some(ref index) = self.current_tl_repo {
                    let hachimi = Hachimi::instance();
                    let mut manager = hachimi.tl_repo_manager.lock().unwrap();
                    let repos_path = hachimi.get_data_path(".tl_repos");

                    let id = if let Some(existing) = manager.find_by_index(index) {
                        existing
                    } else {
                        let new_id = manager.add(index.clone());
                        if let Err(e) = manager.save(&repos_path) {
                            warn!("Failed to persist .tl_repos: {e}");
                        }
                        new_id
                    };

                    self.config.selected_tl_repo_id = Some(id);
                    self.config.translation_repo_index = Some(index.clone());
                } else {
                    self.config.translation_repo_index = None;
                    self.config.selected_tl_repo_id = None;
                }
            }

            save_and_reload_config(self.config.clone());

            if !page_open {
                Hachimi::instance().tl_updater.clone().check_for_updates(false, false);
            }
        }

        open_res
    }
}

// LVSW = LiveVocalsSwapWindow
static LVSW_LAST_CONCERT_ID: AtomicI32 = AtomicI32::new(0);

struct LiveVocalsSwapWindow {
    id: egui::Id,
    config: hachimi::Config,
    chara_choices: Vec<(i32, String)>,
    concert_choices: Vec<(i32, String)>,
    selected_concert: i32,
    search_term: String
}

impl LiveVocalsSwapWindow {
    fn new() -> LiveVocalsSwapWindow {
        let hachimi = Hachimi::instance();
        let mut chara_choices: Vec<(i32, String)> = Vec::new();
        chara_choices.push((0, t!("default").into_owned()));

        let data = hachimi.chara_data.load();
        for &id in &data.chara_ids {
            chara_choices.push((id, data.get_name(id)));
        }
        chara_choices.sort_by_key(|choice| choice.0);

        let mut concert_choices: Vec<(i32, String)> = Vec::new();
        concert_choices.push((0, t!("config_editor.live_vocals_swap_all_songs").into_owned()));
        let live_data = hachimi.live_data.load();
        for &id in &live_data.live_ids {
            concert_choices.push((id, live_data.get_name(id)));
        }

        let stored_concert = LVSW_LAST_CONCERT_ID.load(atomic::Ordering::Relaxed);
        let selected_concert = if concert_choices.iter().any(|&(id, _)| id == stored_concert) { stored_concert } else { 0 };

        LiveVocalsSwapWindow {
            id: random_id(),
            config: (**hachimi.config.load()).clone(),
            chara_choices,
            concert_choices,
            selected_concert,
            search_term: String::new()
        }
    }
}

impl Window for LiveVocalsSwapWindow {
    fn shortcut_window_option(&self) -> Option<ShortcutOption> {
        Some(ShortcutOption::LiveVocalsSwap)
    }

    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);
        let mut open = true;
        let mut open2 = true;
        let mut save_clicked = false;
        let concert_before = self.selected_concert;

        let combo_items: Vec<(i32, &str)> = self.chara_choices
            .iter()
            .map(|&(id, ref name)| (id, name.as_str()))
            .collect();
        let concert_items: Vec<(i32, &str)> = self.concert_choices
            .iter()
            .map(|&(id, ref name)| (id, name.as_str()))
            .collect();

        new_window(ctx, self.id, t!("config_editor.live_vocals_swap"))
        .open(&mut open)
        .show(ctx, |ui| {
            simple_window_layout(ui, self.id,
                |ui| {
                    egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 0))
                    .show(ui, |ui| {
                        egui::Grid::new(self.id.with("live_vocals_swap_grid"))
                        .striped(true)
                        .num_columns(2)
                        .spacing([40.0 * scale, 4.0 * scale])
                        .show(ui, |ui| {
                            ui.label(t!("config_editor.live_vocals_swap_concert"));
                            Gui::run_combo_menu(ui, self.id.with("concert"), &mut self.selected_concert, &concert_items, &mut self.search_term);
                            ui.end_row();

                            let active: &mut [i32; 6] = if self.selected_concert == 0 {
                                &mut self.config.live_vocals_swap
                            } else {
                                self.config.live_vocals_swap_presets.entry(self.selected_concert).or_insert([0; 6])
                            };
                            for i in 0..6 {
                                ui.label(t!("config_editor.live_vocals_swap_character_n", index = i + 1));
                                Gui::run_combo_menu(ui, egui::Id::new("vocals_swap").with(i), &mut active[i], &combo_items, &mut self.search_term);
                                ui.end_row();
                            }
                        });
                    });
                },
                |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if ui.button(t!("cancel")).clicked() {
                                open2 = false;
                            }
                            if ui.button(t!("save")).clicked() {
                                save_clicked = true;
                                open2 = false;
                            }
                        });
                    });
                }
            );
        });

        if self.selected_concert != concert_before {
            LVSW_LAST_CONCERT_ID.store(self.selected_concert, atomic::Ordering::Relaxed);
        }

        if save_clicked {
            self.config.live_vocals_swap_presets.retain(|_, v| v.iter().any(|&c| c != 0));
            save_and_reload_config(self.config.clone());
        }

        open &= open2;
        open
    }
}

struct ShortcutsEditWindow {
    id: egui::Id,
    config: hachimi::Config,
    pending_binds: Arc<Mutex<Vec<(ShortcutOption, i32)>>>
}

impl ShortcutsEditWindow {
    fn new() -> ShortcutsEditWindow {
        ShortcutsEditWindow {
            id: random_id(),
            config: (**Hachimi::instance().config.load()).clone(),
            pending_binds: Arc::new(Mutex::new(Vec::new()))
        }
    }

    fn key_label(key: i32) -> String {
        #[cfg(target_os = "android")]
        { crate::android::gui_impl::keymap::keycode_display_label(key) }
        #[cfg(target_os = "windows")]
        { crate::windows::utils::vk_to_display_label(key as u16) }
    }

    fn bind_shortcut(option: ShortcutOption, pending_binds: Arc<Mutex<Vec<(ShortcutOption, i32)>>>) {
        thread::spawn(move || {
            let Some(gui_mutex) = Gui::instance() else { return };
            let mut gui = gui_mutex.lock().unwrap();
            gui.show_window(Box::new(SetKeybindWindow::new(move |result| {
                let Some(raw) = result else { return };

                #[cfg(target_os = "windows")]
                let key = raw as i32;
                #[cfg(target_os = "android")]
                let key = raw;

                let hachimi = Hachimi::instance();
                let mut new_config = hachimi.config.load().as_ref().clone();
                update_shortcut(&mut new_config.shortcuts, option, key);
                save_and_reload_config(new_config);

                if let Ok(mut binds) = pending_binds.lock() {
                    binds.push((option, key));
                }
            })));
        });
    }
}

impl Window for ShortcutsEditWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);
        let mut open = true;
        let mut open2 = true;
        let mut save_clicked = false;

        {
            let mut binds = self.pending_binds.lock().unwrap();
            for (option, key) in binds.drain(..) {
                update_shortcut(&mut self.config.shortcuts, option, key);
            }
        }

        let viewport = ctx.viewport_rect();
        let frame = egui::Frame::window(&ctx.style()).total_margin().sum();
        let budget_w = ((viewport.width() - 24.0 * scale).max(96.0 * scale) - frame.x).max(96.0 * scale);
        let budget_h = ((viewport.height() - 24.0 * scale).max(96.0 * scale) - frame.y).max(96.0 * scale);
        let title = fit_window_title(ctx, t!("shortcuts.title").into(), budget_w, scale);

        let window = egui::Window::new(title)
            .id(self.id.with(get_scale_salt(ctx).to_bits()))
            .pivot(egui::Align2::CENTER_CENTER)
            .fixed_pos(viewport.max / 2.0)
            .min_width(96.0 * scale)
            .default_width(320.0 * scale)
            .max_width((340.0 * scale).min(budget_w))
            .max_height((430.0 * scale).min(budget_h))
            .collapsible(false)
            .resizable(false)
            .constrain(false);

        window
        .open(&mut open)
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom(self.id.with("shortcuts_footer"))
                .frame(egui::Frame::NONE)
                .show_inside(ui, |ui| {
                    ui.separator();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if ui.button(t!("cancel")).clicked() {
                            open2 = false;
                        }
                        if ui.button(t!("save")).clicked() {
                            save_clicked = true;
                            open2 = false;
                        }
                    });
                });

            egui::ScrollArea::vertical()
                .id_salt(self.id.with("shortcuts_scroll"))
                .show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::symmetric(8, 0))
                        .show(ui, |ui| {
                            for option in ShortcutOption::ALL {
                                if !option.is_available() { continue; }

                                let mut enabled = self.config.shortcuts.iter().any(|s| s.option == option);
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut enabled, "").changed() {
                                        if enabled {
                                            let key = Hachimi::instance().config.load().shortcuts.iter()
                                                .find(|s| s.option == option)
                                                .map(|s| s.key)
                                                .unwrap_or(0);
                                            update_shortcut(&mut self.config.shortcuts, option, key);
                                        } else {
                                            self.config.shortcuts.retain(|s| s.option != option);
                                        }
                                    }
                                    ui.label(option.label());
                                });

                                ui.horizontal_wrapped(|ui| {
                                    let key = self.config.shortcuts.iter()
                                        .find(|s| s.option == option)
                                        .map(|s| s.key)
                                        .unwrap_or(0);
                                    if key != 0 {
                                        ui.label(Self::key_label(key));
                                    } else {
                                        ui.label(t!("disabled"));
                                    }
                                    if ui.button(t!("bind_key")).clicked() {
                                        Self::bind_shortcut(option, self.pending_binds.clone());
                                    }
                                    if ui.button(t!("reset")).clicked() {
                                        if let Some(entry) = self.config.shortcuts.iter_mut().find(|s| s.option == option) {
                                            entry.key = 0;
                                        }
                                    }
                                });

                                ui.separator();
                            }
                        });
                });
        });

        if save_clicked {
            save_and_reload_config(std::mem::take(&mut self.config));
        }

        open &= open2;
        open
    }
}

struct FreeCameraSettingsWindow {
    id: egui::Id,
    config: hachimi::Config,
    last_synced_keybinds: free_camera::FreeCameraKeybinds,
    current_tab: FreeCameraSettingsTab,
    search_term: String,
    swipe_gesture: Option<SwipeGesture>,
    swipe_anim: Option<SwipeAnim<FreeCameraSettingsTab>>,
    swipe_body_rect: Option<egui::Rect>,
    swipe_scroll_area_id: Option<egui::Id>,
    swipe_scroll_state_id: Option<egui::Id>,
    swipe_locked_scroll_y: Option<f32>,
    swipe_prewarmed: u8,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum FreeCameraSettingsTab {
    General,
    Live,
    Race,
    Keybinds,
}

impl FreeCameraSettingsTab {
    fn display_list() -> [(FreeCameraSettingsTab, Cow<'static, str>); 4] {
        [
            (FreeCameraSettingsTab::General, t!("free_camera.section_general")),
            (FreeCameraSettingsTab::Live, t!("free_camera.section_live")),
            (FreeCameraSettingsTab::Race, t!("free_camera.section_race")),
            (FreeCameraSettingsTab::Keybinds, t!("free_camera.section_keybinds")),
        ]
    }

    fn next(self) -> FreeCameraSettingsTab {
        match self {
            FreeCameraSettingsTab::General => FreeCameraSettingsTab::Live,
            FreeCameraSettingsTab::Live => FreeCameraSettingsTab::Race,
            FreeCameraSettingsTab::Race => FreeCameraSettingsTab::Keybinds,
            FreeCameraSettingsTab::Keybinds => FreeCameraSettingsTab::General,
        }
    }

    fn prev(self) -> FreeCameraSettingsTab {
        match self {
            FreeCameraSettingsTab::General => FreeCameraSettingsTab::Keybinds,
            FreeCameraSettingsTab::Live => FreeCameraSettingsTab::General,
            FreeCameraSettingsTab::Race => FreeCameraSettingsTab::Live,
            FreeCameraSettingsTab::Keybinds => FreeCameraSettingsTab::Race,
        }
    }

    fn index(self) -> usize {
        match self {
            FreeCameraSettingsTab::General => 0,
            FreeCameraSettingsTab::Live => 1,
            FreeCameraSettingsTab::Race => 2,
            FreeCameraSettingsTab::Keybinds => 3,
        }
    }

    fn scroll_salt(self) -> &'static str {
        match self {
            FreeCameraSettingsTab::General => "free_camera_scroll_general",
            FreeCameraSettingsTab::Live => "free_camera_scroll_live",
            FreeCameraSettingsTab::Race => "free_camera_scroll_race",
            FreeCameraSettingsTab::Keybinds => "free_camera_scroll_keybinds",
        }
    }
}

impl FreeCameraSettingsWindow {
    fn new() -> FreeCameraSettingsWindow {
        FreeCameraSettingsWindow {
            id: random_id(),
            config: (**Hachimi::instance().config.load()).clone(),
            last_synced_keybinds: Hachimi::instance().config.load().free_camera.keybinds.clone(),
            current_tab: FreeCameraSettingsTab::General,
            search_term: String::new(),
            swipe_gesture: None,
            swipe_anim: None,
            swipe_body_rect: None,
            swipe_scroll_area_id: None,
            swipe_scroll_state_id: None,
            swipe_locked_scroll_y: None,
            swipe_prewarmed: 0,
        }
    }

    fn swipe_visual_offset(&self) -> f32 {
        if let Some(g) = self.swipe_gesture {
            if g.locked {
                return g.base_offset + swipe_fresh_offset(g.last_pos.x - g.origin.x);
            }
            return g.base_offset;
        }
        if let Some(anim) = self.swipe_anim {
            anim.offset
        } else {
            0.0
        }
    }

    fn begin_swipe_anim_from(&mut self, ctx: &egui::Context, to: f32, from: f32) {
        let width = self.swipe_body_rect.map_or(0.0, |r| r.width());
        let now = ctx.input(|i| i.time);
        self.swipe_anim = Some(SwipeAnim {
            offset: from,
            from,
            to,
            target: None,
            start_t: now,
            duration: swipe_anim_duration(from, to, width),
        });
    }

    fn swipe_commit_anim(&mut self, ctx: &egui::Context, raw_total: f32, from: f32) {
        let width = self.swipe_body_rect.map_or(0.0, |r| r.width());
        let target = if raw_total > 0.0 {
            self.current_tab.prev()
        } else {
            self.current_tab.next()
        };
        let to = width * raw_total.signum();
        let now = ctx.input(|i| i.time);
        self.swipe_anim = Some(SwipeAnim {
            offset: from,
            from,
            to,
            target: Some(target),
            start_t: now,
            duration: swipe_anim_duration(from, to, width),
        });
    }

    fn swipe_freeze_scroll(&self, ctx: &egui::Context) {
        if let (Some(id), Some(y)) = (self.swipe_scroll_state_id, self.swipe_locked_scroll_y) {
            if let Some(mut state) = egui::containers::scroll_area::State::load(ctx, id) {
                state.offset.y = y;
                state.store(ctx, id);
            }
        }
    }

    fn swipe_compensate_press_teleport(&self, ctx: &egui::Context) {
        let owner = ctx.interaction_snapshot(|i| i.dragged);
        if owner != self.swipe_scroll_area_id {
            return;
        }
        let dy = ctx.input(|i| i.pointer.delta().y);
        if dy != 0.0 {
            if let Some(id) = self.swipe_scroll_state_id {
                if let Some(mut state) = egui::containers::scroll_area::State::load(ctx, id) {
                    state.offset.y += dy;
                    state.store(ctx, id);
                }
            }
        }
    }

    fn swipe_reset_scroll_kinetic(&self, ctx: &egui::Context) {
        if let Some(id) = self.swipe_scroll_state_id {
            let offset = egui::containers::scroll_area::State::load(ctx, id)
                .map_or(egui::Vec2::ZERO, |s| s.offset);
            let mut clean = egui::containers::scroll_area::State::default();
            clean.offset = offset;
            clean.store(ctx, id);
        }
    }

    fn swipe_layer_id(&self, ctx: &egui::Context) -> egui::LayerId {
        egui::LayerId::new(egui::Order::Middle, self.id.with(get_scale_salt(ctx).to_bits()))
    }

    fn process_swipe(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if let Some(anim) = &mut self.swipe_anim {
            let t = if anim.duration > 0.0 {
                ((now - anim.start_t) as f32 / anim.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let eased = 1.0 - (1.0 - t) * (1.0 - t);
            anim.offset = anim.from + (anim.to - anim.from) * eased;
            if t >= 1.0 {
                if let Some(target) = anim.target {
                    self.current_tab = target;
                }
                self.swipe_anim = None;
            } else {
                ctx.request_repaint();
            }
        }

        let (pressed, released, down, origin, latest, velocity, has_pointer) = ctx.input(|i| (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.primary_down(),
            i.pointer.press_origin(),
            i.pointer.latest_pos(),
            i.pointer.velocity(),
            i.pointer.has_pointer(),
        ));

        if released || (!down && !has_pointer && self.swipe_gesture.is_some()) {
            if let Some(mut g) = self.swipe_gesture.take() {
                if !pressed {
                    if let Some(p) = latest {
                        g.last_pos = p;
                    }
                }
                if g.locked {
                    self.swipe_reset_scroll_kinetic(ctx);
                    let dx = g.last_pos.x - g.origin.x;
                    let raw_total = g.base_offset + dx;
                    let visual = g.base_offset + swipe_fresh_offset(dx);
                    let width = self.swipe_body_rect.map_or(0.0, |r| r.width());
                    let commit = raw_total.abs() >= (width * 0.3).max(CONFIG_EDITOR_SWIPE_SLOP * 2.0)
                        || velocity.x.abs() >= 800.0;
                    if commit && width > 0.0 {
                        self.swipe_commit_anim(ctx, raw_total, visual);
                    } else {
                        self.begin_swipe_anim_from(ctx, 0.0, visual);
                    }
                } else if g.base_offset != 0.0 {
                    self.begin_swipe_anim_from(ctx, 0.0, g.base_offset);
                }
            }
        }

        if pressed {
            self.swipe_compensate_press_teleport(ctx);
            if self.swipe_gesture.is_some() {
                let visual = self.swipe_visual_offset();
                self.swipe_gesture = None;
                if visual != 0.0 {
                    self.begin_swipe_anim_from(ctx, 0.0, visual);
                }
            } else {
                let in_body = self.swipe_body_rect.is_some_and(|r| latest.is_some_and(|p| r.contains(p)));
                let owns_layer = latest.is_some_and(|p| ctx.layer_id_at(p) == Some(self.swipe_layer_id(ctx)));
                if in_body && owns_layer {
                    let base = self.swipe_anim.map_or(0.0, |a| a.offset);
                    self.swipe_anim = None;
                    let pos = latest.unwrap_or_else(|| origin.unwrap_or(egui::Pos2::ZERO));
                    self.swipe_gesture = Some(SwipeGesture {
                        origin: pos,
                        last_pos: pos,
                        base_offset: base,
                        locked: false,
                        dead: false,
                    });
                }
            }
        }

        if let Some(g) = &mut self.swipe_gesture {
            if !g.dead {
                if latest.is_some() && (down || released) {
                    g.last_pos = latest.unwrap();
                }
                if !g.locked {
                    let dx = g.last_pos.x - g.origin.x;
                    let dy = g.last_pos.y - g.origin.y;
                    if dy.abs() >= CONFIG_EDITOR_SWIPE_SLOP && dy.abs() > dx.abs() {
                        g.dead = true;
                    } else if dx.abs() >= CONFIG_EDITOR_SWIPE_SLOP && dx.abs() > dy.abs() {
                        let owner = ctx.interaction_snapshot(|i| i.dragged);
                        let free = match owner {
                            None => true,
                            Some(o) => self.swipe_scroll_area_id == Some(o),
                        };
                        if free {
                            g.locked = true;
                            ctx.stop_dragging();
                            self.swipe_locked_scroll_y = self.swipe_scroll_state_id
                                .and_then(|id| egui::containers::scroll_area::State::load(ctx, id))
                                .map(|s| s.offset.y);
                        } else {
                            g.dead = true;
                        }
                    }
                }
                if g.locked {
                    self.swipe_freeze_scroll(ctx);
                }
            }
        }

        if let Some(g) = self.swipe_gesture {
            if g.dead {
                let visual = g.base_offset + swipe_fresh_offset(g.last_pos.x - g.origin.x);
                self.swipe_gesture = None;
                if visual != 0.0 {
                    self.begin_swipe_anim_from(ctx, 0.0, visual);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn editor_body(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut free_camera::FreeCameraConfig,
        scale: f32,
        column_spacing: f32,
        mode_choices: &[(FreeCameraMode, &str)],
        live_position_choices: &[(i32, &str)],
        live_part_choices: &[(i32, &str)],
    ) {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui.button("\u{f00d}").clicked() {
                    self.search_term.clear();
                }
                let _search_res = ui.add_sized(
                    [ui.available_width(), 24.0 * scale],
                    egui::TextEdit::singleline(&mut self.search_term).hint_text(t!("search_filter")),
                );
                #[cfg(target_os = "android")]
                handle_android_keyboard(&_search_res, &mut self.search_term);
            });
        });
        ui.add_space(4.0);

        if self.search_term.is_empty() {
            ui.horizontal(|ui| {
                let style = ui.style_mut();
                style.spacing.button_padding = egui::vec2(8.0, 5.0);
                style.spacing.item_spacing = egui::Vec2::ZERO;
                let widgets = &mut style.visuals.widgets;
                widgets.inactive.corner_radius = egui::CornerRadius::ZERO;
                widgets.hovered.corner_radius = egui::CornerRadius::ZERO;
                widgets.active.corner_radius = egui::CornerRadius::ZERO;

                let tabs = FreeCameraSettingsTab::display_list();
                let tab_w = ui.available_width() / tabs.len() as f32;
                for (tab, label) in tabs {
                    if ui.add_sized(
                        [tab_w, 24.0 * scale],
                        egui::Button::selectable(self.current_tab == tab, label),
                    ).clicked() {
                        self.current_tab = tab;
                        self.swipe_gesture = None;
                        self.swipe_anim = None;
                    }
                }
            });
        }

        ui.add_space(4.0);

        let offset = self.swipe_visual_offset();
        let swipe_scroll_lock = self.swipe_gesture.is_some_and(|g| g.locked) || self.swipe_anim.is_some();
        let mut body_rect_out = egui::Rect::NOTHING;
        let mut scroll_area_id_out: Option<egui::Id> = None;
        let mut scroll_state_id_out: Option<egui::Id> = None;
        ui.scope(|ui| {
            ui.set_width(ui.available_width());
            let body_rect = ui.max_rect();
            body_rect_out = body_rect;
            let width = body_rect.width();
            let clamped = offset.clamp(-width, width);
            let current_tab = self.current_tab;
            let cur_rect = egui::Rect::from_min_size(body_rect.min + egui::vec2(clamped, 0.0), body_rect.size());
            let restore_clip = ui.clip_rect();
            if clamped != 0.0 {
                ui.set_clip_rect(restore_clip.intersect(body_rect));
            }

            let mut cur_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id(self.id.with("swipe_page").with(current_tab.index() as u32))
                    .max_rect(cur_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            let out = egui::ScrollArea::vertical()
                .id_salt(current_tab.scroll_salt())
                .auto_shrink([false, false])
                .scroll_source(egui::containers::scroll_area::ScrollSource {
                    drag: !swipe_scroll_lock,
                    ..Default::default()
                })
                .show(&mut cur_ui, |ui| {
                    self.options_page(
                        ui,
                        cfg,
                        current_tab,
                        scale,
                        column_spacing,
                        mode_choices,
                        live_position_choices,
                        live_part_choices,
                    );
                });
            scroll_area_id_out = Some(out.id.with("area"));
            scroll_state_id_out = Some(out.id);
            drop(cur_ui);
            self.swipe_prewarmed |= 1 << current_tab.index();

            if clamped != 0.0 {
                let target_tab = if clamped > 0.0 {
                    current_tab.prev()
                } else {
                    current_tab.next()
                };
                let tgt_rect = egui::Rect::from_min_size(
                    body_rect.min + egui::vec2(clamped - clamped.signum() * width, 0.0),
                    body_rect.size(),
                );
                let mut tgt_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id(self.id.with("swipe_page").with(target_tab.index() as u32))
                        .max_rect(tgt_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt(target_tab.scroll_salt())
                    .auto_shrink([false, false])
                    .scroll_source(egui::containers::scroll_area::ScrollSource {
                        drag: !swipe_scroll_lock,
                        ..Default::default()
                    })
                    .show(&mut tgt_ui, |ui| {
                        self.options_page(
                            ui,
                            cfg,
                            target_tab,
                            scale,
                            column_spacing,
                            mode_choices,
                            live_position_choices,
                            live_part_choices,
                        );
                    });
                drop(tgt_ui);
                self.swipe_prewarmed |= 1 << target_tab.index();

                ui.set_clip_rect(restore_clip);
            }

            if self.swipe_prewarmed != 0b1111 && clamped == 0.0 && self.search_term.is_empty() {
                let prewarm_candidates = [
                    (current_tab.next(), width),
                    (current_tab.prev(), -width),
                    (current_tab.next().next(), width),
                ];
                if let Some((prewarm_tab, prewarm_x)) = prewarm_candidates
                    .into_iter()
                    .find(|(tab, _)| (self.swipe_prewarmed & (1 << tab.index())) == 0)
                {
                    let prewarm_rect = egui::Rect::from_min_size(
                        body_rect.min + egui::vec2(prewarm_x, 0.0),
                        body_rect.size(),
                    );
                    ui.set_clip_rect(restore_clip.intersect(body_rect));
                    let mut prewarm_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id(self.id.with("swipe_page").with(prewarm_tab.index() as u32))
                            .max_rect(prewarm_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    egui::ScrollArea::vertical()
                        .id_salt(prewarm_tab.scroll_salt())
                        .auto_shrink([false, false])
                        .scroll_source(egui::containers::scroll_area::ScrollSource {
                            drag: !swipe_scroll_lock,
                            ..Default::default()
                        })
                        .show(&mut prewarm_ui, |ui| {
                            self.options_page(
                                ui,
                                cfg,
                                prewarm_tab,
                                scale,
                                column_spacing,
                                mode_choices,
                                live_position_choices,
                                live_part_choices,
                            );
                        });
                    drop(prewarm_ui);
                    ui.set_clip_rect(restore_clip);
                    self.swipe_prewarmed |= 1 << prewarm_tab.index();
                }
            }
        });
        self.swipe_body_rect = Some(body_rect_out);
        self.swipe_scroll_area_id = scroll_area_id_out;
        self.swipe_scroll_state_id = scroll_state_id_out;
    }

    #[allow(clippy::too_many_arguments)]
    fn options_page(
        &self,
        ui: &mut egui::Ui,
        cfg: &mut free_camera::FreeCameraConfig,
        tab: FreeCameraSettingsTab,
        scale: f32,
        column_spacing: f32,
        mode_choices: &[(FreeCameraMode, &str)],
        live_position_choices: &[(i32, &str)],
        live_part_choices: &[(i32, &str)],
    ) {
        ui.set_width(ui.available_width());
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(8, 0))
            .show(ui, |ui| {
                let label_w = ui.available_width() * 0.47;
                let grid_id = self.id
                    .with("free_camera_settings_grid")
                    .with(tab.index() as u32)
                    .with(label_w.round() as i32);
                let avail = ui.available_width();
                let widget_col = (avail - label_w - column_spacing).max(60.0);
                ui.style_mut().spacing.slider_width = (widget_col - 64.0 * scale).max(60.0);
                egui::Grid::new(grid_id)
                    .striped(true)
                    .num_columns(2)
                    .spacing([column_spacing, 4.0 * scale])
                    .min_col_width(label_w)
                    .show(ui, |ui| {
                        self.run_options_grid(
                            cfg,
                            ui,
                            tab,
                            &self.search_term,
                            mode_choices,
                            live_position_choices,
                            live_part_choices,
                        );
                    });
            });
        #[cfg(target_os = "android")]
        {
            let padding = ime_scroll_padding(ui.ctx());
            if padding > 0.0 {
                ui.add_space(padding);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_options_grid(
        &self,
        cfg: &mut free_camera::FreeCameraConfig,
        ui: &mut egui::Ui,
        tab: FreeCameraSettingsTab,
        search: &str,
        mode_choices: &[(FreeCameraMode, &str)],
        live_position_choices: &[(i32, &str)],
        live_part_choices: &[(i32, &str)],
    ) {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let show_all = !search.is_empty();

        if show_all || tab == FreeCameraSettingsTab::General {
            if should_show_option(search, &t!("free_camera.remove_camera_effects")) {
                ui.label(t!("free_camera.remove_camera_effects"));
                ui.checkbox(&mut cfg.remove_camera_effects, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.show_overlay")) {
                ui.label(t!("free_camera.show_overlay"));
                ui.checkbox(&mut cfg.show_overlay, "");
                ui.end_row();
            }

            #[cfg(target_os = "android")]
            if should_show_option(search, &t!("free_camera.android_controls_button")) {
                ui.label(t!("free_camera.android_controls_button"));
                ui.checkbox(&mut cfg.android_touch_controls, "");
                ui.end_row();
            }

            #[cfg(target_os = "android")]
            if should_show_option(search, &t!("free_camera.touch_sensitivity")) {
                ui.label(t!("free_camera.touch_sensitivity"));
                ui.add(egui::Slider::new(&mut cfg.touch_sensitivity, 1.0..=100.0).step_by(0.5));
                ui.end_row();
            }

            #[cfg(target_os = "android")]
            {
                let avail = free_camera::android_sensor_availability();

                if should_show_option(search, &t!("free_camera.lookaround_mode")) {
                    use super::free_camera::FreeCameraLookaroundMode;

                    let has_any_sensor = avail.has_gyroscope || avail.has_accelerometer;
                    cfg.lookaround_mode = free_camera::effective_lookaround_mode(cfg.lookaround_mode);

                    let default_label = t!("default");
                    let gyro_label = avail.has_gyroscope.then(|| t!("gyroscope"));
                    let accel_label = avail.has_accelerometer.then(|| t!("accelerometer"));

                    let mut choices = [(FreeCameraLookaroundMode::Default, default_label.as_ref()); 3];
                    let mut len = 1usize;
                    if let Some(label) = gyro_label.as_deref() {
                        choices[len] = (FreeCameraLookaroundMode::Gyroscope, label);
                        len += 1;
                    }
                    if let Some(label) = accel_label.as_deref() {
                        choices[len] = (FreeCameraLookaroundMode::Accelerometer, label);
                        len += 1;
                    }

                    ui.label(t!("free_camera.lookaround_mode"));
                    ui.add_enabled_ui(has_any_sensor, |ui| {
                        Gui::run_combo(
                            ui,
                            "free_camera_lookaround_mode",
                            &mut cfg.lookaround_mode,
                            &choices[..len],
                        );
                    });
                    ui.end_row();
                }

                if avail.has_gyroscope {
                    if should_show_option(search, &t!("free_camera.gyro_sensitivity")) {
                        ui.label(t!("free_camera.gyro_sensitivity"));
                        ui.add(egui::Slider::new(&mut cfg.gyro_sensitivity, 1.0..=100.0).step_by(0.5));
                        ui.end_row();
                    }

                    if should_show_option(search, &t!("free_camera.gyro_deadzone")) {
                        ui.label(t!("free_camera.gyro_deadzone"));
                        ui.add(egui::Slider::new(&mut cfg.gyro_deadzone, 0.0..=0.5).step_by(0.005));
                        ui.end_row();
                    }
                }

                if avail.has_accelerometer {
                    if should_show_option(search, &t!("free_camera.accelero_sensitivity")) {
                        ui.label(t!("free_camera.accelero_sensitivity"));
                        ui.add(egui::Slider::new(&mut cfg.accelero_sensitivity, 1.0..=100.0).step_by(0.5));
                        ui.end_row();
                    }

                    if should_show_option(search, &t!("free_camera.accelero_deadzone")) {
                        ui.label(t!("free_camera.accelero_deadzone"));
                        ui.add(egui::Slider::new(&mut cfg.accelero_deadzone, 0.0..=0.5).step_by(0.005));
                        ui.end_row();
                    }
                }
            }

            if should_show_option(search, &t!("free_camera.selfie_use_head_transform")) {
                ui.label(t!("free_camera.selfie_use_head_transform"));
                ui.checkbox(&mut cfg.selfie_use_head_transform, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.mode")) {
                ui.label(t!("free_camera.mode"));
                Gui::run_combo(ui, "free_camera_mode", &mut cfg.mode, mode_choices);
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.look_step")) {
                ui.label(t!("free_camera.look_step"));
                ui.add(egui::Slider::new(&mut cfg.look_step, 0.05..=10.0).step_by(0.05));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.mouse_speed")) {
                ui.label(t!("free_camera.mouse_speed"));
                ui.add(egui::Slider::new(&mut cfg.mouse_speed, 1.0..=100.0).step_by(0.5));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.gamepad_deadzone")) {
                ui.label(t!("free_camera.gamepad_deadzone"));
                ui.add(egui::Slider::new(&mut cfg.gamepad_deadzone, 0.0..=0.8).step_by(0.01));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.gamepad_move_speed")) {
                ui.label(t!("free_camera.gamepad_move_speed"));
                ui.add(egui::Slider::new(&mut cfg.gamepad_move_speed, 0.1..=10.0).step_by(0.05));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.gamepad_look_speed")) {
                ui.label(t!("free_camera.gamepad_look_speed"));
                ui.add(egui::Slider::new(&mut cfg.gamepad_look_speed, 0.1..=10.0).step_by(0.05));
                ui.end_row();
            }
        }

        if show_all || tab == FreeCameraSettingsTab::Live {
            if should_show_option(search, &t!("free_camera.live_remove_screen_effects")) {
                ui.label(t!("free_camera.live_remove_screen_effects"));
                ui.checkbox(&mut cfg.live_remove_screen_effects, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_disable_character_teleport")) {
                ui.label(t!("free_camera.live_disable_character_teleport"));
                ui.checkbox(&mut cfg.live_disable_character_teleport, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_force_all_characters_visible")) {
                ui.label(t!("free_camera.live_force_all_characters_visible"));
                ui.checkbox(&mut cfg.live_force_all_characters_visible, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_move_step")) {
                ui.label(t!("free_camera.live_move_step"));
                ui.add(egui::Slider::new(&mut cfg.live_move_step, 0.001..=5.0).step_by(0.005));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_fov")) {
                ui.label(t!("free_camera.live_fov"));
                ui.add(egui::Slider::new(&mut cfg.live_fov, 1.0..=120.0).step_by(0.5));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_target_position")) {
                ui.label(t!("free_camera.live_target_position"));
                Gui::run_combo(ui, "free_camera_live_target_position", &mut cfg.live_target_position_index, live_position_choices);
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_target_part")) {
                ui.label(t!("free_camera.live_target_part"));
                Gui::run_combo(ui, "free_camera_live_target_part", &mut cfg.live_target_part_index, live_part_choices);
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_selfie_horizontal_stabilization")) {
                ui.label(t!("free_camera.live_selfie_horizontal_stabilization"));
                ui.add(egui::Slider::new(&mut cfg.live_selfie_horizontal_stabilization, 0.0..=5.0).step_by(0.01));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_selfie_vertical_stabilization")) {
                ui.label(t!("free_camera.live_selfie_vertical_stabilization"));
                ui.add(egui::Slider::new(&mut cfg.live_selfie_vertical_stabilization, 0.0..=5.0).step_by(0.01));
                ui.end_row();
            }

            let live_follow_label = t!("free_camera.live_follow_offset");
            if should_show_option(search, &live_follow_label) {
                let (x_range, x_step) = if cfg.selfie_use_head_transform {
                    (-10.0..=10.0, 0.05)
                } else {
                    (-180.0..=180.0, 0.5)
                };
                Self::vec3_rows(
                    ui,
                    live_follow_label,
                    &mut cfg.live_follow_offset,
                    x_range,
                    x_step,
                    -10.0..=10.0,
                    0.05,
                    -20.0..=20.0,
                    0.05,
                );
            }

            let live_lookat_label = t!("free_camera.live_follow_lookat_offset");
            if should_show_option(search, &live_lookat_label) {
                Self::vec3_rows(
                    ui,
                    live_lookat_label,
                    &mut cfg.live_follow_lookat_offset,
                    -5.0..=5.0,
                    0.05,
                    -5.0..=5.0,
                    0.05,
                    -5.0..=5.0,
                    0.05,
                );
            }

            if should_show_option(search, &t!("free_camera.live_follow_smooth")) {
                ui.label(t!("free_camera.live_follow_smooth"));
                ui.checkbox(&mut cfg.live_follow_smooth, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_follow_smooth_pos_step")) {
                ui.label(t!("free_camera.live_follow_smooth_pos_step"));
                ui.add(egui::Slider::new(&mut cfg.live_follow_smooth_pos_step, 0.02..=1.0).step_by(0.01));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.live_follow_smooth_lookat_step")) {
                ui.label(t!("free_camera.live_follow_smooth_lookat_step"));
                ui.add(egui::Slider::new(&mut cfg.live_follow_smooth_lookat_step, 0.02..=1.0).step_by(0.01));
                ui.end_row();
            }

            let live_fp_label = t!("free_camera.live_first_person_offset");
            if should_show_option(search, &live_fp_label) {
                Self::vec3_rows(
                    ui,
                    live_fp_label,
                    &mut cfg.live_first_person_offset,
                    -1.0..=1.0,
                    0.005,
                    -1.0..=1.0,
                    0.005,
                    -1.0..=1.0,
                    0.005,
                );
            }
        }

        if show_all || tab == FreeCameraSettingsTab::Race {
            if should_show_option(search, &t!("free_camera.reset_on_race_end")) {
                ui.label(t!("free_camera.reset_on_race_end"));
                ui.checkbox(&mut cfg.reset_on_race_end, "");
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.race_move_step")) {
                ui.label(t!("free_camera.race_move_step"));
                ui.add(egui::Slider::new(&mut cfg.race_move_step, 0.001..=5.0).step_by(0.005));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.race_fov")) {
                ui.label(t!("free_camera.race_fov"));
                ui.add(egui::Slider::new(&mut cfg.race_fov, 1.0..=120.0).step_by(0.5));
                ui.end_row();
            }

            if should_show_option(search, &t!("free_camera.race_target_index")) {
                ui.label(t!("free_camera.race_target_index"));
                ui.add(egui::Slider::new(&mut cfg.race_target_index, -1..=17).step_by(1.0));
                ui.end_row();
            }

            let race_follow_label = t!("free_camera.race_follow_offset");
            if should_show_option(search, &race_follow_label) {
                Self::vec3_rows(
                    ui,
                    race_follow_label,
                    &mut cfg.race_follow_offset,
                    -20.0..=20.0,
                    0.1,
                    -10.0..=20.0,
                    0.1,
                    -30.0..=30.0,
                    0.1,
                );
            }

            if should_show_option(search, &t!("free_camera.race_follow_distance")) {
                ui.label(t!("free_camera.race_follow_distance"));
                ui.add(egui::Slider::new(&mut cfg.race_follow_distance, -20.0..=20.0).step_by(0.1));
                ui.end_row();
            }

            let race_lookat_label = t!("free_camera.race_first_person_lookat_offset");
            if should_show_option(search, &race_lookat_label) {
                Self::vec3_rows(
                    ui,
                    race_lookat_label,
                    &mut cfg.race_first_person_lookat_offset,
                    -10.0..=10.0,
                    0.05,
                    -10.0..=10.0,
                    0.05,
                    -10.0..=10.0,
                    0.05,
                );
            }
        }

        if show_all || tab == FreeCameraSettingsTab::Keybinds {
            macro_rules! keybind_row {
                ($field:ident, $key:literal) => {{
                    let label = t!($key);
                    if should_show_option(search, &label) {
                        let setter: fn(&mut free_camera::FreeCameraKeybinds, RawKeybind) =
                            |keybinds, raw| keybinds.$field = raw;
                        let default_key = free_camera::FreeCameraKeybinds::default().$field;
                        Self::keybind_row(
                            ui,
                            label,
                            cfg.keybinds.$field,
                            &mut cfg.keybinds,
                            setter,
                            default_key,
                        );
                    }
                }};
            }

            keybind_row!(move_forward, "free_camera.key_move_forward");
            keybind_row!(move_back, "free_camera.key_move_back");
            keybind_row!(move_left, "free_camera.key_move_left");
            keybind_row!(move_right, "free_camera.key_move_right");
            keybind_row!(move_down, "free_camera.key_move_down");
            keybind_row!(move_up, "free_camera.key_move_up");
            keybind_row!(look_up, "free_camera.key_look_up");
            keybind_row!(look_down, "free_camera.key_look_down");
            keybind_row!(look_left, "free_camera.key_look_left");
            keybind_row!(look_right, "free_camera.key_look_right");
            keybind_row!(fov_increase, "free_camera.key_fov_increase");
            keybind_row!(fov_decrease, "free_camera.key_fov_decrease");
            keybind_row!(follow_offset_up, "free_camera.key_follow_offset_up");
            keybind_row!(follow_offset_down, "free_camera.key_follow_offset_down");
            keybind_row!(follow_offset_left, "free_camera.key_follow_offset_left");
            keybind_row!(follow_offset_right, "free_camera.key_follow_offset_right");
            keybind_row!(target_previous, "free_camera.key_target_previous");
            keybind_row!(target_next, "free_camera.key_target_next");
            keybind_row!(part_previous, "free_camera.key_part_previous");
            keybind_row!(part_next, "free_camera.key_part_next");
            keybind_row!(reset, "free_camera.key_reset");
            keybind_row!(cycle_mode, "free_camera.key_cycle_mode");
            keybind_row!(reverse, "free_camera.key_reverse");
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn vec3_rows(
        ui: &mut egui::Ui,
        label: Cow<'static, str>,
        vec: &mut free_camera::Vec3Config,
        x_range: RangeInclusive<f32>,
        x_step: f64,
        y_range: RangeInclusive<f32>,
        y_step: f64,
        z_range: RangeInclusive<f32>,
        z_step: f64,
    ) {
        ui.label(label);
        ui.add(egui::Slider::new(&mut vec.x, x_range).step_by(x_step).prefix("X: "));
        ui.end_row();

        ui.label("");
        ui.add(egui::Slider::new(&mut vec.y, y_range).step_by(y_step).prefix("Y: "));
        ui.end_row();

        ui.label("");
        ui.add(egui::Slider::new(&mut vec.z, z_range).step_by(z_step).prefix("Z: "));
        ui.end_row();
    }

    fn keybind_row(
        ui: &mut egui::Ui,
        label: Cow<'static, str>,
        key: RawKeybind,
        keybinds: &mut free_camera::FreeCameraKeybinds,
        setter: fn(&mut free_camera::FreeCameraKeybinds, RawKeybind),
        default_key: RawKeybind,
    ) {
        ui.label(label);
        ui.horizontal(|ui| {
            #[cfg(target_os = "android")]
            ui.label(crate::android::gui_impl::keymap::keycode_display_label(key));
            #[cfg(target_os = "windows")]
            ui.label(crate::windows::utils::vk_to_display_label(key));
            if ui.button(t!("bind_key")).clicked() {
                Self::open_keybind_window(setter);
            }
        });
        ui.end_row();

        ui.label("");
        if ui.button(t!("reset")).clicked() {
            setter(keybinds, default_key);
        }
        ui.end_row();
    }

    fn open_keybind_window(setter: fn(&mut free_camera::FreeCameraKeybinds, RawKeybind)) {
        thread::spawn(move || {
            let Some(gui_mutex) = Gui::instance() else { return };
            let mut gui = gui_mutex.lock().unwrap_or_else(|e| e.into_inner());
            gui.show_window(Box::new(SetKeybindWindow::new(move |result| {
                let Some(raw) = result else { return };

                let hachimi = Hachimi::instance();
                let mut new_config = hachimi.config.load().as_ref().clone();
                setter(&mut new_config.free_camera.keybinds, raw);
                save_and_reload_config(new_config);
            })));
        });
    }
}

impl Window for FreeCameraSettingsWindow {
    fn shortcut_window_option(&self) -> Option<ShortcutOption> {
        Some(ShortcutOption::FreeCamera)
    }

    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);
        let mut open = true;
        let mut open2 = true;
        let mut save_clicked = false;
        let mut reset_clicked = false;

        let global_keybinds = Hachimi::instance().config.load().free_camera.keybinds.clone();
        if global_keybinds != self.last_synced_keybinds {
            self.config.free_camera.keybinds = global_keybinds.clone();
            self.last_synced_keybinds = global_keybinds;
        }
        let classic = Hachimi::instance().config.load().old_config_editor;

        if classic || !self.search_term.is_empty() {
            self.swipe_gesture = None;
            self.swipe_anim = None;
        } else {
            self.process_swipe(ctx);
        }

        let mode_free = t!("free_camera.mode_free");
        let mode_first_person = t!("free_camera.mode_first_person");
        let mode_selfie_stick = t!("free_camera.mode_selfie_stick");
        let mode_choices = [
            (FreeCameraMode::Free, mode_free.as_ref()),
            (FreeCameraMode::FirstPerson, mode_first_person.as_ref()),
            (FreeCameraMode::SelfieStick, mode_selfie_stick.as_ref()),
        ];
        let live_position_choices: Vec<(i32, &str)> = free_camera::LIVE_POSITION_CHOICES
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (i as i32, *name))
            .collect();
        let live_part_choices: Vec<(i32, &str)> = free_camera::LIVE_PART_CHOICES
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (i as i32, *name))
            .collect();

        let mut free_camera_cfg = std::mem::take(&mut self.config.free_camera);

        if classic {
            new_window(ctx, self.id, t!("free_camera.settings_title"))
            .max_height(270.0 * scale + {
                #[cfg(target_os = "android")]
                { ime_scroll_padding(ctx) }
                #[cfg(target_os = "windows")]
                { 0.0 }
                #[cfg(not(any(target_os = "android", target_os = "windows")))]
                { 0.0 }
            })
            .open(&mut open)
            .show(ctx, |ui| {
                simple_window_layout(ui, self.id,
                    |ui| {
                        ui.horizontal(|ui| {
                            let _search_res = ui.add_sized(
                                [ui.available_width() - 30.0 * scale, 24.0 * scale],
                                egui::TextEdit::singleline(&mut self.search_term).hint_text(t!("search_filter")),
                            );
                            #[cfg(target_os = "android")]
                            handle_android_keyboard(&_search_res, &mut self.search_term);

                            if ui.button("\u{f00d}").clicked() {
                                self.search_term.clear();
                            }
                        });
                        ui.add_space(4.0);

                        if self.search_term.is_empty() {
                            tab_bar(ui, "tabs_scroll", |ui| {
                                for (tab, label) in FreeCameraSettingsTab::display_list() {
                                    if ui.selectable_label(self.current_tab == tab, label.as_ref()).clicked() {
                                        self.current_tab = tab;
                                    }
                                }
                            });
                        }

                        ui.add_space(4.0);

                        ui.scope(|ui| {
                            ui.set_width(ui.available_width());
                            egui::ScrollArea::vertical()
                                .id_salt("body_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    egui::Frame::NONE
                                        .inner_margin(egui::Margin::symmetric(8, 0))
                                        .show(ui, |ui| {
                                            egui::Grid::new(self.id.with("free_camera_settings_grid"))
                                                .striped(true)
                                                .num_columns(2)
                                                .min_col_width(95.0 * scale)
                                                .spacing([40.0 * scale, 4.0 * scale])
                                                .show(ui, |ui| {
                                                    self.run_options_grid(
                                                        &mut free_camera_cfg,
                                                        ui,
                                                        self.current_tab,
                                                        &self.search_term,
                                                        &mode_choices,
                                                        &live_position_choices,
                                                        &live_part_choices,
                                                    );
                                                });
                                        });
                                    #[cfg(target_os = "android")]
                                    {
                                        let padding = ime_scroll_padding(ui.ctx());
                                        if padding > 0.0 {
                                            ui.add_space(padding);
                                        }
                                    }
                                });
                        });
                    },
                    |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                            if ui.button(t!("config_editor.restore_defaults")).clicked() {
                                reset_clicked = true;
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                if ui.button(t!("cancel")).clicked() {
                                    open2 = false;
                                }
                                if ui.button(t!("save")).clicked() {
                                    save_clicked = true;
                                    open2 = false;
                                }
                            });
                        });
                    },
                );
            });
        } else {
            let screen = ctx.viewport_rect();
            let portrait = ConfigEditor::is_portrait(screen);
            let window_rect = if portrait {
                ConfigEditor::window_rect(screen, scale)
            } else {
                ConfigEditor::dialog_rect(screen, scale)
            };
            let content_rect = ConfigEditor::content_rect(ctx, window_rect);
            let column_spacing = if portrait { 16.0 * scale } else { 40.0 * scale };

            new_window(ctx, self.id, t!("free_camera.settings_title"))
            .title_bar(false)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_rect(content_rect)
            .constrain_to(window_rect)
            .fade_in(false)
            .open(&mut open)
            .show(ctx, |ui| {
                let builder = egui::UiBuilder::new()
                    .id(self.id)
                    .layout(egui::Layout::top_down(egui::Align::Center).with_cross_justify(true));

                ui.scope_builder(builder, |ui| {
                    egui::TopBottomPanel::bottom(self.id.with("free_camera_settings_footer"))
                        .frame(egui::Frame::NONE)
                        .show_inside(ui, |ui| {
                            ui.separator();
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
                                if ui.button(t!("config_editor.restore_defaults")).clicked() {
                                    reset_clicked = true;
                                }

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                    if ui.button(t!("cancel")).clicked() {
                                        open2 = false;
                                    }
                                    if ui.button(t!("save")).clicked() {
                                        save_clicked = true;
                                        open2 = false;
                                    }
                                });
                            });
                        });

                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        ui.horizontal(|ui| {
                            ui.heading(t!("free_camera.settings_title"));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let bar_rect = ui.max_rect();
                                let button_size = egui::Vec2::splat(ui.spacing().icon_width);
                                let center = egui::Align2::RIGHT_CENTER
                                    .align_size_within_rect(button_size, bar_rect)
                                    .center();
                                let button_rect = egui::Rect::from_center_size(center, button_size)
                                    .round_to_pixels(ui.pixels_per_point());
                                let close_id = ui.id().with("window_close_button");
                                let response = ui.interact(button_rect, close_id, egui::Sense::click());
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        ui.is_enabled(),
                                        "Close window",
                                    )
                                });
                                ui.expand_to_include_rect(response.rect);
                                let visuals = ui.style().interact(&response);
                                let rect = button_rect.shrink(2.0).expand(visuals.expansion);
                                let stroke = visuals.fg_stroke;
                                ui.painter().line_segment([rect.left_top(), rect.right_bottom()], stroke);
                                ui.painter().line_segment([rect.right_top(), rect.left_bottom()], stroke);
                                if response.clicked() {
                                    open2 = false;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        self.editor_body(
                            ui,
                            &mut free_camera_cfg,
                            scale,
                            column_spacing,
                            &mode_choices,
                            &live_position_choices,
                            &live_part_choices,
                        );
                    });
                });
            });
        }

        self.config.free_camera = free_camera_cfg;

        if reset_clicked {
            self.config.free_camera = free_camera::FreeCameraConfig::default();
        }

        if save_clicked {
            save_and_reload_config(self.config.clone());
        }

        open &= open2;
        open
    }
}

struct ThemeEditorWindow {
    id: egui::Id,
    config: hachimi::Config,
    old_config: hachimi::Config
}

impl ThemeEditorWindow {
    fn new() -> ThemeEditorWindow {
        let current_cfg = (**Hachimi::instance().config.load()).clone();
        ThemeEditorWindow {
            id: random_id(),
            config: current_cfg.clone(),
            old_config: current_cfg
        }
    }
}

pub fn progress_bar(ui: &mut egui::Ui, progress: f32, width: f32) {
    ui.add(
        egui::ProgressBar::new(progress)
        .desired_height(4.0 * get_scale(ui.ctx()))
        .desired_width(width)
    );
}

pub fn tab_bar(ui: &mut egui::Ui, id: &str, contents: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::horizontal()
    .id_salt(id)
    .show(ui, |ui| {
        ui.horizontal(|ui| {
            let style = ui.style_mut();
            style.spacing.button_padding = egui::vec2(8.0, 5.0);
            style.spacing.item_spacing = egui::Vec2::ZERO;
            let widgets = &mut style.visuals.widgets;
            widgets.inactive.corner_radius = egui::CornerRadius::ZERO;
            widgets.hovered.corner_radius = egui::CornerRadius::ZERO;
            widgets.active.corner_radius = egui::CornerRadius::ZERO;

            contents(ui);
        });
    });
}

pub fn theme_color_row(ui: &mut egui::Ui, label: &str, color: &mut egui::Color32) -> bool {
    let mut changed = false;

    ui.columns(2, |cols| {
        cols[0].with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(label);
        });

        cols[1].with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.color_edit_button_srgba(color).changed() {
                changed = true;
            }
        });
    });
    ui.end_row();

    changed
}

impl Window for ThemeEditorWindow {
    fn shortcut_window_option(&self) -> Option<ShortcutOption> {
        Some(ShortcutOption::ThemeEditor)
    }

    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);
        let mut open = true;
        let mut open2 = true;
        let mut theme_changed = false;
        let mut cancel_clicked = false;
        let mut save_clicked = false;
        let mut reset_clicked = false;

        new_window(ctx, self.id, t!("theme_editor.title"))
        .open(&mut open)
        .show(ctx, |ui| {
            simple_window_layout(ui, self.id,
                |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

                    egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 0))
                    .show(ui, |ui| {
                        egui::Grid::new(self.id.with("theme_editor_grid"))
                        .striped(true)
                        .num_columns(2)
                        .spacing([40.0 * scale, 4.0 * scale])
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                theme_changed |= theme_color_row(ui, &t!("theme_editor.ui_accent_color"), &mut self.config.ui_accent_color);
                                theme_changed |= theme_color_row(ui, &t!("theme_editor.ui_window_fill"), &mut self.config.ui_window_fill);
                                theme_changed |= theme_color_row(ui, &t!("theme_editor.ui_panel_fill"), &mut self.config.ui_panel_fill);
                                theme_changed |= theme_color_row(ui, &t!("theme_editor.ui_extreme_bg_color"), &mut self.config.ui_extreme_bg_color);
                                theme_changed |= theme_color_row(ui, &t!("theme_editor.ui_text_color"), &mut self.config.ui_text_color);

                                ui.horizontal(|ui| {
                                    ui.label(t!("theme_editor.ui_window_rounding"));
                                    if ui.add(egui::Slider::new(&mut self.config.ui_window_rounding, 0.0..=20.0)).changed() {
                                        theme_changed = true;
                                    }
                                });
                            });
                        });
                    });
                },
                |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        if ui.button(t!("config_editor.restore_defaults")).clicked() {
                            reset_clicked = true;
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if ui.button(t!("cancel")).clicked() {
                                cancel_clicked = true;
                                open2 = false;
                            }
                            if ui.button(t!("save")).clicked() {
                                save_clicked = true;
                                open2 = false;
                            }
                        });
                    });
                }
            );
        });

        if theme_changed {
            enqueue_theme_preview(self.config.clone());
        }

        if cancel_clicked {
            enqueue_theme_preview(self.old_config.clone());
            open2 = false;
        }

        if save_clicked {
            enqueue_theme_preview(self.config.clone());
            save_and_reload_config(self.config.clone());
        }

        if reset_clicked {
            let mut config = self.config.clone();
            config.ui_accent_color = hachimi::Config::default_ui_accent();
            config.ui_window_fill = hachimi::Config::default_window_fill();
            config.ui_panel_fill = hachimi::Config::default_panel_fill();
            config.ui_extreme_bg_color = hachimi::Config::default_extreme_bg();
            config.ui_text_color = hachimi::Config::default_text_color();
            config.ui_window_rounding = hachimi::Config::default_window_rounding();

            self.config = config.clone();
            enqueue_theme_preview(self.config.clone());
        }

        open &= open2;
        open
    }
}

#[derive(PartialEq)]
enum KeybindCapState {
    Waiting,
    Captured { raw: RawKeybind, display: String }
}

pub struct SetKeybindWindow {
    id: egui::Id,
    state: KeybindCapState,
    callback: Option<Box<dyn FnOnce(Option<RawKeybind>) + Send + Sync>>
}

impl SetKeybindWindow {
    pub fn new(
        callback: impl FnOnce(Option<RawKeybind>) + Send + Sync + 'static
    ) -> Self {
        start_keybind_capture();
        Self {
            id: random_id(),
            state: KeybindCapState::Waiting,
            callback: Some(Box::new(callback)),
        }
    }

    fn finish(&mut self, result: Option<RawKeybind>) -> bool {
        if let Some(cb) = self.callback.take() {
            cb(result);
        }
        false
    }
}

impl Window for SetKeybindWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        if self.state == KeybindCapState::Waiting {
            if let Some((raw, display)) = take_keybind_capture() {
                self.state = KeybindCapState::Captured { raw, display };
            }
        }

        let mut confirm_raw: Option<RawKeybind> = None;
        let mut cancelled = false;
        let mut rebind = false;
        let mut open = true;

        new_window(ctx, self.id, t!("set_keybind.title"))
            .open(&mut open)
            .show(ctx, |ui| {
                egui::TopBottomPanel::bottom(self.id.with("buttons"))
                    .show_separator_line(true)
                    .show_inside(ui, |ui| {
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Min),
                            |ui| {
                                if ui.button(t!("cancel")).clicked() {
                                    cancelled = true;
                                }
                                if let KeybindCapState::Captured { raw, .. } = &self.state {
                                    let raw_copy = *raw;
                                    if ui.button(t!("save")).clicked() {
                                        confirm_raw = Some(raw_copy);
                                    }
                                    if ui.button(t!("retry")).clicked() {
                                        rebind = true;
                                    }
                                }
                            },
                        );
                    });

                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show_inside(ui, |ui| {
                        ui.centered_and_justified(|ui| match &self.state {
                            KeybindCapState::Waiting => {
                                ui.label(t!("set_keybind.press_any_key"));
                            }
                            KeybindCapState::Captured { display, .. } => {
                                ui.label(t!(
                                    "set_keybind.bound_key",
                                    key = display.as_str()
                                ));
                            }
                        });
                    });
            });

        if rebind {
            start_keybind_capture();
            self.state = KeybindCapState::Waiting;
        }

        if !open || cancelled {
            return self.finish(None);
        }

        if let Some(raw) = confirm_raw {
            return self.finish(Some(raw));
        }

        true
    }
}

enum ConfirmAction {
    Remove { index: usize },
    ConfirmEdit { index: usize, value: String },
}

static EXCLUDES_PATHS_CACHE: Lazy<Mutex<Option<(String, Vec<String>)>>> =
    Lazy::new(|| Mutex::new(None));

struct ExcludesEditorWindow {
    id: egui::Id,
    excludes: Vec<String>,
    search_term: String,
    edit_index: Option<usize>,
    edit_value: String,
    available_paths: Vec<String>,
    paths_result: Arc<Mutex<Option<Vec<String>>>>,
    add_selected: usize,
    add_search_term: String,
    confirm_action: Option<ConfirmAction>,
}

impl ExcludesEditorWindow {
    fn new() -> ExcludesEditorWindow {
        let excludes = Self::load_excludes();

        let (available_paths, paths_result) = match Hachimi::instance().get_active_tl_dir() {
            None => (Vec::new(), Arc::new(Mutex::new(None))),
            Some(ld_dir) => {
                let key = ld_dir.to_string_lossy().to_string();
                let cache = EXCLUDES_PATHS_CACHE.lock().unwrap();

                if let Some((cached_key, cached_paths)) = cache.as_ref() {
                    if cached_key == &key {
                        (cached_paths.clone(), Arc::new(Mutex::new(None)))
                    } else {
                        drop(cache);

                        let paths_result = Arc::new(Mutex::new(None));
                        let paths_result_clone = paths_result.clone();
                        let key_clone = key.clone();

                        std::thread::spawn(move || {
                            let paths = Self::get_available_paths();
                            *paths_result_clone.lock().unwrap() = Some(paths.clone());
                            let mut cache = EXCLUDES_PATHS_CACHE.lock().unwrap();
                            *cache = Some((key_clone, paths));
                        });
                        (Vec::new(), paths_result)
                    }
                } else {
                    drop(cache);

                    let paths_result = Arc::new(Mutex::new(None));
                    let paths_result_clone = paths_result.clone();
                    let key_clone = key.clone();

                    std::thread::spawn(move || {
                        let paths = Self::get_available_paths();
                        *paths_result_clone.lock().unwrap() = Some(paths.clone());
                        let mut cache = EXCLUDES_PATHS_CACHE.lock().unwrap();
                        *cache = Some((key_clone, paths));
                    });
                    (Vec::new(), paths_result)
                }
            }
        };

        ExcludesEditorWindow {
            id: random_id(),
            excludes,
            search_term: String::new(),
            edit_index: None,
            edit_value: String::new(),
            available_paths,
            paths_result,
            add_selected: 0,
            add_search_term: String::new(),
            confirm_action: None,
        }
    }

    fn load_excludes() -> Vec<String> {
        let excludes_path = Hachimi::instance().get_data_path(tl_repo::REPO_EXCLUDES_FILENAME);
        if excludes_path.exists() {
            std::fs::read_to_string(&excludes_path)
                .unwrap_or_default()
                .lines()
                .map(|l| l.trim().replace("\\", "/"))
                .filter(|l| !l.is_empty())
                .collect()
        } else {
            Vec::new()
        }
    }

    fn save_excludes(excludes: &[String]) -> Result<(), String> {
        let excludes_path = Hachimi::instance().get_data_path(tl_repo::REPO_EXCLUDES_FILENAME);
        let content = excludes.join("\n");
        std::fs::write(&excludes_path, content).map_err(|e| e.to_string())
    }

    fn get_available_paths() -> Vec<String> {
        let Some(ld_dir) = Hachimi::instance().get_active_tl_dir() else {
            return Vec::new();
        };

        if !ld_dir.is_dir() {
            return Vec::new();
        }

        let mut paths: Vec<String> = Vec::new();
        Self::collect_relative_paths(&ld_dir, &ld_dir, &mut paths);
        paths.sort();
        paths
    }

    fn collect_relative_paths(root: &std::path::Path, current: &std::path::Path, paths: &mut Vec<String>) {
        if let Ok(entries) = std::fs::read_dir(current) {
            for entry in entries.flatten() {
                let path = entry.path();
                // skip hidden files/directories starting with '.'
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                if let Ok(rel) = path.strip_prefix(root) {
                    let rel_str = rel.to_string_lossy().replace("\\", "/");
                    if path.is_dir() {
                        // include folder paths with trailing slash to distinguish
                        paths.push(format!("{}/", rel_str));
                        Self::collect_relative_paths(root, &path, paths);
                    } else {
                        paths.push(rel_str);
                    }
                }
            }
        }
    }

    fn get_non_excluded_paths(&self) -> Vec<(usize, String)> {
        self.available_paths
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                let clean = p.trim_end_matches('/');
                !self.excludes.iter().any(|e| e == clean || e == *p)
            })
            .map(|(i, p)| (i, p.clone()))
            .collect()
    }
}

impl Window for ExcludesEditorWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        if let Ok(mut lock) = self.paths_result.try_lock() {
            if let Some(p) = lock.take() {
                self.available_paths = p;
            }
        }

        let scale = get_scale(ctx);
        let mut open = true;
        let mut open2 = true;
        let mut save_clicked = false;

        new_window(ctx, self.id, t!("excludes_editor.title"))
        .open(&mut open)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let _search_res = ui.add_sized(
                    [ui.available_width() - 30.0 * scale, 24.0 * scale],
                    egui::TextEdit::singleline(&mut self.search_term).hint_text(t!("search_filter"))
                );
                #[cfg(target_os = "android")]
                handle_android_keyboard(&_search_res, &mut self.search_term);

                if ui.button("\u{f00d}").clicked() {
                    self.search_term.clear();
                }
            });

            ui.separator();

            if self.available_paths.is_empty() && {
                let guard = self.paths_result.try_lock();
                guard.map_or(true, |l| l.is_none())
            } {
                ui.label(t!("loading_label"));
            } else {
                let non_excluded = self.get_non_excluded_paths();
                if !non_excluded.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(t!("add"));

                        let combo_items: Vec<(usize, &str)> = non_excluded
                            .iter()
                            .enumerate()
                            .map(|(i, (_, label))| (i, label.as_str()))
                            .collect();

                        let mut selected = self.add_selected.min(non_excluded.len() - 1);

                        let changed = Gui::run_combo_menu(
                            ui,
                            self.id.with("add_combo"),
                            &mut selected,
                            &combo_items,
                            &mut self.add_search_term,
                        );

                        if changed && selected < non_excluded.len() {
                            let (orig_idx, _) = non_excluded[selected];
                            if let Some(path) = self.available_paths.get(orig_idx) {
                                let path_to_add = path.trim_end_matches('/').to_string();
                                if !path_to_add.is_empty() && !self.excludes.contains(&path_to_add) {
                                    self.excludes.push(path_to_add);
                                }
                            }

                            self.add_search_term.clear();
                            self.add_selected = 0;
                        }
                    });
                } else {
                    ui.label(t!("excludes_editor.no_paths_available"));
                }
            }

            ui.separator();

            simple_window_layout(ui, self.id,
                |ui| {
                    egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 0))
                    .show(ui, |ui| {
                        let mut to_remove: Option<usize> = None;
                        let mut to_edit: Option<usize> = None;

                        let search_lower = self.search_term.to_lowercase();
                        let display_items: Vec<(usize, String)> = self.excludes
                            .iter()
                            .enumerate()
                            .filter(|(_, exclude)| {
                                search_lower.is_empty() || exclude.to_lowercase().contains(&search_lower)
                            })
                            .map(|(i, exclude)| (i, exclude.clone()))
                            .collect();

                        for (i, exclude_str) in &display_items {
                            let i = *i;
                            
                            if let Some(ConfirmAction::Remove { index }) = self.confirm_action.as_ref() {
                                if *index == i {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                        if ui.button(t!("no")).clicked() {
                                            self.confirm_action = None;
                                        }

                                        if ui.button(t!("yes")).clicked() {
                                            to_remove = Some(i);
                                            self.confirm_action = None;
                                        }

                                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                            ui.label(t!("excludes_editor.confirm_remove", path = exclude_str.as_str()));
                                        });
                                    });
                                    continue;
                                }
                            }

                            if let Some(ConfirmAction::ConfirmEdit { index, .. }) = self.confirm_action.as_ref() {
                                if *index == i {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                        if ui.button(t!("no")).clicked() {
                                            self.confirm_action = None;
                                        }

                                        if ui.button(t!("yes")).clicked() {
                                            if let Some(ConfirmAction::ConfirmEdit { value, .. }) = self.confirm_action.take() {
                                                self.excludes[i] = value;
                                            }
                                            self.edit_index = None;
                                            self.confirm_action = None;
                                        }

                                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                            ui.label(t!("save_changes"));
                                        });
                                    });
                                    continue;
                                }
                            }

                            if self.edit_index == Some(i) {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                    if ui.button(t!("cancel")).clicked() {
                                        self.edit_index = None;
                                    }

                                    if ui.button(t!("done")).clicked() {
                                        if !self.edit_value.is_empty() {
                                            self.confirm_action = Some(ConfirmAction::ConfirmEdit {
                                                index: i,
                                                value: self.edit_value.clone(),
                                            });
                                        }
                                    }

                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                        let _edit_res = ui.add(
                                            egui::TextEdit::singleline(&mut self.edit_value)
                                                .desired_width(ui.available_width())
                                        );

                                        #[cfg(target_os = "android")]
                                        handle_android_keyboard(&_edit_res, &mut self.edit_value);
                                    });
                                });
                            } else {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                    if ui.button(t!("remove")).clicked() {
                                        self.confirm_action = Some(ConfirmAction::Remove { index: i });
                                    }
                                    if ui.button(t!("edit")).clicked() {
                                        to_edit = Some(i);
                                    }

                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                        ui.label(exclude_str.as_str());
                                    });
                                });
                            }
                        }

                        if let Some(idx) = to_remove {
                            self.excludes.remove(idx);
                            if self.edit_index == Some(idx) {
                                self.edit_index = None;
                            } else if let Some(edit_idx) = self.edit_index {
                                if edit_idx > idx {
                                    self.edit_index = Some(edit_idx - 1);
                                }
                            }
                        }

                        if let Some(idx) = to_edit {
                            self.edit_value = self.excludes[idx].clone();
                            self.edit_index = Some(idx);
                        }
                    });
                },
                |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if ui.button(t!("cancel")).clicked() {
                                open2 = false;
                            }
                            if ui.button(t!("save")).clicked() {
                                save_clicked = true;
                                open2 = false;
                            }
                        });
                    });
                }
            );
        });

        if save_clicked {
            match Self::save_excludes(&self.excludes) {
                Ok(()) => {
                    thread::spawn(|| {
                        Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_notification(&t!("excludes_editor.saved"));
                    });
                }
                Err(e) => {
                    let err = e.clone();
                    thread::spawn(move || {
                        Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_notification(&err);
                    });
                }
            }
        }

        open &= open2;
        open
    }
}

struct ChangeTranslationRepoWindow {
    id: egui::Id,
    confirm_remove: Option<(u32, String)>,
    repo_cache: HashMap<u32, (Option<LocalRepoInfo>, Option<String>)>,
    was_updating: bool,
}

impl ChangeTranslationRepoWindow {
    fn new() -> ChangeTranslationRepoWindow {
        let hachimi = Hachimi::instance();
        let manager = hachimi.tl_repo_manager.lock().unwrap();

        let repo_cache: HashMap<u32, (Option<LocalRepoInfo>, Option<String>)> = manager.repos.iter()
            .map(|repo| {
                let info = match LocalRepoInfo::load(repo.id) {
                    Ok(data) => data,
                    Err(e) => {
                        let err = e.to_string();
                        thread::spawn(move || {
                            Gui::instance().unwrap()
                                .lock().unwrap()
                                .show_notification(&err);
                        });
                        None
                    }
                };
                let icon_path = Hachimi::instance().get_repo_dir(repo.id).join("icon.png");
                let icon_uri = if icon_path.exists() {
                    Some(format!("file://{}", icon_path.display()))
                } else {
                    None
                };
                (repo.id, (info, icon_uri))
            })
            .collect();

        ChangeTranslationRepoWindow {
            id: random_id(),
            confirm_remove: None,
            repo_cache,
            was_updating: false,
        }
    }
}

impl Window for ChangeTranslationRepoWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);
        let mut open = true;
        let mut open2 = true;

        let hachimi = Hachimi::instance();
        let manager = hachimi.tl_repo_manager.lock().unwrap();
        let current_repo_id = hachimi.config.load().selected_tl_repo_id;
        let has_repos = !manager.repos.is_empty();

        let completed_id = REMOVED_TLREPO_ID.load(atomic::Ordering::Relaxed);
        if completed_id != u32::MAX {
            self.repo_cache.remove(&completed_id);
            self.confirm_remove = None;
            REMOVED_TLREPO_ID.store(u32::MAX, atomic::Ordering::Relaxed);
        }

        let is_updating = hachimi.tl_updater.is_updating();
        if self.was_updating && !is_updating {
            for repo in &manager.repos {
                self.refresh_repo_cache_entry(repo.id);
            }
        }
        self.was_updating = is_updating;

        for repo in &manager.repos {
            if !self.repo_cache.contains_key(&repo.id) {
                self.refresh_repo_cache_entry(repo.id);
            }
        }

        new_window(ctx, self.id, t!("change_translation_repo.title"))
        .open(&mut open)
        .show(ctx, |ui| {
            simple_window_layout(ui, self.id,
                |ui| {
                    if !has_repos {
                        ui.vertical_centered(|ui| {
                            ui.add_space(20.0 * scale);
                            ui.label(t!("change_translation_repo.no_repos"));
                            ui.add_space(10.0 * scale);
                        });

                        ui.separator();
 
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if ui.button(t!("change_translation_repo.browse_repositories")).clicked() {
                                thread::spawn(|| {
                                    Gui::instance().unwrap()
                                    .lock().unwrap()
                                    .show_window(Box::new(AddTranslationRepoWindow::new()));
                                });
                            }
                        });
                    } else {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            ui.heading(t!("change_translation_repo.active"));
                            ui.separator();

                            for repo in &manager.repos {
                                let is_active = current_repo_id == Some(repo.id);
                                if !is_active { continue; }

                                let cached = self.repo_cache.get(&repo.id);
                                let info = cached.and_then(|(info, _)| info.as_ref());

                                if let Some((ref repo_id, _)) = self.confirm_remove {
                                    let matched_id = *repo_id;
                                    if matched_id == repo.id {
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                            if ui.button(t!("ok")).clicked() {
                                                self.confirm_remove = None;
                                            }
                                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                                ui.label(t!("change_translation_repo.cannot_remove_active"));
                                            });
                                        });
                                        continue;
                                    }
                                }

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                    if let Some(ref info) = info {
                                        if ui.button(t!("remove")).clicked() {
                                            self.confirm_remove = Some((repo.id, info.name.clone()));
                                        }
                                        if ui.button(" \u{f05a} ").clicked() {
                                            let repo_id = repo.id;
                                            let index = repo.index.clone();
                                            thread::spawn(move || {
                                                Gui::instance().unwrap()
                                                .lock().unwrap()
                                                .show_window(Box::new(TranslationRepoInfoWindow::new(repo_id, index)));
                                            });
                                        }
                                        let name_width = ui.available_width() - 48.0 * scale - ui.style().spacing.item_spacing.x;
                                        ui.allocate_ui_with_layout(egui::vec2(name_width, 0.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                            ui.add(egui::RadioButton::new(true, ""));
                                            ui.label(&info.name);
                                        });
                                    } else {
                                        if ui.button(t!("remove")).clicked() {
                                            self.confirm_remove = Some((repo.id, repo.index.clone()));
                                        }
                                        let name_width = ui.available_width() - 48.0 * scale - ui.style().spacing.item_spacing.x;
                                        ui.allocate_ui_with_layout(egui::vec2(name_width, 0.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                            ui.add(egui::RadioButton::new(true, ""));
                                            ui.label(&repo.index);
                                        });
                                    }
                                    ui.add(match cached.and_then(|(_, uri)| uri.as_ref()) {
                                        Some(uri) => egui::Image::new(uri.clone())
                                            .fit_to_exact_size(egui::Vec2::new(48.0 * scale, 48.0 * scale)),
                                        None => Gui::icon_2x(ctx),
                                    });
                                });
                            }

                            ui.add_space(8.0 * scale);
                            ui.heading(t!("change_translation_repo.available"));
                            ui.separator();

                            for repo in &manager.repos {
                                let is_active = current_repo_id == Some(repo.id);
                                if is_active { continue; }

                                let cached = self.repo_cache.get(&repo.id);
                                let info = cached.and_then(|(info, _)| info.as_ref());

                                if let Some((ref repo_id, ref repo_name)) = self.confirm_remove {
                                    if *repo_id == repo.id {
                                        let remove_id = *repo_id;
                                        let remove_name = repo_name.clone();
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                            if ui.button(t!("no")).clicked() {
                                                self.confirm_remove = None;
                                            }
                                            if ui.button(t!("yes")).clicked() {
                                                if !REMOVING_TLREPO.load(atomic::Ordering::Relaxed) {
                                                    REMOVING_TLREPO.store(true, atomic::Ordering::Relaxed);
                                                    Self::remove_repo_async(remove_id);
                                                    self.confirm_remove = None;
                                                } else {
                                                    request_notification(NotificationRequest::Custom(t!("change_translation_repo.remove_in_progress").to_string()));
                                                }
                                            }
                                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                                ui.label(t!("change_translation_repo.confirm_remove", name = remove_name.as_str()));
                                            });
                                        });
                                        continue;
                                    }
                                }

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                    if let Some(ref info) = info {
                                        if ui.button(t!("remove")).clicked() {
                                            self.confirm_remove = Some((repo.id, info.name.clone()));
                                        }
                                        if ui.button("\u{f05a}").clicked() {
                                            let repo_id = repo.id;
                                            let index = repo.index.clone();
                                            thread::spawn(move || {
                                                Gui::instance().unwrap()
                                                .lock().unwrap()
                                                .show_window(Box::new(TranslationRepoInfoWindow::new(repo_id, index)));
                                            });
                                        }
                                        let name_width = ui.available_width() - 48.0 * scale - ui.style().spacing.item_spacing.x;
                                        let name_resp = ui.allocate_ui_with_layout(egui::vec2(name_width, 0.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                            let radio = ui.add(egui::RadioButton::new(false, ""));
                                            ui.label(&info.name);
                                            radio.clicked()
                                        });
                                        ui.add(match cached.and_then(|(_, uri)| uri.as_ref()) {
                                            Some(uri) => egui::Image::new(uri.clone())
                                                .fit_to_exact_size(egui::Vec2::new(48.0 * scale, 48.0 * scale)),
                                            None => Gui::icon_2x(ctx),
                                        });
                                        if name_resp.inner {
                                            Self::switch_to_repo(repo.id, &repo.index);
                                        }
                                    } else {
                                        if ui.button(t!("remove")).clicked() {
                                            self.confirm_remove = Some((repo.id, repo.index.clone()));
                                        }
                                        let name_width = ui.available_width() - 48.0 * scale - ui.style().spacing.item_spacing.x;
                                        let name_resp = ui.allocate_ui_with_layout(egui::vec2(name_width, 0.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                            let radio = ui.add(egui::RadioButton::new(false, ""));
                                            ui.label(&repo.index);
                                            radio.clicked()
                                        });
                                        ui.add(match cached.and_then(|(_, uri)| uri.as_ref()) {
                                            Some(uri) => egui::Image::new(uri.clone())
                                                .fit_to_exact_size(egui::Vec2::new(48.0 * scale, 48.0 * scale)),
                                            None => Gui::icon_2x(ctx),
                                        });
                                        if name_resp.inner {
                                            Self::switch_to_repo(repo.id, &repo.index);
                                        }
                                    }
                                });
                            }
                        });
                    }
                },
                |ui| {
                    if ui.button(t!("cancel")).clicked() {
                        open2 = false;
                    }
                    if ui.button(t!("change_translation_repo.browse_repositories")).clicked() {
                        thread::spawn(|| {
                            Gui::instance().unwrap()
                            .lock().unwrap()
                            .show_window(Box::new(AddTranslationRepoWindow::new()));
                        });
                    }
                }
            );
        });

        open &= open2;
        open
    }
}

impl ChangeTranslationRepoWindow {
    fn refresh_repo_cache_entry(&mut self, repo_id: u32) {
        let info = match LocalRepoInfo::load(repo_id) {
            Ok(data) => data,
            Err(e) => {
                let err = e.to_string();
                thread::spawn(move || {
                    Gui::instance().unwrap()
                        .lock().unwrap()
                        .show_notification(&err);
                });
                None
            }
        };
        let icon_path = Hachimi::instance().get_repo_dir(repo_id).join("icon.png");
        let icon_uri = if icon_path.exists() {
            Some(format!("file://{}", icon_path.display()))
        } else {
            None
        };
        self.repo_cache.insert(repo_id, (info, icon_uri));
    }

    fn switch_to_repo(repo_id: u32, index: &str) {
        let hachimi = Hachimi::instance();
        let config = hachimi.config.load();
        let mut new_config = (**config).clone();
        new_config.selected_tl_repo_id = Some(repo_id);
        new_config.translation_repo_index = Some(index.to_string());
        drop(config);
        save_and_reload_config(new_config);
        hachimi.tl_updater.clone().check_for_updates(false, false);
    }

    fn remove_repo_async(repo_id: u32) {
        std::thread::spawn(move || {
            let notif_guard = if let Some(mutex) = Gui::instance() {
                let id = mutex.lock().unwrap().show_persistent_notification(
                    &t!("change_translation_repo.removing")
                );
                Some(NotificationGuard(id))
            } else {
                None
            };

            let hachimi = Hachimi::instance();
            let repo_dir = hachimi.get_repo_dir(repo_id);
            if repo_dir.is_dir() {
                let _ = std::fs::remove_dir_all(&repo_dir);
            }

            let cache_path = hachimi.get_data_path(format!(".tl_repo_cache_{}", repo_id));
            if cache_path.exists() {
                let _ = std::fs::remove_file(&cache_path);
            }

            let repos_path = hachimi.get_data_path(".tl_repos");
            {
                let mut manager = hachimi.tl_repo_manager.lock().unwrap();
                manager.repos.retain(|r| r.id != repo_id);
                if let Err(e) = manager.save(&repos_path) {
                    warn!("Failed to save .tl_repos after removal: {e}");
                }
            }

            let config = hachimi.config.load();
            if config.selected_tl_repo_id == Some(repo_id) {
                let mut new_config = (**config).clone();
                new_config.selected_tl_repo_id = None;
                new_config.translation_repo_index = None;
                drop(config);
                save_and_reload_config(new_config);
            }

            drop(notif_guard);
    
            REMOVED_TLREPO_ID.store(repo_id, atomic::Ordering::Relaxed);
            REMOVING_TLREPO.store(false, atomic::Ordering::Relaxed);
        });
    }
}

struct AddTranslationRepoWindow {
    id: egui::Id,
    index_request: Arc<AsyncRequest<Vec<RepoInfo>>>,
    config: hachimi::Config,
    current_tl_repo: Option<String>,
    has_auto_selected: bool,
    save_clicked: bool,
}

impl AddTranslationRepoWindow {
    fn new() -> AddTranslationRepoWindow {
        let config = (**Hachimi::instance().config.load()).clone();
        AddTranslationRepoWindow {
            id: random_id(),
            index_request: Arc::new(tl_repo::new_meta_index_request()),
            config,
            current_tl_repo: None,
            has_auto_selected: false,
            save_clicked: false,
        }
    }
}

impl Window for AddTranslationRepoWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut open2 = true;

        new_setup_window(ctx, self.id, t!("add_translation_repo.title"))
        .open(&mut open)
        .show(ctx, |ui| {
            ui.heading(t!("add_translation_repo.select_translation_repo"));
            ui.add_space(4.0);

            let mut retry_clicked = false;

            tl_repo_list_ui(
                ui,
                &self.index_request,
                || retry_clicked = true,
                &mut self.current_tl_repo,
                &mut self.has_auto_selected,
                self.config.language.locale_str(),
                false,
                true
            );

            if retry_clicked {
                self.index_request = Arc::new(tl_repo::new_meta_index_request());
            }

            ui.separator();

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui.button(t!("cancel")).clicked() {
                    open2 = false;
                }
                if ui.button(t!("save")).clicked() {
                    self.save_clicked = true;
                    open2 = false;
                }
            });
        });

        if self.save_clicked {
            if let Some(ref index) = self.current_tl_repo {
                let hachimi = Hachimi::instance();
                let mut manager = hachimi.tl_repo_manager.lock().unwrap();
                let repos_path = hachimi.get_data_path(".tl_repos");

                if let Some(existing_id) = manager.find_by_index(index) {
                    let config = hachimi.config.load();
                    let mut new_config = (**config).clone();
                    new_config.selected_tl_repo_id = Some(existing_id);
                    new_config.translation_repo_index = Some(index.clone());
                    drop(config);
                    drop(manager);
                    save_and_reload_config(new_config);
                } else {
                    let new_id = manager.add(index.clone());
                    if let Err(e) = manager.save(&repos_path) {
                        warn!("Failed to persist .tl_repos: {e}");
                    }

                    let config = hachimi.config.load();
                    let mut new_config = (**config).clone();
                    new_config.selected_tl_repo_id = Some(new_id);
                    new_config.translation_repo_index = Some(index.clone());
                    drop(config);
                    drop(manager);
                    save_and_reload_config(new_config);
                    hachimi.tl_updater.clone().check_for_updates(false, false);
                }
            }
        }

        open &= open2;
        open
    }
}

struct TranslationRepoInfoWindow {
    id: egui::Id,
    index_url: String,
    info: Option<LocalRepoInfo>,
    icon_uri: Option<String>,
    contributors_text: Option<String>,
    contributors_fetch_result: Arc<Mutex<Option<String>>>,
}

impl TranslationRepoInfoWindow {
    fn new(repo_id: u32, index_url: String) -> TranslationRepoInfoWindow {
        let info = match LocalRepoInfo::load(repo_id) {
            Ok(data) => data,
            Err(e) => {
                let err = e.to_string();
                thread::spawn(move || {
                    Gui::instance().unwrap()
                        .lock().unwrap()
                        .show_notification(&err);
                });
                None
            }
        };

        let icon_path = Hachimi::instance().get_repo_dir(repo_id).join("icon.png");
        let icon_uri = if icon_path.exists() {
            Some(format!("file://{}", icon_path.display()))
        } else {
            None
        };

        let contributors_text = info.as_ref().and_then(|i| i.format_contributors());

        let contributors_fetch_result = Arc::new(Mutex::new(None));
        if let Some(ref i) = info {
            if i.is_contributors_txt_url() {
                if let Some(url) = i.contributors.as_str() {
                    let fetch_result = contributors_fetch_result.clone();
                    let url = url.to_string();

                    std::thread::spawn(move || {
                        let agent = ureq::Agent::new_with_config(ureq_config());

                        if let Ok(res) = agent.get(&url).call() {
                            if let Ok(text) = res.into_body().read_to_string() {
                                let sanitized: String = text.chars()
                                    .filter(|c| !c.is_control() || *c == '\n' || *c == '\t' || *c == '\r')
                                    .collect();
                                let names: Vec<&str> = sanitized.lines()
                                    .map(|l| l.trim())
                                    .filter(|l| !l.is_empty())
                                    .collect();
                                let joined = names.join(", ");

                                *fetch_result.lock().unwrap() = Some(joined);
                            }
                        }
                    });
                }
            }
        }

        TranslationRepoInfoWindow {
            id: random_id(),
            index_url,
            info,
            icon_uri,
            contributors_text,
            contributors_fetch_result,
        }
    }
}

impl Window for TranslationRepoInfoWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);
        let mut open = true;

        if self.contributors_text.is_none() {
            if let Ok(mut lock) = self.contributors_fetch_result.try_lock() {
                if let Some(text) = lock.take() {
                    self.contributors_text = Some(text);
                }
            }
        }

        new_window(ctx, self.id, t!("translation_repo_info.details_title"))
        .max_width(350.0 * scale)
        .max_height(440.0 * scale)
        .open(&mut open)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

                if let Some(ref info) = self.info {
                    ui.horizontal(|ui| {
                        ui.add(match &self.icon_uri {
                            Some(uri) => egui::Image::new(uri.clone())
                                .fit_to_exact_size(egui::Vec2::new(48.0 * scale, 48.0 * scale)),
                            None => Gui::icon_2x(ctx)
                        });
                        ui.vertical(|ui| {
                            ui.heading(&info.name);
                            if !info.language.is_empty() {
                                ui.label(egui::RichText::new(&info.language).small().italics());
                            }
                        });
                    });

                    if !info.description.is_empty() {
                        ui.add_space(6.0 * scale);
                        egui::Frame::NONE
                            .inner_margin(egui::Margin::symmetric(8, 4))
                            .show(ui, |ui| {
                                ui.label(&info.description);
                            });
                    }

                    if !info.homepage.is_empty() || !info.maintainer.is_empty() {
                        ui.add_space(6.0 * scale);
                        egui::Grid::new(self.id.with("info_grid"))
                            .num_columns(2)
                            .min_col_width(95.0 * scale)
                            .spacing([12.0 * scale, 6.0 * scale])
                            .show(ui, |ui| {
                                if !info.homepage.is_empty() {
                                    ui.label(egui::RichText::new(
                                        t!("translation_repo_info.homepage")
                                    ).strong());
                                    if ui.button(t!("open")).clicked() {
                                        Application::OpenURL(info.homepage.to_il2cpp_string());
                                    }
                                    ui.end_row();
                                }

                                if !info.maintainer.is_empty() {
                                    ui.label(egui::RichText::new(
                                        t!("translation_repo_info.maintainer")
                                    ).strong());
                                    ui.label(&info.maintainer);
                                    ui.end_row();
                                }
                            });
                    }

                    if !info.contributors.is_null() {
                        ui.add_space(6.0 * scale);
                        ui.separator();
                        ui.add_space(4.0 * scale);
                        ui.label(egui::RichText::new(t!("translation_repo_info.contributors")).strong());

                        if let Some(ref text) = self.contributors_text {
                            ui.label(text);
                        } else if info.is_contributors_txt_url() {
                            ui.label(egui::RichText::new(t!("loading_label")).italics());
                        } else if info.is_contributors_url() {
                            if let Some(url) = info.contributors.as_str() {
                                if ui.button(t!("translation_repo_info.view_contributors")).clicked() {
                                    Application::OpenURL(url.to_il2cpp_string());
                                }
                            }
                        }
                    }

                    if !info.links.is_empty() {
                        ui.add_space(6.0 * scale);
                        ui.separator();
                        ui.add_space(4.0 * scale);
                        ui.label(egui::RichText::new(t!("translation_repo_info.links")).strong());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0 * scale;
                            for link in &info.links {
                                if ui.button(&link[0]).clicked() {
                                    Application::OpenURL(link[1].to_il2cpp_string());
                                }
                            }
                        });
                    }
                } else {
                    ui.add(match &self.icon_uri {
                        Some(uri) => egui::Image::new(uri.clone())
                            .fit_to_exact_size(egui::Vec2::new(48.0 * scale, 48.0 * scale)),
                        None => Gui::icon_2x(ctx)
                    });
                    ui.add_space(8.0 * scale);
                    ui.label(&self.index_url);
                }
            });
        });

        open
    }
}

pub struct TranslationRepoUpdateWindow {
    title: String,
    content: String,
    changelog_is_markdown: bool,
    callback: Option<Box<dyn FnOnce(bool) + Send + Sync>>,
    id: egui::Id,
    changelog_fetch_result: Arc<Mutex<Option<Result<String, String>>>>,
    changelog_fetch_failed: bool,
    changelog_cached: Option<Result<String, String>>,
}

impl TranslationRepoUpdateWindow {
    pub fn new(title: &str, content: &str, changelog_url: &str, changelog_is_markdown: bool, callback: impl FnOnce(bool) + Send + Sync + 'static) -> TranslationRepoUpdateWindow {
        let fetch_result = Arc::new(Mutex::new(None));
        let fetch_result_clone = fetch_result.clone();
        let url = changelog_url.to_owned();
        let url_cloned = url.clone();

        std::thread::spawn(move || {
            let agent = ureq::Agent::new_with_config(ureq_config());
            let result = match agent.get(&url_cloned).call() {
                Ok(res) => {
                    match res.into_body().read_to_string() {
                        Ok(text) => {
                            if text.contains('\0') {
                                Err(t!("tl_update_dialog.changelog_invalid").into_owned())
                            } else {
                                Ok(text)
                            }
                        }
                        Err(e) => Err(format!("{}: {}", t!("tl_update_dialog.changelog_fetch_failed"), e))
                    }
                }
                Err(e) => Err(format!("{}: {}", t!("tl_update_dialog.changelog_fetch_failed"), e))
            };
            *fetch_result_clone.lock().unwrap() = Some(result);
        });

        TranslationRepoUpdateWindow {
            title: title.to_owned(),
            content: content.to_owned(),
            changelog_is_markdown,
            callback: Some(Box::new(callback)),
            id: random_id(),
            changelog_fetch_result: fetch_result,
            changelog_fetch_failed: false,
            changelog_cached: None,
        }
    }
}

impl Window for TranslationRepoUpdateWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut open2 = true;
        let mut result = false;

        // check if changelog fetch completed, cache the result
        if self.changelog_cached.is_none() {
            if let Ok(mut lock) = self.changelog_fetch_result.try_lock() {
                if let Some(fetch_result) = lock.take() {
                    // sanitize plaintext: strip control chars except newline/tab
                    let processed = match fetch_result {
                        Ok(content) => {
                            if !self.changelog_is_markdown {
                                Ok(content.chars()
                                    .filter(|c| !c.is_control() || *c == '\n' || *c == '\t' || *c == '\r')
                                    .collect())
                            } else {
                                Ok(content)
                            }
                        }
                        Err(e) => Err(e),
                    };
                    self.changelog_cached = Some(processed);
                }
            }
        }

        new_window(ctx, self.id, &self.title)
        .open(&mut open)
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom(self.id.with("bottom_panel"))
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    // changelog button: loading > show changelog > error
                    if self.changelog_cached.is_none() {
                        ui.add_enabled(false, egui::Button::new(t!("loading_label")));
                    } else if let Some(Ok(_)) = &self.changelog_cached {
                        if ui.button(t!("tl_update_dialog.show_changelog")).clicked() {
                            let content = self.changelog_cached.as_ref().unwrap().as_ref().unwrap().clone();
                            // .md / .markdown
                            if self.changelog_is_markdown {
                                thread::spawn(move || {
                                    Gui::instance().unwrap()
                                    .lock().unwrap()
                                    .show_window(Box::new(SimpleMarkdownDialog::new(
                                        &t!("tl_update_dialog.changelog_title"),
                                        &content,
                                    )));
                                });
                            } else {
                                // plaintext
                                thread::spawn(move || {
                                    Gui::instance().unwrap()
                                    .lock().unwrap()
                                    .show_window(Box::new(SimpleOkDialog::new(
                                        &t!("tl_update_dialog.changelog_title"),
                                        &content,
                                        true,
                                        || {}
                                    )));
                                });
                            }
                        }
                    } else if let Some(Err(msg)) = &self.changelog_cached {
                        if !self.changelog_fetch_failed {
                            request_notification(NotificationRequest::Custom(msg.to_owned()));
                            self.changelog_fetch_failed = true;
                        }
                        ui.add_enabled(false, egui::Button::new(t!("tl_update_dialog.changelog_unavailable")));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if ui.button(t!("no")).clicked() {
                            open2 = false;
                        }
                        if ui.button(t!("yes")).clicked() {
                            result = true;
                            open2 = false;
                        }
                    });
                });
            });

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show_inside(ui, |ui| {
                centered_and_wrapped_text(ui, &self.content);
            });
        });

        if open && open2 {
            true
        } else {
            if let Some(cb) = self.callback.take() {
                cb(result);
            }
            false
        }
    }
}

pub struct SimpleMarkdownDialog {
    title: String,
    content: String,
    id: egui::Id,
    cache: egui_commonmark::CommonMarkCache,
    default_height: Option<f32>,
    max_height: Option<f32>,
}

impl SimpleMarkdownDialog {
    pub fn new(title: &str, content: &str) -> SimpleMarkdownDialog {
        SimpleMarkdownDialog {
            title: title.to_owned(),
            content: content.to_owned(),
            id: random_id(),
            cache: egui_commonmark::CommonMarkCache::default(),
            default_height: None,
            max_height: None,
        }
    }

    pub fn new_with_height(title: &str, content: &str, default_height: f32, max_height: f32) -> SimpleMarkdownDialog {
        SimpleMarkdownDialog {
            title: title.to_owned(),
            content: content.to_owned(),
            id: random_id(),
            cache: egui_commonmark::CommonMarkCache::default(),
            default_height: Some(default_height),
            max_height: Some(max_height),
        }
    }
}

impl Window for SimpleMarkdownDialog {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut open2 = true;

        let scale = get_scale(ctx);

        let mut window = new_window(ctx, self.id, &self.title);
        if let Some(h) = self.default_height {
            window = window.default_height(h * scale);
        }
        if let Some(h) = self.max_height {
            window = window.max_height(h * scale);
        }

        window
        .open(&mut open)
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom(self.id.with("bottom_panel"))
            .show_inside(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.button(t!("ok")).clicked() {
                        open2 = false;
                    }
                })
            });

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        egui_commonmark::CommonMarkViewer::new()
                            .show(ui, &mut self.cache, &self.content);
                    });
                });
        });

        open && open2
    }
}

struct AboutWindow {
    id: egui::Id
}

impl AboutWindow {
    fn new() -> AboutWindow {
        AboutWindow {
            id: random_id()
        }
    }
}

impl Window for AboutWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let scale = get_scale(ctx);
        let mut open = true;

        new_window(ctx, self.id, t!("about.title"))
        .max_width(310.0 * scale)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add(Gui::icon_2x(ctx));
                ui.vertical(|ui| {
                    ui.heading(t!("hachimi"));
                    ui.label(env!("HACHIMI_DISPLAY_VERSION"));
                });
            });
            ui.label(t!("about.copyright", year = Utc::now().year()));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                if ui.button(t!("about.view_license")).clicked() {
                    thread::spawn(|| {
                        Gui::instance().unwrap()
                        .lock().unwrap()
                        .show_window(Box::new(LicenseWindow::new()));
                    });
                }
                ui.end_row();

                if ui.button(t!("about.open_website")).clicked() {
                    Application::OpenURL(WEBSITE_URL.to_il2cpp_string());
                }

                if ui.button(t!("about.view_source_code")).clicked() {
                    Application::OpenURL(format!("https://github.com/{}", REPO_PATH).to_il2cpp_string());
                }

                if ui.button(t!("about.view_contributors")).clicked() {
                    Application::OpenURL(format!("https://github.com/{}/graphs/contributors?all=1", REPO_PATH).to_il2cpp_string());
                }
            });
        });

        open
    }
}

struct LicenseWindow {
    id: egui::Id
}

impl LicenseWindow {
    fn new() -> LicenseWindow {
        LicenseWindow {
            id: random_id()
        }
    }
}

impl Window for LicenseWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;

        new_window(ctx, self.id, t!("license.title"))
        .open(&mut open)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

                ui.heading(t!("hachimi"));
                ui.collapsing(t!("license.gpl_v3_only_notice"), |ui| {
                    ui.add(egui::TextEdit::multiline(&mut include_str!("../../LICENSE"))
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(10)
                        .interactive(false)
                    );
                });
                ui.separator();

                ui.heading("Open Font Licenses (OFL)");
                ui.label(t!("license.ofl_fonts_header"));
                ui.group(|ui| {
                    ui.label(t!("license.font_inter"));
                    ui.label(t!("license.font_font_awesome"));
                    ui.label(t!("license.font_m_plus_1"));
                    ui.label(t!("license.font_pretendard"));
                });

                ui.add_space(4.0);
                ui.collapsing(t!("license.ofl_notice"), |ui| {
                    ui.add(egui::TextEdit::multiline(&mut include_str!("../../assets/fonts/OFL.txt"))
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(10)
                        .interactive(false)
                    );
                });

                ui.add_space(10.0);
                ui.separator();

                ui.heading(t!("license.font_alibaba_header"));
                ui.label(t!("license.font_alibaba_body"));
            });
        });

        open
    }
}

pub struct PersistentMessageWindow {
    id: egui::Id,
    title: String,
    content: String,
    show: Arc<AtomicBool>
}

impl PersistentMessageWindow {
    pub fn new(title: &str, content: &str, show: Arc<AtomicBool>) -> PersistentMessageWindow {
        PersistentMessageWindow {
            id: random_id(),
            title: title.to_owned(),
            content: content.to_owned(),
            show
        }
    }
}

impl Window for PersistentMessageWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        new_window(ctx, self.id, &self.title)
        .show(ctx, |ui| {
            simple_window_layout(ui, self.id,
                |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.label(&self.content);
                    });
                },
                |_| {
                }
            );
        });

        self.show.load(atomic::Ordering::Relaxed)
    }
}

pub struct HachimiUpdateWindow {
    title: String,
    content: String,
    changelog_fetch_result: Arc<Mutex<Option<Result<String, String>>>>,
    changelog_fetch_failed: bool,
    changelog_cached: Option<Result<String, String>>,
    callback: Option<Box<dyn FnOnce(bool) + Send + Sync>>,
    id: egui::Id
}

impl HachimiUpdateWindow {
    pub fn new(title: &str, content: &str, callback: impl FnOnce(bool) + Send + Sync + 'static) -> HachimiUpdateWindow {
        let fetch_result = Arc::new(Mutex::new(None));
        let fetch_result_clone = fetch_result.clone();

        std::thread::spawn(move || {
            let language = Hachimi::instance().config.load().language;
            let result = Self::fetch_changelog(language)
                .or_else(|_| Self::fetch_changelog(Language::English));
            *fetch_result_clone.lock().unwrap() = Some(result);
        });

        HachimiUpdateWindow {
            title: title.to_owned(),
            content: content.to_owned(),
            changelog_fetch_result: fetch_result,
            changelog_fetch_failed: false,
            changelog_cached: None,
            callback: Some(Box::new(callback)),
            id: random_id()
        }
    }

    fn fetch_changelog(language: Language) -> Result<String, String> {
        let url = format!("{CHANGELOG_REPO_ENDPOINT}/{}.md", language.locale_str());
        let agent = ureq::Agent::new_with_config(ureq_config());
        match agent.get(&url).call() {
            Ok(res) => {
                match res.into_body().read_to_string() {
                    Ok(text) => Ok(text),
                    Err(e) => Err(format!("{}: {}", t!("update_prompt_dialog.changelog_fetch_failed"), e))
                }
            }
            Err(e) => Err(format!("{}: {}", t!("update_prompt_dialog.changelog_fetch_failed"), e))
        }
    }
}

impl Window for HachimiUpdateWindow {
    fn run(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut open2 = true;
        let mut result = false;

        if self.changelog_cached.is_none() {
            if let Ok(mut lock) = self.changelog_fetch_result.try_lock() {
                if let Some(fetch_result) = lock.take() {
                    let result = match fetch_result {
                        Ok(content) => Ok(content),
                        Err(e) => Err(e)
                    };
                    self.changelog_cached = Some(result);
                }
            }
        }

        new_window(ctx, self.id, &self.title)
        .open(&mut open)
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom(self.id.with("bottom_panel"))
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.changelog_cached.is_none() {
                        ui.add_enabled(false, egui::Button::new(t!("loading_label")));
                    } else if let Some(Ok(content)) = &self.changelog_cached {
                        if ui.button(t!("update_prompt_dialog.show_changelog")).clicked() {
                            let content_clone = content.to_owned();
                            thread::spawn(move || {
                                Gui::instance().unwrap()
                                .lock().unwrap()
                                .show_window(Box::new(SimpleMarkdownDialog::new_with_height(
                                    &t!("update_prompt_dialog.changelog_title"),
                                    &content_clone,
                                    400.0,
                                    500.0
                                )));
                            });
                        }
                    } else if let Some(Err(e)) = &self.changelog_cached {
                        if !self.changelog_fetch_failed {
                            request_notification(NotificationRequest::Custom(e.to_owned()));
                            self.changelog_fetch_failed = true;
                        }
                        ui.add_enabled(false, egui::Button::new(t!("update_prompt_dialog.changelog_unavailable")));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if ui.button(t!("no")).clicked() {
                            open2 = false;
                        }
                        if ui.button(t!("yes")).clicked() {
                            result = true;
                            open2 = false;
                        }
                    });
                });
            });

            egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                centered_and_wrapped_text(ui, &self.content);
            });
        });

        if open && open2 {
            true
        } else {
            if let Some(cb) = self.callback.take() {
                cb(result);
            }
            false
        }
    }
}
