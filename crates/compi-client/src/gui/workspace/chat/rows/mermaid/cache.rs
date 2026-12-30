//! One worker per reply. A streaming SVG has one slot and one pending input,
//! not a cache entry or a task per token.
use super::*;
use crate::gui::workspace::chat::svg::render_svg;
use crate::gui::workspace::content::notes::{MAX_RESOURCES, render_mermaid};
use gpui::{DevicePixels, RenderImage, SvgRenderer, SvgSize};
use std::collections::HashSet;
use std::time::Duration;

const FRAME_INTERVAL: Duration = Duration::from_millis(120);
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Picture {
    image: Arc<RenderImage>,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) appeared: Instant,
}

impl Picture {
    pub(super) fn image(&self) -> gpui::Img {
        img(self.image.clone())
            .size_full()
            .object_fit(gpui::ObjectFit::Contain)
    }

    fn bytes(&self) -> usize {
        self.image.as_bytes(0).map_or(0, <[u8]>::len)
    }
}

type Output = Result<Picture, SharedString>;

// Only finished Mermaid diagrams can be shared by value. For SVG, even two
// identical prefixes may grow into different drawings.
#[derive(Clone, Hash, PartialEq, Eq)]
enum Key {
    Mermaid(SharedString),
    Svg(usize),
}

impl Block {
    fn key(&self, offset: usize) -> Option<Key> {
        match self.kind {
            Kind::Mermaid => Some(Key::Mermaid(self.source.clone())),
            Kind::Svg { .. } => Some(Key::Svg(offset)),
            Kind::Text | Kind::Ascii => None,
        }
    }

    pub(super) fn partial(&self) -> bool {
        matches!(self.kind, Kind::Svg { partial: true })
    }

    fn draw(&self, dark: bool, renderer: SvgRenderer) -> Result<Picture, String> {
        let asset = match self.kind {
            Kind::Mermaid => render_mermaid(&self.source, dark)?,
            Kind::Svg { partial } => render_svg(&self.source, partial)?,
            Kind::Text | Kind::Ascii => unreachable!("literal text has no render job"),
        };
        // Decode on the worker too. GPUI's global image cache would otherwise
        // retain every intermediate drawing, and paint blank while decoding.
        let image = if self.kind == Kind::Mermaid {
            let bytes = &asset.image.bytes;
            let svg = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
            let doc = roxmltree::Document::parse(svg).map_err(|e| e.to_string())?;
            if doc
                .descendants()
                .any(|n| matches!(n.tag_name().name(), "image" | "feImage"))
            {
                return Err("External images are not supported".into());
            }
            let scale = 2.0_f32.min(2048.0 / asset.width.max(asset.height));
            let pixels = |n: f32| DevicePixels((n * scale).round().max(1.0) as i32);
            let size = SvgSize::ExactSize(gpui::size(pixels(asset.width), pixels(asset.height)));
            renderer
                .parse_svg(bytes)
                .and_then(|svg| renderer.render_parsed(&svg, size))
                .map_err(|e| e.to_string())?
        } else {
            // render_svg returns only a locally rasterized PNG.
            asset
                .image
                .to_image_data(renderer)
                .map_err(|e| e.to_string())?
        };
        Ok(Picture {
            image,
            width: asset.width,
            height: asset.height,
            appeared: Instant::now(),
        })
    }
}

struct Slot {
    latest: Block,
    dirty: bool,
    result: Option<Output>,
}

#[derive(Default)]
pub(super) struct Cache {
    dark: bool,
    slots: HashMap<Key, Slot>,
    sources: HashSet<usize>,
    bytes: usize,
    running: bool,
    tracks_release: bool,
    next_frame: Option<Instant>,
}

enum Work {
    Draw(Key, Block, bool),
    Wait(Duration),
    Idle,
}

impl Cache {
    pub(super) fn toggle(&mut self, offset: usize) {
        if !self.sources.remove(&offset) {
            self.sources.insert(offset);
        }
    }

    pub(super) fn current(&self, offset: usize, block: &Block) -> (Block, Option<Output>) {
        match block.key(offset).and_then(|key| self.slots.get(&key)) {
            Some(slot) => (slot.latest.clone(), slot.result.clone()),
            None => (block.clone(), None),
        }
    }

    fn clear(&mut self, cx: &mut App, mut window: Option<&mut Window>) {
        for (_, slot) in self.slots.drain() {
            if let Some(Ok(old)) = slot.result {
                cx.drop_image(old.image, window.as_deref_mut());
            }
        }
        self.bytes = 0;
    }

    fn offer(&mut self, key: Key, block: &Block) -> (Option<Output>, bool) {
        if let Some(slot) = self.slots.get_mut(&key) {
            if slot.latest != *block {
                slot.latest = block.clone();
                slot.dirty = true;
            }
            return (slot.result.clone(), slot.dirty);
        }
        if self.slots.len() >= MAX_RESOURCES {
            return (Some(Err("Too many diagrams in this reply".into())), false);
        }
        self.slots.insert(
            key,
            Slot {
                latest: block.clone(),
                dirty: true,
                result: None,
            },
        );
        (None, true)
    }

    fn next(&mut self, now: Instant) -> Work {
        let Some((key, slot)) = self.slots.iter_mut().find(|(_, slot)| slot.dirty) else {
            self.running = false;
            return Work::Idle;
        };
        if slot.latest.partial() {
            if let Some(at) = self.next_frame.filter(|&at| at > now) {
                return Work::Wait(at - now);
            }
            self.next_frame = Some(now + FRAME_INTERVAL);
        }
        slot.dirty = false;
        Work::Draw(key.clone(), slot.latest.clone(), self.dark)
    }

