//! Renders a doc's Markdown to HTML for the UI.
//!
//! A doc can come from any pull request, so its text is untrusted. Raw HTML in
//! the Markdown is shown as text, a link may only point at `http`, `https`,
//! `mailto`, a fragment, or another doc, and every anchor is rendered by this
//! module with escaped text. The page's Content Security Policy is a second
//! layer, not the first.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use ply_core::lock::anchor_key;
use ply_core::model::Authority;
use ply_core::parser::{anchor_spans, parse_anchor_token, MARKDOWN_OPTIONS};
use ply_core::render::{is_begin_marker, is_end_marker};
use ply_core::{AnchorKind, Preset};
use pulldown_cmark::{html, CowStr, Event, Parser, Tag, TagEnd};

use crate::snapshot::{RegionView, State};

/// What the renderer knows about the rest of the repository.
pub struct RenderContext<'a> {
    /// The rendered doc's repo-relative path, for resolving relative links.
    pub doc_path: &'a str,
    /// The state of each of this doc's anchors, by canonical anchor key.
    pub anchor_states: &'a HashMap<String, State>,
    /// Doc IDs by repo-relative path, for links between docs.
    pub doc_ids_by_path: &'a HashMap<String, String>,
    /// Every doc ID, for `[[doc-id]]` references.
    pub doc_ids: &'a HashSet<String>,
    /// The state of each generated region in the body, in order. The body's
    /// regions were rendered from the working tree, so each one pairs with
    /// one entry. Empty when the doc has no live regions, and then markers
    /// are shown as text like any other raw HTML.
    pub regions: &'a [RegionView],
    /// The preset whose folder holds the rendered doc. With `authority`, it
    /// makes the page read the same anchors as `ply check`.
    pub preset: Option<Preset>,
    pub authority: Authority,
}

/// Renders `body` to HTML that is safe to insert into the page.
pub fn render_markdown(body: &str, cx: &RenderContext<'_>) -> String {
    let mut events: Vec<Event<'_>> = Vec::new();
    let mut in_html_block = false;
    // True when the open HTML block's text has an open paragraph.
    let mut html_paragraph = false;
    let mut regions = Regions::new(cx.regions);
    let mut anchors = Anchors {
        body,
        spans: anchor_spans(body, cx.preset, cx.authority),
        next: 0,
        shown: false,
    };

    for (event, range) in Parser::new_ext(body, MARKDOWN_OPTIONS).into_offset_iter() {
        if anchors.take(&event, &range, &mut events, cx) {
            continue;
        }
        match event {
            // A generated region's markers become the frame that shows the
            // region's state. Each line of an HTML block is one event, and a
            // marker can share its block with lines the author wrote, such as
            // a `<div>` directly above the query. The frame goes where the
            // marker is: the lines before it close their paragraph, and the
            // lines after it open a new one.
            Event::Html(raw) if in_html_block => {
                let trimmed = raw.trim();
                let frame = if is_begin_marker(trimmed) {
                    regions.open()
                } else if is_end_marker(trimmed) {
                    regions.close()
                } else {
                    None
                };
                match frame {
                    Some(markup) => {
                        if std::mem::take(&mut html_paragraph) {
                            events.push(Event::End(TagEnd::Paragraph));
                        }
                        events.push(Event::InlineHtml(CowStr::from(markup)));
                    }
                    // Raw HTML is shown as text, in a paragraph so that it
                    // keeps a block of its own.
                    None => {
                        if !std::mem::replace(&mut html_paragraph, true) {
                            events.push(Event::Start(Tag::Paragraph));
                        }
                        events.push(Event::Text(raw));
                    }
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => events.push(Event::Text(raw)),
            Event::Start(Tag::HtmlBlock) => in_html_block = true,
            Event::End(TagEnd::HtmlBlock) => {
                in_html_block = false;
                if std::mem::take(&mut html_paragraph) {
                    events.push(Event::End(TagEnd::Paragraph));
                }
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => events.push(Event::Start(Tag::Link {
                link_type,
                dest_url: CowStr::from(safe_href(&dest_url, cx)),
                title,
                id,
            })),
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => events.push(Event::Start(Tag::Image {
                link_type,
                dest_url: CowStr::from(safe_image_src(&dest_url)),
                title,
                id,
            })),
            other => events.push(other),
        }
    }

    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());
    out
}

/// Walks a body's generated regions in order and writes each one's frame.
struct Regions<'a> {
    views: &'a [RegionView],
    next: usize,
    open: bool,
}

impl<'a> Regions<'a> {
    fn new(views: &'a [RegionView]) -> Self {
        Self {
            views,
            next: 0,
            open: false,
        }
    }

    /// The opening of the next region's frame, with a heading that names its
    /// state and the command that fixes it. `None` when a frame is open or
    /// every region has one, so the marker is shown as text.
    fn open(&mut self) -> Option<String> {
        if self.open {
            return None;
        }
        let view = self.views.get(self.next)?;
        self.next += 1;
        self.open = true;
        let state = match view.state.as_str() {
            "current" => "Current: matches the working tree.".to_string(),
            "stale" => "Stale: the committed text differs from the working tree. Run <code>ply render</code>.".to_string(),
            "missing" => "Not committed: the doc has no region for this query. Run <code>ply render</code>.".to_string(),
            _ => format!(
                "Query failed: {}",
                escape(view.message.as_deref().unwrap_or("unknown error"))
            ),
        };
        Some(format!(
            "<div class=\"view view-{}\" data-line=\"{}\"><div class=\"view-head\"><span class=\"view-label\">Generated view</span> <span class=\"view-state\">{state}</span></div>\n",
            escape(&view.state),
            view.line
        ))
    }

    /// The end of the open frame. `None` when no frame is open, so the
    /// marker is shown as text.
    fn close(&mut self) -> Option<String> {
        if !self.open {
            return None;
        }
        self.open = false;
        Some("</div>\n".to_string())
    }
}

/// Puts each anchor in place of the events that spell it. The anchors are
/// the spans that [`anchor_spans`] finds, the same ones `ply check` reads, so
/// the page marks exactly the anchors that Ply checks.
struct Anchors<'b> {
    body: &'b str,
    spans: Vec<Range<usize>>,
    /// The first span that a later event can touch.
    next: usize,
    /// True when the anchor of `spans[next]` is already in the output.
    shown: bool,
}

