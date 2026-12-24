#![allow(non_snake_case)]

use std::{
    cell::Cell,
    collections::HashMap,
    error::Error as StdError,
    ffi::CStr,
    mem,
    os::raw::{c_char, c_void},
    ptr,
    slice,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard
    }
};

use ash::vk::{self, Handle};
use egui::{epaint::Primitive, ClippedPrimitive, Pos2, Rect, TextureId, TexturesDelta};
use egui_ash_renderer::{Options, Renderer};
use once_cell::sync::Lazy;

use crate::core::{Error, Gui, Hachimi};

const ARM64_B_MASK: u32 = 0xfc00_0000;
const ARM64_B_OP: u32 = 0x1400_0000;
const ARM64_BL_OP: u32 = 0x9400_0000;
const ARM64_B_IMM26: u32 = 0x03ff_ffff;
const ARM64_BTI_MASK: u32 = 0xffff_ff3f;
const ARM64_BTI_OP: u32 = 0xd503_241f;
const ARM64_NOP: u32 = 0xd503_201f;
const ARM64_PACIASP: u32 = 0xd503_233f;
const ARM64_PACIBSP: u32 = 0xd503_237f;
const ARM64_AUTIASP: u32 = 0xd503_23bf;
const ARM64_AUTIBSP: u32 = 0xd503_23ff;
const ARM64_STP_FP_LR: u32 = 0xa9bf_7bfd;
const ARM64_MOV_FP_SP: u32 = 0x9100_03fd;
const ARM64_LDP_FP_LR: u32 = 0xa8c1_7bfd;
const ARM64_RET: u32 = 0xd65f_03c0;
const ARM64_RETAA: u32 = 0xd65f_0bff;
const ARM64_RETAB: u32 = 0xd65f_0fff;
const THUNK_MAX_HOPS: usize = 4;
const THUNK_MAX_PADS: usize = 3;
const IN_FLIGHT_FRAMES: usize = 3;

type VkResult<T> = Result<T, Box<dyn StdError>>;

static VULKAN_GUI_READY: AtomicBool = AtomicBool::new(false);
static VULKAN_DISABLED: AtomicBool = AtomicBool::new(false);
static ORIG_GIPA: AtomicUsize = AtomicUsize::new(0);
static ORIG_GDPA: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_INSTANCE: AtomicUsize = AtomicUsize::new(0);
static ORIG_QUEUE_PRESENT_KHR: AtomicUsize = AtomicUsize::new(0);
static ORIG_QUEUE_SUBMIT: AtomicUsize = AtomicUsize::new(0);
static ORIG_QUEUE_SUBMIT2: AtomicUsize = AtomicUsize::new(0);
static ORIG_QUEUE_WAIT_IDLE: AtomicUsize = AtomicUsize::new(0);
static ORIG_DEVICE_WAIT_IDLE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static IN_VK_HOOK: Cell<bool> = const { Cell::new(false) };
}

struct HookGuard(bool);

impl HookGuard {
    fn enter() -> Self {
        Self(IN_VK_HOOK.with(|flag| flag.replace(true)))
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        IN_VK_HOOK.with(|flag| flag.set(self.0));
    }
}

macro_rules! vk_fn {
    ($func:ident as $ty:ty) => {
        Some(mem::transmute::<$ty, unsafe extern "system" fn()>($func))
    };
}

struct FrameSync {
    command_buffer: vk::CommandBuffer,
    fence: vk::Fence,
    pending_free_textures: Vec<TextureId>
}

struct PresentOverlay {
    device: vk::Device,
    swapchain: vk::SwapchainKHR,
    image_index: u32,
    slot: usize,
    render_finished: vk::Semaphore
}

struct OverlayFrame<'a> {
    extent: vk::Extent2D,
    pre_transform: vk::SurfaceTransformFlagsKHR,
    pixels_per_point: f32,
    primitives: &'a [ClippedPrimitive],
    textures_delta: TexturesDelta
}

struct DeviceRenderer {
    renderer: Renderer,
    render_pass: vk::RenderPass,
    format: vk::Format,
    command_pool: vk::CommandPool,
    queue_family: u32,
    frame_index: usize,
    frames: Vec<FrameSync>
}

struct DeviceState {
    instance: ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: ash::Device,
    swapchain_loader: ash::khr::swapchain::Device,
    orig_submit2: Option<vk::PFN_vkQueueSubmit2>,
    sync_lock: Arc<Mutex<()>>,
    graphics_queue_family: u32,
    graphics_families: Vec<u32>,
    renderer: Option<DeviceRenderer>
}

struct SwapchainTargets {
    image_views: Vec<vk::ImageView>,
    framebuffers: Vec<vk::Framebuffer>,
    render_finished: Vec<vk::Semaphore>
}

struct SwapchainState {
    device: vk::Device,
    format: vk::Format,
    extent: vk::Extent2D,
    pre_transform: vk::SurfaceTransformFlagsKHR,
    targets: Option<SwapchainTargets>
}

struct QueueState {
    device: vk::Device,
    family_index: u32
}

#[derive(Default)]
struct VulkanState {
    instances: HashMap<u64, ash::Instance>,
    physical_devices: HashMap<u64, vk::Instance>,
    devices: HashMap<u64, DeviceState>,
    queues: HashMap<u64, QueueState>,
    swapchains: HashMap<u64, SwapchainState>
}

static VULKAN_STATE: Lazy<Mutex<VulkanState>> = Lazy::new(|| Mutex::new(VulkanState::default()));
static GUI_INIT_LOCK: Mutex<()> = Mutex::new(());

fn lock_state() -> MutexGuard<'static, VulkanState> {
    VULKAN_STATE.lock().unwrap_or_else(|e| {
        warn!("Vulkan state mutex poisoned, recovering");
        e.into_inner()
    })
}

fn gui_instance_safe() -> &'static Mutex<Gui> {
    if let Some(gui) = Gui::instance() {
        return gui;
    }
    let _guard = lock_sync(&GUI_INIT_LOCK);
    Gui::instance_or_init("android.menu_open_key")
}

fn lock_sync(mutex: &Mutex<()>) -> MutexGuard<'_, ()> {
    mutex.lock().unwrap_or_else(|e| {
        warn!("Vulkan device sync mutex poisoned, recovering");
        e.into_inner()
    })
}

fn acquire_sync(
    reentered: bool,
    sync_lock: &Option<Arc<Mutex<()>>>
) -> Option<MutexGuard<'_, ()>> {
    (!reentered)
        .then(|| sync_lock.as_deref().map(lock_sync))
        .flatten()
}

fn device_sync_lock(device: vk::Device) -> Option<Arc<Mutex<()>>> {
    lock_state()
        .devices
        .get(&device.as_raw())
        .map(|d| Arc::clone(&d.sync_lock))
}

fn present_sync_lock(queue: vk::Queue, swapchain: Option<vk::SwapchainKHR>) -> Option<Arc<Mutex<()>>> {
    let state = lock_state();
    let device = swapchain
        .and_then(|sc| state.swapchains.get(&sc.as_raw()).map(|s| s.device))
        .or_else(|| state.queues.get(&queue.as_raw()).map(|q| q.device))?;
    state
        .devices
        .get(&device.as_raw())
        .map(|d| Arc::clone(&d.sync_lock))
}

