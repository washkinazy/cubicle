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

/// Format the wall clock for both the panel and the lock screen.
pub(crate) fn format_clock(
    config: &crate::config::Clock,
    hour: u32,
    minute: u32,
    second: u32,
) -> String {
    let hour_label = if config.use_24_hour {
        format!("{hour:02}")
    } else {
        (1 + (hour + 11) % 12).to_string()
    };
    let mut time = format!("{hour_label}:{minute:02}");
    if config.show_seconds {
        time.push_str(&format!(":{second:02}"));
    }
    if !config.use_24_hour {
        time.push_str(if hour >= 12 { " PM" } else { " AM" });
    }
    time
}
