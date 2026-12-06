use std::ops::Range;

use gpui::{
    div, prelude::*, px, rgb, AnyElement, Div, ElementId, FontStyle, FontWeight, HighlightStyle,
    InteractiveText, SharedString, StrikethroughStyle, StyledText, TextStyle, UnderlineStyle, Window,
};
use review_buddy_core::{
    highlight::{
        language::{LanguageRegistry, LanguageSpec},
        lexer::{LexState, Lexer, TokenKind},
    },
    review::markdown::{MarkdownBlock, MarkdownParser},
};

use super::super::{
    controls::Palette,
    i18n::t,
    selectable_text::{Document, Link},
    settings::font::CodeTypography,
};

pub(crate) fn render(
    text: &str,
    palette: Palette,
    code: &CodeTypography,
    window: &Window,
) -> AnyElement {
    render_with_anchor(text, palette, code, window, &[])
}

pub(super) fn render_with_anchor(
    text: &str,
    palette: Palette,
    code: &CodeTypography,
    window: &Window,
    original: &[String],
) -> AnyElement {
    let style = TextStyle { color: palette.text.into(), ..window.text_style() };
    blocks(&MarkdownParser::parse(text), &style, palette, code, original, &mut None, "")
        .into_any_element()
}

pub(crate) fn render_selectable(
    text: &str,
    palette: Palette,
    code: &CodeTypography,
    window: &Window,
    id: impl Into<SharedString>,
) -> AnyElement {
    let mut document = Document::default();
    let body = append_selectable(text, palette, code, window, &mut document);
    document.finish(id, body)
}

pub(in super::super) fn append_selectable(
    text: &str,
    palette: Palette,
    code: &CodeTypography,
    window: &Window,
    document: &mut Document,
) -> Div {
    let style = TextStyle { color: palette.text.into(), ..window.text_style() };
    blocks(&MarkdownParser::parse(text), &style, palette, code, &[], &mut Some(document), "\n\n")
}

fn blocks(
    content: &[MarkdownBlock],
    style: &TextStyle,
    p: Palette,
    code: &CodeTypography,
    original: &[String],
    document: &mut Option<&mut Document>,
    first_separator: &str,
) -> Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .children(content.iter().enumerate().map(|(i, block)| {
            let separator = if i == 0 { first_separator } else { "\n\n" };
            div().id(ElementId::named_usize("markdown-block", i)).min_w_0().child(match block {
                MarkdownBlock::Paragraph(text) => {
                    inline("paragraph", text, style, p, code, document, separator)
                }
                MarkdownBlock::Heading { level, text } => div()
                    .text_size(px(if *level == 1 { 18. } else { 15. }))
                    .child(inline(
                        "heading",
                        text,
                        &TextStyle { font_weight: FontWeight::SEMIBOLD, ..style.clone() },
                        p,
                        code,
                        document,
                        separator,
                    ))
                    .into_any_element(),
                MarkdownBlock::Code { language, text } => {
                    code_block(text, language.as_deref(), p, code, document, separator)
                }
                MarkdownBlock::Suggestion(text) => {
                    suggestion(original, text, p, code, document, separator)
                }
                MarkdownBlock::Quote(inner) => div()
                    .border_l_2()
                    .border_color(p.border)
                    .pl_2()
                    .child(blocks(inner, style, p, code, original, document, separator))
                    .into_any_element(),
                MarkdownBlock::List(list) => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(list.items.iter().enumerate().map(|(i, item)| {
                        let label = match item.checked {
                            Some(true) => "☑".into(),
                            Some(false) => "☐".into(),
                            None if list.ordered => {
                                format!("{}.", list.start.saturating_add(i as u64))
                            }
                            None => "•".into(),
                        };
                        div()
                            .id(("markdown-list-item", i))
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div().flex_none().min_w(px(18.)).text_color(p.muted).child({
                                    let label: SharedString = label.into();
                                    let styled = StyledText::new(label.clone());
                                    text_part(
                                        document,
                                        if i == 0 { separator } else { "\n" },
                                        label,
                                        styled,
                                        vec![],
                                        p,
                                    )
                                }),
                            )
                            .child(div().flex_1().min_w_0().child(blocks(
                                &item.blocks,
                                style,
                                p,
                                code,
                                original,
                                document,
                                " ",
                            )))
                    }))
                    .into_any_element(),
                MarkdownBlock::Table(table) => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(std::iter::once(&table.header).chain(&table.rows).enumerate().map(
                        |(i, row)| {
                            div()
                                .id(("markdown-table-row", i))
                                .border_b_1()
                                .border_color(p.border)
                                .child(inline(
                                    "table-row",
                                    &row.join(" | "),
                                    style,
                                    p,
                                    code,
                                    document,
                                    if i == 0 { separator } else { "\n" },
                                ))
                        },
                    ))
                    .into_any_element(),
                MarkdownBlock::Rule => div().border_b_1().border_color(p.border).into_any_element(),
            })
        }))
}

