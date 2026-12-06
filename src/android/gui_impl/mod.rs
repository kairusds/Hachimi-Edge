use crate::il2cpp::hook::UnityEngine_CoreModule::{GraphicsDeviceType_Vulkan, SystemInfo};

mod render_hook;
pub mod input_hook;
pub mod keymap;
pub mod vulkan_hook;

pub fn init() {
    let gfx_type = SystemInfo::get_graphicsDeviceType();
    info!("Unity graphics device type: {}", gfx_type);
    if gfx_type == GraphicsDeviceType_Vulkan {
        vulkan_hook::set_gui_ready();
    } else {
        vulkan_hook::disable();
        render_hook::init();
    }
    input_hook::init();
}