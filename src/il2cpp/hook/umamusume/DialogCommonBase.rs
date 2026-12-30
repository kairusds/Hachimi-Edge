use crate::{
    il2cpp::{
        symbols::get_method_addr,
        types::*
    }
};

#[derive(Copy, Clone, Eq, PartialEq)]
#[repr(i32)]
pub enum FormType {
    None = -1,
    SMALL_NO_BUTTON = 0,
    SMALL_ONE_BUTTON = 1,
    SMALL_TWO_BUTTON = 2,
    SMALL_THREE_BUTTON = 3,
    MIDDLE_NO_BUTTON = 4,
    MIDDLE_ONE_BUTTON = 5,
    MIDDLE_TWO_BUTTON = 6,
    MIDDLE_THREE_BUTTON = 7,
    BIG_NO_BUTTON = 8,
    BIG_ONE_BUTTON = 9,
    BIG_TWO_BUTTON = 10,
    BIG_THREE_BUTTON = 11,
    WITHOUT_FRAME = 12
}

impl_enum_eq!(FormType);

// protected RectTransform get_ContentsRoot() { }
static mut GET_CONTENTSROOT_ADDR: usize = 0;
impl_addr_wrapper_fn!(get_ContentsRoot, GET_CONTENTSROOT_ADDR, *mut Il2CppObject, this: *mut Il2CppObject);

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, DialogCommonBase);

    unsafe {
        GET_CONTENTSROOT_ADDR = get_method_addr(DialogCommonBase, c"get_ContentsRoot", 0);
    }
}