fn suggestion(
    original: &[String],
    replacement: &str,
    p: Palette,
    code: &CodeTypography,
    document: &mut Option<&mut Document>,
    separator: &str,
) -> AnyElement {
    let dark = p.bg.r < 0.5;
    let remove_bg = rgb(if dark { 0x392529 } else { 0xffebe9 });
    let add_bg = rgb(if dark { 0x223329 } else { 0xe6ffec });
    let mut first = true;
    let mut row = |line: &str, added: bool| {
        let (key, marker, bg, marker_color) = if added {
            ("suggestion-added", "+", add_bg, addition_color(p))
        } else {
            ("suggestion-removed", "−", remove_bg, p.danger)
        };
        let line: SharedString = line.to_owned().into();
        let line = text_part(
            document,
            if std::mem::take(&mut first) { separator } else { "\n" },
            line.clone(),
            StyledText::new(line),
            vec![],
            p,
        );
        div()
            .debug_selector(|| key.into())
            .min_w_0()
            .flex()
            .items_start()
            .bg(bg)
            .px(px(8.))
            .font(code.font.clone())
            .text_size(code.size)
            .line_height(code.row_height)
            .child(div().flex_none().w(px(18.)).text_color(marker_color).child(marker))
            .child(div().flex_1().min_w_0().text_color(p.text).child(line))
    };
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(p.border)
        .overflow_hidden()
        .child(
            div()
                .px(px(8.))
                .py_1()
                .bg(p.panel)
                .font_weight(FontWeight::SEMIBOLD)
                .child(t("Suggested change", "Предложенная правка")),
        )
        .when(original.is_empty(), |view| {
            let label = if replacement.is_empty() {
                t(
                    "Delete original lines · original lines unavailable",
                    "Удаление строк · исходные строки недоступны",
                )
            } else {
                t("Original lines unavailable", "Исходные строки недоступны")
            };
            view.child(div().px(px(8.)).text_color(p.muted).child(label))
        })
        .children(original.iter().map(|line| row(line, false)))
        .when(!replacement.is_empty(), |view| {
            view.children(replacement.split('\n').map(|line| row(line, true)))
        })
        .into_any_element()
}

fn addition_color(p: Palette) -> gpui::Rgba {
    rgb(if p.bg.r < 0.5 { 0x7ee787 } else { 0x116329 })
}

fn code_block(
    text: &str,
    language: Option<&str>,
    p: Palette,
    code: &CodeTypography,
    document: &mut Option<&mut Document>,
    separator: &str,
) -> AnyElement {
    let spec = language.map(fence_language);
    let mut state = LexState::default();
    let mut styles = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        if matches!(language, Some("diff" | "patch")) {
            let color = match line.as_bytes().first() {
                Some(b'+') => Some(addition_color(p)),
                Some(b'-') => Some(p.danger),
                Some(b'@') => Some(p.accent),
                _ => None,
            };
            if let Some(color) = color {
                styles.push((start..start + line.len(), highlight(color)));
            }
        } else if let Some(spec) = spec {
            for token in Lexer::new(spec).tokenize(line, &mut state) {
                let range = token.range();
                if range.end <= line.len()
                    && line.is_char_boundary(range.start)
                    && line.is_char_boundary(range.end)
                {
                    styles.push((
                        start + range.start..start + range.end,
                        highlight(syntax_color(token.kind, p)),
                    ));
                }
            }
        }
        start += line.len() + 1;
    }
    let text: SharedString = text.to_owned().into();
    let styled = StyledText::new(text.clone()).with_highlights(styles);
    div()
        .min_w_0()
        .bg(p.bg)
        .border_1()
        .border_color(p.border)
        .rounded_md()
        .p_2()
        .font(code.font.clone())
        .text_size(code.size)
        .line_height(code.row_height)
        .child(text_part(document, separator, text, styled, vec![], p))
        .into_any_element()
}

