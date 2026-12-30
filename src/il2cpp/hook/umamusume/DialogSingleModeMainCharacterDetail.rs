use crate::{
    core::{
        Hachimi,
        game::Region
    },
    il2cpp::{
        symbols::get_method_addr,
        hook::umamusume::DialogCommon::FormType,
        types::*
    }
};

type GetFormTypeFn = extern "C" fn(this: *mut Il2CppObject) -> FormType;

#[cfg(target_os="windows")]
extern "C" fn GetFormType(this: *mut Il2CppObject) -> FormType {
    if Hachimi::instance().config.load().windows.freeform_window {
        return FormType::BIG_ONE_BUTTON
    }
    get_orig_fn!(GetFormType, GetFormTypeFn)(this)
}

#[cfg(target_os="android")]
extern "C" fn GetFormType(this: *mut Il2CppObject) -> FormType {    
    if Hachimi::instance().config.load().android.force_orientation_mode == ScreenOrientation_LandscapeLeft {
        return FormType::BIG_ONE_BUTTON
    }
    get_orig_fn!(GetFormType, GetFormTypeFn)(this)
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, DialogSingleModeMainCharacterDetail);
    if matches!(Hachimi::instance().game.region, Region::Japan | Region::Taiwan) {
        let GetFormType_addr = get_method_addr(DialogSingleModeMainCharacterDetail, c"GetFormType", 0);
        new_hook!(GetFormType_addr, GetFormType);
    }
}

