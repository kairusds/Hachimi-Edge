use crate::{
    core::{game::Region, Hachimi},
    il2cpp::{symbols::get_field_from_name, types::*},
};

def_field_object_accessors!(get get_name, NAME_FIELD, Il2CppString);
def_field_value_accessors!(get get__nameHash, NAME_HASH_FIELD, i32);

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }
    get_class_or_return!(umamusume, "Gallop.Live.Cutt", ILiveTimelineGroupDataWithName);

    unsafe {
        NAME_FIELD = get_field_from_name(ILiveTimelineGroupDataWithName, c"name");
        NAME_HASH_FIELD = get_field_from_name(ILiveTimelineGroupDataWithName, c"_nameHash");
    }
}
