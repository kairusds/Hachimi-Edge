#![allow(non_snake_case)]

use std::{
    collections::HashMap,
    error::Error as StdError,
    ffi::CStr,
    mem,
    os::raw::{c_char, c_void},
    ptr,
    slice,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, MutexGuard
    }
};

use ash::vk::{self, Handle};
use egui::{epaint::Primitive, ClippedPrimitive, Pos2, Rect, TextureId, TexturesDelta};
use egui_ash_renderer::{Options, Renderer};
use once_cell::sync::Lazy;

use crate::core::{Error, Gui, Hachimi};

const IN_FLIGHT_FRAMES: usize = 3;

type VkResult<T> = Result<T, Box<dyn StdError>>;

static VULKAN_GUI_READY: AtomicBool = AtomicBool::new(false);
static ORIG_GIPA: AtomicUsize = AtomicUsize::new(0);
static ORIG_GDPA: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_INSTANCE: AtomicUsize = AtomicUsize::new(0);
static ORIG_QUEUE_PRESENT_KHR: AtomicUsize = AtomicUsize::new(0);

macro_rules! vk_fn {
    ($func:ident as $ty:ty) => {
        Some(mem::transmute::<$ty, unsafe extern "system" fn()>($func))
    };
}

struct FrameSync {
    command_buffer: vk::CommandBuffer,
    fence: vk::Fence,
    render_finished: vk::Semaphore,
    pending_free_textures: Vec<TextureId>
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
    graphics_queue_family: u32,
    graphics_families: Vec<u32>,
    renderer: Option<DeviceRenderer>
}

struct SwapchainTargets {
    image_views: Vec<vk::ImageView>,
    framebuffers: Vec<vk::Framebuffer>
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

fn lock_state() -> MutexGuard<'static, VulkanState> {
    VULKAN_STATE.lock().unwrap_or_else(|e| {
        warn!("Vulkan state mutex poisoned, recovering");
        e.into_inner()
    })
}

fn orig_gipa() -> vk::PFN_vkGetInstanceProcAddr {
    unsafe { mem::transmute(ORIG_GIPA.load(Ordering::Acquire)) }
}

fn orig_gdpa() -> vk::PFN_vkGetDeviceProcAddr {
    unsafe { mem::transmute(ORIG_GDPA.load(Ordering::Acquire)) }
}

fn orig_create_instance() -> vk::PFN_vkCreateInstance {
    unsafe { mem::transmute(ORIG_CREATE_INSTANCE.load(Ordering::Acquire)) }
}

unsafe fn resolve_instance_fn<T: Copy>(
    instance: vk::Instance,
    name: &CStr,
    from_state: impl FnOnce(&ash::Instance) -> T
) -> Option<T> {
    if let Some(f) = lock_state().instances.get(&instance.as_raw()).map(from_state) {
        return Some(f);
    }
    orig_gipa()(instance, name.as_ptr()).map(|raw| mem::transmute_copy(&raw))
}

unsafe fn resolve_device_fn<T: Copy>(
    device: vk::Device,
    name: &CStr,
    from_state: impl FnOnce(&DeviceState) -> T
) -> Option<T> {
    if let Some(f) = lock_state().devices.get(&device.as_raw()).map(from_state) {
        return Some(f);
    }
    orig_gdpa()(device, name.as_ptr()).map(|raw| mem::transmute_copy(&raw))
}

