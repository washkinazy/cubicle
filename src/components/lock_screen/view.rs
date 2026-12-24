use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};
use image::RgbaImage;

use crate::config::{Config, Rgb, Theme};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Prompt {
    #[default]
    Password,
    Verifying,
    Rejected,
    Unavailable,
}

impl Prompt {
    fn status(self) -> Option<&'static str> {
        match self {
            Self::Verifying => Some("Verifying…"),
            Self::Rejected => Some("Incorrect password"),
            Self::Unavailable => Some("Authentication unavailable"),
            Self::Password => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Size {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) scale: i32,
}

impl Size {
    pub(super) fn new(logical: (u32, u32), scale: i32) -> Option<Self> {
        const MAX_PIXELS: u64 = 33_554_432;
        for scale in [scale.clamp(1, 8), 1] {
            let width = logical.0.checked_mul(scale as u32)?;
            let height = logical.1.checked_mul(scale as u32)?;
            if width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MAX_PIXELS {
                return Some(Self {
                    width: width as i32,
                    height: height as i32,
                    scale,
                });
            }
        }
        None
    }

    pub(super) fn bytes(self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct ClockLabels {
    pub(super) time: String,
    pub(super) date: String,
}

pub(super) struct Renderer {
    fonts: FontSystem,
    glyphs: SwashCache,
    font: String,
    font_size: f32,
    theme: Theme,
    wallpaper: Option<RgbaImage>,
}

impl Renderer {
    pub(super) fn new(config: &Config, wallpaper: Option<RgbaImage>) -> Self {
        Self {
            fonts: FontSystem::new(),
            glyphs: SwashCache::new(),
            font: config.fonts.standard.clone(),
            font_size: f32::from(config.fonts.standard_size),
            theme: config.theme.clone(),
            wallpaper,
        }
    }

    pub(super) fn background(&self, size: Size) -> Vec<u8> {
        let mut background = vec![0; size.bytes()];
        let Rgb(r, g, b) = self.theme.background;
        let fallback = pixel(r, g, b);
        let Some(image) = self.wallpaper.as_ref() else {
            for p in background.as_chunks_mut::<4>().0 {
                p.copy_from_slice(&fallback);
            }
            return background;
        };

        let scale = (f64::from(size.width) / f64::from(image.width()))
            .max(f64::from(size.height) / f64::from(image.height()));
        let left = (f64::from(image.width()) - f64::from(size.width) / scale) / 2.0;
        let top = (f64::from(image.height()) - f64::from(size.height) / scale) / 2.0;
        let image_x: Vec<u32> = (0..size.width)
            .map(|x| (left + (f64::from(x) + 0.5) / scale) as u32)
            .map(|x| x.min(image.width() - 1))
            .collect();
        for (y, row) in background
            .chunks_exact_mut(size.width as usize * 4)
            .enumerate()
        {
            let image_y = ((top + (y as f64 + 0.5) / scale) as u32).min(image.height() - 1);
            for (destination, x) in row.as_chunks_mut::<4>().0.iter_mut().zip(&image_x) {
                let [r, g, b, alpha] = image.get_pixel(*x, image_y).0;
                destination.copy_from_slice(&pixel(
                    dim(blend(r, self.theme.background.0, alpha)),
                    dim(blend(g, self.theme.background.1, alpha)),
                    dim(blend(b, self.theme.background.2, alpha)),
                ));
            }
        }
        background
    }

    pub(super) fn foreground(
        &mut self,
        pixels: &mut [u8],
        size: Size,
        clock: &ClockLabels,
        prompt: Prompt,
        password_len: usize,
    ) {
        let mut view = Canvas { pixels, size };
        let scale = size.scale;
        let middle = size.height / 2;
        let group_scale = f32::from(scale as u8);
        let clock_size = (self.font_size * 4.0 * group_scale)
            .min(size.width as f32 / (clock.time.chars().count().max(1) as f32 * 0.68))
            .min(size.height as f32 / 5.0)
            .max(1.0);
        let prompt_width = (320 * scale).min((size.width - 16 * scale).max(1));
        let prompt_height = (48 * scale).min((size.height / 5).max(1));
        let prompt_top = middle + (prompt_height / 3);
        let radius = (self.theme.radius as i32 * scale).min(prompt_height / 2);
        let date_size = (self.font_size * 1.25 * group_scale)
            .min(clock_size * 0.4)
            .min(size.width as f32 / (clock.date.chars().count().max(1) as f32 * 0.68))
            .max(1.0);
        let gap = (8 * scale).min(size.height / 32);
        let date_height = line_height(date_size) as i32;
        let date_center = prompt_top - gap - (date_height + 1) / 2;
        let clock_center =
            date_center - date_height / 2 - gap - (line_height(clock_size) as i32 + 1) / 2;

        self.text(
            &mut view,
            &clock.time,
            clock_size,
            clock_center,
            Weight::SEMIBOLD,
            self.theme.foreground,
        );
        self.text(
            &mut view,
            &clock.date,
            date_size,
            date_center,
            Weight::NORMAL,
            self.theme.foreground,
        );

        view.rounded(
            prompt_width,
            prompt_height,
            prompt_top,
            radius,
            self.theme.accent,
        );
        view.rounded(
            prompt_width - 2 * scale,
            prompt_height - 2 * scale,
            prompt_top + scale,
            (radius - scale).max(0),
            self.theme.surface,
        );

        let label = if password_len == 0 {
            "Password".to_owned()
        } else {
            "•".repeat(password_len.min(16))
        };
        let label_color = if password_len == 0 {
            self.theme.muted
        } else {
            self.theme.foreground
        };
        let label_size = (self.font_size * group_scale)
            .min(prompt_height as f32 * 0.55)
            .min(prompt_width as f32 / 11.0)
            .max(1.0);
        self.text(
            &mut view,
            &label,
            label_size,
            prompt_top + prompt_height / 2,
            Weight::NORMAL,
            label_color,
        );

        if let Some(status) = prompt.status() {
            self.text(
                &mut view,
                status,
                label_size * 0.9,
                prompt_top + prompt_height + (23 * scale).min(prompt_height / 2 + 1),
                Weight::NORMAL,
                self.theme.foreground,
            );
        }
    }

    fn text(
        &mut self,
        view: &mut Canvas<'_>,
        text: &str,
        size: f32,
        y: i32,
        weight: Weight,
        color: Rgb,
    ) {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, line_height(size)));
        buffer.set_wrap(Wrap::None);
        let family = match self.font.as_str() {
            "sans-serif" => Family::SansSerif,
            "monospace" => Family::Monospace,
            "serif" => Family::Serif,
            name => Family::Name(name),
        };
        let attributes = Attrs::new().family(family).weight(weight);
        buffer.set_text(text, &attributes, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let Some(run) = buffer.layout_runs().next() else {
            return;
        };
        let left = ((view.size.width as f32 - run.line_w) / 2.0).round() as i32;
        let top = y - (run.line_height / 2.0).round() as i32;
        let Rgb(r, g, b) = color;
        buffer.draw(
            &mut self.fonts,
            &mut self.glyphs,
            Color::rgb(r, g, b),
            |x, y, _, _, color| {
                view.blend_pixel(left + x, top + y, color);
            },
        );
    }
}

fn line_height(size: f32) -> f32 {
    (size * 1.25).ceil()
}

struct Canvas<'a> {
    pixels: &'a mut [u8],
    size: Size,
}

impl Canvas<'_> {
    fn rounded(&mut self, width: i32, height: i32, top: i32, radius: i32, color: Rgb) {
        let left = (self.size.width - width) / 2;
        let radius = radius.min(width / 2).min(height / 2).max(0);
        for y in 0..height {
            let dy = (radius - y.min(height - 1 - y) - 1).max(0);
            for x in 0..width {
                let dx = (radius - x.min(width - 1 - x) - 1).max(0);
                if dx * dx + dy * dy <= radius * radius {
                    self.blend_pixel(left + x, top + y, Color::rgb(color.0, color.1, color.2));
                }
            }
        }
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Color) {
        if !(0..self.size.width).contains(&x) || !(0..self.size.height).contains(&y) {
            return;
        }
        let offset = (y as usize * self.size.width as usize + x as usize) * 4;
        let destination: &mut [u8; 4] = (&mut self.pixels[offset..offset + 4]).try_into().unwrap();
        let previous = u32::from_ne_bytes(*destination);
        *destination = pixel(
            blend(color.r(), (previous >> 16) as u8, color.a()),
            blend(color.g(), (previous >> 8) as u8, color.a()),
            blend(color.b(), previous as u8, color.a()),
        );
    }
}

