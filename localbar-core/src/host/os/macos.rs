use std::ffi::{c_int, CStr};
use std::io::Error;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use super::ProcessState;

const INCLUDE_EXITED: u64 = 1;
const MICROSECONDS_PER_SECOND: u64 = 1_000_000;
const BOOT_ID_NAME: &CStr = c"kern.bootsessionuuid";
const BOOT_ID_CAPACITY: usize = 64;

pub fn state(pid: libc::pid_t) -> ProcessState {
    let size = size_of::<libc::proc_bsdinfo>() as c_int;
    // SAFETY: proc_bsdinfo holds only integers, for which all zeroes is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
    // SAFETY: the buffer is a proc_bsdinfo and its exact size is passed with it.
    let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, INCLUDE_EXITED, (&raw mut info).cast(), size) };
    if read != size {
        let missing = Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        return if missing { ProcessState::Gone } else { ProcessState::Hidden };
    }
    if info.pbi_status == libc::SZOMB {
        return ProcessState::Gone;
    }
    ProcessState::Running { start_time: info.pbi_start_tvsec * MICROSECONDS_PER_SECOND + info.pbi_start_tvusec }
}

pub fn processes_in_group(group: libc::pid_t) -> Result<Vec<libc::pid_t>, String> {
    // SAFETY: with no buffer, proc_listpgrppids(3) only returns how many entries to make room for.
    let mut capacity = unsafe { libc::proc_listpgrppids(group, null_mut(), 0) }.max(1) as usize;
    loop {
        let mut pids: Vec<libc::pid_t> = vec![0; capacity];
        let found = list_group(group, &mut pids)?;
        if found < capacity {
            pids.truncate(found);
            return Ok(pids);
        }
        capacity *= 2;
    }
}

fn list_group(group: libc::pid_t, pids: &mut [libc::pid_t]) -> Result<usize, String> {
    // SAFETY: __error(3) returns the calling thread's errno, which is always writable.
    unsafe { *libc::__error() = 0 };
    // SAFETY: the buffer is writable for the size in bytes passed with it.
    let found = unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), size_of_val(pids) as c_int) };
    let error = Error::last_os_error();
    match (found, error.raw_os_error()) {
        (1.., _) | (0, Some(0)) => Ok(found as usize),
        _ => Err(format!("couldn't list process group {group}: {error}")),
    }
}

pub fn boot_id() -> Result<String, String> {
    let mut text = [0u8; BOOT_ID_CAPACITY];
    let mut size = text.len();
    // SAFETY: the name is NUL-terminated, and the buffer is writable for the size passed with it.
    let read = unsafe { libc::sysctlbyname(BOOT_ID_NAME.as_ptr(), text.as_mut_ptr().cast(), &raw mut size, null_mut(), 0) };
    if read != 0 {
        return Err(format!("couldn't read the boot identifier: {}", Error::last_os_error()));
    }
    let id = CStr::from_bytes_until_nul(&text).map_err(|e| format!("couldn't read the boot identifier: {e}"))?;
    Ok(id.to_string_lossy().into_owned())
}
