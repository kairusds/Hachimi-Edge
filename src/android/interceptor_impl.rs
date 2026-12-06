use std::{ffi::{c_int, c_void}, ptr};

use libc::{mprotect, sysconf, PROT_EXEC, PROT_READ, PROT_WRITE, _SC_PAGESIZE};

use crate::core::{interceptor::HookHandle, Error};

const DEFAULT_PAGE_SIZE: usize = 4096;
const MEMORY_OP_SUCCESS: c_int = 0;
const MEMORY_OP_ERROR: c_int = 1;

extern "C" {
    fn ClearCache(start: *mut c_void, end: *mut c_void);
}

#[no_mangle]
pub unsafe extern "C" fn DobbyCodePatch(
    dst: *mut c_void,
    src: *const u8,
    size: u32,
) -> c_int {
    if dst.is_null() || src.is_null() {
        return MEMORY_OP_ERROR;
    }
    if size == 0 {
        return MEMORY_OP_SUCCESS;
    }

    let page_size = match sysconf(_SC_PAGESIZE) {
        s if s > 0 && (s as usize).is_power_of_two() => s as usize,
        _ => DEFAULT_PAGE_SIZE,
    };
    let page_mask = !(page_size - 1);
    let start = dst as usize;
    let len = size as usize;
    let end = match start.checked_add(len) {
        Some(v) => v,
        None => return MEMORY_OP_ERROR,
    };

    let first_page = start & page_mask;
    let last_page = (end - 1) & page_mask;
    let span = (last_page - first_page) + page_size;
    let rwx = PROT_READ | PROT_WRITE | PROT_EXEC;
    let rx = PROT_READ | PROT_EXEC;

    if mprotect(first_page as *mut c_void, span, rwx) != 0 {
        return MEMORY_OP_ERROR;
    }
    ptr::copy_nonoverlapping(src, dst as *mut u8, len);
    let restore_rc = mprotect(first_page as *mut c_void, span, rx);
    ClearCache(dst, end as *mut c_void);

    if restore_rc == 0 {
        MEMORY_OP_SUCCESS
    } else {
        MEMORY_OP_ERROR
    }
}

pub unsafe fn hook(orig_addr: usize, hook_addr: usize) -> Result<usize, Error> {
    Ok(dobby_rs::hook(orig_addr as *mut c_void, hook_addr as *mut c_void)? as usize)
}

impl From<dobby_rs::DobbyHookError> for Error {
    fn from(e: dobby_rs::DobbyHookError) -> Self {
        Error::HookingError(e.to_string())
    }
}

pub unsafe fn unhook(hook: &HookHandle) -> Result<(), Error> {
    dobby_rs::unhook(hook.orig_addr as *mut c_void)?;
    Ok(())
}

pub unsafe fn find_symbol_by_name(module: &str, symbol: &str) -> Result<usize, Error> {
    dobby_rs::resolve_symbol(module, symbol)
        .map(|v| v as usize)
        .ok_or(Error::SymbolNotFound(module.to_owned(), symbol.to_owned()))
}

// These are unused on Android

pub unsafe fn get_vtable_from_instance(_instance_addr: usize) -> *mut usize {
    unimplemented!();
}

pub unsafe fn hook_vtable(_vtable: *mut usize, _vtable_index: usize, _hook_addr: usize) -> Result<HookHandle, Error> {
    unimplemented!();
}

pub unsafe fn unhook_vtable(_hook: &HookHandle) -> Result<(), Error> {
    unimplemented!();
}