fn pixel(r: u8, g: u8, b: u8) -> [u8; 4] {
    u32::from_be_bytes([255, r, g, b]).to_ne_bytes()
}

fn blend(foreground: u8, background: u8, alpha: u8) -> u8 {
    let alpha = u16::from(alpha);
    ((u16::from(foreground) * alpha + u16::from(background) * (255 - alpha)) / 255) as u8
}

fn dim(channel: u8) -> u8 {
    (u16::from(channel) * 46 / 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_text_is_shaped_and_drawn() {
        let mut renderer = Renderer::new(&Config::default(), None);
        let size = Size::new((640, 360), 1).unwrap();
        let mut pixels = renderer.background(size);
        let background = pixels.clone();
        let mut view = Canvas {
            pixels: &mut pixels,
            size,
        };

        renderer.text(
            &mut view,
            "12:34",
            32.0,
            100,
            Weight::NORMAL,
            Rgb(255, 255, 255),
        );

        assert_ne!(pixels, background);
    }

    #[test]
    fn oversized_buffers_fall_back_to_a_lower_scale_when_possible() {
        assert_eq!(Size::new((3840, 2160), 2).unwrap().scale, 2);
        assert_eq!(Size::new((3840, 2160), 3).unwrap().scale, 1);
        assert!(Size::new((u32::MAX, u32::MAX), 8).is_none());
        assert!(Size::new((0, 1080), 1).is_none());
    }
}
