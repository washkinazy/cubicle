use std::{io, os::fd::OwnedFd};

use tokio::io::{Interest, unix::AsyncFd};

pub fn register(fd: OwnedFd, interest: Interest) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: OwnedFd keeps the same descriptor open until AsyncFd deregisters it.
    Ok(unsafe { AsyncFd::register_with_interest(fd, interest)? })
}
