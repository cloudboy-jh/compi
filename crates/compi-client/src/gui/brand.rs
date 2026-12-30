use super::*;

// Compi-desktopappicon-v4.png at rest, then the slit and catchlight sliding
// down and right under the fixed reflection. Reverse the strip on hover exit.
static EYE: LazyLock<image::RgbImage> = LazyLock::new(|| {
    image::load_from_memory(include_bytes!("../../assets/brands/compi-eye.png"))
        .expect("bundled Compi eye")
        .into_rgb8()
});

#[derive(Clone, Copy, PartialEq)]
struct EyeFrame {
    side: u32,
    pose: u32,
    accent: Option<u32>,
}

impl EyeFrame {
    fn pixels(self) -> RgbaImage {
        let tile = EYE.height();
        let source = image::imageops::crop_imm(&*EYE, self.pose * tile, 0, tile, tile);
        let icon = image::imageops::resize(
            &*source,
            self.side,
            self.side,
            image::imageops::FilterType::Lanczos3,
        );
        // Shift lime toward the theme accent in proportion to green chroma.
        // Neutral pixels (graphite, black and white) keep their original values.
        let shift = self.accent.map(|accent| {
            let [_, r, g, b] = accent.to_be_bytes();
            [r as f32 - 199., g as f32 - 242., b as f32 - 38.]
        });
        RgbaImage::from_fn(self.side, self.side, |x, y| {
            let [mut r, mut g, mut b] = icon.get_pixel(x, y).0;
            if let Some([dr, dg, db]) = shift {
                let weight = g.saturating_sub(b) as f32 / 204.;
                r = (r as f32 + dr * weight).round() as u8;
                g = (g as f32 + dg * weight).round() as u8;
                b = (b as f32 + db * weight).round() as u8;
            }
            image::Rgba([b, g, r, 255])
        })
    }

    fn image(self, window: &mut Window, cx: &mut App) -> Arc<RenderImage> {
        let cache = &mut cx.default_global::<EyeCache>().0;
        if let Some(index) = cache.iter().position(|(key, _)| *key == self) {
            cache.swap(0, index);
            return cache[0].1.clone();
        }
        let image = Arc::new(RenderImage::new(smallvec![ImageFrame::new(self.pixels())]));
        cache.push_front((self, image.clone()));
        // Imported themes and display scales can change throughout a session.
        if cache.len() > 128 {
            let (_, old) = cache.pop_back().unwrap();
            window.on_next_frame(move |window, _| {
                let _ = window.drop_image(old);
            });
        }
        image
    }
}

#[derive(Default)]
struct EyeCache(VecDeque<(EyeFrame, Arc<RenderImage>)>);

impl gpui::Global for EyeCache {}

fn accent(theme: &ThemeDefinition) -> Option<u32> {
    (theme.id() != "dark-glass").then_some(theme.colors().accent)
}

pub(super) fn titlebar_mark(theme: &ThemeDefinition) -> impl IntoElement + use<> {
    let accent = accent(theme);
    controls::hover_fade("eye-glance", move |tint, window, _| {
        let hover = if window.is_window_active() && !workspace::motion::reduced() {
            tint.hover
        } else {
            0.
        };
        div()
            .id("titlebar-eye")
            .flex_none()
            .size(ui_rems(TITLEBAR_MARK))
            .child(eye(accent, TITLEBAR_MARK, hover))
    })
}

pub(super) fn mark(theme: &ThemeDefinition, side: f32) -> impl IntoElement + use<> {
    eye(accent(theme), side, 0.)
}

fn pose(hover: f32) -> u32 {
    let last = EYE.width() / EYE.height() - 1;
    (hover * last as f32).round() as u32
}

fn eye(accent: Option<u32>, side: f32, hover: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let frame = EyeFrame {
                side: (f32::from(bounds.size.width) * window.scale_factor()).round() as u32,
                pose: pose(hover),
                accent,
            };
            let image = frame.image(window, cx);
            let radius = bounds.size.width * 0.23;
            let corners = Corners {
                top_left: radius,
                top_right: radius,
                bottom_left: radius,
                bottom_right: radius,
            };
            let _ = window.paint_image(bounds, bounds, corners, image, 0, false);
        },
    )
    .flex_none()
    .size(ui_rems(side))
}

