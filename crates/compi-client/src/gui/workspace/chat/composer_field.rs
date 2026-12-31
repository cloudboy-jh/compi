//! The GPUI textarea's accessible frame and its keyboard focus are different
//! elements. Expose the draft selection on the focused element so Windows UI
//! Automation and macOS dictation can edit it without pasting or simulating Enter.
use gpui::accesskit::{ActionData, Node, NodeId, Role, TextPosition, TextSelection};
use gpui::{AccessibleAction, App, Entity, Focusable, Window, div, prelude::*};
use gpui_component::input::{Textarea, TextareaState};
use std::ops::Range;

#[derive(IntoElement)]
pub(super) struct ComposerField(pub(super) Entity<TextareaState>, pub(super) Textarea);

impl RenderOnce for ComposerField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self(composer, input) = self;
        if !window.is_a11y_active() {
            return input.into_any_element();
        }
        let state = composer.read(cx);
        let text = state.value();
        let range = state.selected_range();
        let focus = composer.focus_handle(cx);
        let field = div()
            .id(("chat-composer", composer.entity_id()))
            .w_full()
            .track_focus(&focus)
            .role(Role::MultilineTextInput)
            .accessibility_id(format!("chat-composer-{}", composer.entity_id().as_u64()))
            .aria_label("Chat message")
            .aria_value(text.clone())
            .a11y_synthetic_children({
                let text = text.clone();
                let range = range.clone();
                move |tree| {
                    let id = tree.synthetic_node_id(0);
                    let (run, selection) = text_run(id, &text, range);
                    tree.push_child(id, run);
                    tree.parent_node().set_text_selection(selection);
                }
            })
            .child(input.role(None));
        field
            .on_a11y_action(AccessibleAction::SetTextSelection, {
                let composer = composer.clone();
                move |data, window, cx| {
                    let Some(ActionData::SetTextSelection(selection)) = data else {
                        return;
                    };
                    if !composer.focus_handle(cx).is_focused(window) {
                        return;
                    }
                    composer.update(cx, |state, cx| {
                        if let Some(range) = byte_range(&state.value(), selection) {
                            state.set_selected_range(range, cx);
                        }
                    });
                }
            })
            .on_a11y_action(AccessibleAction::SetValue, move |data, window, cx| {
                let Some(ActionData::Value(value)) = data else {
                    return;
                };
                if !focus.is_focused(window) {
                    return;
                }
                composer.update(cx, |state, cx| {
                    if !state.is_editable()
                        || state.selected_range() != range
                        || state.value() != text
                    {
                        return;
                    }
                    // UIA and AX write a full value. Apply only the change at the selection,
                    // leaving undo history and the caret at the end of the insertion.
                    if let Some(insert) = replacement(&text, range.clone(), value) {
                        state.replace(insert.to_owned(), window, cx);
                    }
                });
            })
            .into_any_element()
    }
}

fn replacement<'a>(before: &str, range: Range<usize>, after: &'a str) -> Option<&'a str> {
    after
        .strip_prefix(&before[..range.start])?
        .strip_suffix(&before[range.end..])
}

// GPUI uses UTF-8 byte offsets. AccessKit uses character indices and translates
// for each platform. Even an empty draft needs a run for its caret.
fn text_run(id: NodeId, text: &str, range: Range<usize>) -> (Node, TextSelection) {
    let mut run = Node::new(Role::TextRun);
    run.set_value(text);
    run.set_character_lengths(text.chars().map(|c| c.len_utf8() as u8).collect::<Vec<_>>());
    let start = text[..range.start].chars().count();
    let end = start + text[range].chars().count();
    let position = |character_index| TextPosition {
        node: id,
        character_index,
    };
    (
        run,
        TextSelection {
            anchor: position(start),
            focus: position(end),
        },
    )
}

fn byte_range(text: &str, selection: &TextSelection) -> Option<Range<usize>> {
    let offset = |index| {
        text.char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .nth(index)
    };
    let a = offset(selection.anchor.character_index)?;
    let b = offset(selection.focus.character_index)?;
    Some(a.min(b)..a.max(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_selection_round_trips_including_an_empty_field_and_multibyte_text() {
        for (text, range) in [("", 0..0), ("a𐐀b", 1..5), ("café\n", 6..6)] {
            let (run, mut selection) = text_run(NodeId(1), text, range.clone());
            assert_eq!(run.value(), Some(text));
            assert_eq!(run.character_lengths().len(), text.chars().count());
            assert_eq!(byte_range(text, &selection), Some(range));
            selection.focus.character_index = text.chars().count() + 1;
            assert_eq!(byte_range(text, &selection), None);
        }
    }

    #[test]
    fn dictation_replaces_a_backward_selection_across_an_emoji() {
        let draft = "a\u{1f600}Xb";
        let (_, mut selection) = text_run(NodeId(1), draft, 1..6);
        assert_eq!(selection.focus.character_index, 3);
        std::mem::swap(&mut selection.anchor, &mut selection.focus);
        let range = byte_range(draft, &selection).unwrap();
        assert_eq!(replacement(draft, range, "aok\nb"), Some("ok\n"));
    }

    #[test]
    fn dictation_changes_only_the_original_selection() {
        assert_eq!(replacement("", 0..0, "Review this"), Some("Review this"));
        assert_eq!(replacement("a𐐀b", 1..5, "aok\nb"), Some("ok\n"));
        assert_eq!(replacement("ab", 1..1, "a draft b"), Some(" draft "));
        assert_eq!(replacement("ab", 1..1, "a draft c"), None);
        assert_eq!(replacement("ab", 1..1, "draft b"), None);
    }
}
