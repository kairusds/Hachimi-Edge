use crate::{
    il2cpp::{
        symbols::get_method_addr,
        types::*,
    }
};

def_method_wrapper_fn!(AllCullingLayer, ALL_CULLING_LAYER_ADDR, i32,);
def_method_wrapper_fn!(GetCullingMask, GET_CULLING_MASK_ADDR, i32, culling_layer: i32);

pub fn all_culling_mask() -> i32 {
    unsafe {
        if ALL_CULLING_LAYER_ADDR == 0 || GET_CULLING_MASK_ADDR == 0 {
            return 0;
        }
    }
    GetCullingMask(AllCullingLayer())
}

pub fn init(umamusume: *const Il2CppImage) {
    // The helper is absent on some regions/builds. Resolve it when present,
    // and let all_culling_mask() return 0 when the native side is unavailable.
    get_class_or_return!(umamusume, "Gallop.Live.Cutt", LiveCameraCullingLayer_Helper);

    unsafe {
        ALL_CULLING_LAYER_ADDR = get_method_addr(LiveCameraCullingLayer_Helper, c"AllCullingLayer", 0);
        GET_CULLING_MASK_ADDR = get_method_addr(LiveCameraCullingLayer_Helper, c"GetCullingMask", 1);
    }
}
