//! Agent SVG is untrusted. Only a bounded, static drawing reaches the rasterizer;
//! GPUI receives pixels, never markup it could parse again with different options.
use crate::gui::workspace::content::notes::Asset;
use gpui::{Image, ImageFormat};
use resvg::{tiny_skia, usvg};
use std::borrow::Cow;
use std::sync::{Arc, LazyLock};
use xmlparser::{ElementEnd, Token, Tokenizer};

const MAX_DEPTH: usize = 16;
const TOO_COMPLEX: &str = "SVG is too complex to preview";

static OPTIONS: LazyLock<usvg::Options<'static>> = LazyLock::new(|| {
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let fonts = options.fontdb_mut();
    for data in typst_assets::fonts() {
        fonts.load_font_source(usvg::fontdb::Source::Binary(Arc::new(data)));
    }
    fonts.set_serif_family("Libertinus Serif");
    fonts.set_sans_serif_family("DejaVu Sans Mono");
    fonts.set_monospace_family("DejaVu Sans Mono");
    options
});

pub(super) fn render_svg(source: &str, partial: bool) -> Result<Asset, String> {
    if source.len() > 64 * 1024 {
        return Err("SVG source exceeds 64 KiB".into());
    }
    let source = if partial {
        closed_prefix(source)?
    } else {
        Cow::Borrowed(source)
    };
    let doc = roxmltree::Document::parse_with_options(
        &source,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 2048,
        },
    )
    .map_err(|e| e.to_string())?;
    validate(&doc)?;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rasterize(&doc, partial)))
        .map_err(|_| "The SVG could not be drawn".to_owned())?
}

/// Commit a start tag only at its final `>` (not one in an attribute or comment).
/// This is only framing; the same strict XML parser and policy check both paths.
fn closed_prefix(source: &str) -> Result<Cow<'_, str>, String> {
    let mut open = Vec::new();
    let mut name = "";
    let mut end = 0;
    for token in Tokenizer::from(source).map_while(Result::ok) {
        match token {
            Token::ElementStart { local, .. } => {
                name = local.as_str();
                continue;
            }
            Token::Attribute { .. } => continue,
            Token::ElementEnd {
                end: ElementEnd::Open,
                ..
            } => {
                if open.len() == MAX_DEPTH {
                    return Err(TOO_COMPLEX.into());
                }
                open.push(name);
            }
            Token::ElementEnd {
                end: ElementEnd::Close(_, local),
                ..
            } => {
                if open.pop() != Some(local.as_str()) {
                    return Err("Mismatched SVG closing tag".into());
                }
            }
            Token::Text { text } if text.end() == source.len() => {
                if matches!(open.last(), Some(&"text" | &"tspan" | &"title" | &"desc")) {
                    // An entity may be split across two streaming chunks.
                    end = source
                        .rfind(['&', ';'])
                        .filter(|&i| i >= text.start() && source.as_bytes()[i] == b'&')
                        .unwrap_or(text.end());
                }
                break;
            }
            _ => {}
        }
        end = token.span().end();
    }
    if open.is_empty() {
        return Ok(Cow::Borrowed(&source[..end]));
    }
    let mut xml = source[..end].to_owned();
    for name in open.into_iter().rev() {
        xml.push_str("</");
        xml.push_str(name);
        xml.push('>');
    }
    Ok(Cow::Owned(xml))
}