fn orig_gipa() -> Option<vk::PFN_vkGetInstanceProcAddr> {
    let ptr = match ORIG_GIPA.load(Ordering::Acquire) {
        0 => Hachimi::instance()
            .interceptor
            .get_trampoline_addr(hk_vkGetInstanceProcAddr as usize),
        a => a
    };
    match ptr {
        0 => None,
        a => Some(unsafe { mem::transmute::<usize, vk::PFN_vkGetInstanceProcAddr>(a) })
    }
}

fn orig_gdpa() -> Option<vk::PFN_vkGetDeviceProcAddr> {
    let ptr = match ORIG_GDPA.load(Ordering::Acquire) {
        0 => Hachimi::instance()
            .interceptor
            .get_trampoline_addr(hk_vkGetDeviceProcAddr as usize),
        a => a
    };
    match ptr {
        0 => None,
        a => Some(unsafe { mem::transmute::<usize, vk::PFN_vkGetDeviceProcAddr>(a) })
    }
}

unsafe fn load_atomic_fn<T: Copy>(slot: &AtomicUsize) -> Option<T> {
    match slot.load(Ordering::Acquire) {
        0 => None,
        addr => Some(mem::transmute_copy(&addr))
    }
}

fn orig_create_instance() -> Option<vk::PFN_vkCreateInstance> {
    unsafe { load_atomic_fn(&ORIG_CREATE_INSTANCE) }
}

unsafe fn resolve_instance_fn<T: Copy>(
    instance: vk::Instance,
    name: &CStr,
    from_state: impl FnOnce(&ash::Instance) -> T
) -> Option<T> {
    if let Some(f) = lock_state().instances.get(&instance.as_raw()).map(from_state) {
        return Some(f);
    }
    orig_gipa()?(instance, name.as_ptr()).map(|raw| mem::transmute_copy(&raw))
}

unsafe fn resolve_device_fn<T: Copy>(
    device: vk::Device,
    name: &CStr,
    from_state: impl FnOnce(&DeviceState) -> T
) -> Option<T> {
    if let Some(f) = lock_state().devices.get(&device.as_raw()).map(from_state) {
        return Some(f);
    }
    orig_gdpa()?(device, name.as_ptr()).map(|raw| mem::transmute_copy(&raw))
}

fn load_unhooked_instance(instance: vk::Instance) -> ash::Instance {
    unsafe {
        ash::Instance::load_with(
            |name| {
                if name == c"vkGetDeviceProcAddr" {
                    orig_gdpa().map_or(ptr::null(), |f| f as *const c_void)
                } else {
                    orig_gipa()
                        .and_then(|gipa| gipa(instance, name.as_ptr()))
                        .map_or(ptr::null(), |f| f as *const c_void)
                }
            },
            instance
        )
    }
}

fn is_srgb_format(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::R8G8B8A8_SRGB | vk::Format::B8G8R8A8_SRGB | vk::Format::A8B8G8R8_SRGB_PACK32
    )
}

fn logical_screen_size(extent: vk::Extent2D, pre_transform: vk::SurfaceTransformFlagsKHR) -> (i32, i32) {
    let quarter_turn = pre_transform.intersects(
        vk::SurfaceTransformFlagsKHR::ROTATE_90 | vk::SurfaceTransformFlagsKHR::ROTATE_270
    );
    if quarter_turn {
        (extent.height as i32, extent.width as i32)
    } else {
        (extent.width as i32, extent.height as i32)
    }
}

fn rotate_pos(pos: Pos2, lw: f32, lh: f32, pre_transform: vk::SurfaceTransformFlagsKHR) -> Pos2 {
    if pre_transform.contains(vk::SurfaceTransformFlagsKHR::ROTATE_90) {
        Pos2::new(lh - pos.y, pos.x)
    } else if pre_transform.contains(vk::SurfaceTransformFlagsKHR::ROTATE_180) {
        Pos2::new(lw - pos.x, lh - pos.y)
    } else if pre_transform.contains(vk::SurfaceTransformFlagsKHR::ROTATE_270) {
        Pos2::new(pos.y, lw - pos.x)
    } else {
        pos
    }
}

fn transform_primitives(
    primitives: &mut Vec<ClippedPrimitive>,
    logical_w: i32,
    logical_h: i32,
    pixels_per_point: f32,
    pre_transform: vk::SurfaceTransformFlagsKHR
) {
    if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        primitives.clear();
        return;
    }

    let rotated = pre_transform.intersects(
        vk::SurfaceTransformFlagsKHR::ROTATE_90
            | vk::SurfaceTransformFlagsKHR::ROTATE_180
            | vk::SurfaceTransformFlagsKHR::ROTATE_270
    );

    let lw = logical_w as f32 / pixels_per_point;
    let lh = logical_h as f32 / pixels_per_point;
    let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(lw, lh));

    primitives.retain_mut(|clipped| {
        let clamped = clipped.clip_rect.intersect(bounds);
        if !clamped.is_positive() {
            return false;
        }
        if rotated {
            clipped.clip_rect = Rect::from_two_pos(
                rotate_pos(clamped.min, lw, lh, pre_transform),
                rotate_pos(clamped.max, lw, lh, pre_transform)
            );
            if let Primitive::Mesh(mesh) = &mut clipped.primitive {
                for vertex in &mut mesh.vertices {
                    vertex.pos = rotate_pos(vertex.pos, lw, lh, pre_transform);
                }
            }
        } else {
            clipped.clip_rect = clamped;
        }
        true
    });
}

fn create_overlay_render_pass(device: &ash::Device, format: vk::Format) -> Result<vk::RenderPass, vk::Result> {
    let attachment = vk::AttachmentDescription::default()
        .format(format)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(vk::AttachmentLoadOp::LOAD)
        .store_op(vk::AttachmentStoreOp::STORE)
        .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
        .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
        .initial_layout(vk::ImageLayout::PRESENT_SRC_KHR)
        .final_layout(vk::ImageLayout::PRESENT_SRC_KHR);

    let color_ref = vk::AttachmentReference::default()
        .attachment(0)
        .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);

    let subpass = vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(slice::from_ref(&color_ref));

    let dependencies = [
        vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            ),
        vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(vk::PipelineStageFlags::BOTTOM_OF_PIPE)
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
            .dst_access_mask(vk::AccessFlags::empty())
    ];

    let create_info = vk::RenderPassCreateInfo::default()
        .attachments(slice::from_ref(&attachment))
        .subpasses(slice::from_ref(&subpass))
        .dependencies(&dependencies);

    unsafe { device.create_render_pass(&create_info, None) }
}

fn destroy_swapchain_targets(device: &ash::Device, targets: SwapchainTargets) {
    unsafe {
        for sem in targets.render_finished {
            device.destroy_semaphore(sem, None);
        }
        for fb in targets.framebuffers {
            device.destroy_framebuffer(fb, None);
        }
        for view in targets.image_views {
            device.destroy_image_view(view, None);
        }
    }
}

fn take_swapchain_cleanup(
    devices: &HashMap<u64, DeviceState>,
    device: vk::Device,
    targets: Option<SwapchainTargets>
) -> Option<(ash::Device, Vec<vk::Fence>, Option<SwapchainTargets>)> {
    let dev = devices.get(&device.as_raw())?;
    let fences: Vec<vk::Fence> = dev
        .renderer
        .as_ref()
        .map(|dr| dr.frames.iter().map(|f| f.fence).collect())
        .unwrap_or_default();
    if fences.is_empty() && targets.is_none() {
        return None;
    }
    Some((dev.device.clone(), fences, targets))
}

