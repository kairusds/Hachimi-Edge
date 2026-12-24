use crate::core::log as core_log;

pub fn init(filter_level: log::LevelFilter, file_logging: bool) {
    if file_logging {
        let mut path = super::utils::get_game_dir();
        path.push("hachimi.log");
        if core_log::init_file_logger(path, filter_level) {
            return;
        }
    }

    if let Some(level) = filter_level.to_level() {
        windebug_logger::init_with_level(level).ok();
    }
}
