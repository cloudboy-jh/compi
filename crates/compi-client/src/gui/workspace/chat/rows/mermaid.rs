//! Figures in agent Markdown. The fence's byte offset identifies the reader's choice
//! of view, even when two fences share one rendered Mermaid diagram.
use super::*;
use crate::gui::workspace::motion;
use gpui_base::text::{MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin};
use markdown::mdast::Node;
use parking_lot::Mutex;
use std::sync::LazyLock;

mod cache;
use cache::Cache;

#[derive(Clone, Default)]
pub(in crate::gui::workspace::chat) struct Diagrams(Arc<Mutex<Cache>>);

impl Diagrams {
    pub(super) fn extensions(&self, index: usize, frame: &RowFrame) -> MarkdownExtensions {
        MarkdownExtensions::default().plugin(Figures {
            diagrams: self.clone(),
            app: frame.app.clone(),
            chat: frame.chat.clone(),
            index,
            style: FigureStyle {
                colors: frame.colors,
                dark: frame.dark,
                mono: frame.mono.clone(),
                muted: frame.muted(),
            },
        })
    }
}

struct Figures {
    diagrams: Diagrams,
    app: WeakEntity<CompiApp>,
    chat: Arc<str>,
    index: usize,
    style: FigureStyle,
}

#[derive(Clone)]
struct FigureStyle {
    colors: ThemeColors,
    dark: bool,
    mono: SharedString,
    muted: Hsla,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mermaid,
    Svg { partial: bool },
    Text,
    Ascii,
}

#[derive(Clone, PartialEq, Eq)]
struct Block {
    kind: Kind,
    source: SharedString,
}

impl Block {
    fn label(&self) -> &'static str {
        match self.kind {
            Kind::Mermaid => "Mermaid",
            Kind::Svg { .. } => "SVG",
            Kind::Text => "Text",
            Kind::Ascii => "ASCII",
        }
    }
}

// Markdown accepts EOF as an implicit close. Check the actual delimiter: Mermaid
// waits for it and SVG must get a final, strict pass even if the body didn't change.
fn closed_fence(source: &str) -> bool {
    let Some((head, last)) = source.rsplit_once('\n') else {
        return false;
    };
    let opening = head.trim_start();
    let Some(marker @ (b'`' | b'~')) = opening.bytes().next() else {
        return false;
    };
    let width = opening.bytes().take_while(|&b| b == marker).count();
    let closing = last.trim();
    closing.len() >= width && closing.bytes().all(|b| b == marker)
}

/// Leave ordinary unlabelled code with Kit. Look for a box, a tree, aligned
/// pipes, or a flow with endpoints rather than a lone operator in a program.
fn looks_like_diagram(body: &str) -> bool {
    let mut sides = 0;
    for line in body.lines() {
        let line = line.trim();
        if line
            .chars()
            .filter(|c| matches!(c, '\u{2500}'..='\u{257f}'))
            .nth(1)
            .is_some()
            || (line.starts_with('+') && line.ends_with('+') && line.contains("--"))
            || (line.starts_with('|') && (line.contains("--") || line.contains("__")))
            || (line.contains('[')
                && line.contains(']')
                && (line.contains("->") || line.contains('→')))
            || ["-->", "<--", "==>", " → ", " -> "].iter().any(|&arrow| {
                line.split_once(arrow).is_some_and(|(left, right)| {
                    !left.is_empty() && !right.is_empty() && !left.ends_with(')')
                })
            })
        {
            return true;
        }
        if line.len() > 1 && line.starts_with('|') && line.ends_with('|') {
            sides += 1;
            if sides >= 2 {
                return true;
            }
        }
    }
    false
}

fn diagram(node: &Node, source: &str) -> Option<MarkdownNode> {
    let Node::Code(code) = node else { return None };
    let kind = match code.lang.as_deref() {
        Some(tag) if tag.eq_ignore_ascii_case("mermaid") && closed_fence(source) => Kind::Mermaid,
        Some(tag) if tag.eq_ignore_ascii_case("svg") => Kind::Svg {
            partial: !closed_fence(source),
        },
        Some(tag) if tag.eq_ignore_ascii_case("text") || tag.eq_ignore_ascii_case("plaintext") => {
            Kind::Text
        }
        Some(tag) if tag.eq_ignore_ascii_case("ascii") => Kind::Ascii,
        None if source.trim_start().starts_with("```")
            || source.trim_start().starts_with("~~~") =>
        {
            if !looks_like_diagram(&code.value) {
                return None;
            }
            Kind::Ascii
        }
        _ => return None,
    };
    let source = SharedString::from(code.value.clone());
    Some(
        MarkdownNode::new(
            "chat-figure",
            Block {
                kind,
                source: source.clone(),
            },
        )
        .text(source),
    )
}