fn run_swapchain_cleanup(cleanup: Option<(ash::Device, Vec<vk::Fence>, Option<SwapchainTargets>)>) {
    let Some((device, fences, targets)) = cleanup else { return };
    if !fences.is_empty() {
        if let Err(e) = unsafe { device.wait_for_fences(&fences, true, u64::MAX) } {
            warn!("Failed waiting for Vulkan overlay fences: {:?}", e);
        }
    }
    if let Some(targets) = targets {
        destroy_swapchain_targets(&device, targets);
    }
}

fn reset_failed_present(overlay: PresentOverlay) {
    let mut state = lock_state();
    let VulkanState { devices, swapchains, .. } = &mut *state;
    let Some(dev) = devices.get(&overlay.device.as_raw()) else { return };
    let Some(fence) = dev
        .renderer
        .as_ref()
        .and_then(|dr| dr.frames.get(overlay.slot))
        .map(|f| f.fence) else { return };
    if let Err(e) = unsafe { dev.device.wait_for_fences(slice::from_ref(&fence), true, u64::MAX) } {
        warn!("Failed waiting for Vulkan overlay fence after present error: {:?}", e);
        return;
    }
    let new_sem = match unsafe { dev.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) } {
        Ok(sem) => sem,
        Err(e) => {
            warn!("Failed recreating Vulkan overlay semaphore: {:?}", e);
            return;
        }
    };
    let old_sem = swapchains
        .get_mut(&overlay.swapchain.as_raw())
        .and_then(|sc| sc.targets.as_mut())
        .and_then(|t| t.render_finished.get_mut(overlay.image_index as usize))
        .map(|slot_sem| mem::replace(slot_sem, new_sem));
    unsafe { dev.device.destroy_semaphore(old_sem.unwrap_or(new_sem), None) };
}

fn wait_renderer_fences(device: &ash::Device, renderer: &DeviceRenderer) {
    let fences: Vec<vk::Fence> = renderer.frames.iter().map(|f| f.fence).collect();
    if fences.is_empty() {
        return;
    }
    if let Err(e) = unsafe { device.wait_for_fences(&fences, true, u64::MAX) } {
        warn!("Failed waiting for Vulkan overlay fences: {:?}", e);
    }
}

fn destroy_device_renderer(device: &ash::Device, mut dr: DeviceRenderer) {
    wait_renderer_fences(device, &dr);
    for frame in &mut dr.frames {
        if !frame.pending_free_textures.is_empty() {
            let ids = mem::take(&mut frame.pending_free_textures);
            if let Err(e) = dr.renderer.free_textures(&ids) {
                warn!("Failed freeing Vulkan textures during teardown: {}", e);
            }
        }
    }
    drop(dr.renderer);
    unsafe {
        for frame in dr.frames {
            device.destroy_fence(frame.fence, None);
        }
        device.destroy_command_pool(dr.command_pool, None);
        device.destroy_render_pass(dr.render_pass, None);
    }
}

fn init_device_renderer(
    device_state: &DeviceState,
    format: vk::Format,
    queue_family: u32
) -> VkResult<DeviceRenderer> {
    let device = &device_state.device;
    let render_pass = create_overlay_render_pass(device, format)?;
    let options = Options {
        in_flight_frames: IN_FLIGHT_FRAMES,
        srgb_framebuffer: is_srgb_format(format),
        ..Default::default()
    };

    let renderer = match Renderer::with_default_allocator(
        &device_state.instance,
        device_state.physical_device,
        device.clone(),
        render_pass,
        options
    ) {
        Ok(r) => r,
        Err(e) => {
            unsafe { device.destroy_render_pass(render_pass, None) };
            return Err(e.into());
        }
    };

    let pool_info = vk::CommandPoolCreateInfo::default()
        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
        .queue_family_index(queue_family);
    let command_pool = match unsafe { device.create_command_pool(&pool_info, None) } {
        Ok(p) => p,
        Err(e) => {
            drop(renderer);
            unsafe { device.destroy_render_pass(render_pass, None) };
            return Err(e.into());
        }
    };

    let mut dr = DeviceRenderer {
        renderer,
        render_pass,
        format,
        command_pool,
        queue_family,
        frame_index: 0,
        frames: Vec::with_capacity(IN_FLIGHT_FRAMES)
    };

    let setup_frames = (|| -> VkResult<()> {
        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(IN_FLIGHT_FRAMES as u32);
        let cmd_buffers = unsafe { device.allocate_command_buffers(&alloc_info)? };
        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);

        for command_buffer in cmd_buffers {
            let fence = unsafe { device.create_fence(&fence_info, None)? };
            dr.frames.push(FrameSync {
                command_buffer,
                fence,
                pending_free_textures: Vec::new()
            });
        }
        Ok(())
    })();

    if let Err(e) = setup_frames {
        destroy_device_renderer(device, dr);
        return Err(e);
    }

    debug!(
        "Vulkan painter initialized (format={}, srgb={}, queue_family={})",
        format.as_raw(),
        is_srgb_format(format),
        queue_family
    );
    Ok(dr)
}

fn create_swapchain_targets(
    device_state: &DeviceState,
    swapchain: vk::SwapchainKHR,
    format: vk::Format,
    extent: vk::Extent2D,
    render_pass: vk::RenderPass
) -> VkResult<SwapchainTargets> {
    let images = unsafe { device_state.swapchain_loader.get_swapchain_images(swapchain)? };
    let mut targets = SwapchainTargets {
        image_views: Vec::with_capacity(images.len()),
        framebuffers: Vec::with_capacity(images.len()),
        render_finished: Vec::with_capacity(images.len())
    };
    let sem_info = vk::SemaphoreCreateInfo::default();

    let build = (|| -> VkResult<()> {
        for image in images {
            let view_info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1
                });
            let view = unsafe { device_state.device.create_image_view(&view_info, None)? };
            targets.image_views.push(view);

            let fb_info = vk::FramebufferCreateInfo::default()
                .render_pass(render_pass)
                .attachments(slice::from_ref(&view))
                .width(extent.width)
                .height(extent.height)
                .layers(1);
            let fb = unsafe { device_state.device.create_framebuffer(&fb_info, None)? };
            targets.framebuffers.push(fb);

            let sem = unsafe { device_state.device.create_semaphore(&sem_info, None)? };
            targets.render_finished.push(sem);
        }
        Ok(())
    })();

    if let Err(e) = build {
        destroy_swapchain_targets(&device_state.device, targets);
        return Err(e);
    }
    Ok(targets)
}