// Monochrome artwork for the installer and large empty state.
const PUPIL: &[(f32, f32)] = &[
    (368., 225.),
    (441., 225.),
    (441., 262.),
    (405., 262.),
    (405., 296.),
    (474., 296.),
    (474., 330.),
    (510., 330.),
    (510., 403.),
    (546., 403.),
    (546., 476.),
    (565., 476.),
    (565., 514.),
    (583., 514.),
    (583., 587.),
    (600., 587.),
    (600., 763.),
    (585., 763.),
    (585., 727.),
    (566., 727.),
    (566., 693.),
    (548., 693.),
    (548., 659.),
    (529., 659.),
    (529., 624.),
    (511., 624.),
    (511., 587.),
    (477., 587.),
    (477., 551.),
    (458., 551.),
    (458., 513.),
    (441., 513.),
    (441., 477.),
    (405., 477.),
    (405., 441.),
    (369., 441.),
    (369., 405.),
    (333., 405.),
    (333., 371.),
    (297., 371.),
    (297., 336.),
    (260., 336.),
    (260., 298.),
    (333., 298.),
    (333., 260.),
    (368., 260.),
];

/// Paints the mark into the square at the top left of `bounds`.
pub fn paint(bounds: Bounds<Pixels>, tint: Hsla, window: &mut Window) {
    let scale = f32::from(bounds.size.width.min(bounds.size.height)) / 1024.0;
    let at = |x: f32, y: f32| point(bounds.left() + px(x * scale), bounds.top() + px(y * scale));
    let mut path = PathBuilder::fill().with_style(gpui::PathStyle::Fill(
        gpui::FillOptions::default().with_fill_rule(gpui::FillRule::EvenOdd),
    ));
    path.move_to(at(85., 853.));
    path.cubic_bezier_to(at(403., 145.), at(-16., 661.), at(160., 313.));
    path.cubic_bezier_to(at(977., 266.), at(647., -23.), at(971., 28.));
    path.cubic_bezier_to(at(518., 949.), at(983., 494.), at(761., 818.));
    path.cubic_bezier_to(at(85., 853.), at(305., 1064.), at(133., 1001.));
    path.close();
    path.move_to(at(PUPIL[0].0, PUPIL[0].1));
    for &(x, y) in &PUPIL[1..] {
        path.line_to(at(x, y));
    }
    path.close();
    if bounds.size.width >= px(20.0) {
        path.move_to(at(386., 333.));
        path.line_to(at(440., 333.));
        path.line_to(at(440., 369.));
        path.line_to(at(386., 369.));
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, tint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_holds_one_glance_and_returns_to_the_original_artwork() {
        let mut fade = workspace::motion::HoverFade::default();
        let mut now = Instant::now();
        let mut settle = |hovered| {
            fade.set_hovered(hovered);
            for _ in 0..30 {
                now += Duration::from_millis(16);
                let (tint, moving) = fade.frame_at(now, false);
                if !moving {
                    return pose(tint.hover);
                }
            }
            panic!("hover did not settle");
        };
        assert_eq!(settle(false), 0);
        let glance = settle(true);
        assert!(glance > 0);
        assert_eq!(settle(true), glance);
        assert_eq!(settle(false), 0);
    }

    #[test]
    fn glance_moves_the_slit_down_and_right_without_moving_the_frame() {
        for side in [20, 22, 24, 28, 44] {
            let frame = EyeFrame {
                side,
                pose: pose(0.),
                accent: None,
            };
            let rest = frame.pixels();
            let glance = EyeFrame {
                pose: pose(1.),
                ..frame
            }
            .pixels();
            // The darkest pixel can stay put on a subpixel move. Measure
            // the centre of the dark slit across the middle of the iris.
            let slit_x = |icon: &RgbaImage| {
                let (mut moment, mut mass) = (0, 0);
                for y in side * 35 / 100..side * 62 / 100 {
                    for x in side / 4..side * 3 / 4 {
                        let ink = u32::from(160u8.saturating_sub(icon[(x, y)][1]));
                        moment += x * ink;
                        mass += ink;
                    }
                }
                moment as f32 / mass as f32
            };
            let travel = (slit_x(&glance) - slit_x(&rest)) / side as f32;
            assert!((0.02..0.07).contains(&travel));
            let tip = (side * 65 / 100, side * 72 / 100);
            assert!(glance[tip][1] < rest[tip][1]);
            assert_eq!(glance[(side / 6, side / 6)], rest[(side / 6, side / 6)]);
        }
    }
}