impl MarkdownPlugin for Figures {
    fn name(&self) -> &str {
        "chat-figure"
    }

    fn is_block(&self) -> bool {
        true
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        diagram(node, cx.node_source(node)?)
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let block = node.data::<Block>().expect("chat figure");
        let offset = node.source_range().expect("parsed code fence").start;
        let (result, source) = self.lookup(offset, block, window, cx);
        let picture = result.as_ref().and_then(|r| r.as_ref().ok());
        let error = result.as_ref().and_then(|r| r.as_ref().err());
        let preview = FigurePreview {
            block: block.clone(),
            diagrams: self.diagrams.clone(),
            offset,
            style: self.style.clone(),
            source,
            actual_size: false,
        };
        let (chat, app) = (self.chat.clone(), self.app.clone());
        let enlarge = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = app.update(cx, |app, cx| {
                if let Some(model) = app.chat.chats.get_mut(&*chat) {
                    model.menu = None;
                    model.picker = None;
                    model.figure_preview = Some(preview.clone());
                    cx.notify();
                }
            });
        };
        let toggle = picture.map(|_| {
            let (app, chat, diagrams, index) = (
                self.app.clone(),
                self.chat.clone(),
                self.diagrams.clone(),
                self.index,
            );
            source_button(source).on_click(move |_, _, cx| {
                let _ = app.update(cx, |app, cx| {
                    let Some(model) = app.chat.chats.get(&*chat) else {
                        return;
                    };
                    diagrams.0.lock().toggle(offset);
                    model.scroller.remeasure_row(index);
                    if let Some(ChatRow::Agent { text, .. }) = model.rows.get(index) {
                        text.update(cx, |_, cx| cx.notify());
                    }
                });
            })
        });
        let body = if let Some(picture) = picture.filter(|_| !source) {
            // Give layout the aspect ratio before the image paints. A long SVG
            // stream replaces pixels in this frame, not the frame on each token.
            let frame = div()
                .id("figure-image")
                .relative()
                .w(px(picture.width.min(880.0)))
                .max_w_full()
                .max_h(ui_rems(480.0))
                .aspect_ratio(picture.width / picture.height)
                .cursor_pointer()
                .on_click(enlarge.clone())
                .child(picture.image().absolute().inset_0());
            motion::reveal("figure-in", true, motion::OVERLAY, frame, |frame, fade| {
                frame.opacity(fade.progress).into_any_element()
            })
            .settled(picture.appeared.elapsed() >= motion::overlay_in())
            .into_any_element()
        } else {
            self.style
                .literal(&block.source, false)
                .on_click(enlarge.clone())
                .cursor_pointer()
                .into_any_element()
        };
        div()
            .id(("chat-figure", offset))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                self.style.header(block, toggle, error).child(
                    text_button("figure-open", "Enlarge")
                        .ghost()
                        .on_click(enlarge),
                ),
            )
            .child(body)
    }
}

fn source_button(source: bool) -> controls::Control {
    text_button("figure-source", "Source")
        .ghost()
        .selected(source)
        .tooltip(if source {
            "Show diagram"
        } else {
            "Show source"
        })
}

// The overlay is composed without a Window. Resolve Kit's keyed copy feedback
// when GPUI lays out this toolbar, the same way in both views.
#[derive(gpui::IntoElement)]
struct CopyFigure(SharedString);

impl gpui::RenderOnce for CopyFigure {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        copy_source_button(self.0, window, cx)
    }
}