fn render_overlay_locked(
    state: &mut VulkanState,
    queue: vk::Queue,
    swapchain: vk::SwapchainKHR,
    image_index: u32,
    unity_wait_sems: &[vk::Semaphore],
    frame: OverlayFrame<'_>
) -> VkResult<Option<PresentOverlay>> {
    let Some(sc) = state.swapchains.get(&swapchain.as_raw()) else { return Ok(None) };
    let (device_handle, format, extent, pre_transform) =
        (sc.device, sc.format, sc.extent, sc.pre_transform);

    let queue_family = state.queues.get(&queue.as_raw()).map(|q| q.family_index);
    let Some(device_state) = state.devices.get_mut(&device_handle.as_raw()) else {
        return Ok(None);
    };

    let queue_family = queue_family.unwrap_or(device_state.graphics_queue_family);
    if !device_state.graphics_families.contains(&queue_family) {
        return Ok(None);
    }

    if let Some(dr) = device_state.renderer.as_mut() {
        if dr.queue_family != queue_family {
            return Ok(None);
        }
        if dr.format != format {
            wait_renderer_fences(&device_state.device, dr);
            let new_rp = create_overlay_render_pass(&device_state.device, format)?;
            if let Err(e) = dr.renderer.set_render_pass(new_rp) {
                unsafe { device_state.device.destroy_render_pass(new_rp, None) };
                return Err(e.into());
            }
            let old_rp = mem::replace(&mut dr.render_pass, new_rp);
            unsafe { device_state.device.destroy_render_pass(old_rp, None) };
            dr.format = format;
            if let Some(old_targets) = state
                .swapchains
                .get_mut(&swapchain.as_raw())
                .and_then(|sc| sc.targets.take())
            {
                destroy_swapchain_targets(&device_state.device, old_targets);
            }
        }
    } else {
        device_state.renderer = Some(init_device_renderer(device_state, format, queue_family)?);
    }

    let render_pass = device_state.renderer.as_ref().unwrap().render_pass;
    let sc = state.swapchains.get_mut(&swapchain.as_raw()).unwrap();
    if sc.targets.is_none() {
        sc.targets = Some(create_swapchain_targets(
            device_state,
            swapchain,
            format,
            extent,
            render_pass
        )?);
    }
    let idx = image_index as usize;
    let (framebuffer, render_finished) = sc
        .targets
        .as_ref()
        .and_then(|t| Some((*t.framebuffers.get(idx)?, *t.render_finished.get(idx)?)))
        .ok_or_else(|| format!("swapchain image_index {} out of range", image_index))?;

    let device = &device_state.device;
    let dr = device_state.renderer.as_mut().unwrap();
    let slot = dr.frame_index % IN_FLIGHT_FRAMES;
    let fence = dr.frames[slot].fence;

    unsafe { device.wait_for_fences(slice::from_ref(&fence), true, u64::MAX)? };

    if !dr.frames[slot].pending_free_textures.is_empty() {
        let ids = mem::take(&mut dr.frames[slot].pending_free_textures);
        if let Err(e) = dr.renderer.free_textures(&ids) {
            warn!("Failed freeing Vulkan textures: {}", e);
        }
    }

    if !frame.textures_delta.set.is_empty() {
        dr.renderer
            .set_textures(queue, dr.command_pool, &frame.textures_delta.set)?;
    }

    let has_mesh = extent == frame.extent
        && pre_transform == frame.pre_transform
        && frame.primitives.iter().any(|p| {
            matches!(&p.primitive, Primitive::Mesh(m) if !m.vertices.is_empty() && !m.indices.is_empty())
        });
    if !has_mesh {
        if !frame.textures_delta.free.is_empty() {
            let prev_slot = (dr.frame_index + IN_FLIGHT_FRAMES - 1) % IN_FLIGHT_FRAMES;
            dr.frames[prev_slot]
                .pending_free_textures
                .extend(frame.textures_delta.free);
        }
        return Ok(None);
    }

    let cmd = dr.frames[slot].command_buffer;

    unsafe {
        device.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        device.begin_command_buffer(cmd, &begin_info)?;

        let rp_begin = vk::RenderPassBeginInfo::default()
            .render_pass(dr.render_pass)
            .framebuffer(framebuffer)
            .render_area(vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent
            });
        device.cmd_begin_render_pass(cmd, &rp_begin, vk::SubpassContents::INLINE);
    }

    let draw_res = dr
        .renderer
        .cmd_draw(cmd, extent, frame.pixels_per_point, frame.primitives);

    let submit_res = (|| -> VkResult<()> {
        unsafe {
            device.cmd_end_render_pass(cmd);
            let end_res = device.end_command_buffer(cmd);
            draw_res?;
            end_res?;
        }
        let wait_stages = vec![vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT; unity_wait_sems.len()];
        let submit_info = vk::SubmitInfo::default()
            .wait_semaphores(unity_wait_sems)
            .wait_dst_stage_mask(&wait_stages)
            .command_buffers(slice::from_ref(&cmd))
            .signal_semaphores(slice::from_ref(&render_finished));
        unsafe { device.reset_fences(slice::from_ref(&fence))? };
        unsafe { device.queue_submit(queue, slice::from_ref(&submit_info), fence) }.map_err(|e| {
            let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
            if let Ok(new_fence) = unsafe { device.create_fence(&fence_info, None) } {
                unsafe { device.destroy_fence(fence, None) };
                dr.frames[slot].fence = new_fence;
            }
            e.into()
        })
    })();

    if let Err(e) = submit_res {
        wait_renderer_fences(device, dr);
        dr.frame_index = (dr.frame_index + 1) % IN_FLIGHT_FRAMES;
        return Err(e);
    }

    dr.frames[slot]
        .pending_free_textures
        .extend(frame.textures_delta.free);
    dr.frame_index = (dr.frame_index + 1) % IN_FLIGHT_FRAMES;
    Ok(Some(PresentOverlay {
        device: device_handle,
        swapchain,
        image_index,
        slot,
        render_finished
    }))
}

unsafe extern "system" fn hk_vkCreateInstance(
    p_create_info: *const vk::InstanceCreateInfo<'_>,
    p_allocator: *const vk::AllocationCallbacks<'_>,
    p_instance: *mut vk::Instance
) -> vk::Result {
    let _guard = HookGuard::enter();
    let Some(orig) = orig_create_instance() else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let res = orig(p_create_info, p_allocator, p_instance);
    if res != vk::Result::SUCCESS
        || p_instance.is_null()
        || VULKAN_DISABLED.load(Ordering::Acquire)
    {
        return res;
    }

    let instance = *p_instance;
    let ash_instance = load_unhooked_instance(instance);
    lock_state().instances.insert(instance.as_raw(), ash_instance);
    info!("Captured Vulkan instance {:x}", instance.as_raw());
    res
}

unsafe extern "system" fn hk_vkDestroyInstance(
    instance: vk::Instance,
    p_allocator: *const vk::AllocationCallbacks<'_>
) {
    if instance == vk::Instance::null() {
        return;
    }
    let _guard = HookGuard::enter();
    let orig_fn = {
        let mut state = lock_state();
        state
            .physical_devices
            .retain(|_, inst| inst.as_raw() != instance.as_raw());
        state
            .instances
            .remove(&instance.as_raw())
            .map(|inst| inst.fp_v1_0().destroy_instance)
    };
    let orig = orig_fn.or_else(|| {
        orig_gipa()
            .and_then(|gipa| gipa(instance, c"vkDestroyInstance".as_ptr()))
            .map(|raw| mem::transmute_copy(&raw))
    });
    if let Some(orig) = orig {
        orig(instance, p_allocator);
    }
}

