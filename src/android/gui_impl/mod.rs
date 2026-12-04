mod render_hook;
pub mod input_hook;
pub mod keymap;
pub mod vulkan_hook;

pub fn init() {
    vulkan_hook::set_gui_ready();
    render_hook::init();
    input_hook::init();
}