fn fence_language(name: &str) -> &'static LanguageSpec {
    let name = name.to_ascii_lowercase();
    let extension = match name.as_str() {
        "c++" => "cpp",
        "c#" | "csharp" => "cs",
        "javascript" => "js",
        "kotlin" => "kt",
        "python" => "py",
        "ruby" => "rb",
        "rust" => "rs",
        "shell" => "sh",
        "typescript" => "ts",
        other => other,
    };
    LanguageRegistry::language_for_path(&format!("x.{extension}"))
}

fn highlight(color: gpui::Rgba) -> HighlightStyle {
    HighlightStyle { color: Some(color.into()), ..Default::default() }
}

fn syntax_color(kind: TokenKind, p: Palette) -> gpui::Rgba {
    let dark = p.bg.r < 0.5;
    rgb(match kind {
        TokenKind::Plain => return p.text,
        TokenKind::Comment => return p.muted,
        TokenKind::Keyword => {
            if dark {
                0xff7b72
            } else {
                0xcf222e
            }
        }
        TokenKind::String | TokenKind::Tag => {
            if dark {
                0xa5d6ff
            } else {
                0x0a3069
            }
        }
        TokenKind::Function => {
            if dark {
                0xd2a8ff
            } else {
                0x8250df
            }
        }
        _ => {
            if dark {
                0x79c0ff
            } else {
                0x0550ae
            }
        }
    })
}

fn inline(
    id: &'static str,
    text: &str,
    base: &TextStyle,
    p: Palette,
    code: &CodeTypography,
    document: &mut Option<&mut Document>,
    separator: &str,
) -> AnyElement {
    let Inline { text, spans } = Inline::parse(text);
    let mut links = Vec::new();
    let runs = spans
        .into_iter()
        .map(|span| {
            let mut style = base.clone();
            if span.style.bold {
                style.font_weight = FontWeight::BOLD;
            }
            if span.style.italic {
                style.font_style = FontStyle::Italic;
            }
            if span.style.strike {
                style.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
            }
            if let Some(url) = span.url {
                style.color = p.accent.into();
                style.underline =
                    Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false });
                links.push((span.range.clone(), url));
            }
            if span.style.code {
                style.background_color = Some(p.hover.into());
            }
            let mut run = style.to_run(span.range.len());
            if span.style.code {
                run.font = code.font.clone();
            }
            run
        })
        .collect();
    let text: SharedString = text.into();
    let view = StyledText::new(text.clone()).with_runs(runs);
    if document.is_some() || links.is_empty() {
        return text_part(document, separator, text, view, links, p);
    }
    let (ranges, urls): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    InteractiveText::new(id, view)
        .on_click(ranges, move |i, _, cx| cx.open_url(&urls[i]))
        .into_any_element()
}

fn text_part(
    document: &mut Option<&mut Document>,
    separator: &str,
    text: SharedString,
    styled: StyledText,
    links: Vec<Link>,
    p: Palette,
) -> AnyElement {
    if let Some(document) = document.as_mut() {
        document.part(separator, text, styled, links, p)
    } else {
        styled.into_any_element()
    }
}

// Never pass Markdown destinations to the OS without an explicit HTTP(S) scheme and authority.
fn safe_url(url: &str) -> bool {
    let authority = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|rest| rest.split(['/', '?', '#']).next());
    authority.is_some_and(|value| !value.is_empty() && !value.contains('@'))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\')
}

