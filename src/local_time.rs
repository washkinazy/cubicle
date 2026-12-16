use std::mem::MaybeUninit;

/// Get local wall-clock fields without changing the process timezone.
pub(crate) fn now() -> Option<libc::tm> {
    wall_clock(libc::localtime_r)
}

/// Get UTC fields without changing the process timezone.
pub(crate) fn utc_now() -> Option<libc::tm> {
    wall_clock(libc::gmtime_r)
}

fn wall_clock(
    convert: unsafe extern "C" fn(*const libc::time_t, *mut libc::tm) -> *mut libc::tm,
) -> Option<libc::tm> {
    let mut parts = MaybeUninit::uninit();
    // SAFETY: only localtime_r and gmtime_r are passed. Both receive a valid
    // timestamp and write the caller-owned tm when they return a non-null pointer.
    unsafe {
        let timestamp = libc::time(std::ptr::null_mut());
        if timestamp == -1 || convert(&timestamp, parts.as_mut_ptr()).is_null() {
            return None;
        }
        Some(parts.assume_init())
    }
}
