mod auth;
mod view;
mod wayland;

use std::{
    env, io,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixDatagram},
        },
    },
    path::Path,
};

use crate::{
    components::wallpaper,
    config::{Config, Result},
};

pub(crate) fn run(config: &Config, wallpaper: Option<&Path>) -> Result<()> {
    // Wayland protocol tracing can log the keyboard events used to enter passwords.
    if env::var_os("WAYLAND_DEBUG").is_some_and(|value| !value.is_empty()) {
        return Err("unset WAYLAND_DEBUG before running the Cubicle lock screen".into());
    }
    let auth = auth::Auth::prepare()?;
    let image = wallpaper.and_then(|path| match wallpaper::decode_rgba(path) {
        Ok(image) => Some(image),
        Err(error) => {
            eprintln!("cubicle: cannot load the lock screen wallpaper: {error}");
            None
        }
    });
    wayland::run(config, image, move |password| auth.verify(password))
}

fn notify_locked() -> io::Result<()> {
    let Some(socket) = env::var_os("NOTIFY_SOCKET") else {
        return Ok(());
    };
    let destination = if let Some(name) = socket.as_bytes().strip_prefix(b"@") {
        SocketAddr::from_abstract_name(name)?
    } else {
        SocketAddr::from_pathname(socket)?
    };
    UnixDatagram::unbound()?.send_to_addr(b"READY=1", &destination)?;
    Ok(())
}
