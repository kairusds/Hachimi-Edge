use crate::il2cpp::{
    symbols::{get_field_from_name, get_method_addr},
    types::*
};

use super::{RaceManager, RaceHorseManagerReplay};

def_field_object_accessors!(get__simData, set__simData, SIM_DATA_FIELD, Il2CppObject);
def_field_value_accessors!(get__curTime, set__curTime, CUR_TIME_FIELD, f32);
def_field_value_accessors!(get_TopFinishTimeRaw, set_TopFinishTimeRaw, TOP_FINISH_TIME_RAW_FIELD, f32);

def_method_wrapper_fn!(GetLastFrameTime, GET_LAST_FRAME_TIME_ADDR, f32, this: *mut Il2CppObject);

const SEEK_FINISH_MARGIN_SECS: f32 = 0.5;

pub fn max_seek_time(reader: *mut Il2CppObject) -> f32 {
    let total = GetLastFrameTime(reader);
    if !total.is_finite() || total <= 0.0 {
        return 0.0;
    }

    let top_finish = get_TopFinishTimeRaw(reader);
    let ceiling = if top_finish.is_finite() && top_finish > 0.0 && top_finish < total {
        top_finish
    } else {
        total
    };
    (ceiling - SEEK_FINISH_MARGIN_SECS).max(0.0)
}

fn replay_reader(race_manager: *mut Il2CppObject) -> Option<*mut Il2CppObject> {
    let horse_manager = RaceManager::get__horseManager(race_manager);
    if horse_manager.is_null() || !RaceHorseManagerReplay::is_replay_manager(horse_manager) {
        return None;
    }

    let reader = RaceHorseManagerReplay::get__reader(horse_manager);
    if reader.is_null() { None } else { Some(reader) }
}

pub fn replay_cur_time(race_manager: *mut Il2CppObject) -> Option<f32> {
    let reader = replay_reader(race_manager)?;
    let cur_time = get__curTime(reader);
    if cur_time.is_finite() && cur_time >= 0.0 { Some(cur_time) } else { None }
}

pub fn replay_max_seek_time(race_manager: *mut Il2CppObject) -> Option<f32> {
    let reader = replay_reader(race_manager)?;
    let max_time = max_seek_time(reader);
    if max_time > 0.0 { Some(max_time) } else { None }
}

pub fn init(umamusume: *const Il2CppImage) {
    get_class_or_return!(umamusume, Gallop, RaceSimulateReader);

    unsafe {
        SIM_DATA_FIELD = get_field_from_name(RaceSimulateReader, c"_simData");
        CUR_TIME_FIELD = get_field_from_name(RaceSimulateReader, c"_curTime");
        TOP_FINISH_TIME_RAW_FIELD = get_field_from_name(RaceSimulateReader, c"TopFinishTimeRaw");
        GET_LAST_FRAME_TIME_ADDR = get_method_addr(RaceSimulateReader, c"GetLastFrameTime", 0);
    }
}