fn load_unhooked_instance(instance: vk::Instance) -> ash::Instance {
    unsafe {
        ash::Instance::load_with(
            |name| {
                if name == c"vkGetDeviceProcAddr" {
                    orig_gdpa() as *const c_void
                } else {
                    orig_gipa()(instance, name.as_ptr())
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
    primitives: &mut [ClippedPrimitive],
    logical_w: i32,
    logical_h: i32,
    pixels_per_point: f32,
    pre_transform: vk::SurfaceTransformFlagsKHR
) {
    let rotated = pre_transform.intersects(
        vk::SurfaceTransformFlagsKHR::ROTATE_90
            | vk::SurfaceTransformFlagsKHR::ROTATE_180
            | vk::SurfaceTransformFlagsKHR::ROTATE_270
    );
    if !rotated {
        return;
    }

    let lw = logical_w as f32 / pixels_per_point;
    let lh = logical_h as f32 / pixels_per_point;
    let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(lw, lh));

    for clipped in primitives.iter_mut() {
        let clamped = clipped.clip_rect.intersect(bounds);
        clipped.clip_rect = Rect::from_two_pos(
            rotate_pos(clamped.min, lw, lh, pre_transform),
            rotate_pos(clamped.max, lw, lh, pre_transform)
        );

        if let Primitive::Mesh(mesh) = &mut clipped.primitive {
            for vertex in &mut mesh.vertices {
                vertex.pos = rotate_pos(vertex.pos, lw, lh, pre_transform);
            }
        }
    }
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
        for fb in targets.framebuffers {
            device.destroy_framebuffer(fb, None);
        }
        for view in targets.image_views {
            device.destroy_image_view(view, None);
        }
    }
}

fn destroy_swapchain_state(devices: &HashMap<u64, DeviceState>, sc: SwapchainState) {
    let Some(targets) = sc.targets else { return };
    let Some(dev) = devices.get(&sc.device.as_raw()) else { return };
    if let Some(dr) = dev.renderer.as_ref() {
        wait_renderer_fences(&dev.device, dr);
    }
    destroy_swapchain_targets(&dev.device, targets);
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
            device.destroy_semaphore(frame.render_finished, None);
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
        let sem_info = vk::SemaphoreCreateInfo::default();

        for command_buffer in cmd_buffers {
            let fence = unsafe { device.create_fence(&fence_info, None)? };
            let render_finished = match unsafe { device.create_semaphore(&sem_info, None) } {
                Ok(sem) => sem,
                Err(e) => {
                    unsafe { device.destroy_fence(fence, None) };
                    return Err(e.into());
                }
            };
            dr.frames.push(FrameSync {
                command_buffer,
                fence,
                render_finished,
                pending_free_textures: Vec::new()
            });
        }
        Ok(())
    })();

    if let Err(e) = setup_frames {
        destroy_device_renderer(device, dr);
        return Err(e);
    }

    info!(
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
        framebuffers: Vec::with_capacity(images.len())
    };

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
    pixels_per_point: f32,
    primitives: &[ClippedPrimitive],
    textures_delta: TexturesDelta
) -> VkResult<Option<vk::Semaphore>> {
    let Some(sc) = state.swapchains.get(&swapchain.as_raw()) else { return Ok(None) };
    let (device_handle, format, extent) = (sc.device, sc.format, sc.extent);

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
    let framebuffer = sc
        .targets
        .as_ref()
        .and_then(|t| t.framebuffers.get(image_index as usize))
        .copied()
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

    if !textures_delta.set.is_empty() {
        dr.renderer
            .set_textures(queue, dr.command_pool, &textures_delta.set)?;
    }

    if primitives.is_empty() {
        if !textures_delta.free.is_empty() {
            let prev_slot = (dr.frame_index + IN_FLIGHT_FRAMES - 1) % IN_FLIGHT_FRAMES;
            dr.frames[prev_slot]
                .pending_free_textures
                .extend(textures_delta.free);
        }
        return Ok(None);
    }

    let cmd = dr.frames[slot].command_buffer;
    let render_finished = dr.frames[slot].render_finished;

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

    let draw_res = dr.renderer.cmd_draw(cmd, extent, pixels_per_point, primitives);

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

    if let Err(e) = unsafe { device.queue_submit(queue, slice::from_ref(&submit_info), fence) } {
        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
        if let Ok(new_fence) = unsafe { device.create_fence(&fence_info, None) } {
            unsafe { device.destroy_fence(fence, None) };
            dr.frames[slot].fence = new_fence;
        }
        return Err(e.into());
    }

    dr.frames[slot]
        .pending_free_textures
        .extend(textures_delta.free);
    dr.frame_index = (dr.frame_index + 1) % IN_FLIGHT_FRAMES;
    Ok(Some(render_finished))
}

