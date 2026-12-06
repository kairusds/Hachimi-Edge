use crate::il2cpp::{symbols::get_method_addr, types::*};

def_method_wrapper_fn!(get_graphicsDeviceType, GET_GRAPHICS_DEVICE_TYPE_ADDR, i32, );

pub fn init(UnityEngine_CoreModule: *const Il2CppImage) {
    get_class_or_return!(UnityEngine_CoreModule, UnityEngine, SystemInfo);

    unsafe {
        GET_GRAPHICS_DEVICE_TYPE_ADDR = get_method_addr(SystemInfo, c"get_graphicsDeviceType", 0);
    }
}
