use super::NativeUnit;
use std::ffi::c_void;

unsafe extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    #[cfg(target_os = "linux")]
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
    #[cfg(target_os = "macos")]
    fn pthread_jit_write_protect_np(enabled: i32);
    #[cfg(target_os = "macos")]
    fn sys_icache_invalidate(start: *mut c_void, len: usize);
}

const READ: i32 = 1;
const WRITE: i32 = 2;
const EXEC: i32 = 4;
const PRIVATE: i32 = 2;
#[cfg(target_os = "macos")]
const ANON_JIT: i32 = 0x1000 | 0x0800;
#[cfg(target_os = "linux")]
const ANON: i32 = 0x20;

/// One immutable image. Only the engine can invoke it, while its function
/// cache still owns all strings referenced by the generated instructions.
pub(super) struct Executable {
    ptr: *mut c_void,
    pub(super) units: usize,
}

// After publication neither the mapping nor its permissions are mutated.
// Its last owner can unmap it on any thread.
unsafe impl Send for Executable {}
unsafe impl Sync for Executable {}

impl Executable {
    pub(super) fn new(code: &[NativeUnit]) -> Result<Self, String> {
        let len = std::mem::size_of_val(code);
        #[cfg(target_os = "macos")]
        let (prot, flags) = (READ | WRITE | EXEC, PRIVATE | ANON_JIT);
        #[cfg(target_os = "linux")]
        let (prot, flags) = (READ | WRITE, PRIVATE | ANON);
        let ptr = unsafe { mmap(std::ptr::null_mut(), len, prot, flags, -1, 0) };
        if ptr as isize == -1 || ptr.is_null() {
            return Err(format!(
                "incremental JIT mapping failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let image = Self {
            ptr,
            units: code.len(),
        };
        unsafe {
            #[cfg(target_os = "macos")]
            pthread_jit_write_protect_np(0);
            std::ptr::copy_nonoverlapping(code.as_ptr(), ptr.cast(), code.len());
            #[cfg(target_os = "macos")]
            {
                pthread_jit_write_protect_np(1);
                sys_icache_invalidate(ptr, len);
            }
            #[cfg(target_os = "linux")]
            if mprotect(ptr, len, READ | EXEC) != 0 {
                return Err(format!(
                    "incremental JIT protection failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        Ok(image)
    }

    pub(super) fn entry(&self) -> *const c_void {
        self.ptr
    }
}

impl Drop for Executable {
    fn drop(&mut self) {
        unsafe {
            munmap(self.ptr, self.units * std::mem::size_of::<NativeUnit>());
        }
    }
}
