use crate::{
    core::{game::Region, free_camera, Hachimi},
    il2cpp::{symbols::get_method_addr, types::*},
};

def_method_wrapper_fn!(get_IsCancelX, GET_IS_CANCEL_X_ADDR, bool, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_IsCancelY, GET_IS_CANCEL_Y_ADDR, bool, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_IsCancelZ, GET_IS_CANCEL_Z_ADDR, bool, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_CancelRate, GET_CANCEL_RATE_ADDR, f32, this: *mut Il2CppObject);
def_method_wrapper_fn!(get_IsCancelPosition, GET_IS_CANCEL_POSITION_ADDR, bool, this: *mut Il2CppObject);
def_method_wrapper_fn!(ResetCancelParameter, RESET_CANCEL_PARAMETER_ADDR, (), this: *mut Il2CppObject);

type UpdateLocalPositionFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn UpdateLocalPosition(this: *mut Il2CppObject) {
    if !this.is_null()
        && free_camera::should_disable_live_character_teleport()
        && get_IsCancelPosition(this)
    {
        free_camera::debug_log_live_hook_once(
            1 << 13,
            "TransformCanceler::UpdateLocalPosition(reset_cancel)",
        );
        ResetCancelParameter(this);
    }
    get_orig_fn!(UpdateLocalPosition, UpdateLocalPositionFn)(this);
}

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }

    get_class_or_return!(umamusume, "Gallop.Model.Component", TransformCanceler);

    unsafe {
        GET_IS_CANCEL_X_ADDR = get_method_addr(TransformCanceler, c"get_IsCancelX", 0);
        GET_IS_CANCEL_Y_ADDR = get_method_addr(TransformCanceler, c"get_IsCancelY", 0);
        GET_IS_CANCEL_Z_ADDR = get_method_addr(TransformCanceler, c"get_IsCancelZ", 0);
        GET_CANCEL_RATE_ADDR = get_method_addr(TransformCanceler, c"get_CancelRate", 0);
        GET_IS_CANCEL_POSITION_ADDR = get_method_addr(TransformCanceler, c"get_IsCancelPosition", 0);
        RESET_CANCEL_PARAMETER_ADDR = get_method_addr(TransformCanceler, c"ResetCancelParameter", 0);
    }

    let UpdateLocalPosition_addr = get_method_addr(TransformCanceler, c"UpdateLocalPosition", 0);
    new_hook!(UpdateLocalPosition_addr, UpdateLocalPosition);
}