impl<'b> Anchors<'b> {
    /// Emits what `event`, at `range` of the body, shows of the anchors it
    /// touches, and returns `true` when that replaces the event. Text is cut
    /// at an anchor's edges. A tag inside an anchor, such as the emphasis
    /// that CommonMark reads in `[[sym:Foo::__init__]]`, is part of its text.
    fn take(
        &mut self,
        event: &Event<'b>,
        range: &Range<usize>,
        out: &mut Vec<Event<'b>>,
        cx: &RenderContext<'_>,
    ) -> bool {
        while self
            .spans
            .get(self.next)
            .is_some_and(|s| s.end <= range.start)
        {
            self.next += 1;
            self.shown = false;
        }
        let Some(span) = self.spans.get(self.next) else {
            return false;
        };
        if span.start >= range.end {
            return false;
        }
        let inside = span.start <= range.start && range.end <= span.end;
        let verbatim = matches!(event, Event::Text(text) if self.body.get(range.clone()) == Some(text.as_ref()));
        if !verbatim {
            // A tag, a break, an escape, or an entity: whole, inside one
            // anchor, or not part of one.
            if inside {
                self.show(out, cx);
            }
            return inside;
        }
        let mut at = range.start;
        while let Some(span) = self.spans.get(self.next).filter(|s| s.start < range.end) {
            let (start, end) = (span.start, span.end);
            if start > at {
                out.push(Event::Text(CowStr::Borrowed(&self.body[at..start])));
            }
            self.show(out, cx);
            if end >= range.end {
                return true;
            }
            at = end;
            self.next += 1;
            self.shown = false;
        }
        out.push(Event::Text(CowStr::Borrowed(&self.body[at..range.end])));
        true
    }

    /// Emits the anchor of `spans[next]` once.
    fn show(&mut self, out: &mut Vec<Event<'b>>, cx: &RenderContext<'_>) {
        if std::mem::replace(&mut self.shown, true) {
            return;
        }
        let span = &self.spans[self.next];
        let raw = self.body[span.start + 2..span.end - 2].trim();
        out.push(Event::InlineHtml(CowStr::from(anchor_html(raw, cx))));
    }
}

