//! Only closed Mermaid fences in agent replies replace Kit's ordinary code blocks.
use super::*;
use crate::gui::workspace::content::notes::{Asset, MAX_RESOURCES, render_mermaid};
use gpui_base::text::{MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin};
use markdown::mdast::Node;
use parking_lot::Mutex;

/// Shared by redraws of one reply, including reparses of its streaming tail.
#[derive(Clone, Default)]
pub(in crate::gui::workspace::chat) struct Diagrams(Arc<Mutex<Cache>>);

#[derive(Default)]
struct Cache {
    dark: bool,
    // A present key with no result is already rendering.
    assets: HashMap<SharedString, Option<Result<Asset, SharedString>>>,
}

impl Diagrams {
    pub(super) fn extensions(&self, index: usize, frame: &RowFrame) -> MarkdownExtensions {
        MarkdownExtensions::default().plugin(Mermaid {
            diagrams: self.clone(),
            app: frame.app.clone(),
            chat: frame.chat.clone(),
            index,
            dark: frame.dark,
            muted: frame.muted(),
            mono: frame.mono.clone(),
        })
    }
}

struct Mermaid {
    diagrams: Diagrams,
    app: WeakEntity<CompiApp>,
    chat: Arc<str>,
    index: usize,
    dark: bool,
    muted: Hsla,
    mono: SharedString,
}

impl Mermaid {
    fn asset(&self, source: &SharedString, cx: &App) -> Option<Result<Asset, SharedString>> {
        let mut cache = self.diagrams.0.lock();
        if cache.dark != self.dark {
            cache.assets.clear();
            cache.dark = self.dark;
        }
        if let Some(result) = cache.assets.get(source) {
            return result.clone();
        }
        if cache.assets.len() >= MAX_RESOURCES {
            return Some(Err("Too many diagrams in this reply".into()));
        }
        cache.assets.insert(source.clone(), None);
        let (dark, index) = (self.dark, self.index);
        let (app, chat) = (self.app.clone(), self.chat.clone());
        let diagrams = self.diagrams.clone();
        let source = source.clone();
        let task = cx.background_executor().spawn(async move {
            let result = render_mermaid(&source, dark);
            (source, result)
        });
        cx.spawn(async move |cx| {
            let (source, result) = task.await;
            let _ = app.update(cx, |app, cx| {
                let Some(model) = app.chat.chats.get(&*chat) else {
                    return;
                };
                let Some(ChatRow::Agent {
                    text,
                    diagrams: now,
                    ..
                }) = model.rows.get(index)
                else {
                    return;
                };
                // A reset or a replacement can reuse the row number, not its cache.
                if !Arc::ptr_eq(&diagrams.0, &now.0) {
                    return;
                }
                let mut cache = diagrams.0.lock();
                if cache.dark != dark {
                    return;
                }
                cache
                    .assets
                    .insert(source, Some(result.map_err(Into::into)));
                drop(cache);
                model.scroller.remeasure_row(index);
                text.update(cx, |_, cx| cx.notify());
            });
        })
        .detach();
        None
    }
}

// Markdown accepts EOF as an implicit close. During streaming that would turn every
// partial line into a new diagram. Check the actual delimiter, including its length.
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

fn diagram(node: &Node, source: &str) -> Option<MarkdownNode> {
    let Node::Code(code) = node else { return None };
    if code.lang.as_deref() != Some("mermaid") || !closed_fence(source) {
        return None;
    }
    let body = SharedString::from(code.value.clone());
    Some(MarkdownNode::new("mermaid", body.clone()).text(body))
}

impl MarkdownPlugin for Mermaid {
    fn name(&self) -> &str {
        "mermaid"
    }

    fn is_block(&self) -> bool {
        true
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        diagram(node, cx.node_source(node)?)
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let source = node.data::<SharedString>().expect("Mermaid source");
        let result = self.asset(source, cx);
        let label = match &result {
            None => "Rendering Mermaid…".into(),
            Some(Err(error)) => SharedString::from(format!("Cannot render Mermaid: {error}")),
            Some(Ok(_)) => "Mermaid".into(),
        };
        let body = match result {
            Some(Ok(asset)) => {
                let scale = (880.0 / asset.width).min(1.0);
                img(asset.image)
                    .w(px(asset.width * scale))
                    .h(px(asset.height * scale))
                    .into_any_element()
            }
            _ => div()
                .font_family(self.mono.clone())
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .child(source.clone())
                .into_any_element(),
        };
        div()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(self.muted)
                    .child(LanguageIcon::Mermaid.image(self.dark))
                    .child(div().flex_1().min_w_0().child(label))
                    .child(copy_source_button(source.clone(), window, cx)),
            )
            .child(
                div()
                    .id((
                        "chat-mermaid",
                        node.source_range().unwrap_or_default().start,
                    ))
                    .w_full()
                    .overflow_x_scroll()
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
