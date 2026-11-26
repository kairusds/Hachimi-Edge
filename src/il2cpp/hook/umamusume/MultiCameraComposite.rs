use crate::{
    core::{game::Region, Hachimi},
    il2cpp::{
        symbols::get_method_addr,
        types::*,
    },
};

def_method_wrapper_fn!(set_FadeValue, SET_FADE_VALUE_ADDR, (), this: *mut Il2CppObject, value: f32);
def_method_wrapper_fn!(set_IsScreenDivide, SET_IS_SCREEN_DIVIDE_ADDR, (), this: *mut Il2CppObject, value: bool);

pub fn disable_composite(this: *mut Il2CppObject) {
    if this.is_null() {
        return;
    }
    set_FadeValue(this, 0.0);
    set_IsScreenDivide(this, false);
}

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }
    get_class_or_return!(umamusume, "Gallop.Live", MultiCameraComposite);

    unsafe {
        SET_FADE_VALUE_ADDR = get_method_addr(MultiCameraComposite, c"set_FadeValue", 1);
        SET_IS_SCREEN_DIVIDE_ADDR = get_method_addr(MultiCameraComposite, c"set_IsScreenDivide", 1);
    }
}
