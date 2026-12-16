use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process, thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CpuSample {
    start_ticks: u64,
    user_ticks: u64,
    system_ticks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThreadSample {
    uid: u32,
    voluntary: u64,
    involuntary: u64,
}

struct Sample {
    cpu: CpuSample,
    thread: ThreadSample,
}

pub(super) fn measure(pid: Option<u32>, duration: Duration) -> io::Result<()> {
    let pid = pid.map_or_else(find_cubicle, Ok)?;
    if !named_cubicle(&proc_dir(pid)) {
        return Err(io::Error::other("selected PID is not a Cubicle executable"));
    }
    let before = sample(pid)?;
    let start = Instant::now();
    println!(
        "Measuring Cubicle PID {pid} for {} seconds…",
        duration.as_secs()
    );
    thread::sleep(duration);
    let after = sample(pid)?;
    let elapsed = start.elapsed().as_secs_f64();

    if before.cpu.start_ticks != after.cpu.start_ticks {
        return Err(io::Error::other("Cubicle restarted during the sample"));
    }
    let delta = |first: u64, last: u64| {
        last.checked_sub(first)
            .ok_or_else(|| io::Error::other("process counters changed during the sample"))
    };
    let ticks = delta(before.cpu.user_ticks, after.cpu.user_ticks)?
        .checked_add(delta(before.cpu.system_ticks, after.cpu.system_ticks)?)
        .ok_or_else(|| io::Error::other("process counters overflowed"))?;
    // SAFETY: sysconf with a constant _SC_* query takes no pointers.
    let ticks_per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks_per_second <= 0 {
        return Err(io::Error::other(
            "could not read the Linux CPU tick frequency",
        ));
    }
    let voluntary = delta(before.thread.voluntary, after.thread.voluntary)?;
    let involuntary = delta(before.thread.involuntary, after.thread.involuntary)?;
    let cpu = ticks as f64 / (ticks_per_second as f64 * elapsed) * 100.0;
    println!("Process CPU: {cpu:.2}% of one logical CPU over {elapsed:.2} s");
    println!("Main-thread context switches: {voluntary} voluntary, {involuntary} involuntary");
    Ok(())
}

fn find_cubicle() -> io::Result<u32> {
    let user = rustix::process::geteuid().as_raw();
    let mut matching = fs::read_dir("/proc")?.filter_map(|entry| {
        let entry = entry.ok()?;
        let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
        if pid == process::id() || !named_cubicle(&entry.path()) {
            return None;
        }
        let thread = read_status(&entry.path()).ok()?;
        (thread.uid == user).then_some(pid)
    });
    match (matching.next(), matching.next()) {
        (Some(pid), None) => Ok(pid),
        (Some(_), Some(_)) => Err(io::Error::other(
            "multiple Cubicle processes are running; select one with --pid",
        )),
        (None, _) => Err(io::Error::other(
            "no running Cubicle process found; start Cubicle or select it with --pid",
        )),
    }
}

fn proc_dir(pid: u32) -> PathBuf {
    Path::new("/proc").join(pid.to_string())
}

fn named_cubicle(directory: &Path) -> bool {
    fs::read_link(directory.join("exe")).is_ok_and(|path| {
        path.file_name()
            .is_some_and(|name| name == "cubicle" || name == "cubicle (deleted)")
    })
}

fn sample(pid: u32) -> io::Result<Sample> {
    let directory = proc_dir(pid);
    let before = parse_stat(&read_proc(&directory.join("stat"))?)?;
    let thread = read_status(&directory)?;
    let cpu = parse_stat(&read_proc(&directory.join("stat"))?)?;
    if before.start_ticks != cpu.start_ticks || thread.uid != rustix::process::geteuid().as_raw() {
        return Err(io::Error::other(
            "process identity changed or belongs to another user",
        ));
    }
    Ok(Sample { cpu, thread })
}

fn read_proc(path: &Path) -> io::Result<String> {
    const LIMIT: u64 = 32 * 1024;
    let mut text = String::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(invalid_status());
    }
    Ok(text)
}

fn parse_stat(text: &str) -> io::Result<CpuSample> {
    // The comm field is parenthesized and can itself contain spaces or closing
    // parentheses. Everything after the last delimiter uses regular fields.
    let (_, fields) = text.rsplit_once(") ").ok_or_else(invalid_status)?;
    let mut fields = fields.split_ascii_whitespace();
    let user_ticks = number(fields.nth(11))?;
    let system_ticks = number(fields.next())?;
    let start_ticks = number(fields.nth(6))?;
    Ok(CpuSample {
        start_ticks,
        user_ticks,
        system_ticks,
    })
}

fn read_status(directory: &Path) -> io::Result<ThreadSample> {
    parse_status(&read_proc(&directory.join("status"))?)
}

fn parse_status(text: &str) -> io::Result<ThreadSample> {
    let field = |name| {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .ok_or_else(invalid_status)
    };
    Ok(ThreadSample {
        uid: u32::try_from(number(field("Uid:")?.split_ascii_whitespace().nth(1))?)
            .map_err(io::Error::other)?,
        voluntary: number(Some(field("voluntary_ctxt_switches:")?.trim()))?,
        involuntary: number(Some(field("nonvoluntary_ctxt_switches:")?.trim()))?,
    })
}

fn number(value: Option<&str>) -> io::Result<u64> {
    value
        .and_then(|value| value.parse().ok())
        .ok_or_else(invalid_status)
}

fn invalid_status() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "could not read Linux process counters",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_reads_cpu_counters_with_parentheses_in_comm() {
        let mut fields = [""; 20];
        fields.fill("0");
        fields[0] = "S";
        fields[11] = "120";
        fields[12] = "42";
        fields[19] = "1010";
        assert_eq!(
            parse_stat(&format!("4321 (cubi) cle) {}", fields.join(" "))).unwrap(),
            CpuSample {
                start_ticks: 1010,
                user_ticks: 120,
                system_ticks: 42,
            }
        );
        assert!(parse_stat("4321 (cubicle) S").is_err());
    }

    #[test]
    fn doctor_reads_main_thread_context_switches_and_checks_effective_owner() {
        let status = "Uid:\t12 1000 1000 1000\nvoluntary_ctxt_switches:\t4242\nnonvoluntary_ctxt_switches:\t7\n";
        assert_eq!(
            parse_status(status).unwrap(),
            ThreadSample {
                uid: 1000,
                voluntary: 4242,
                involuntary: 7,
            }
        );
        assert!(parse_status("Uid: 1000 1000 1000 1000").is_err());
    }
}