fn validate(doc: &roxmltree::Document<'_>) -> Result<(), String> {
    let root = doc.root_element();
    if root.tag_name().name() != "svg" || doc.input_text().contains("<!DOCTYPE") {
        return Err("Expected an SVG without a document type".into());
    }
    let mut segments = 0;
    let mut text_bytes = 0;
    for node in doc.descendants() {
        if node.is_pi() {
            return Err("SVG processing instructions are not supported".into());
        }
        if node.is_text() {
            let text = node.text().unwrap_or_default().trim();
            text_bytes += text.len();
            if text_bytes > 4096 {
                return Err(TOO_COMPLEX.into());
            }
            if !text.is_empty()
                && !matches!(
                    node.parent_element().map(|p| p.tag_name().name()),
                    Some("title" | "desc" | "text" | "tspan")
                )
            {
                return Err("Unexpected text in SVG".into());
            }
        }
        if !node.is_element() {
            continue;
        }
        if node.ancestors().filter(|n| n.is_element()).count() > MAX_DEPTH {
            return Err(TOO_COMPLEX.into());
        }
        let tag = node.tag_name();
        // No nested documents, code, CSS, images, filters, or instancing (use,
        // patterns, markers). Local paint servers can only be simple gradients.
        if !matches!(tag.namespace(), None | Some("http://www.w3.org/2000/svg"))
            || (node != root
                && !matches!(
                    tag.name(),
                    "g" | "title"
                        | "desc"
                        | "defs"
                        | "linearGradient"
                        | "radialGradient"
                        | "stop"
                        | "path"
                        | "rect"
                        | "line"
                        | "circle"
                        | "ellipse"
                        | "polygon"
                        | "polyline"
                        | "text"
                        | "tspan"
                ))
        {
            return Err(format!("Unsupported SVG element: {}", tag.name()));
        }
        for attr in node.attributes() {
            let value = attr.value().trim();
            if attr.namespace().is_some() {
                return Err("Unsupported namespaced SVG attribute".into());
            }
            match attr.name() {
                "viewBox" => {
                    let view = value
                        .parse::<svgtypes::ViewBox>()
                        .map_err(|_| "Invalid SVG viewBox")?;
                    if !(0.01..=65536.0).contains(&view.w)
                        || !(0.01..=65536.0).contains(&view.h)
                        || view.x.abs() > 65536.0
                        || view.y.abs() > 65536.0
                    {
                        return Err(TOO_COMPLEX.into());
                    }
                }
                "d" => {
                    for segment in svgtypes::PathParser::from(value) {
                        segments += path_cost(segment.map_err(|_| "Invalid SVG path")?)?;
                        if segments > 4096 {
                            return Err(TOO_COMPLEX.into());
                        }
                    }
                }
                "points" => {
                    let mut count = 0;
                    for point in svgtypes::NumberListParser::from(value) {
                        if point.map_err(|_| "Invalid SVG point")?.abs() > 65536.0 {
                            return Err(TOO_COMPLEX.into());
                        }
                        count += 1;
                    }
                    if count % 2 != 0 {
                        return Err("Incomplete SVG point".into());
                    }
                    segments += count / 2;
                    if segments > 4096 {
                        return Err(TOO_COMPLEX.into());
                    }
                }
                "transform" | "gradientTransform" => {
                    let t = value
                        .parse::<svgtypes::Transform>()
                        .map_err(|_| "Invalid SVG transform")?;
                    if ![t.a, t.b, t.c, t.d, t.e, t.f]
                        .iter()
                        .all(|v| v.abs() <= 65536.0)
                    {
                        return Err(TOO_COMPLEX.into());
                    }
                }
                "fill" | "stroke" | "color" | "stop-color" => {
                    svgtypes::Paint::from_str(value)
                        .map_err(|_| "Invalid SVG paint or external reference")?;
                }
                "x" | "y" | "x1" | "x2" | "y1" | "y2" | "cx" | "cy" | "fx" | "fy" | "r" | "rx"
                | "ry" | "dx" | "dy" | "width" | "height" | "font-size" | "stroke-width"
                | "letter-spacing" | "offset" | "opacity" | "stroke-opacity" | "fill-opacity"
                | "stop-opacity" => {
                    let length = value
                        .parse::<svgtypes::Length>()
                        .map_err(|_| "Invalid SVG length")?;
                    if length.number.abs() > 65536.0 {
                        return Err(TOO_COMPLEX.into());
                    }
                }
                "id"
                | "class"
                | "version"
                | "role"
                | "aria-label"
                | "aria-labelledby"
                | "aria-hidden"
                | "preserveAspectRatio"
                | "gradientUnits"
                | "spreadMethod"
                | "fill-rule"
                | "stroke-linecap"
                | "stroke-linejoin"
                | "font-family"
                | "font-weight"
                | "font-style"
                | "text-anchor"
                | "dominant-baseline"
                | "alignment-baseline" => {}
                key => return Err(format!("Unsupported SVG attribute: {key}")),
            }
        }
    }
    Ok(())
}

/// Check raw commands before the parser can subdivide an arc into Béziers. In
/// particular, fitting a very eccentric ellipse to its endpoints can grow its radii.
fn path_cost(segment: svgtypes::PathSegment) -> Result<usize, &'static str> {
    use svgtypes::PathSegment::*;
    let bounded = |v: &[f64]| v.iter().all(|v| v.abs() <= 65536.0);
    let valid = match segment {
        MoveTo { x, y, .. } | LineTo { x, y, .. } | SmoothQuadratic { x, y, .. } => {
            bounded(&[x, y])
        }
        HorizontalLineTo { x, .. } | VerticalLineTo { y: x, .. } => bounded(&[x]),
        CurveTo {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
            ..
        } => bounded(&[x1, y1, x2, y2, x, y]),
        SmoothCurveTo { x2, y2, x, y, .. }
        | Quadratic {
            x1: x2,
            y1: y2,
            x,
            y,
            ..
        } => bounded(&[x2, y2, x, y]),
        EllipticalArc {
            rx,
            ry,
            x_axis_rotation,
            x,
            y,
            ..
        } => {
            if !bounded(&[rx, ry, x_axis_rotation, x, y])
                || rx.abs().max(ry.abs()) > 1024.0 * rx.abs().min(ry.abs())
            {
                return Err(TOO_COMPLEX);
            }
            return Ok(16);
        }
        ClosePath { .. } => true,
    };
    valid.then_some(1).ok_or(TOO_COMPLEX)
}

