//! Windows + Vulkan: `vulkan-1.dll` is delay-loaded (see build.rs), so Pippo
//! starts on machines without a Vulkan driver; only the whisper worker ever calls
//! into it. If the DLL is missing there, this failure hook hands ggml a stub
//! `vkGetInstanceProcAddr` whose `vkEnumerateInstanceVersion` fails: ggml's
//! Vulkan backend then reports "no Vulkan" (a C++ exception it catches) and
//! whisper runs on the CPU, instead of the process dying on an unresolved import.
//!
//! Included as a module by each binary (the hook must live in the executable's
//! own objects to override delayimp.lib's default).

use std::ffi::{c_char, c_void, CStr};

#[repr(C)]
pub struct DelayLoadInfo {
    cb: u32,
    pidd: *const c_void,
    ppfn: *mut *const c_void,
    sz_dll: *const c_char,
    import_by_name: i32,
    proc_name: *const c_char,
    hmod_cur: *mut c_void,
    pfn_cur: *const c_void,
    last_error: u32,
}

const DLI_FAIL_LOAD_LIB: u32 = 3;
const DLI_FAIL_GET_PROC: u32 = 4;
const VK_ERROR_INITIALIZATION_FAILED: i32 = -3;

extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
}

unsafe extern "system" fn enumerate_instance_version(_version: *mut u32) -> i32 {
    VK_ERROR_INITIALIZATION_FAILED
}

unsafe extern "system" fn get_instance_proc_addr(_instance: *mut c_void, name: *const c_char) -> *const c_void {
    // SAFETY: Vulkan passes a NUL-terminated name.
    if !name.is_null() && unsafe { CStr::from_ptr(name) }.to_bytes() == b"vkEnumerateInstanceVersion" {
        return enumerate_instance_version as *const c_void;
    }
    std::ptr::null()
}

unsafe extern "system" fn failure_hook(notify: u32, info: *const DelayLoadInfo) -> *const c_void {
    // SAFETY: the delay-load helper passes a valid DelayLoadInfo.
    let Some(info) = (unsafe { info.as_ref() }) else { return std::ptr::null() };
    if info.sz_dll.is_null() || !unsafe { CStr::from_ptr(info.sz_dll) }.to_bytes().eq_ignore_ascii_case(b"vulkan-1.dll") {
        return std::ptr::null();
    }
    match notify {
        // Any non-null module makes the helper go on to GetProcAddress, which fails
        // on our exe and comes back here as DLI_FAIL_GET_PROC.
        // SAFETY: plain query of our own module.
        DLI_FAIL_LOAD_LIB => unsafe { GetModuleHandleW(std::ptr::null()) as *const c_void },
        DLI_FAIL_GET_PROC
            if info.import_by_name != 0
                && !info.proc_name.is_null()
                && unsafe { CStr::from_ptr(info.proc_name) }.to_bytes() == b"vkGetInstanceProcAddr" =>
        {
            get_instance_proc_addr as *const c_void
        }
        _ => std::ptr::null(),
    }
}

type Hook = unsafe extern "system" fn(u32, *const DelayLoadInfo) -> *const c_void;

#[no_mangle]
#[used]
#[allow(non_upper_case_globals)]
pub static __pfnDliFailureHook2: Hook = failure_hook;
