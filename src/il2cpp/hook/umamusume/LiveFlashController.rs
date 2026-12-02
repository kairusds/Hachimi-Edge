use crate::{
    core::{game::Region, Hachimi},
    il2cpp::{
        api::il2cpp_class_is_assignable_from,
        ext::Il2CppObjectExt,
        hook::UnityEngine_CoreModule::Behaviour,
        symbols::get_field_from_name,
        types::*,
    },
};

static mut CLASS: *mut Il2CppClass = 0 as _;

def_field_object_accessors!(get get__flashCanvas, FLASH_CANVAS_FIELD, Il2CppObject);
def_field_object_accessors!(get get__flashCamera, FLASH_CAMERA_FIELD, Il2CppObject);

pub fn is_instance(obj: *mut Il2CppObject) -> bool {
    if obj.is_null() {
        return false;
    }
    let cls = unsafe { CLASS };
    if cls.is_null() {
        return false;
    }
    let obj_cls = unsafe { (*obj).klass() };
    !obj_cls.is_null() && il2cpp_class_is_assignable_from(cls, obj_cls)
}

pub fn set_overlay_enabled(this: *mut Il2CppObject, enabled: bool) {
    if !is_instance(this) {
        return;
    }
    let cam = get__flashCamera(this);
    if !cam.is_null() {
        Behaviour::set_enabled(cam, enabled);
    }
    let canvas = get__flashCanvas(this);
    if !canvas.is_null() {
        Behaviour::set_enabled(canvas, enabled);
    }
}

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }
    get_class_or_return!(umamusume, "Gallop.Live", LiveFlashController);

    unsafe {
        CLASS = LiveFlashController;
        FLASH_CANVAS_FIELD = get_field_from_name(LiveFlashController, c"_flashCanvas");
        FLASH_CAMERA_FIELD = get_field_from_name(LiveFlashController, c"_flashCamera");
    }
}
