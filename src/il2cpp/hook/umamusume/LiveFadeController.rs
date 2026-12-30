use crate::{
    core::{game::Region, Hachimi},
    il2cpp::{
        hook::UnityEngine_CoreModule::Behaviour,
        symbols::get_field_from_name,
        types::*,
    },
};

def_field_object_accessors!(get get__landscapeImage, LANDSCAPE_IMAGE_FIELD, Il2CppObject);
def_field_object_accessors!(get get__portraitImage, PORTRAIT_IMAGE_FIELD, Il2CppObject);
def_field_object_accessors!(get get__fullPortraitImage, FULL_PORTRAIT_IMAGE_FIELD, Il2CppObject);
def_field_value_accessors!(get get__color, COLOR_FIELD, Color_t);

pub fn color(this: *mut Il2CppObject) -> Color_t {
    if this.is_null() || unsafe { COLOR_FIELD.is_null() } {
        return Color_t { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    }
    get__color(this)
}

pub fn set_images_enabled(this: *mut Il2CppObject, enabled: bool) {
    if this.is_null() {
        return;
    }

    if !unsafe { LANDSCAPE_IMAGE_FIELD.is_null() } {
        let landscape = get__landscapeImage(this);
        if !landscape.is_null() {
            Behaviour::set_enabled(landscape, enabled);
        }
    }

    if !unsafe { PORTRAIT_IMAGE_FIELD.is_null() } {
        let portrait = get__portraitImage(this);
        if !portrait.is_null() {
            Behaviour::set_enabled(portrait, enabled);
        }
    }

    if Hachimi::instance().game.region != Region::Global
        && !unsafe { FULL_PORTRAIT_IMAGE_FIELD.is_null() }
    {
        let full_portrait = get__fullPortraitImage(this);
        if !full_portrait.is_null() {
            Behaviour::set_enabled(full_portrait, enabled);
        }
    }
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, "Gallop.Live", LiveFadeController);

    unsafe {
        LANDSCAPE_IMAGE_FIELD = get_field_from_name(LiveFadeController, c"_landscapeImage");
        PORTRAIT_IMAGE_FIELD = get_field_from_name(LiveFadeController, c"_portraitImage");
        FULL_PORTRAIT_IMAGE_FIELD = get_field_from_name(LiveFadeController, c"_fullPortraitImage");
        COLOR_FIELD = get_field_from_name(LiveFadeController, c"_color");
    }
}
