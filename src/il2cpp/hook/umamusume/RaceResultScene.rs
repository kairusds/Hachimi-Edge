use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    core::{game::Region, Hachimi},
    il2cpp::{symbols::get_method_addr, types::*},
};

use super::RaceViewBase;

static RACE_RESULT_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn is_active() -> bool {
    RACE_RESULT_ACTIVE.load(Ordering::Acquire)
}

pub fn clear_active() {
    RACE_RESULT_ACTIVE.store(false, Ordering::Release);
}

fn set_active() {
    if !RACE_RESULT_ACTIVE.swap(true, Ordering::AcqRel) {
        RaceViewBase::restore_race_disabled_heads(0, true);
    }
}

type SetupCaptureFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn SetupCapture(this: *mut Il2CppObject) {
    set_active();
    get_orig_fn!(SetupCapture, SetupCaptureFn)(this);
}

type SetupTeamCaptureFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn SetupTeamCapture(this: *mut Il2CppObject) {
    set_active();
    get_orig_fn!(SetupTeamCapture, SetupTeamCaptureFn)(this);
}

type AlterUpdateFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn AlterUpdate(this: *mut Il2CppObject) {
    set_active();
    get_orig_fn!(AlterUpdate, AlterUpdateFn)(this);
}

type ReleaseFn = extern "C" fn(this: *mut Il2CppObject);
extern "C" fn Release(this: *mut Il2CppObject) {
    clear_active();
    get_orig_fn!(Release, ReleaseFn)(this);
}

pub fn init(umamusume: *const Il2CppImage) {
    if Hachimi::instance().game.region != Region::Japan {
        return;
    }

    get_class_or_return!(umamusume, Gallop, RaceResultScene);

    let setup_capture_addr = get_method_addr(RaceResultScene, c"SetupCapture", 0);
    new_hook!(setup_capture_addr, SetupCapture);

    let setup_team_capture_addr = get_method_addr(RaceResultScene, c"SetupTeamCapture", 0);
    new_hook!(setup_team_capture_addr, SetupTeamCapture);

    let alter_update_addr = get_method_addr(RaceResultScene, c"AlterUpdate", 0);
    new_hook!(alter_update_addr, AlterUpdate);

    let release_addr = get_method_addr(RaceResultScene, c"Release", 0);
    new_hook!(release_addr, Release);
}
