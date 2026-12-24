# Cubicle's softbuffer patch

The sources come from [softbuffer 0.4.8 on crates.io](https://crates.io/crates/softbuffer/0.4.8), upstream Git commit d871852faa1137d4615b99b9ad31c3ba80f345b5. The SHA-256 of the release archive is `aac18da81ebbf05109ab275b157c22a653bb3c12cf884450179942f81bcbf6c3`. Both upstream licenses are included.

Cubicle uses Iced's Tiny Skia renderer, which writes premultiplied alpha into the Wayland buffer. The two Wayland buffer allocation paths in [buffer.rs](src/backends/wayland/buffer.rs) request ARGB8888 so the compositor retains that alpha. The lock screen allocates its own opaque XRGB8888 buffers. The patch can be removed when Cubicle's Iced version supports [upstream softbuffer alpha](https://github.com/rust-windowing/softbuffer/pull/321).
