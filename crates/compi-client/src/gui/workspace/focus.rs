//! How the focused pane is marked when several are visible (`FocusIndicator`):
//! a 1 px accent line along the top edge of the focused island that grows in from
//! the centre as focus arrives (Marker), a permanent 1 px accent outline, unfocused
//! panes veiled with the app background (Dim), or nothing beyond the cursor.
use super::*;
use gpui::{Animation, AnimationExt as _, ease_out_quint, relative};

/// The Marker line's thickness: one border width.
const MARKER_THICKNESS: f32 = 1.0;
/// Unfocused panes are veiled with the app background this much with the Dim indicator.
const DIM_OPACITY: f32 = 0.35;

/// The platform asks for reduced motion; read once at launch.
pub(super) static REDUCED_MOTION: LazyLock<bool> = LazyLock::new(reduced_motion);

impl CompiApp {
    /// Marker: a 1 px accent line on the pane's top edge, inset by the island's corner
    /// `radius` so it stays on the straight part of the edge. It is keyed by pane, so it
    /// grows in from the centre over `motion::TRANSITION` whenever focus arrives at a
    /// pane (or the pane appears); with reduced motion it is simply there. Drawn over
    /// the island's edge.
    pub(super) fn render_focus_marker(&self, pane_id: &PaneId, radius: f32) -> AnyElement {
        let line = div()
            .h(px(MARKER_THICKNESS))
            .w_full()
            .bg(color(self.colors().accent));
        let line = if super::motion::reduced() {
            line.into_any_element()
        } else {
            line.with_animation(
                SharedString::from(format!("focus-line-{pane_id}")),
                Animation::new(super::motion::TRANSITION).with_easing(ease_out_quint()),
                |line, progress| line.w(relative(progress)),
            )
            .into_any_element()
        };
        div()
            .absolute()
            .top_0()
            .left(px(radius))
            .right(px(radius))
            .flex()
            .justify_center()
            .child(line)
            .into_any_element()
    }

    /// Dim: a veil of the app background over an unfocused pane. It has no hitbox, so
    /// the pane stays fully interactive.
    pub(super) fn render_focus_dim(&self, radius: f32) -> AnyElement {
        div()
            .absolute()
            .inset_0()
            .rounded(px(radius))
            .bg(color(self.colors().background).opacity(DIM_OPACITY))
            .into_any_element()
    }
}

#[cfg(target_os = "macos")]
fn reduced_motion() -> bool {
    unsafe {
        let workspace: *mut objc2::runtime::AnyObject =
            msg_send![class!(NSWorkspace), sharedWorkspace];
        msg_send![workspace, accessibilityDisplayShouldReduceMotion]
    }
}

/// Windows turns off client-area animations under Settings → Accessibility →
/// Visual effects → Animation effects.
#[cfg(windows)]
fn reduced_motion() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            value: *mut core::ffi::c_void,
            update: u32,
        ) -> i32;
    }
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut enabled: i32 = 1;
    // SAFETY: the action writes one BOOL to the provided, correctly sized buffer.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        )
    };
    ok != 0 && enabled == 0
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reduced_motion() -> bool {
    false
}
