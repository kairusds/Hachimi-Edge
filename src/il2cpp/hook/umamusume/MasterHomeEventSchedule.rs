use crate::il2cpp::{symbols::get_method_addr, types::*};

def_method_wrapper_fn!(GetEventId, GET_EVENT_ID_ADDR, i32, serverTime: i64);

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, MasterHomeEventSchedule);

    unsafe {
        GET_EVENT_ID_ADDR = get_method_addr(MasterHomeEventSchedule, c"GetEventId", 1);
    }
}