    fn finish(&mut self, key: &Key, partial: bool, mut result: Output) -> Option<Arc<RenderImage>> {
        let slot = self.slots.get_mut(key)?;
        // A split tag can be temporarily unreadable. Never replace valid pixels
        // with an error mid-stream; a failed strict pass *must* remove them.
        if partial && result.is_err() && matches!(slot.result, Some(Ok(_))) {
            return None;
        }
        let previous = slot.result.take().and_then(Result::ok);
        if let Some(old) = &previous {
            self.bytes -= old.bytes();
        }
        if let Ok(frame) = &mut result {
            if self.bytes + frame.bytes() > MAX_IMAGE_BYTES {
                result = Err("Diagram memory limit reached".into());
            } else {
                self.bytes += frame.bytes();
                if let Some(old) = &previous {
                    frame.appeared = old.appeared;
                }
            }
        }
        slot.result = Some(result);
        previous.map(|old| old.image)
    }
}

impl Figures {
    pub(super) fn lookup(
        &self,
        offset: usize,
        block: &Block,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Output>, bool) {
        let Some(key) = block.key(offset) else {
            return (None, false);
        };
        let mut cache = self.diagrams.0.lock();
        if cache.dark != self.style.dark {
            cache.clear(cx, Some(window));
            cache.dark = self.style.dark;
        }
        let (result, dirty) = cache.offer(key, block);
        let source = cache.sources.contains(&offset);
        if dirty && !cache.running {
            cache.running = true;
            drop(cache);
            self.draw_pending(cx);
        }
        (result, source)
    }

    fn draw_pending(&self, cx: &App) {
        let (app, chat, index) = (self.app.clone(), self.chat.clone(), self.index);
        let diagrams = self.diagrams.clone();
        let renderer = cx.svg_renderer();
        cx.spawn(async move |cx| {
            loop {
                let work = diagrams.0.lock().next(Instant::now());
                let (key, block, dark) = match work {
                    Work::Idle => break,
                    Work::Wait(delay) => {
                        cx.background_executor().timer(delay).await;
                        continue;
                    }
                    Work::Draw(key, block, dark) => (key, block, dark),
                };
                let renderer = renderer.clone();
                let partial = block.partial();
                let result = cx
                    .background_executor()
                    .spawn(async move { block.draw(dark, renderer).map_err(SharedString::from) })
                    .await;
                let live = app.update(cx, |app, cx| {
                    let model = app.chat.chats.get(&*chat)?;
                    let ChatRow::Agent {
                        text,
                        diagrams: now,
                        ..
                    } = model.rows.get(index)?
                    else {
                        return None;
                    };
                    // A replacement reply may reuse the index but not its cache.
                    if !Arc::ptr_eq(&diagrams.0, &now.0) {
                        return None;
                    }
                    let mut cache = diagrams.0.lock();
                    if cache.dark == dark {
                        if !cache.tracks_release {
                            let images = diagrams.clone();
                            App::observe_release(cx, text, move |_, cx| {
                                images.0.lock().clear(cx, None)
                            })
                            .detach();
                            cache.tracks_release = true;
                        }
                        let retired = cache.finish(&key, partial, result);
                        drop(cache);
                        if let Some(image) = retired {
                            cx.drop_image(image, None);
                        }
                        model.scroller.remeasure_row(index);
                        text.update(cx, |_, cx| cx.notify());
                        if model.figure_preview.is_some() {
                            cx.notify();
                        }
                    }
                    Some(())
                });
                if !matches!(live, Ok(Some(()))) {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(source: &'static str, partial: bool) -> Block {
        Block {
            source: source.into(),
            kind: Kind::Svg { partial },
        }
    }

    #[test]
    fn coalesces_svg_updates_and_does_not_throttle_the_final_pass() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let key = Key::Svg(40);
        cache.offer(key.clone(), &svg("<svg>", true));
        assert!(matches!(cache.next(now), Work::Draw(..)));
        cache.offer(key.clone(), &svg("<svg><g>", true));
        assert!(matches!(cache.next(now), Work::Wait(_)));
        let latest = svg("<svg><g></g>", true);
        cache.offer(key.clone(), &latest);
        let next = now + FRAME_INTERVAL;
        assert!(matches!(cache.next(next), Work::Draw(_, block, _) if block == latest));
        cache.offer(key, &svg("<svg><g></g>", false));
        assert!(matches!(cache.next(next), Work::Draw(_, block, _) if !block.partial()));
        assert!(matches!(cache.next(next), Work::Idle));
    }

    #[test]
    fn strict_failure_retires_the_last_good_streamed_picture() {
        let mut cache = Cache::default();
        let key = Key::Svg(0);
        let incomplete = svg(
            "<svg width='16' height='16'><rect width='8' height='8'/>",
            true,
        );
        cache.offer(key.clone(), &incomplete);
        let picture = incomplete
            .draw(false, SvgRenderer::new(Arc::new(())))
            .unwrap();
        cache.finish(&key, true, Ok(picture));
        cache.finish(&key, true, Err("Incomplete tag".into()));
        assert!(matches!(cache.current(0, &incomplete).1, Some(Ok(_))));
        let closed = Block {
            kind: Kind::Svg { partial: false },
            ..incomplete
        };
        cache.offer(key.clone(), &closed);
        cache.finish(&key, false, Err("Unclosed SVG".into()));
        assert!(matches!(cache.current(0, &closed).1, Some(Err(_))));
        assert_eq!(cache.bytes, 0);
    }
}
