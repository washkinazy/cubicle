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

pub(crate) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub(crate) fn format_date(parts: &libc::tm) -> Option<String> {
    const WEEKDAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let weekday = WEEKDAYS.get(usize::try_from(parts.tm_wday).ok()?)?;
    let month = MONTHS.get(usize::try_from(parts.tm_mon).ok()?)?;
    let day = parts.tm_mday;
    (1..=31)
        .contains(&day)
        .then(|| format!("{weekday}, {month} {day}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_formats_new_year_in_local_calendar_order() {
        let before_midnight = libc::tm {
            tm_sec: 59,
            tm_min: 59,
            tm_hour: 23,
            tm_mday: 31,
            tm_mon: 11,
            tm_year: 124,
            tm_wday: 2,
            tm_yday: 365,
            tm_isdst: 0,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        };
        let after_midnight = libc::tm {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 1,
            tm_mon: 0,
            tm_year: 125,
            tm_wday: 3,
            tm_yday: 0,
            ..before_midnight
        };

        assert_eq!(
            format_date(&before_midnight).as_deref(),
            Some("Tuesday, December 31")
        );
        assert_eq!(
            format_date(&after_midnight).as_deref(),
            Some("Wednesday, January 1")
        );
    }
}
