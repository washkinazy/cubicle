use crate::config::{AccentSource, Rgb, Theme, background_alpha};

use super::style::{ACCENT_TINT, ACTIVE_ACCENT_ALPHA};

const SAMPLES: usize = 4096;
const BIN_COUNT: usize = 4096;
const TEXT_CONTRAST: f32 = 4.5;

/// Find the dominant Opaque color family from a bounded, deterministic sample.
pub(crate) fn sample(rgba: &[u8], width: u32, height: u32) -> Option<Rgb> {
    if width == 0 || height == 0 {
        return None;
    }
    // Bound both dimensions independently so repeated rows or stripes cannot alias
    // the entire sample to one column. Offset rows to distribute the sample further.
    let columns = width.min(64);
    let rows = height.min((SAMPLES / columns as usize) as u32);
    let mut bins = [(0_u32, [0_u32; 3]); BIN_COUNT];
    for row in 0..rows {
        let y = ((row * 2 + 1) * height) / (rows * 2);
        for column in 0..columns {
            let x = ((column * 4 + 1 + 2 * (row % 2)) * width) / (columns * 4);
            let offset = (y as usize * width as usize + x as usize) * 4;
            let pixel = rgba.get(offset..offset + 4)?;
            if pixel[3] < 230 {
                continue;
            }
            let bin = ((pixel[0] as usize >> 4) << 8)
                | ((pixel[1] as usize >> 4) << 4)
                | (pixel[2] as usize >> 4);
            bins[bin].0 += 1;
            for (sum, value) in bins[bin].1.iter_mut().zip(pixel) {
                *sum += u32::from(*value);
            }
        }
    }

    bins.into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, sum)| {
            let [red, green, blue] = sum.map(|value| (value / count) as u8);
            let saturation = red.max(green).max(blue) - red.min(green).min(blue);
            (count * (64 + u32::from(saturation)), Rgb(red, green, blue))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, rgb)| rgb)
}

pub(crate) fn resolve(configured: &Theme, sample: Option<Rgb>) -> Theme {
    let mut theme = configured.clone();
    if configured.accent_source == AccentSource::Wallpaper
        && let Some((accent, on_accent)) = sample.and_then(|sample| accessible(configured, sample))
    {
        theme.accent = accent;
        theme.accent_foreground = on_accent;
    }
    theme
}

fn accessible(theme: &Theme, sample: Rgb) -> Option<(Rgb, Rgb)> {
    let black = Rgb(0, 0, 0);
    let white = Rgb(255, 255, 255);
    let bar = background_alpha(theme.transparency.bar);
    let backdrops = [
        theme.surface,
        theme.background,
        mix(black, theme.background, bar),
        mix(white, theme.background, bar),
    ];
    if backdrops.iter().any(|&background| {
        contrast(theme.foreground, background) < TEXT_CONTRAST
            || contrast(theme.muted, background) < TEXT_CONTRAST
    }) {
        return None;
    }
    for step in 0..=20 {
        for target in [black, white] {
            let accent = mix(sample, target, step as f32 / 20.0);
            if backdrops.iter().any(|&background| {
                contrast(accent, background) < TEXT_CONTRAST
                    || contrast(theme.foreground, mix(background, accent, ACCENT_TINT))
                        < TEXT_CONTRAST
            }) {
                continue;
            }
            for ink in [black, white] {
                if contrast(ink, accent) >= TEXT_CONTRAST
                    && backdrops.iter().all(|&background| {
                        contrast(ink, mix(background, accent, ACTIVE_ACCENT_ALPHA)) >= TEXT_CONTRAST
                    })
                {
                    return Some((accent, ink));
                }
            }
        }
    }
    None
}

fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    let rgb = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Rgb(rgb(from.0, to.0), rgb(from.1, to.1), rgb(from.2, to.2))
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(color: Rgb) -> f32 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.0) + 0.7152 * linear(color.1) + 0.0722 * linear(color.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_detects_opaque_color_and_ignores_transparent_pixels() {
        let first = [31, 120, 214, 255];
        let second = [255, 0, 0, 0];
        assert_eq!(
            sample(&[first, second].concat(), 2, 1),
            Some(Rgb(31, 120, 214))
        );
        assert_eq!(sample(&second, 1, 1), None);
    }

    #[test]
    fn bright_wallpaper_accent_keeps_hovered_controls_readable() {
        use crate::ui::style;
        use iced::{Background, Theme as IcedTheme, widget::button};

        let configured = Theme {
            accent_source: AccentSource::Wallpaper,
            ..Theme::default()
        };
        let theme = resolve(&configured, Some(Rgb(255, 250, 170)));
        assert_ne!(theme.accent, configured.accent);
        let hovered = style::control(&theme, false)(&IcedTheme::Dark, button::Status::Hovered);
        let Some(Background::Color(tint)) = hovered.background else {
            panic!("expected a solid hover tint");
        };

        let highlighted = mix(theme.background, theme.accent, tint.a);
        assert!(contrast(theme.foreground, highlighted) >= TEXT_CONTRAST);
        let half_alpha = mix(theme.background, theme.accent, 0.5);
        assert!(contrast(theme.foreground, half_alpha) < TEXT_CONTRAST);
    }

    #[test]
    fn accent_keeps_nord_by_default_and_checks_interactive_contrast() {
        let theme = Theme::default();
        let sample = Some(Rgb(220, 95, 10));
        assert_eq!(resolve(&theme, sample), theme);
        let theme = Theme {
            accent_source: AccentSource::Wallpaper,
            ..theme
        };
        let generated = resolve(&theme, sample);
        assert_ne!(generated.accent, theme.accent);
        assert!(contrast(generated.accent_foreground, generated.accent) >= TEXT_CONTRAST);
        assert!(contrast(generated.accent, theme.surface) >= TEXT_CONTRAST);
        assert_eq!(resolve(&theme, None), theme);
        let unreadable = Theme {
            transparency: crate::config::Transparency {
                bar: 100,
                ..Default::default()
            },
            ..theme
        };
        assert_eq!(resolve(&unreadable, sample), unreadable);
    }
}