fn explicit_link(rest: &str) -> Option<(&str, &str, usize)> {
    let label_start = rest.strip_prefix('[')?;
    let close = label_start.find(['[', ']', '\n'])?;
    let label = &label_start[..close];
    let destination = label_start[close..].strip_prefix("](")?;
    let mut depth = 0;
    for (index, ch) in destination.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => {
                return Some((label, &destination[..index], label.len() + index + 4))
            }
            ')' => depth -= 1,
            ch if ch.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}

fn bare_link(rest: &str) -> Option<(&str, &str, usize)> {
    if !rest.starts_with("http://") && !rest.starts_with("https://") {
        return None;
    }
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, ')' | '>' | '<' | '`'))
        .unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches(['.', ',', ';', ':']);
    Some((url, url, url.len()))
}

#[derive(Clone, Copy, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
}

struct Span {
    range: Range<usize>,
    style: InlineStyle,
    url: Option<String>,
}

#[derive(Default)]
struct Inline {
    text: String,
    spans: Vec<Span>,
}

impl Inline {
    fn parse(text: &str) -> Self {
        let mut parsed = Self::default();
        parsed.scan(text, InlineStyle::default(), 0);
        parsed
    }

    fn push(&mut self, text: &str, style: InlineStyle, url: Option<&str>) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.spans.push(Span { range: start..self.text.len(), style, url: url.map(str::to_owned) });
    }

    fn scan(&mut self, text: &str, style: InlineStyle, depth: usize) {
        let mut i = 0;
        let mut start = 0;
        while i < text.len() {
            let rest = &text[i..];
            if rest.starts_with('`') {
                let ticks = rest.bytes().take_while(|b| *b == b'`').count();
                if let Some(end) = code_end(&rest[ticks..], ticks) {
                    self.push(&text[start..i], style, None);
                    self.push(
                        rest[ticks..ticks + end].trim(),
                        InlineStyle { code: true, ..style },
                        None,
                    );
                    i += ticks + end + ticks;
                    start = i;
                } else {
                    i += ticks;
                }
                continue;
            }
            let previous = text[..i].chars().next_back();
            let candidate = explicit_link(rest).or_else(|| {
                if previous.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '<'))
                {
                    bare_link(rest)
                } else {
                    None
                }
            });
            if let Some((label, url, len)) = candidate {
                if safe_url(url) {
                    self.push(&text[start..i], style, None);
                    self.push(if label.is_empty() { url } else { label }, style, Some(url));
                    start = i + len;
                }
                i += len;
                continue;
            }
            if depth < 8 {
                let in_word = previous.is_some_and(char::is_alphanumeric);
                if let Some((marker, inner, nested)) = emphasis(rest, in_word, style) {
                    self.push(&text[start..i], style, None);
                    self.scan(inner, nested, depth + 1);
                    i += marker.len() * 2 + inner.len();
                    start = i;
                    continue;
                }
            }
            i += rest.chars().next().unwrap().len_utf8();
        }
        self.push(&text[start..], style, None);
    }
}

fn code_end(mut text: &str, count: usize) -> Option<usize> {
    let mut offset = 0;
    while let Some(next) = text.find('`') {
        let ticks = text[next..].bytes().take_while(|b| *b == b'`').count();
        if ticks == count {
            return Some(offset + next);
        }
        offset += next + ticks;
        text = &text[next + ticks..];
    }
    None
}

fn emphasis(
    text: &str,
    in_word: bool,
    style: InlineStyle,
) -> Option<(&'static str, &str, InlineStyle)> {
    let marker =
        ["***", "___", "**", "__", "~~", "*", "_"].into_iter().find(|m| text.starts_with(m))?;
    let delimiter = marker.chars().next()?;
    if delimiter == '_' && in_word {
        return None;
    }
    let rest = &text[marker.len()..];
    if rest.starts_with(char::is_whitespace) {
        return None;
    }
    let end = rest.match_indices(marker).find_map(|(end, _)| {
        let before = rest[..end].chars().next_back()?;
        let after = rest[end + marker.len()..].chars().next();
        if before.is_whitespace()
            || (marker.len() == 1 && (before == delimiter || after == Some(delimiter)))
            || (delimiter == '_' && after.is_some_and(char::is_alphanumeric))
        {
            return None;
        }
        Some(end)
    })?;
    let nested = InlineStyle {
        bold: style.bold || (delimiter != '~' && marker.len() >= 2),
        italic: style.italic || (delimiter != '~' && marker.len() != 2),
        strike: style.strike || delimiter == '~',
        ..style
    };
    Some((marker, &rest[..end], nested))
}