fn anchor_html(raw: &str, cx: &RenderContext<'_>) -> String {
    let label = escape(raw);
    let Some(anchor) = parse_anchor_token(raw, 0, None) else {
        return format!("[[{label}]]");
    };
    if anchor.kind == AnchorKind::Doc {
        return if cx.doc_ids.contains(&anchor.target) {
            format!(
                "<a class=\"anchor anchor-doc\" href=\"{}\">{label}</a>",
                escape(&doc_route(&anchor.target))
            )
        } else {
            format!("<span class=\"anchor anchor-missing\" title=\"no doc with this ID\">{label}</span>")
        };
    }
    let key = anchor_key(&anchor).unwrap_or_else(|| raw.to_string());
    let state = cx.anchor_states.get(&key).copied().unwrap_or(State::Clean);
    format!(
        "<span class=\"anchor anchor-{}\" data-anchor=\"{}\">{label}</span>",
        state.as_str(),
        escape(&key)
    )
}

/// A link target that cannot run script: `http`, `https`, `mailto`, a
/// fragment, or another doc, which becomes a route in the page. Any other
/// target becomes `#`.
fn safe_href(dest: &str, cx: &RenderContext<'_>) -> String {
    let trimmed = dest.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return trimmed.to_string();
    }
    if has_scheme(trimmed) {
        return "#".to_string();
    }
    let path_part = trimmed.split('#').next().unwrap_or("");
    if path_part.is_empty() {
        return "#".to_string();
    }
    let base = Path::new(cx.doc_path).parent().unwrap_or(Path::new(""));
    let target = normalize(&base.join(path_part));
    match cx.doc_ids_by_path.get(&target) {
        Some(id) => doc_route(id),
        None => "#".to_string(),
    }
}

/// The page route for a doc. The page reads the route with
/// `decodeURIComponent`, which throws on a `%` that starts no escape, so a
/// literal `%` in a doc ID is encoded.
fn doc_route(id: &str) -> String {
    format!("#doc={}", id.replace('%', "%25"))
}

/// An image source that the page may load: a relative path, which the
/// Content Security Policy limits to the page's origin, or a `data:` image.
fn safe_image_src(dest: &str) -> String {
    let trimmed = dest.trim();
    // `//host/p.png` has no scheme but names another host. Browsers read a
    // backslash in that position as a slash.
    let other_host = trimmed
        .as_bytes()
        .get(..2)
        .is_some_and(|start| start.iter().all(|b| matches!(b, b'/' | b'\\')));
    if other_host {
        return String::new();
    }
    if trimmed.to_ascii_lowercase().starts_with("data:image/") || !has_scheme(trimmed) {
        trimmed.to_string()
    } else {
        String::new()
    }
}

/// True when `url` starts with a URI scheme, such as `javascript:`.
fn has_scheme(url: &str) -> bool {
    let Some(colon) = url.find(':') else {
        return false;
    };
    let scheme = &url[..colon];
    !scheme.is_empty()
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !url[..colon].contains('/')
}

/// Resolves `.` and `..` lexically and joins with `/`.
fn normalize(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().to_string()),
            Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    parts
        .iter()
        .collect::<PathBuf>()
        .to_string_lossy()
        .replace('\\', "/")
}