unsafe extern "system" fn hk_vkEnumeratePhysicalDevices(
    instance: vk::Instance,
    p_count: *mut u32,
    p_physical_devices: *mut vk::PhysicalDevice
) -> vk::Result {
    let _guard = HookGuard::enter();
    let Some(orig) = resolve_instance_fn(instance, c"vkEnumeratePhysicalDevices", |inst| {
        inst.fp_v1_0().enumerate_physical_devices
    }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    let res = orig(instance, p_count, p_physical_devices);
    if !VULKAN_DISABLED.load(Ordering::Acquire)
        && matches!(res, vk::Result::SUCCESS | vk::Result::INCOMPLETE)
        && !p_count.is_null()
        && !p_physical_devices.is_null()
    {
        let devs = slice::from_raw_parts(p_physical_devices, *p_count as usize);
        let mut state = lock_state();
        for &phys in devs {
            state.physical_devices.insert(phys.as_raw(), instance);
        }
    }
    res
}

fn find_phys_instance(physical_device: vk::PhysicalDevice) -> Option<ash::Instance> {
    let candidates: Vec<(u64, ash::Instance)> = {
        let state = lock_state();
        if let Some(inst) = state
            .physical_devices
            .get(&physical_device.as_raw())
            .and_then(|h| state.instances.get(&h.as_raw()))
        {
            return Some(inst.clone());
        }
        state
            .instances
            .iter()
            .map(|(&k, v)| (k, v.clone()))
            .collect()
    };

    for (inst_raw, inst) in &candidates {
        let matched = unsafe { inst.enumerate_physical_devices() }
            .is_ok_and(|list| list.iter().any(|p| p.as_raw() == physical_device.as_raw()));
        if matched {
            lock_state()
                .physical_devices
                .insert(physical_device.as_raw(), vk::Instance::from_raw(*inst_raw));
            return Some(inst.clone());
        }
    }

    candidates.into_iter().next().map(|(_, inst)| inst)
}

fn collect_graphics_families(
    queue_props: &[vk::QueueFamilyProperties],
    p_create_info: *const vk::DeviceCreateInfo<'_>
) -> Vec<u32> {
    let mut families = Vec::new();
    let requested = unsafe { p_create_info.as_ref() }
        .filter(|ci| ci.queue_create_info_count > 0 && !ci.p_queue_create_infos.is_null())
        .map(|ci| unsafe {
            slice::from_raw_parts(ci.p_queue_create_infos, ci.queue_create_info_count as usize)
        })
        .unwrap_or(&[]);

    for qci in requested {
        let fam = qci.queue_family_index;
        let is_gfx = queue_props
            .get(fam as usize)
            .is_some_and(|p| p.queue_flags.contains(vk::QueueFlags::GRAPHICS));
        if is_gfx && !families.contains(&fam) {
            families.push(fam);
        }
    }
    if families.is_empty() {
        families.extend(
            queue_props
                .iter()
                .enumerate()
                .filter(|(_, p)| p.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .map(|(idx, _)| idx as u32)
        );
    }
    families
}

unsafe fn cache_device_procs(device: vk::Device) -> Option<vk::PFN_vkQueueSubmit2> {
    let gdpa = orig_gdpa()?;
    let store = |name: &CStr, slot: &AtomicUsize| {
        if let Some(f) = gdpa(device, name.as_ptr()) {
            slot.store(f as usize, Ordering::Release);
        }
    };
    store(c"vkQueuePresentKHR", &ORIG_QUEUE_PRESENT_KHR);
    store(c"vkQueueSubmit", &ORIG_QUEUE_SUBMIT);
    store(c"vkQueueWaitIdle", &ORIG_QUEUE_WAIT_IDLE);
    store(c"vkDeviceWaitIdle", &ORIG_DEVICE_WAIT_IDLE);

    let submit2 = gdpa(device, c"vkQueueSubmit2".as_ptr())
        .or_else(|| gdpa(device, c"vkQueueSubmit2KHR".as_ptr()))?;
    ORIG_QUEUE_SUBMIT2.store(submit2 as usize, Ordering::Release);
    Some(mem::transmute_copy(&submit2))
}

unsafe extern "system" fn hk_vkCreateDevice(
    physical_device: vk::PhysicalDevice,
    p_create_info: *const vk::DeviceCreateInfo<'_>,
    p_allocator: *const vk::AllocationCallbacks<'_>,
    p_device: *mut vk::Device
) -> vk::Result {
    let _guard = HookGuard::enter();
    let Some(instance) = find_phys_instance(physical_device) else {
        error!("vkCreateDevice called without captured Vulkan instance");
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    let res = (instance.fp_v1_0().create_device)(physical_device, p_create_info, p_allocator, p_device);
    if res != vk::Result::SUCCESS
        || p_device.is_null()
        || VULKAN_DISABLED.load(Ordering::Acquire)
    {
        return res;
    }

    let device = *p_device;
    let ash_device = ash::Device::load(instance.fp_v1_0(), device);
    let swapchain_loader = ash::khr::swapchain::Device::new(&instance, &ash_device);
    let orig_submit2 = cache_device_procs(device);

    let queue_props = instance.get_physical_device_queue_family_properties(physical_device);
    let graphics_families = collect_graphics_families(&queue_props, p_create_info);
    let graphics_queue_family = graphics_families.first().copied().unwrap_or(0);

    lock_state().devices.insert(
        device.as_raw(),
        DeviceState {
            instance,
            physical_device,
            device: ash_device,
            swapchain_loader,
            orig_submit2,
            sync_lock: Arc::new(Mutex::new(())),
            graphics_queue_family,
            graphics_families,
            renderer: None
        }
    );
    info!(
        "Captured Vulkan device {:x} (graphics_queue_family={})",
        device.as_raw(),
        graphics_queue_family
    );
    res
}

unsafe extern "system" fn hk_vkDestroyDevice(
    device: vk::Device,
    p_allocator: *const vk::AllocationCallbacks<'_>
) {
    if device == vk::Device::null() {
        return;
    }
    let guard = HookGuard::enter();
    let sync_lock = device_sync_lock(device);
    let _sync_guard = acquire_sync(guard.0, &sync_lock);

    let (dev_state, swapchain_targets) = {
        let mut state = lock_state();
        state
            .queues
            .retain(|_, q| q.device.as_raw() != device.as_raw());
        let dev_state = state.devices.remove(&device.as_raw());
        let swapchain_keys: Vec<u64> = state
            .swapchains
            .iter()
            .filter(|(_, sc)| sc.device.as_raw() == device.as_raw())
            .map(|(&k, _)| k)
            .collect();
        let mut targets = Vec::new();
        for key in swapchain_keys {
            if let Some(t) = state.swapchains.remove(&key).and_then(|sc| sc.targets) {
                targets.push(t);
            }
        }
        (dev_state, targets)
    };

    let orig_fn = dev_state.map(|mut dev_state| {
        if let Err(e) = dev_state.device.device_wait_idle() {
            warn!("device_wait_idle failed during Vulkan teardown: {:?}", e);
        }
        for targets in swapchain_targets {
            destroy_swapchain_targets(&dev_state.device, targets);
        }
        if let Some(dr) = dev_state.renderer.take() {
            destroy_device_renderer(&dev_state.device, dr);
        }
        dev_state.device.fp_v1_0().destroy_device
    });

    let orig = orig_fn.or_else(|| {
        orig_gdpa()
            .and_then(|gdpa| gdpa(device, c"vkDestroyDevice".as_ptr()))
            .map(|raw| mem::transmute_copy(&raw))
    });
    if let Some(orig) = orig {
        orig(device, p_allocator);
    }
}

unsafe extern "system" fn hk_vkGetDeviceQueue(
    device: vk::Device,
    queue_family_index: u32,
    queue_index: u32,
    p_queue: *mut vk::Queue
) {
    let _guard = HookGuard::enter();
    let Some(orig) = resolve_device_fn(device, c"vkGetDeviceQueue", |d| {
        d.device.fp_v1_0().get_device_queue
    }) else {
        return;
    };

    orig(device, queue_family_index, queue_index, p_queue);
    if !VULKAN_DISABLED.load(Ordering::Acquire) && !p_queue.is_null() {
        lock_state().queues.insert(
            (*p_queue).as_raw(),
            QueueState {
                device,
                family_index: queue_family_index
            }
        );
    }
}

unsafe extern "system" fn hk_vkGetDeviceQueue2(
    device: vk::Device,
    p_queue_info: *const vk::DeviceQueueInfo2<'_>,
    p_queue: *mut vk::Queue
) {
    let _guard = HookGuard::enter();
    let Some(orig) = resolve_device_fn(device, c"vkGetDeviceQueue2", |d| {
        d.device.fp_v1_1().get_device_queue2
    }) else {
        return;
    };

    orig(device, p_queue_info, p_queue);
    if !VULKAN_DISABLED.load(Ordering::Acquire) && !p_queue.is_null() && !p_queue_info.is_null() {
        lock_state().queues.insert(
            (*p_queue).as_raw(),
            QueueState {
                device,
                family_index: (*p_queue_info).queue_family_index
            }
        );
    }
}

unsafe extern "system" fn hk_vkCreateSwapchainKHR(
    device: vk::Device,
    p_create_info: *const vk::SwapchainCreateInfoKHR<'_>,
    p_allocator: *const vk::AllocationCallbacks<'_>,
    p_swapchain: *mut vk::SwapchainKHR
) -> vk::Result {
    let guard = HookGuard::enter();
    let Some(orig) = resolve_device_fn(device, c"vkCreateSwapchainKHR", |d| {
        d.swapchain_loader.fp().create_swapchain_khr
    }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    if VULKAN_DISABLED.load(Ordering::Acquire)
        || device == vk::Device::null()
        || p_create_info.is_null()
        || p_swapchain.is_null()
    {
        return orig(device, p_create_info, p_allocator, p_swapchain);
    }

    let sync_lock = device_sync_lock(device);
    let _sync_guard = acquire_sync(guard.0, &sync_lock);

    let mut create_info = *p_create_info;
    create_info.image_usage |= vk::ImageUsageFlags::COLOR_ATTACHMENT;
    let old_swapchain = create_info.old_swapchain;

    let pre_cleanup = {
        let mut state = lock_state();
        let old_targets = if old_swapchain != vk::SwapchainKHR::null() {
            state
                .swapchains
                .get_mut(&old_swapchain.as_raw())
                .and_then(|sc| sc.targets.take())
        } else {
            None
        };
        take_swapchain_cleanup(&state.devices, device, old_targets)
    };
    run_swapchain_cleanup(pre_cleanup);

    let res = orig(device, &create_info, p_allocator, p_swapchain);
    if res != vk::Result::SUCCESS {
        return res;
    }

    let swapchain = *p_swapchain;
    let post_cleanup = {
        let mut state = lock_state();
        if old_swapchain != vk::SwapchainKHR::null() && old_swapchain != swapchain {
            state.swapchains.remove(&old_swapchain.as_raw());
        }
        let replaced_targets = state
            .swapchains
            .insert(
                swapchain.as_raw(),
                SwapchainState {
                    device,
                    format: create_info.image_format,
                    extent: create_info.image_extent,
                    pre_transform: create_info.pre_transform,
                    targets: None
                }
            )
            .and_then(|old_sc| old_sc.targets);
        replaced_targets.and_then(|t| take_swapchain_cleanup(&state.devices, device, Some(t)))
    };
    run_swapchain_cleanup(post_cleanup);
    info!(
        "Captured Vulkan swapchain {:x} ({}x{}, format={}, transform={:#x})",
        swapchain.as_raw(),
        create_info.image_extent.width,
        create_info.image_extent.height,
        create_info.image_format.as_raw(),
        create_info.pre_transform.as_raw()
    );
    res
}

unsafe extern "system" fn hk_vkDestroySwapchainKHR(
    device: vk::Device,
    swapchain: vk::SwapchainKHR,
    p_allocator: *const vk::AllocationCallbacks<'_>
) {
    if device == vk::Device::null() {
        return;
    }
    let guard = HookGuard::enter();
    let sync_lock = device_sync_lock(device);
    let _sync_guard = acquire_sync(guard.0, &sync_lock);

    let (cleanup, orig_fn) = {
        let mut state = lock_state();
        let cleanup = if swapchain != vk::SwapchainKHR::null() {
            let targets = state
                .swapchains
                .remove(&swapchain.as_raw())
                .and_then(|sc| sc.targets);
            take_swapchain_cleanup(&state.devices, device, targets)
        } else {
            None
        };
        let orig_fn = state
            .devices
            .get(&device.as_raw())
            .map(|d| d.swapchain_loader.fp().destroy_swapchain_khr);
        (cleanup, orig_fn)
    };
    run_swapchain_cleanup(cleanup);
    let orig = orig_fn.or_else(|| {
        orig_gdpa()
            .and_then(|gdpa| gdpa(device, c"vkDestroySwapchainKHR".as_ptr()))
            .map(|raw| mem::transmute_copy(&raw))
    });
    if let Some(orig) = orig {
        orig(device, swapchain, p_allocator);
    }
}

fn can_render_overlay(state: &VulkanState, queue: vk::Queue, swapchain: vk::SwapchainKHR) -> bool {
    let Some(sc) = state.swapchains.get(&swapchain.as_raw()) else { return false };
    let Some(dev) = state.devices.get(&sc.device.as_raw()) else { return false };
    let qfam = state
        .queues
        .get(&queue.as_raw())
        .map(|q| q.family_index)
        .unwrap_or(dev.graphics_queue_family);
    if !dev.graphics_families.contains(&qfam) {
        return false;
    }
    dev.renderer.as_ref().is_none_or(|dr| dr.queue_family == qfam)
}

fn resolve_orig_present(
    state: &VulkanState,
    queue: vk::Queue,
    swapchain: Option<vk::SwapchainKHR>
) -> Option<vk::PFN_vkQueuePresentKHR> {
    let device = swapchain
        .and_then(|sc| state.swapchains.get(&sc.as_raw()).map(|s| s.device))
        .or_else(|| state.queues.get(&queue.as_raw()).map(|q| q.device));

    device
        .and_then(|d| state.devices.get(&d.as_raw()))
        .map(|d| d.swapchain_loader.fp().queue_present_khr)
        .or_else(|| match ORIG_QUEUE_PRESENT_KHR.load(Ordering::Acquire) {
            0 => None,
            addr => Some(unsafe { mem::transmute::<usize, vk::PFN_vkQueuePresentKHR>(addr) })
        })
}

unsafe extern "system" fn hk_vkQueuePresentKHR(
    queue: vk::Queue,
    p_present_info: *const vk::PresentInfoKHR<'_>
) -> vk::Result {
    let guard = HookGuard::enter();
    let first_swapchain = p_present_info
        .as_ref()
        .filter(|info| info.swapchain_count > 0 && !info.p_swapchains.is_null())
        .map(|info| *info.p_swapchains)
        .filter(|&sc| sc != vk::SwapchainKHR::null());

    let (orig_present, swapchain_meta) = {
        let state = lock_state();
        let orig = resolve_orig_present(&state, queue, first_swapchain);
        let meta = first_swapchain
            .filter(|&sc| can_render_overlay(&state, queue, sc))
            .and_then(|sc| {
                state
                    .swapchains
                    .get(&sc.as_raw())
                    .map(|s| (sc, s.extent, s.pre_transform))
            });
        (orig, meta)
    };

    let Some(orig_present) = orig_present else {
        return vk::Result::ERROR_DEVICE_LOST;
    };

    let passthrough = || -> vk::Result {
        let sync_lock = (!VULKAN_DISABLED.load(Ordering::Acquire))
            .then(|| present_sync_lock(queue, first_swapchain))
            .flatten();
        let _sync_guard = acquire_sync(guard.0, &sync_lock);
        orig_present(queue, p_present_info)
    };

    if VULKAN_DISABLED.load(Ordering::Acquire)
        || !VULKAN_GUI_READY.load(Ordering::Acquire)
        || queue == vk::Queue::null()
        || p_present_info.is_null()
        || (*p_present_info).swapchain_count != 1
        || (*p_present_info).p_image_indices.is_null()
    {
        return passthrough();
    }

    let Some((swapchain, extent, pre_transform)) = swapchain_meta else {
        return passthrough();
    };

    if extent.width == 0 || extent.height == 0 {
        return passthrough();
    }

    let (logical_w, logical_h) = logical_screen_size(extent, pre_transform);
    let gui_frame = {
        let mut gui = gui_instance_safe()
            .lock()
            .unwrap_or_else(|e| {
                warn!("Gui mutex poisoned, recovering");
                e.into_inner()
            });
        if gui.is_empty() || gui.start_time.elapsed().as_secs_f32() < 1.0 {
            None
        } else {
            gui.set_screen_size(logical_w, logical_h);
            let output = gui.run();
            let ppp = output.pixels_per_point;
            let primitives = gui.context.tessellate(output.shapes, ppp);
            Some((ppp, primitives, output.textures_delta))
        }
    };
    let Some((pixels_per_point, mut clipped_primitives, textures_delta)) = gui_frame else {
        return passthrough();
    };

    transform_primitives(
        &mut clipped_primitives,
        logical_w,
        logical_h,
        pixels_per_point,
        pre_transform
    );

    let sync_lock = present_sync_lock(queue, first_swapchain);
    let _sync_guard = acquire_sync(guard.0, &sync_lock);

    let present_info = &*p_present_info;
    let image_index = *present_info.p_image_indices;
    let unity_wait_sems = if present_info.wait_semaphore_count > 0
        && !present_info.p_wait_semaphores.is_null()
    {
        slice::from_raw_parts(
            present_info.p_wait_semaphores,
            present_info.wait_semaphore_count as usize
        )
    } else {
        &[]
    };

    let render_res = render_overlay_locked(
        &mut lock_state(),
        queue,
        swapchain,
        image_index,
        unity_wait_sems,
        OverlayFrame {
            extent,
            pre_transform,
            pixels_per_point,
            primitives: &clipped_primitives,
            textures_delta
        }
    );

    match render_res {
        Ok(Some(overlay)) => {
            let mut modified_present = *present_info;
            modified_present.wait_semaphore_count = 1;
            modified_present.p_wait_semaphores = &overlay.render_finished;
            let present_res = orig_present(queue, &modified_present);
            if !matches!(present_res, vk::Result::SUCCESS | vk::Result::SUBOPTIMAL_KHR) {
                reset_failed_present(overlay);
            }
            present_res
        }
        Ok(None) => orig_present(queue, p_present_info),
        Err(e) => {
            error!("Vulkan overlay render failed: {}", e);
            orig_present(queue, p_present_info)
        }
    }
}

unsafe fn with_queue_sync<T: Copy>(
    queue: vk::Queue,
    fallback: &AtomicUsize,
    from_dev: impl FnOnce(&DeviceState) -> Option<T>,
    call: impl FnOnce(T) -> vk::Result
) -> vk::Result {
    let guard = HookGuard::enter();
    let (orig, sync_lock) = {
        let state = lock_state();
        let dev = state
            .queues
            .get(&queue.as_raw())
            .and_then(|q| state.devices.get(&q.device.as_raw()))
            .or_else(|| (state.devices.len() == 1).then(|| state.devices.values().next()).flatten());
        let orig = dev.and_then(from_dev).or_else(|| load_atomic_fn(fallback));
        (orig, dev.map(|d| Arc::clone(&d.sync_lock)))
    };
    let Some(orig) = orig else {
        return vk::Result::ERROR_DEVICE_LOST;
    };
    if VULKAN_DISABLED.load(Ordering::Acquire) {
        return call(orig);
    }
    let _sync_guard = acquire_sync(guard.0, &sync_lock);
    call(orig)
}

unsafe extern "system" fn hk_vkQueueSubmit(
    queue: vk::Queue,
    submit_count: u32,
    p_submits: *const vk::SubmitInfo<'_>,
    fence: vk::Fence
) -> vk::Result {
    with_queue_sync(
        queue,
        &ORIG_QUEUE_SUBMIT,
        |d| Some(d.device.fp_v1_0().queue_submit),
        |orig| orig(queue, submit_count, p_submits, fence)
    )
}

unsafe extern "system" fn hk_vkQueueSubmit2(
    queue: vk::Queue,
    submit_count: u32,
    p_submits: *const vk::SubmitInfo2<'_>,
    fence: vk::Fence
) -> vk::Result {
    with_queue_sync(
        queue,
        &ORIG_QUEUE_SUBMIT2,
        |d| d.orig_submit2,
        |orig| orig(queue, submit_count, p_submits, fence)
    )
}

unsafe extern "system" fn hk_vkQueueWaitIdle(queue: vk::Queue) -> vk::Result {
    with_queue_sync(
        queue,
        &ORIG_QUEUE_WAIT_IDLE,
        |d| Some(d.device.fp_v1_0().queue_wait_idle),
        |orig| orig(queue)
    )
}

unsafe extern "system" fn hk_vkDeviceWaitIdle(device: vk::Device) -> vk::Result {
    let guard = HookGuard::enter();
    let (orig, sync_lock) = {
        let state = lock_state();
        let dev = state.devices.get(&device.as_raw());
        let orig = dev
            .map(|d| d.device.fp_v1_0().device_wait_idle)
            .or_else(|| load_atomic_fn(&ORIG_DEVICE_WAIT_IDLE));
        (orig, dev.map(|d| Arc::clone(&d.sync_lock)))
    };
    let Some(orig) = orig else {
        return vk::Result::ERROR_DEVICE_LOST;
    };
    if VULKAN_DISABLED.load(Ordering::Acquire) {
        return orig(device);
    }
    let _sync_guard = acquire_sync(guard.0, &sync_lock);
    orig(device)
}

unsafe fn lookup_device_hook(name: &str) -> vk::PFN_vkVoidFunction {
    match name {
        "vkGetDeviceProcAddr" => vk_fn!(hk_vkGetDeviceProcAddr as vk::PFN_vkGetDeviceProcAddr),
        "vkDestroyDevice" => vk_fn!(hk_vkDestroyDevice as vk::PFN_vkDestroyDevice),
        "vkDeviceWaitIdle" => vk_fn!(hk_vkDeviceWaitIdle as vk::PFN_vkDeviceWaitIdle),
        "vkGetDeviceQueue" => vk_fn!(hk_vkGetDeviceQueue as vk::PFN_vkGetDeviceQueue),
        "vkGetDeviceQueue2" => vk_fn!(hk_vkGetDeviceQueue2 as vk::PFN_vkGetDeviceQueue2),
        "vkQueueSubmit" => vk_fn!(hk_vkQueueSubmit as vk::PFN_vkQueueSubmit),
        "vkQueueSubmit2" | "vkQueueSubmit2KHR" => {
            vk_fn!(hk_vkQueueSubmit2 as vk::PFN_vkQueueSubmit2)
        }
        "vkQueueWaitIdle" => vk_fn!(hk_vkQueueWaitIdle as vk::PFN_vkQueueWaitIdle),
        "vkCreateSwapchainKHR" => vk_fn!(hk_vkCreateSwapchainKHR as vk::PFN_vkCreateSwapchainKHR),
        "vkDestroySwapchainKHR" => vk_fn!(hk_vkDestroySwapchainKHR as vk::PFN_vkDestroySwapchainKHR),
        "vkQueuePresentKHR" => vk_fn!(hk_vkQueuePresentKHR as vk::PFN_vkQueuePresentKHR),
        _ => None
    }
}

unsafe extern "system" fn hk_vkGetDeviceProcAddr(
    device: vk::Device,
    p_name: *const c_char
) -> vk::PFN_vkVoidFunction {
    let Some(gdpa) = orig_gdpa() else { return None };
    if IN_VK_HOOK.with(Cell::get)
        || VULKAN_DISABLED.load(Ordering::Acquire)
        || device == vk::Device::null()
        || p_name.is_null()
    {
        return gdpa(device, p_name);
    }
    let _guard = HookGuard::enter();
    let real = gdpa(device, p_name);
    if real.is_none() || !lock_state().devices.contains_key(&device.as_raw()) {
        return real;
    }
    let Ok(name) = CStr::from_ptr(p_name).to_str() else {
        return real;
    };
    lookup_device_hook(name).or(real)
}

unsafe extern "system" fn hk_vkGetInstanceProcAddr(
    instance: vk::Instance,
    p_name: *const c_char
) -> vk::PFN_vkVoidFunction {
    let Some(gipa) = orig_gipa() else { return None };
    if IN_VK_HOOK.with(Cell::get) || VULKAN_DISABLED.load(Ordering::Acquire) || p_name.is_null() {
        return gipa(instance, p_name);
    }
    let _guard = HookGuard::enter();
    let real = gipa(instance, p_name);
    if real.is_none() {
        return real;
    }
    let Ok(name) = CStr::from_ptr(p_name).to_str() else {
        return real;
    };

    if name == "vkGetInstanceProcAddr" {
        return vk_fn!(hk_vkGetInstanceProcAddr as vk::PFN_vkGetInstanceProcAddr);
    }
    if name == "vkCreateInstance" {
        if let Some(f) = real {
            ORIG_CREATE_INSTANCE.store(f as usize, Ordering::Release);
        }
        return vk_fn!(hk_vkCreateInstance as vk::PFN_vkCreateInstance);
    }

    if instance == vk::Instance::null() || !lock_state().instances.contains_key(&instance.as_raw()) {
        return real;
    }

    match name {
        "vkDestroyInstance" => vk_fn!(hk_vkDestroyInstance as vk::PFN_vkDestroyInstance),
        "vkEnumeratePhysicalDevices" => {
            vk_fn!(hk_vkEnumeratePhysicalDevices as vk::PFN_vkEnumeratePhysicalDevices)
        }
        "vkCreateDevice" => vk_fn!(hk_vkCreateDevice as vk::PFN_vkCreateDevice),
        _ => lookup_device_hook(name).or(real)
    }
}

unsafe fn read_u32(addr: usize) -> u32 {
    *(addr as *const u32)
}

fn arm64_branch_target(pc: usize, insn: u32, op: u32) -> Option<usize> {
    if (insn & ARM64_B_MASK) != op {
        return None;
    }
    let imm26 = ((insn & ARM64_B_IMM26) << 6) as i32 >> 6;
    Some(pc.wrapping_add_signed((imm26 as isize) << 2))
}

fn is_arm64_pad(insn: u32) -> bool {
    (insn & ARM64_BTI_MASK) == ARM64_BTI_OP || insn == ARM64_NOP
}

fn unwrap_thunk_step(addr: usize) -> Option<usize> {
    let mut pc = addr;
    for _ in 0..THUNK_MAX_PADS {
        if is_arm64_pad(unsafe { read_u32(pc) }) {
            pc = pc.wrapping_add(4);
        } else {
            break;
        }
    }

    let insn0 = unsafe { read_u32(pc) };
    if let Some(target) = arm64_branch_target(pc, insn0, ARM64_B_OP) {
        return Some(target);
    }

    if matches!(insn0, ARM64_PACIASP | ARM64_PACIBSP) {
        pc = pc.wrapping_add(4);
    }
    if unsafe { read_u32(pc) } != ARM64_STP_FP_LR
        || unsafe { read_u32(pc.wrapping_add(4)) } != ARM64_MOV_FP_SP
        || unsafe { read_u32(pc.wrapping_add(12)) } != ARM64_LDP_FP_LR
    {
        return None;
    }
    let ep0 = unsafe { read_u32(pc.wrapping_add(16)) };
    let valid_epilogue = matches!(ep0, ARM64_RET | ARM64_RETAA | ARM64_RETAB)
        || (matches!(ep0, ARM64_AUTIASP | ARM64_AUTIBSP)
            && unsafe { read_u32(pc.wrapping_add(20)) } == ARM64_RET);
    if !valid_epilogue {
        return None;
    }
    arm64_branch_target(pc.wrapping_add(8), unsafe { read_u32(pc.wrapping_add(8)) }, ARM64_BL_OP)
}

fn unwrap_branch_thunk(addr: usize) -> usize {
    let mut cur = addr;
    for _ in 0..THUNK_MAX_HOPS {
        let Some(next) = unwrap_thunk_step(cur) else {
            break;
        };
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

fn init_internal() -> Result<(), Error> {
    let vk_handle = unsafe { libc::dlopen(c"libvulkan.so".as_ptr(), libc::RTLD_LAZY) };
    if vk_handle.is_null() {
        info!("libvulkan.so not available, skipping Vulkan hooks");
        return Ok(());
    }

    let gipa_sym = unsafe { libc::dlsym(vk_handle, c"vkGetInstanceProcAddr".as_ptr()) };
    let gdpa_sym = unsafe { libc::dlsym(vk_handle, c"vkGetDeviceProcAddr".as_ptr()) };
    if gipa_sym.is_null() || gdpa_sym.is_null() || gipa_sym == gdpa_sym {
        warn!("Failed to resolve Vulkan proc lookup symbols");
        disable();
        return Ok(());
    }

    let gipa_target = unwrap_branch_thunk(gipa_sym as usize);
    let gdpa_target = unwrap_branch_thunk(gdpa_sym as usize);
    if gipa_target == gdpa_target {
        warn!("Vulkan proc lookup targets alias, skipping Vulkan hooks");
        disable();
        return Ok(());
    }

    info!("Hooking Vulkan proc lookups");
    let interceptor = &Hachimi::instance().interceptor;
    let orig_gipa_ptr = interceptor.hook(gipa_target, hk_vkGetInstanceProcAddr as usize)?;
    ORIG_GIPA.store(orig_gipa_ptr, Ordering::Release);

    let orig_gdpa_ptr = interceptor.hook(gdpa_target, hk_vkGetDeviceProcAddr as usize)?;
    ORIG_GDPA.store(orig_gdpa_ptr, Ordering::Release);

    Ok(())
}

pub fn init() {
    init_internal().unwrap_or_else(|e| {
        error!("Vulkan hook init failed: {}", e);
    });
}

pub fn set_gui_ready() {
    VULKAN_GUI_READY.store(true, Ordering::Release);
}

pub fn disable() {
    VULKAN_GUI_READY.store(false, Ordering::Release);
    VULKAN_DISABLED.store(true, Ordering::Release);
}