#[test]
fn links_keep_unicode_ranges_and_do_not_activate_other_schemes() {
    let parsed = Inline::parse("α [説明](https://github.com/x(a)) [no](file:///tmp/x) [no](javascript:alert(1)) `https://plain.test` https://ok.test.");
    let body = parsed.text;
    let links: Vec<_> = parsed.spans.into_iter().filter_map(|s| Some((s.range, s.url?))).collect();
    assert_eq!(links.len(), 2);
    assert_eq!(&body[links[0].0.clone()], "説明");
    assert_eq!(&links[0].1, "https://github.com/x(a)");
    assert!(body.contains("[no](file:///tmp/x)"));
    assert!(body.contains("[no](javascript:alert(1))"));
    assert_eq!(&body[links[1].0.clone()], "https://ok.test");
}

#[test]
fn inline_formats_text_without_rewriting_source() {
    let source = "**жирный** *курсив* ~~старое~~ ``a_`б`` ***оба*** обычный_текст";
    let parsed = Inline::parse(source);
    assert_eq!(parsed.text, "жирный курсив старое a_`б оба обычный_текст");
    let spans: Vec<_> = parsed
        .spans
        .iter()
        .filter(|s| s.style.bold || s.style.italic || s.style.strike || s.style.code)
        .collect();
    assert!(spans[0].style.bold && !spans[0].style.italic);
    assert!(spans[1].style.italic && !spans[1].style.bold);
    assert!(spans[2].style.strike);
    assert!(spans[3].style.code);
    assert!(spans[4].style.italic && spans[4].style.bold);
    assert!(parsed.spans.iter().all(|span| parsed.text.get(span.range.clone()).is_some()));
}

#[test]
fn language_names_use_the_shared_syntax_lexer() {
    assert_eq!(fence_language("rust").name, "Rust");
    let tokens =
        Lexer::new(fence_language("python")).tokenize("def run():", &mut LexState::default());
    assert_eq!(tokens[0].kind, TokenKind::Keyword);
}

#[cfg(all(test, feature = "gpui-test-support"))]
#[gpui::test]
fn markdown_links_only_open_valid_destinations(cx: &mut gpui::TestAppContext) {
    struct Fixture;
    impl gpui::Render for Fixture {
        fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let p = Palette::for_window(window);
            let code = CodeTypography::from_settings(&Default::default(), window);
            let style = window.text_style();
            div().flex().flex_col().gap_2().p_2().children(
                [
                    ("unsafe-markdown-link", "[local](file:///tmp/priv)"),
                    ("literal-markdown-link", "`https://example.test/no`"),
                    ("safe-markdown-link", "[documentation](https://example.test/docs)"),
                ]
                .map(|(id, text)| {
                    div()
                        .id(id)
                        .debug_selector(|| id.into())
                        .child(inline(id, text, &style, p, &code, &mut None, ""))
                }),
            )
        }
    }

    let platform = cx.clone();
    let (_, cx) = cx.add_window_view(|_, _| Fixture);
    cx.update(|window, app| window.draw(app).clear());
    for (id, expected) in [
        ("unsafe-markdown-link", None),
        ("literal-markdown-link", None),
        ("safe-markdown-link", Some("https://example.test/docs")),
    ] {
        let bounds = cx.debug_bounds(id).unwrap();
        let pos = gpui::point(bounds.left() + px(4.), bounds.center().y);
        cx.simulate_mouse_move(pos, None, gpui::Modifiers::none());
        cx.simulate_click(pos, gpui::Modifiers::none());
        assert_eq!(platform.opened_url().as_deref(), expected, "link row {id}");
    }
}
