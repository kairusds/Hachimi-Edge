use crate::{
    core::{game::Region, Hachimi},
    il2cpp::{symbols::get_field_from_name, types::*},
};

pub const ATTACH_TYPE_CAMERA: i32 = 1;
pub const ATTACH_TYPE_CHARACTER: i32 = 2;

def_field_value_accessors!(get_renderEnable, set_renderEnable, RENDER_ENABLE_FIELD, bool);
def_field_value_accessors!(get get_AttachTarget, ATTACH_TARGET_FIELD, i32);
def_field_value_accessors!(get get_CharacterPosition, CHARACTER_POSITION_FIELD, i32);
def_field_value_accessors!(get get_IsAttachProps, IS_ATTACH_PROPS_FIELD, bool);
def_field_value_accessors!(get get_LayerTypeValue, LAYER_TYPE_VALUE_FIELD, i32);
def_field_value_accessors!(get get_UseScreenCapture, USE_SCREEN_CAPTURE_FIELD, bool);
def_field_value_accessors!(get get_Use2dBackground, USE_2D_BACKGROUND_FIELD, bool);
def_field_value_accessors!(get get_BgId, BG_ID_FIELD, i32);
def_field_value_accessors!(get get_BgSubId, BG_SUB_ID_FIELD, i32);
def_field_value_accessors!(get get_position, POSITION_FIELD, Vector3_t);
def_field_value_accessors!(get get_scale, SCALE_FIELD, Vector3_t);

pub fn is_screen_overlay_key(key: *mut Il2CppObject) -> bool {
    if key.is_null() {
        return false;
    }
    let attach_target = get_AttachTarget(key);
    attach_target == ATTACH_TYPE_CAMERA
        || (attach_target == ATTACH_TYPE_CHARACTER && !get_IsAttachProps(key))
        || get_UseScreenCapture(key)
        || get_Use2dBackground(key)
}

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }
    get_class_or_return!(umamusume, "Gallop.Live.Cutt", LiveTimelineKeyObjectData);

    unsafe {
        RENDER_ENABLE_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"renderEnable");
        ATTACH_TARGET_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"AttachTarget");
        CHARACTER_POSITION_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"CharacterPosition");
        IS_ATTACH_PROPS_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"IsAttachProps");
        LAYER_TYPE_VALUE_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"LayerTypeValue");
        USE_SCREEN_CAPTURE_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"UseScreenCapture");
        USE_2D_BACKGROUND_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"Use2dBackground");
        BG_ID_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"BgId");
        BG_SUB_ID_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"BgSubId");
        POSITION_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"position");
        SCALE_FIELD = get_field_from_name(LiveTimelineKeyObjectData, c"scale");
    }
}
