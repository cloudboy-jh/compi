//! Packed color arithmetic shared by theme resolution (also compiled into the build
//! script) and rendering. Colors are `0xTTRRGGBB`, `TT` being inverse alpha.

const RGB: u32 = 0x00ff_ffff;

/// Interpolates every channel, inverse alpha included; opaque RGB stays opaque.
pub fn blend_rgb(from: u32, to: u32, amount: f32) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let from = ((from >> shift) & 0xff_u32) as f32;
        let to = ((to >> shift) & 0xff_u32) as f32;
        (from + (to - from) * amount).round() as u32
    };
    // Interpolating inverse alpha is equivalent to interpolating alpha. Opaque RGB is unchanged.
    (channel(24) << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// `foreground` drawn over an opaque backdrop, as opaque RGB.
pub fn composite_rgb(foreground: u32, opaque_background: u32) -> u32 {
    let inverse_alpha = foreground >> 24;
    if inverse_alpha == 0 {
        return foreground & RGB;
    }
    if inverse_alpha == 255 {
        return opaque_background & RGB;
    }
    let alpha = (255 - inverse_alpha) as f32 / 255.0;
    blend_rgb(opaque_background & RGB, foreground & RGB, alpha)
}

pub fn relative_luminance(value: u32) -> f32 {
    let channel = |shift: u32| {
        let value = ((value >> shift) & 0xff_u32) as f32 / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

pub fn contrast_ratio(first: u32, second: u32) -> f32 {
    let contrast_over = |backdrop| {
        let background = composite_rgb(second, backdrop);
        let first = relative_luminance(composite_rgb(first, background));
        let second = relative_luminance(background);
        let (lighter, darker) = if first >= second {
            (first, second)
        } else {
            (second, first)
        };
        (lighter + 0.05) / (darker + 0.05)
    };
    let on_black = contrast_over(0x000000);
    if second >> 24 == 0 {
        on_black
    } else {
        // A translucent surface has no known desktop backdrop. Check both light and dark
        // backdrops rather than silently assessing its uncomposited RGB as an opaque surface.
        on_black.min(contrast_over(0xffffff))
    }
}

/// The lowest contrast `value` has on any of `backgrounds`.
pub fn minimum_contrast(value: u32, backgrounds: &[u32]) -> f32 {
    backgrounds
        .iter()
        .map(|background| contrast_ratio(value, *background))
        .fold(f32::INFINITY, f32::min)
}

/// `preferred`, or the least change toward black or white that reaches `minimum`
/// contrast on every background.
pub fn readable(preferred: u32, backgrounds: &[u32], minimum: f32) -> u32 {
    if minimum_contrast(preferred, backgrounds) >= minimum {
        return preferred;
    }
    let black = 0x000000;
    let white = 0xffffff;
    let target = if minimum_contrast(black, backgrounds) >= minimum_contrast(white, backgrounds) {
        black
    } else {
        white
    };
    let mut low = 0.0;
    let mut high = 1.0;
    for _ in 0..12 {
        let middle = (low + high) / 2.0;
        if minimum_contrast(blend_rgb(preferred, target, middle), backgrounds) >= minimum {
            high = middle;
        } else {
            low = middle;
        }
    }
    blend_rgb(preferred, target, high)
}

/// The gray with `value`'s luminance.
fn gray_of(value: u32) -> u32 {
    let luminance = relative_luminance(value);
    let encoded = if luminance <= 0.003_130_8 {
        luminance * 12.92
    } else {
        1.055 * luminance.powf(1.0 / 2.4) - 0.055
    };
    let level = (encoded * 255.0).round().clamp(0.0, 255.0) as u32;
    (level << 16) | (level << 8) | level
}

/// CIE L* (0..=100) from relative luminance.
fn lstar(value: u32) -> f32 {
    let y = relative_luminance(value);
    if y <= 0.008_856 {
        y * 903.3
    } else {
        116.0 * y.cbrt() - 16.0
    }
}

/// Whether opaque RGB `value` is a dark surface (CIE L* < 55).
pub fn is_dark(value: u32) -> bool {
    lstar(value & RGB) < 55.0
}

/// Steps `value` in perceptual CIE L* by `delta_l` (negative darkens toward black,
/// positive lifts toward white), preserving hue and inverse alpha.
pub fn step_lstar(value: u32, delta_l: f32) -> u32 {
    let alpha = value & !RGB;
    let rgb = value & RGB;
    let current = lstar(rgb);
    let target = (current + delta_l).clamp(0.0, 100.0);
    if (target - current).abs() < 0.05 {
        return value;
    }
    let endpoint = if target < current { 0x000000 } else { 0xffffff };
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        let probe = lstar(blend_rgb(rgb, endpoint, mid));
        if (target < current && probe > target) || (target > current && probe < target) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    alpha | (blend_rgb(rgb, endpoint, 0.5 * (lo + hi)) & RGB)
}

/// `value` moved toward the gray of its luminance until its chroma (largest minus
/// smallest channel) is at most `max_chroma`; alpha is kept.
pub fn desaturate(value: u32, max_chroma: u32) -> u32 {
    let channels = [(value >> 16) & 0xff, (value >> 8) & 0xff, value & 0xff];
    let chroma = channels.iter().max().unwrap() - channels.iter().min().unwrap();
    if chroma <= max_chroma {
        return value;
    }
    let amount = 1.0 - max_chroma as f32 / chroma as f32;
    (value & !RGB) | (blend_rgb(value & RGB, gray_of(value), amount) & RGB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blends_preserve_alpha_and_contrast_uses_visible_colors() {
        assert_eq!(blend_rgb(0xff000000, 0xffffff, 0.5), 0x80808080);
        assert_eq!(blend_rgb(0x000000, 0xffffff, 0.5), 0x808080);
        assert_eq!(contrast_ratio(0xff000000, 0xffffff), 1.0);
        assert_eq!(contrast_ratio(0x000000, 0xffffffff), 1.0);
        assert!((contrast_ratio(0x000000, 0xffffff) - 21.0).abs() < 0.00001);
        assert!(contrast_ratio(0x80000000, 0xffffff) < contrast_ratio(0x000000, 0xffffff));
    }

    #[test]
    fn desaturate_caps_chroma_and_keeps_grays_and_alpha() {
        let capped = desaturate(0x8062ff94, 48);
        let channels = [(capped >> 16) & 0xff, (capped >> 8) & 0xff, capped & 0xff];
        assert!(channels.iter().max().unwrap() - channels.iter().min().unwrap() <= 49);
        assert_eq!(capped >> 24, 0x80);
        assert_eq!(desaturate(0x777777, 0), 0x777777);
        assert_eq!(desaturate(0xcdd6f4, 64), 0xcdd6f4);
    }

    #[test]
    fn readable_reaches_the_minimum_on_every_background() {
        let backgrounds = [0x222222, 0x333333];
        let adjusted = readable(0x555555, &backgrounds, 4.5);
        assert!(minimum_contrast(adjusted, &backgrounds) >= 4.5);
        assert_eq!(readable(0xffffff, &backgrounds, 4.5), 0xffffff);
    }
}
