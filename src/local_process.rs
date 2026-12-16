use std::io;

use tokio::process::Command;

// The systemd unit deliberately leaves foreground lockers running on shutdown.
// Observers must remain tied to Cubicle even when the async runtime is interrupted.
pub fn terminate_with_parent(command: &mut Command) {
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: the child runs only syscall wrappers and constructs any errors
    // from raw OS codes between fork and exec. Checking the parent after
    // installing the signal covers the race where the parent already exited.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            ) == -1
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ECHILD));
            }
            Ok(())
        });
    }
}
