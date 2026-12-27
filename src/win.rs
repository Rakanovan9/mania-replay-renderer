//! The two Windows calls the standard library doesn't have.

use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::sync::OnceLock;

/// JOBOBJECT_EXTENDED_LIMIT_INFORMATION
#[repr(C)]
#[derive(Default)]
struct Limits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    working_set: [usize; 2],
    active_processes: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
    io: [u64; 6],
    memory: [usize; 4],
}

extern "system" {
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn SetConsoleTitleW(title: *const u16) -> i32;
}

/// Else the window is named after the program's path.
pub fn title(text: &str) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe { SetConsoleTitleW(text.as_ptr()) };
}

/// Ends `child`, and the ffmpeg it starts, when this program ends in any way (window closed, killed).
pub fn end_with_this_program(child: &std::process::Child) {
    // never closed by us: Windows closes it when the program ends, and that ends everything in it
    static JOB: OnceLock<usize> = OnceLock::new();
    let job = *JOB.get_or_init(|| {
        const EXTENDED_LIMITS: i32 = 9;
        const KILL_ON_CLOSE: u32 = 0x2000;
        let limits = Limits { flags: KILL_ON_CLOSE, ..Limits::default() };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            SetInformationJobObject(job, EXTENDED_LIMITS, (&limits as *const Limits).cast(), size_of::<Limits>() as u32);
            job as usize
        }
    });
    unsafe { AssignProcessToJobObject(job as *mut c_void, child.as_raw_handle().cast()) };
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_limits_have_windows_size() {
        assert_eq!(size_of::<super::Limits>(), 144);
    }
}