/// Escapes text for HTML element content and quoted attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ply_core::render::{BEGIN_MARKER, END_MARKER};

    fn render(body: &str) -> String {
        let states = HashMap::from([("sym:charge".to_string(), State::Warning)]);
        let by_path = HashMap::from([("docs/adrs/001.md".to_string(), "adr/001".to_string())]);
        let ids = HashSet::from(["adr/001".to_string()]);
        render_markdown(
            body,
            &RenderContext {
                doc_path: "docs/specs/a.md",
                anchor_states: &states,
                doc_ids_by_path: &by_path,
                doc_ids: &ids,
                regions: &[],
                preset: None,
                authority: Authority::Advisory,
            },
        )
    }

    /// A doc arrives in a pull request like code does. If its Markdown could
    /// carry markup into the page, opening the UI or a published portal would
    /// run whatever the pull request's author wrote.
    #[test]
    fn doc_html_escapes_raw_html() {
        let html = render(
            "Hello <script>alert(1)</script> there.\n\n<div onclick=\"x()\">block</div>\n\n[click](javascript:alert(1)) and ![img](https://tracker.example/p.png)\n",
        );
        assert!(!html.contains("<script"), "{html}");
        assert!(html.contains("&lt;script&gt;"), "{html}");
        assert!(!html.contains("<div"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        assert!(!html.contains("tracker.example"), "{html}");
    }

    /// An image from another host tells that host who opened the doc and
    /// when. The renderer drops it, so the Content Security Policy is not the
    /// only thing that stops the request.
    #[test]
    fn images_load_only_from_the_page_or_inline_data() {
        let html = render(
            "![a](//tracker.example/a.png) ![b](https://tracker.example/b.png) ![c](/\\tracker.example/c.png) ![d](img/d.png) ![e](data:image/png;base64,AAAA)\n",
        );
        let sources: Vec<&str> = html
            .split("<img src=\"")
            .skip(1)
            .map(|rest| &rest[..rest.find('"').unwrap()])
            .collect();
        assert_eq!(sources.len(), 5, "{html}");
        for src in &sources {
            let local = src.starts_with("data:image/")
                || (!src.contains(':') && !src.starts_with("//") && !src.starts_with("/\\"));
            assert!(src.is_empty() || local, "`{src}` leaves the page: {html}");
        }
        assert!(!html.contains("tracker.example"), "{html}");
        assert!(sources.contains(&"img/d.png"), "{html}");
        assert!(
            sources.iter().any(|s| s.starts_with("data:image/")),
            "{html}"
        );
    }

    /// What `decodeURIComponent` returns, or `None` where it throws.
    fn decode_uri_component(text: &str) -> Option<String> {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = text.get(i + 1..i + 3)?;
                if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).ok()
    }

    /// The page decodes each route before it looks the doc up. A route that
    /// does not decode back to the doc's ID leaves the reader on a blank view.
    #[test]
    fn doc_routes_decode_to_the_doc_id() {
        let ids = ["spec/100%-coverage", "adr/%41", "adr/plain"];
        let by_path = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (format!("docs/specs/{i}.md"), (*id).to_string()))
            .collect();
        let doc_ids = ids.iter().map(|id| (*id).to_string()).collect();
        let body: String = ids
            .iter()
            .enumerate()
            .map(|(i, id)| format!("[[{id}]] and [link]({i}.md)\n\n"))
            .collect();
        let html = render_markdown(
            &body,
            &RenderContext {
                doc_path: "docs/specs/a.md",
                anchor_states: &HashMap::new(),
                doc_ids_by_path: &by_path,
                doc_ids: &doc_ids,
                regions: &[],
                preset: None,
                authority: Authority::Advisory,
            },
        );

        let routes: Vec<&str> = html
            .split("href=\"#")
            .skip(1)
            .map(|rest| &rest[..rest.find('"').unwrap()])
            .collect();
        assert_eq!(routes.len(), ids.len() * 2, "{html}");
        let mut decoded: Vec<String> = routes
            .iter()
            .map(|route| {
                let route = decode_uri_component(route)
                    .unwrap_or_else(|| panic!("`{route}` does not decode: {html}"));
                route.strip_prefix("doc=").unwrap().to_string()
            })
            .collect();
        decoded.sort();
        let mut expected: Vec<String> = ids
            .iter()
            .flat_map(|id| [id.to_string(), id.to_string()])
            .collect();
        expected.sort();
        assert_eq!(decoded, expected);
    }

    fn render_regions(body: &str, regions: &[RegionView]) -> String {
        render_markdown(
            body,
            &RenderContext {
                doc_path: "docs/specs/a.md",
                anchor_states: &HashMap::new(),
                doc_ids_by_path: &HashMap::new(),
                doc_ids: &HashSet::new(),
                regions,
                preset: None,
                authority: Authority::Advisory,
            },
        )
    }

    fn region(line: usize, state: &str) -> RegionView {
        RegionView {
            line,
            state: state.to_string(),
            message: None,
        }
    }

    /// The frame of the region in `state`, from its opening `<div>` to the
    /// `</div>` that closes it.
    fn frame<'h>(html: &'h str, state: &str) -> &'h str {
        let start = html
            .find(&format!("<div class=\"view view-{state}\""))
            .unwrap_or_else(|| panic!("no {state} frame: {html}"));
        let mut depth = 0;
        let mut at = start;
        loop {
            let open = html[at..].find("<div").map(|i| at + i);
            let close = html[at..].find("</div>").map(|i| at + i);
            match (open, close) {
                (Some(o), Some(c)) if o < c => {
                    depth += 1;
                    at = o + "<div".len();
                }
                (_, Some(c)) => {
                    depth -= 1;
                    at = c + "</div>".len();
                    if depth == 0 {
                        return &html[start..at];
                    }
                }
                _ => panic!("the {state} frame never closes: {html}"),
            }
        }
    }

    /// With no blank line between a `<div>` and the query, Markdown reads
    /// the `<div>`, the query, and the begin marker as one HTML block. If the
    /// frame opened where that block starts, the author's lines would show
    /// inside the frame, as if Ply had generated them.
    #[test]
    fn a_region_frame_opens_at_its_marker_inside_hand_written_html() {
        let body = format!(
            "<div class=\"inventory\">\n```ply-graph\nsymbols()\n```\n{BEGIN_MARKER}\n\n\
             | name |\n| --- |\n| `charge` |\n\n{END_MARKER}\n</div>\n\n\
             ```ply-graph\nfiles()\n```\n\n{BEGIN_MARKER}\n\n- `src/billing.rs`\n\n{END_MARKER}\n"
        );
        let html = render_regions(&body, &[region(2, "stale"), region(14, "current")]);

        let stale = frame(&html, "stale");
        assert!(stale.contains("<code>charge</code>"), "{html}");
        assert!(
            !stale.contains("inventory") && !stale.contains("symbols()"),
            "the author's lines belong before the frame: {html}"
        );
        let before = &html[..html.find(stale).unwrap()];
        assert!(
            before.contains("<p>&lt;div class=\"inventory\"&gt;"),
            "{html}"
        );
        assert!(frame(&html, "current").contains("src/billing.rs"), "{html}");
        assert!(!html.contains("ply:generated"), "{html}");
        assert_eq!(
            html.matches("<p>").count(),
            html.matches("</p>").count(),
            "{html}"
        );
    }

    /// A `<pre>` block runs to its closing tag, blank lines and all, so a
    /// region inside one shares a single HTML block with both its markers.
    /// The frame must still close at the end marker, or the rest of the doc
    /// lands inside it and the next region gets no frame of its own.
    #[test]
    fn a_region_frame_closes_at_its_marker_inside_hand_written_html() {
        let body = format!(
            "<pre>\n```ply-graph\nsymbols()\n```\n{BEGIN_MARKER}\n\ncharge\n\n{END_MARKER}\n</pre>\n\n\
             ```ply-graph\nfiles()\n```\n\n{BEGIN_MARKER}\n\nbilling\n\n{END_MARKER}\n\nAfter.\n"
        );
        let html = render_regions(&body, &[region(2, "stale"), region(12, "current")]);

        let stale = frame(&html, "stale");
        assert!(stale.contains("charge"), "{html}");
        assert!(
            !stale.contains("&lt;pre&gt;") && !stale.contains("&lt;/pre&gt;"),
            "the author's lines belong outside the frame: {html}"
        );
        let current = frame(&html, "current");
        assert!(
            current.contains("billing") && !current.contains("After."),
            "{html}"
        );
        assert!(!html.contains("ply:generated"), "{html}");
        assert_eq!(
            html.matches("<p>").count(),
            html.matches("</p>").count(),
            "{html}"
        );
    }

    #[test]
    fn anchors_are_marked_with_their_state_and_doc_links_become_routes() {
        let html = render(
            "[[sym:charge]] per [[adr/001]] and [[adr/999]]. See [ADR](../adrs/001.md) and `[[sym:charge]]`.\n\n```\n[[sym:charge]]\n```\n",
        );
        assert!(
            html.contains("<span class=\"anchor anchor-warning\" data-anchor=\"sym:charge\">sym:charge</span>"),
            "{html}"
        );
        assert!(html.contains("href=\"#doc=adr/001\""), "{html}");
        assert!(html.contains("anchor-missing"), "{html}");
        assert_eq!(
            html.matches("data-anchor=").count(),
            1,
            "code is not an anchor: {html}"
        );
    }

    /// The page marks an anchor exactly where `ply check` reads one, so what
    /// a reader sees as checked is what is checked. Each doc mixes anchors
    /// with text that Markdown shows as written.
    #[test]
    fn the_page_marks_exactly_the_anchors_that_ply_check_reads() {
        let docs = [
            "[[sym:charge]] and `[[sym:code]]` and [[adr/001]].\n",
            "Code:\n\n    [[sym:indented]]\n\nafter [[sym:a]]\n",
            "A span `across\n[[sym:in_span]] lines` and [[sym:b]]\n",
            "> ```\n> [[sym:quoted_fence]]\n> ```\n\n> quoted [[sym:c]]\n",
            "<div>\n[[sym:html_block]]\n</div>\n\n<b>[[sym:inline_html]]</b> [[sym:d]]\n",
            "[label]([[sym:destination]]) [see [[sym:e]]](https://example.com)\n",
            "\\[[sym:escaped]] \\\\[[sym:f]] [[32, 2]] [[sym:g(a, b)]]\n",
            "[[sym:Foo::__init__]] then *[[sym:h]]* and [[sym:i]][[sym:j]]\n",
            "| x | y |\n|---|---|\n| [[sym:k]] | `[[sym:cell_code]]` |\n",
            "- [ ] [[sym:l]]\n- [[sym:m]] ~~[[sym:n]]~~\n",
            "[[1, 2], [3, 4] by [[sym:o]] and [[file:src/x.rs]](src/x.rs)\n",
            "<https://example.com/[[sym:autolink]]> [[sym:p]] [x][ref]\n\n[ref]: [[sym:ref_def]]\n",
        ];
        for body in docs {
            let doc =
                ply_core::parser::parse_document_str(Path::new("docs/x.md"), body).expect("parses");
            let want: Vec<String> = doc.anchors.iter().map(|a| a.raw.clone()).collect();
            let html = render(body);
            let marked: Vec<String> = html
                .split("class=\"anchor ")
                .skip(1)
                .map(|rest| {
                    let label = &rest[rest.find('>').expect("tag ends") + 1..];
                    label[..label.find('<').expect("label ends")].to_string()
                })
                .collect();
            assert_eq!(marked, want, "{body:?}\n{html}");
        }

        // Text around an anchor stays, and a tag inside one is part of it.
        let clean = |label: &str| {
            format!("<span class=\"anchor anchor-clean\" data-anchor=\"sym:{label}\">sym:{label}</span>")
        };
        assert_eq!(
            render("x [[sym:Foo::__init__]] *[[sym:h]]* y[[sym:i]][[sym:j]]z\n"),
            format!(
                "<p>x {} <em>{}</em> y{}{}z</p>\n",
                clean("Foo::__init__"),
                clean("h"),
                clean("i"),
                clean("j")
            )
        );
    }

    /// pulldown-cmark ends a text event at every `[` and `]`, so on real docs
    /// an anchor never starts or ends inside a text event. The cut still has
    /// to be right for any event stream, so this feeds one text event that
    /// holds text and two anchors.
    #[test]
    fn one_text_event_is_cut_at_each_anchor() {
        let body = "ab [[sym:i]][[sym:j]] cd";
        let mut anchors = Anchors {
            body,
            spans: anchor_spans(body, None, Authority::Advisory),
            next: 0,
            shown: false,
        };
        let states = HashMap::new();
        let none = HashMap::new();
        let ids = HashSet::new();
        let cx = RenderContext {
            doc_path: "docs/a.md",
            anchor_states: &states,
            doc_ids_by_path: &none,
            doc_ids: &ids,
            regions: &[],
            preset: None,
            authority: Authority::Advisory,
        };
        let mut out = Vec::new();
        let taken = anchors.take(
            &Event::Text(CowStr::Borrowed(body)),
            &(0..body.len()),
            &mut out,
            &cx,
        );
        assert!(taken);
        let shown: Vec<String> = out
            .iter()
            .map(|e| match e {
                Event::Text(t) => format!("text {:?}", t.as_ref()),
                Event::InlineHtml(h) => format!("anchor {}", h.contains("sym:i")),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "text \"ab \"",
                "anchor true",
                "anchor false",
                "text \" cd\""
            ]
        );
    }
}