impl FigureStyle {
    fn header(
        &self,
        block: &Block,
        toggle: Option<controls::Control>,
        error: Option<&SharedString>,
    ) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .text_color(self.muted)
            .when(block.kind == Kind::Mermaid, |row| {
                row.child(LanguageIcon::Mermaid.image(self.dark))
            })
            .child(div().flex_1().min_w_0().truncate().child(match error {
                Some(error) if !block.partial() => {
                    SharedString::from(format!("{} · {error}", block.label()))
                }
                _ => block.label().into(),
            }))
            .children(toggle)
            .child(CopyFigure(block.source.clone()))
    }

    fn literal(&self, source: &SharedString, large: bool) -> gpui::Stateful<Div> {
        // DirectWrite enables all three by default. Keep arrows and box glyphs
        // in the terminal font's own cells, without changing the copied text.
        static FEATURES: LazyLock<gpui::FontFeatures> = LazyLock::new(|| {
            gpui::FontFeatures(Arc::new(vec![
                ("liga".into(), 0),
                ("clig".into(), 0),
                ("calt".into(), 0),
            ]))
        });
        let size = if large {
            UI_BODY_TEXT_SIZE + 2.0
        } else {
            UI_SMALL_TEXT_SIZE
        };
        div()
            .id("figure-text")
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .when(large, |d| d.flex_1().min_h_0().overflow_scroll())
            .when(!large, |d| d.overflow_x_scroll())
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .font_family(self.mono.clone())
                    .font_features(FEATURES.clone())
                    .font_weight(FontWeight::NORMAL)
                    .text_size(ui_rems(size))
                    .line_height(ui_rems(size * 1.2))
                    .child(source.clone()),
            )
    }
}

#[derive(Clone)]
pub(in crate::gui::workspace::chat) struct FigurePreview {
    block: Block,
    diagrams: Diagrams,
    offset: usize,
    style: FigureStyle,
    source: bool,
    actual_size: bool,
}