fn rasterize(doc: &roxmltree::Document<'_>, partial: bool) -> Result<Asset, String> {
    let tree = usvg::Tree::from_xmltree(doc, &OPTIONS).map_err(|e| e.to_string())?;
    let (width, height) = (tree.size().width(), tree.size().height());
    if !(1.0..=4096.0).contains(&width) || !(1.0..=4096.0).contains(&height) {
        return Err("SVG dimensions must be between 1 and 4096 pixels".into());
    }
    let scale = if partial {
        1.0_f32.min(1024.0 / width.max(height))
    } else {
        2.0_f32.min(2048.0 / width.max(height))
    };
    if paint_area(tree.root()) * scale * scale > 16_777_216.0 {
        return Err(TOO_COMPLEX.into());
    }
    let mut pixels = tiny_skia::Pixmap::new(
        (width * scale).ceil() as u32,
        (height * scale).ceil() as u32,
    )
    .ok_or("Invalid SVG size")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixels.as_mut(),
    );
    if pixels.pixels().iter().all(|p| p.alpha() == 0) {
        return Err("No visible SVG drawing".into());
    }
    let png = pixels.encode_png().map_err(|e| e.to_string())?;
    Ok(Asset {
        image: Arc::new(Image::from_bytes(ImageFormat::Png, png)),
        width,
        height,
    })
}

/// A small viewport alone doesn't bound overdraw or intermediate opacity layers.
fn paint_area(group: &usvg::Group) -> f32 {
    group
        .children()
        .iter()
        .map(|node| {
            let rect = node.abs_stroke_bounding_box();
            let area = rect.width().max(1.0) * rect.height().max(1.0);
            if let usvg::Node::Group(child) = node {
                paint_area(child) + if child.should_isolate() { area } else { 0.0 }
            } else {
                area
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_keeps_completed_shapes_and_partial_labels_but_never_repairs_final_xml() {
        let start = r#"<svg viewBox="0 0 80 30"><g transform="translate(2 0)"><g><rect width="8" height="8" fill="red"/>"#;
        for tail in [
            "<line id='a > b' x1=",
            "<!-- <g> ",
            "</g></",
            "<text x='12' y='20'>Café &am",
        ] {
            let source = format!("{start}{tail}");
            assert!(render_svg(&source, false).is_err());
            let asset = render_svg(&source, true).unwrap();
            assert_eq!((asset.width, asset.height), (80.0, 30.0));
            let pixels = tiny_skia::Pixmap::decode_png(asset.image.bytes()).unwrap();
            assert_eq!(pixels.pixel(4, 3).unwrap().red(), 255);
            if tail.starts_with("<text") {
                assert!(pixels.pixels().iter().skip(80 * 8).any(|p| p.alpha() > 0));
            }
        }
    }

    #[test]
    fn standalone_gradients_draw_without_external_resources() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12">
            <defs><linearGradient id="g"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs>
            <path fill="url(#g)" d="M0 0H24V12H0Z"/></svg>"##;
        let asset = render_svg(source, false).unwrap();
        let pixels = tiny_skia::Pixmap::decode_png(asset.image.bytes()).unwrap();
        assert!(
            pixels.pixel(1, 1).unwrap().red() > pixels.pixel(pixels.width() - 2, 1).unwrap().red()
        );
    }

    #[test]
    fn unsafe_features_never_reach_either_preview() {
        for item in [
            r#"<image href="file:///secret"/>"#,
            r#"<image href="data:image/png;base64,AAAA"/>"#,
            "<script/>",
            "<foreignObject/>",
            "<style/>",
            "<animate/>",
            "<use/>",
            "<filter/>",
            "<pattern/>",
            r#"<g onload="run()"/>"#,
            r#"<g style="fill:url(file:///secret)"/>"#,
            r#"<g fill="u&#114;l(https://example.org/paint)"/>"#,
            r#"<?xml-stylesheet href="http://example.org"?>"#,
        ] {
            let source = format!(r#"<svg width="10" height="10"><circle r="5"/>{item}</svg>"#);
            for partial in [true, false] {
                assert!(render_svg(&source, partial).is_err(), "{item}");
            }
        }
    }

    #[test]
    fn rejects_malformed_documents_and_excessive_work() {
        for source in [
            "<div/>",
            "<!DOCTYPE svg><svg><circle r='1'/></svg>",
            "<svg><path d='M0 0L3 2Q'/></svg>",
            "<svg width='99999' height='1'><circle r='1'/></svg>",
            "<svg viewBox='0 0 NaN 1'><circle r='1'/></svg>",
            "<svg width='5' height='5'><path d='M0 0 A1e200 1 0 0 0 4 4'/></svg>",
            "<svg width='5' height='5'><g opacity='.4'><circle r='5000'/></g></svg>",
        ] {
            assert!(render_svg(source, false).is_err(), "{source}");
        }
        let deep = format!("<svg>{}<circle r='1'/>", "<g>".repeat(MAX_DEPTH));
        assert!(render_svg(&deep, true).is_err());
        let long = format!("<svg><circle r='1'/>{}", " ".repeat(64 * 1024));
        assert!(render_svg(&long, true).is_err());
    }
}
