use crate::{
    core::{Hachimi, game::Region},
    il2cpp::{symbols::{get_method, get_method_addr}, types::*}
};
use std::ffi::CStr;

def_method_wrapper_fn!(get_RaceType, GET_RACETYPE_ADDR, i32, this: *mut Il2CppObject);
def_method_wrapper_fn!(set_RaceType, SET_RACETYPE_ADDR, (), this: *mut Il2CppObject, value: i32);
def_method_wrapper_fn!(get_IsStoryRace, GET_IS_STORY_RACE_ADDR, bool, this: *mut Il2CppObject);

// Region-specific methods may be absent on some game builds. Look them up
// without warnings and make the wrappers return a fallback instead of calling
// a NULL function pointer.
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

optional_method_wrapper_fn!(get_CourseOnlyDistance, GET_COURSE_ONLY_DISTANCE_ADDR, i32, 0, this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_RunUpDistance, GET_RUN_UP_DISTANCE_ADDR, i32, 0, this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_CourseDistance, GET_COURSE_DISTANCE_ADDR, i32, 0, this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_PhaseCalc, GET_PHASECALC_ADDR, *mut Il2CppObject, std::ptr::null_mut(), this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_PhaseMiddleStartDistance, GET_PHASE_MIDDLE_START_DISTANCE_ADDR, f32, 0.0, this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_PhaseEndStartDistance, GET_PHASE_END_START_DISTANCE_ADDR, f32, 0.0, this: *mut Il2CppObject);
optional_method_wrapper_fn!(get_PhaseLastStartDistance, GET_PHASE_LAST_START_DISTANCE_ADDR, f32, 0.0, this: *mut Il2CppObject);

#[derive(Clone, Copy, Default)]
pub struct RacePhaseDistances {
    pub middle: f32,
    pub end: f32,
    pub last: f32,
}

fn resolve_method(class: *mut Il2CppClass, name: &CStr) -> usize {
    match get_method(class, name, 0) {
        Ok(method) => unsafe { (*method).methodPointer },
        Err(_) => 0,
    }
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, RaceInfo);

    unsafe {
        GET_RACETYPE_ADDR = get_method_addr(RaceInfo, c"get_RaceType", 0);
        SET_RACETYPE_ADDR = get_method_addr(RaceInfo, c"set_RaceType", 1);
        GET_IS_STORY_RACE_ADDR = get_method_addr(RaceInfo, c"get_IsStoryRace", 0);

        // Resolve both API generations regardless of region. Some regions
        // switched between the legacy distance getters and the newer
        // get_CourseDistance/get_PhaseCalc API across game updates.
        GET_COURSE_ONLY_DISTANCE_ADDR = resolve_method(RaceInfo, c"get_CourseOnlyDistance");
        GET_RUN_UP_DISTANCE_ADDR = resolve_method(RaceInfo, c"get_RunUpDistance");
        GET_COURSE_DISTANCE_ADDR = resolve_method(RaceInfo, c"get_CourseDistance");
        GET_PHASECALC_ADDR = resolve_method(RaceInfo, c"get_PhaseCalc");
        GET_PHASE_MIDDLE_START_DISTANCE_ADDR = resolve_method(RaceInfo, c"get_PhaseMiddleStartDistance");
        GET_PHASE_END_START_DISTANCE_ADDR = resolve_method(RaceInfo, c"get_PhaseEndStartDistance");
        GET_PHASE_LAST_START_DISTANCE_ADDR = resolve_method(RaceInfo, c"get_PhaseLastStartDistance");
    }
}

/// Course distance including the run-up from the gate.
/// Keeps the region's original API preference and falls back to the other API
/// when the preferred methods are not present in the current game build.
pub fn course_distance(race_info: *mut Il2CppObject) -> i32 {
    unsafe {
        if Hachimi::instance().game.region == Region::Global && GET_COURSE_DISTANCE_ADDR != 0 {
            return get_CourseDistance(race_info);
        }
        if GET_COURSE_ONLY_DISTANCE_ADDR != 0 && GET_RUN_UP_DISTANCE_ADDR != 0 {
            return get_CourseOnlyDistance(race_info) + get_RunUpDistance(race_info);
        }
        if GET_COURSE_DISTANCE_ADDR != 0 {
            return get_CourseDistance(race_info);
        }
    }
    0
}

fn phase_distances_from_calculator(race_info: *mut Il2CppObject) -> Option<RacePhaseDistances> {
    if !super::RacePhaseCalculator::is_available() {
        return None;
    }
    let phase_calc = get_PhaseCalc(race_info);
    if phase_calc.is_null() {
        return None;
    }
    Some(RacePhaseDistances {
        middle: super::RacePhaseCalculator::get_PhaseMiddleStartDistance(phase_calc),
        end: super::RacePhaseCalculator::get_PhaseEndStartDistance(phase_calc),
        last: super::RacePhaseCalculator::get_PhaseLastStartDistance(phase_calc),
    })
}

pub fn phase_distances(race_info: *mut Il2CppObject) -> RacePhaseDistances {
    if Hachimi::instance().game.region == Region::Global {
        if let Some(distances) = phase_distances_from_calculator(race_info) {
            return distances;
        }
    }

    unsafe {
        if GET_PHASE_MIDDLE_START_DISTANCE_ADDR != 0
            && GET_PHASE_END_START_DISTANCE_ADDR != 0
            && GET_PHASE_LAST_START_DISTANCE_ADDR != 0
        {
            return RacePhaseDistances {
                middle: get_PhaseMiddleStartDistance(race_info),
                end: get_PhaseEndStartDistance(race_info),
                last: get_PhaseLastStartDistance(race_info),
            };
        }
    }

    phase_distances_from_calculator(race_info).unwrap_or_default()
}