impl FigurePreview {
    pub(in crate::gui::workspace::chat) fn render(
        &self,
        chat: &str,
        cx: &Context<CompiApp>,
    ) -> AnyElement {
        let colors = self.style.colors;
        let (block, result) = self.diagrams.0.lock().current(self.offset, &self.block);
        let picture = result.as_ref().and_then(|r| r.as_ref().ok());
        let error = result.as_ref().and_then(|r| r.as_ref().err());
        let chat_id: Arc<str> = chat.into();
        let close = || {
            let chat = chat_id.clone();
            cx.listener(move |app, _: &ClickEvent, _, cx| {
                if let Some(model) = app.chat.chats.get_mut(&*chat) {
                    model.figure_preview = None;
                    cx.notify();
                }
            })
        };
        let toggle = |change: fn(&mut Self)| {
            let chat = chat_id.clone();
            cx.listener(move |app, _: &ClickEvent, _, cx| {
                if let Some(figure) = app
                    .chat
                    .chats
                    .get_mut(&*chat)
                    .and_then(|m| m.figure_preview.as_mut())
                {
                    change(figure);
                    cx.notify();
                }
            })
        };
        let source_button = picture.map(|_| {
            source_button(self.source).on_click(toggle(|view| view.source = !view.source))
        });
        let visible = picture.filter(|_| !self.source);
        let header = self
            .style
            .header(&block, source_button, error)
            .when(visible.is_some(), |row| {
                row.child(
                    text_button("figure-size", if self.actual_size { "Fit" } else { "1:1" })
                        .ghost()
                        .tooltip(if self.actual_size {
                            "Fit to pane"
                        } else {
                            "Actual size"
                        })
                        .on_click(toggle(|view| view.actual_size = !view.actual_size)),
                )
            })
            .child(
                icon_button("figure-close", IconName::Close, "Close")
                    .key("esc")
                    .on_click(close()),
            );
        let body = match visible {
            Some(picture) if self.actual_size => div()
                .id("figure-full-size")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_scroll()
                .child(picture.image().w(px(picture.width)).h(px(picture.height)))
                .into_any_element(),
            Some(picture) => div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .relative()
                .child(picture.image().absolute().inset_0())
                .into_any_element(),
            None => self.style.literal(&block.source, true).into_any_element(),
        };
        let panel = div()
            .id("figure-panel")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.overlay()))
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .shadow_lg()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body);
        let scrim = div()
            .id(chat_element_id("figure-backdrop", chat))
            .absolute()
            .inset_0()
            .p_3()
            .occlude()
            .on_click(close());
        motion::reveal(
            chat_element_id("figure-preview", chat),
            true,
            motion::PANEL,
            scrim,
            move |scrim, frame| {
                scrim
                    .bg(color(colors.background).opacity(MODAL_SCRIM_OPACITY * frame.progress))
                    .child(panel.opacity(frame.progress))
                    .into_any_element()
            },
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::workspace::content::notes::render_mermaid;

    const REPLY: &str = "```mermaid
flowchart TD
 A[Voice input] --> B[On-device Parakeet]
 B --> C{Recording mode}
 C -->|Command| D[Local interpreter]
 style D fill:#164e3b,color:#fff
```";

    fn diagrams(source: &str) -> Vec<MarkdownNode> {
        let root = markdown::to_mdast(source, &markdown::ParseOptions::gfm()).unwrap();
        root.children()
            .unwrap()
            .iter()
            .filter_map(|node| {
                let pos = node.position()?;
                diagram(node, &source[pos.start.offset..pos.end.offset])
            })
            .collect()
    }

    #[test]
    fn streamed_flowchart_stays_code_until_closed_then_renders_with_styles() {
        for end in 0..REPLY.len() {
            assert!(diagrams(&REPLY[..end]).is_empty(), "at byte {end}");
        }
        let blocks = diagrams(REPLY);
        let body = blocks[0].as_text();
        assert_eq!(format!("```mermaid\n{body}\n```"), REPLY);
        for dark in [false, true] {
            let asset = render_mermaid(body, dark).unwrap();
            let svg = std::str::from_utf8(&asset.image.bytes).unwrap();
            for label in [
                "Voice input",
                "On-device Parakeet",
                "Recording mode",
                "Command",
                "Local interpreter",
                "#164e3b",
            ] {
                assert!(svg.contains(label), "missing {label}");
            }
        }
    }

    #[test]
    fn partial_svg_is_not_a_strict_render_until_the_real_fence_closes() {
        let open = "~~~~svg\n<svg><rect width='10'/>\n~~~";
        let streamed = diagrams(open);
        assert!(matches!(
            streamed[0].data::<Block>().unwrap().kind,
            Kind::Svg { partial: true }
        ));
        assert_eq!(streamed[0].as_text(), "<svg><rect width='10'/>\n~~~");
        let closed = diagrams(&format!("{open}\n~~~~"));
        assert!(matches!(
            closed[0].data::<Block>().unwrap().kind,
            Kind::Svg { partial: false }
        ));
        assert_eq!(closed[0].as_text(), streamed[0].as_text());
    }

    #[test]
    fn literal_art_keeps_indents_blank_lines_tabs_and_uneven_borders() {
        let art = "  ┌────┐  \n  │ a │\n\n  └───┘\n\tunchanged  ";
        for tag in ["", "text", "plaintext", "ascii"] {
            let blocks = diagrams(&format!("```{tag}\n{art}\n```"));
            assert_eq!(blocks[0].as_text(), art);
        }
        for tag in ["text", "plaintext", "ascii"] {
            assert_eq!(
                diagrams(&format!("~~~{tag}\n  a   b\n~~~"))[0].as_text(),
                "  a   b"
            );
        }
    }

    #[test]
    fn unlabelled_art_does_not_capture_ordinary_or_language_tagged_code() {
        let reply = "```\n+---+\n| a |\n+---+\n```\n\n~~~\nagent -> tool\n~~~\n\n```\nfn main() -> i32 { 0 }\n```\n\n```rust\n// ┌───┐\n```\n\n    +---+\n";
        let blocks = diagrams(reply);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].as_text(), "+---+\n| a |\n+---+");
        assert_eq!(blocks[1].as_text(), "agent -> tool");
    }

    #[test]
    fn restored_reply_only_claims_complete_mermaid_blocks() {
        let reply = format!(
            "```rust\nfn main() {{}}\n```\n\n{REPLY}\n\n~~~mermaid\r\nnot-a-diagram\r\n~~~~\r\n\n````mermaid\nflowchart TD\n```"
        );
        let blocks = diagrams(&reply);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].as_text().starts_with("flowchart TD"));
        assert_eq!(blocks[1].as_text(), "not-a-diagram");
        assert!(render_mermaid(blocks[1].as_text(), true).is_err());
    }
}
