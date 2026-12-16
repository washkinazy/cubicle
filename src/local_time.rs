use std::mem::MaybeUninit;

/// Get local wall-clock fields without changing the process timezone.
pub(crate) fn now() -> Option<libc::tm> {
    let mut parts = MaybeUninit::uninit();
    // SAFETY: time accepts a null pointer. On success localtime_r writes the
    // caller-owned tm and returns its address.
    unsafe {
        let timestamp = libc::time(std::ptr::null_mut());
        if timestamp == -1 || libc::localtime_r(&timestamp, parts.as_mut_ptr()).is_null() {
            return None;
        }
        Some(parts.assume_init())
    }
}
