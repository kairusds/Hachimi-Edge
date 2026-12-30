use crate::{
    il2cpp::{
        symbols::{get_class, get_method_addr},
        types::*
    }
};

macro_rules! optional_method_wrapper_fn {
    ($name:tt, $addr:tt, $ret:ty, $default:expr, $($v:ident: $t:ty),*) => {
        static mut $addr: usize = 0;
        pub fn $name($($v: $t),*) -> $ret {
            unsafe {
                if $addr == 0 {
                    return $default;
                }
                let orig_fn: extern "C" fn($($v: $t),*) -> $ret = std::mem::transmute($addr);
                orig_fn($($v),*)
            }
        }
    };
}

optional_method_wrapper_fn!(get_PhaseMiddleStartDistance, GET_PHASE_MIDDLE_START_DISTANCE_ADDR, f32, 0.0, this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_PhaseEndStartDistance, GET_PHASE_END_START_DISTANCE_ADDR, f32, 0.0, this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_PhaseLastStartDistance, GET_PHASE_LAST_START_DISTANCE_ADDR, f32, 0.0, this: *mut Il2CppObject);

pub fn is_available() -> bool {
    unsafe {
        GET_PHASE_MIDDLE_START_DISTANCE_ADDR != 0
            && GET_PHASE_END_START_DISTANCE_ADDR != 0
            && GET_PHASE_LAST_START_DISTANCE_ADDR != 0
    }
}

pub fn init(umamusume: *const Il2CppImage) {
    // Global builds use Gallop.RacePhaseCalculator; other regions use
    // StandaloneSimulator.RacePhaseCalculator. Try both so the class is also
    // resolved on regions that gained the newer API in a game update.
    let class = get_class(umamusume, c"Gallop", c"RacePhaseCalculator")
        .or_else(|_| get_class(umamusume, c"StandaloneSimulator", c"RacePhaseCalculator"));

    let class = match class {
        Ok(class) => class,
        Err(e) => {
            warn!("RacePhaseCalculator not available: {}", e);
            return;
        }
    };

    unsafe {
        GET_PHASE_MIDDLE_START_DISTANCE_ADDR = get_method_addr(class, c"get_PhaseMiddleStartDistance", 0);
        GET_PHASE_END_START_DISTANCE_ADDR = get_method_addr(class, c"get_PhaseEndStartDistance", 0);
        GET_PHASE_LAST_START_DISTANCE_ADDR = get_method_addr(class, c"get_PhaseLastStartDistance", 0);
    }
}
