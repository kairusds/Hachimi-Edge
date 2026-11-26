use crate::{
    core::{game::Region, Hachimi},
    il2cpp::{symbols::get_field_from_name, types::*},
};

def_field_object_accessors!(get get_keys, KEYS_FIELD, Il2CppObject);

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }
    get_class_or_return!(umamusume, "Gallop.Live.Cutt", LiveTimelineObjectData);

    unsafe {
        KEYS_FIELD = get_field_from_name(LiveTimelineObjectData, c"keys");
    }
}