unsafe extern "system" fn hk_vkCreateInstance(
    p_create_info: *const vk::InstanceCreateInfo<'_>,
    p_allocator: *const vk::AllocationCallbacks<'_>,
    p_instance: *mut vk::Instance
) -> vk::Result {
    let res = orig_create_instance()(p_create_info, p_allocator, p_instance);
    if res != vk::Result::SUCCESS || p_instance.is_null() {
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
        orig_gipa()(instance, c"vkDestroyInstance".as_ptr()).map(|raw| mem::transmute_copy(&raw))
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
    let Some(orig) = resolve_instance_fn(instance, c"vkEnumeratePhysicalDevices", |inst| {
        inst.fp_v1_0().enumerate_physical_devices
    }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    let res = orig(instance, p_count, p_physical_devices);
    if matches!(res, vk::Result::SUCCESS | vk::Result::INCOMPLETE)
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

fn find_phys_instance(
    state: &mut VulkanState,
    physical_device: vk::PhysicalDevice
) -> Option<ash::Instance> {
    if let Some(inst) = state
        .physical_devices
        .get(&physical_device.as_raw())
        .and_then(|h| state.instances.get(&h.as_raw()))
    {
        return Some(inst.clone());
    }

    for (&inst_raw, inst) in &state.instances {
        let matched = unsafe { inst.enumerate_physical_devices() }
            .is_ok_and(|list| list.iter().any(|p| p.as_raw() == physical_device.as_raw()));
        if matched {
            state
                .physical_devices
                .insert(physical_device.as_raw(), vk::Instance::from_raw(inst_raw));
            return Some(inst.clone());
        }
    }

    state.instances.values().next().cloned()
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

unsafe extern "system" fn hk_vkCreateDevice(
    physical_device: vk::PhysicalDevice,
    p_create_info: *const vk::DeviceCreateInfo<'_>,
    p_allocator: *const vk::AllocationCallbacks<'_>,
    p_device: *mut vk::Device
) -> vk::Result {
    let Some(instance) = find_phys_instance(&mut lock_state(), physical_device) else {
        error!("vkCreateDevice called without captured Vulkan instance");
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    let res = (instance.fp_v1_0().create_device)(physical_device, p_create_info, p_allocator, p_device);
    if res != vk::Result::SUCCESS || p_device.is_null() {
        return res;
    }

    let device = *p_device;
    let ash_device = ash::Device::load(instance.fp_v1_0(), device);
    let swapchain_loader = ash::khr::swapchain::Device::new(&instance, &ash_device);
    ORIG_QUEUE_PRESENT_KHR.store(
        swapchain_loader.fp().queue_present_khr as usize,
        Ordering::Release
    );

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
    let orig_fn = {
        let mut state = lock_state();
        state
            .queues
            .retain(|_, q| q.device.as_raw() != device.as_raw());
        state.devices.remove(&device.as_raw()).map(|mut dev_state| {
            if let Err(e) = dev_state.device.device_wait_idle() {
                warn!("device_wait_idle failed during Vulkan teardown: {:?}", e);
            }
            let swapchain_keys: Vec<u64> = state
                .swapchains
                .iter()
                .filter(|(_, sc)| sc.device.as_raw() == device.as_raw())
                .map(|(&k, _)| k)
                .collect();
            for key in swapchain_keys {
                if let Some(targets) = state.swapchains.remove(&key).and_then(|sc| sc.targets) {
                    destroy_swapchain_targets(&dev_state.device, targets);
                }
            }
            if let Some(dr) = dev_state.renderer.take() {
                destroy_device_renderer(&dev_state.device, dr);
            }
            dev_state.device.fp_v1_0().destroy_device
        })
    };

    let orig = orig_fn.or_else(|| {
        orig_gdpa()(device, c"vkDestroyDevice".as_ptr()).map(|raw| mem::transmute_copy(&raw))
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
    let Some(orig) = resolve_device_fn(device, c"vkGetDeviceQueue", |d| {
        d.device.fp_v1_0().get_device_queue
    }) else {
        return;
    };

    orig(device, queue_family_index, queue_index, p_queue);
    if !p_queue.is_null() {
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
    let Some(orig) = resolve_device_fn(device, c"vkGetDeviceQueue2", |d| {
        d.device.fp_v1_1().get_device_queue2
    }) else {
        return;
    };

    orig(device, p_queue_info, p_queue);
    if !p_queue.is_null() && !p_queue_info.is_null() {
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
    let Some(orig) = resolve_device_fn(device, c"vkCreateSwapchainKHR", |d| {
        d.swapchain_loader.fp().create_swapchain_khr
    }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    if p_create_info.is_null() {
        return orig(device, p_create_info, p_allocator, p_swapchain);
    }

    let mut create_info = *p_create_info;
    create_info.image_usage |= vk::ImageUsageFlags::COLOR_ATTACHMENT;
    let res = orig(device, &create_info, p_allocator, p_swapchain);
    if res != vk::Result::SUCCESS || p_swapchain.is_null() {
        return res;
    }

    let swapchain = *p_swapchain;
    let mut state = lock_state();
    if let Some(old_sc) = state.swapchains.insert(
        swapchain.as_raw(),
        SwapchainState {
            device,
            format: create_info.image_format,
            extent: create_info.image_extent,
            pre_transform: create_info.pre_transform,
            targets: None
        }
    ) {
        destroy_swapchain_state(&state.devices, old_sc);
    }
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
    let orig_fn = {
        let mut state = lock_state();
        if let Some(sc) = state.swapchains.remove(&swapchain.as_raw()) {
            destroy_swapchain_state(&state.devices, sc);
        }
        state
            .devices
            .get(&device.as_raw())
            .map(|d| d.swapchain_loader.fp().destroy_swapchain_khr)
    };
    let orig = orig_fn.or_else(|| {
        orig_gdpa()(device, c"vkDestroySwapchainKHR".as_ptr()).map(|raw| mem::transmute_copy(&raw))
    });
    if let Some(orig) = orig {
        orig(device, swapchain, p_allocator);
    }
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
    let first_swapchain = p_present_info
        .as_ref()
        .filter(|info| info.swapchain_count > 0 && !info.p_swapchains.is_null())
        .map(|info| *info.p_swapchains);

    let (orig_present, swapchain_meta) = {
        let state = lock_state();
        let orig = resolve_orig_present(&state, queue, first_swapchain);
        let meta = first_swapchain.and_then(|sc| {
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

    if !VULKAN_GUI_READY.load(Ordering::Acquire)
        || p_present_info.is_null()
        || (*p_present_info).p_image_indices.is_null()
    {
        return orig_present(queue, p_present_info);
    }

    let Some((swapchain, extent, pre_transform)) = swapchain_meta else {
        return orig_present(queue, p_present_info);
    };

    if extent.width == 0 || extent.height == 0 {
        return orig_present(queue, p_present_info);
    }

    let (logical_w, logical_h) = logical_screen_size(extent, pre_transform);
    let (pixels_per_point, mut clipped_primitives, textures_delta) = {
        let mut gui = Gui::instance_or_init("android.menu_open_key")
            .lock()
            .unwrap_or_else(|e| {
                warn!("Gui mutex poisoned, recovering");
                e.into_inner()
            });
        if gui.is_empty() || gui.start_time.elapsed().as_secs_f32() < 1.0 {
            return orig_present(queue, p_present_info);
        }

        gui.set_screen_size(logical_w, logical_h);
        let output = gui.run();
        let ppp = output.pixels_per_point;
        let primitives = gui.context.tessellate(output.shapes, ppp);
        (ppp, primitives, output.textures_delta)
    };

    transform_primitives(
        &mut clipped_primitives,
        logical_w,
        logical_h,
        pixels_per_point,
        pre_transform
    );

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
        pixels_per_point,
        &clipped_primitives,
        textures_delta
    );

    match render_res {
        Ok(Some(render_finished)) => {
            let mut modified_present = *present_info;
            modified_present.wait_semaphore_count = 1;
            modified_present.p_wait_semaphores = &render_finished;
            orig_present(queue, &modified_present)
        }
        Ok(None) => orig_present(queue, p_present_info),
        Err(e) => {
            error!("Vulkan overlay render failed: {}", e);
            orig_present(queue, p_present_info)
        }
    }
}

unsafe fn lookup_device_hook(name: &str) -> vk::PFN_vkVoidFunction {
    match name {
        "vkGetDeviceProcAddr" => vk_fn!(hk_vkGetDeviceProcAddr as vk::PFN_vkGetDeviceProcAddr),
        "vkDestroyDevice" => vk_fn!(hk_vkDestroyDevice as vk::PFN_vkDestroyDevice),
        "vkGetDeviceQueue" => vk_fn!(hk_vkGetDeviceQueue as vk::PFN_vkGetDeviceQueue),
        "vkGetDeviceQueue2" => vk_fn!(hk_vkGetDeviceQueue2 as vk::PFN_vkGetDeviceQueue2),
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
    let real = orig_gdpa()(device, p_name);
    if real.is_none() || p_name.is_null() {
        return real;
    }
    if !lock_state().devices.contains_key(&device.as_raw()) {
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
    let real = orig_gipa()(instance, p_name);
    if real.is_none() || p_name.is_null() {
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

    if instance != vk::Instance::null() && !lock_state().instances.contains_key(&instance.as_raw()) {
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

fn init_internal() -> Result<(), Error> {
    let vk_handle = unsafe { libc::dlopen(c"libvulkan.so".as_ptr(), libc::RTLD_LAZY) };
    if vk_handle.is_null() {
        info!("libvulkan.so not available, skipping Vulkan hooks");
        return Ok(());
    }

    let gipa_sym = unsafe { libc::dlsym(vk_handle, c"vkGetInstanceProcAddr".as_ptr()) };
    let gdpa_sym = unsafe { libc::dlsym(vk_handle, c"vkGetDeviceProcAddr".as_ptr()) };
    if gipa_sym.is_null() || gdpa_sym.is_null() {
        warn!("Failed to resolve Vulkan proc lookup symbols");
        return Ok(());
    }

    info!("Hooking Vulkan proc lookups");
    let interceptor = &Hachimi::instance().interceptor;
    let orig_gipa_ptr = interceptor.hook(gipa_sym as usize, hk_vkGetInstanceProcAddr as usize)?;
    ORIG_GIPA.store(orig_gipa_ptr, Ordering::Release);

    let orig_gdpa_ptr = interceptor.hook(gdpa_sym as usize, hk_vkGetDeviceProcAddr as usize)?;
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
