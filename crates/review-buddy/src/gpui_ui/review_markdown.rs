use std::ops::Range;

use gpui::{
    div, prelude::*, px, rgb, AnyElement, ElementId, FontWeight, HighlightStyle, InteractiveText,
    StyledText, UnderlineStyle, Window,
};
use review_buddy_core::{
    highlight::{
        language::{LanguageRegistry, LanguageSpec},
        lexer::{LexState, Lexer, TokenKind},
    },
    review::markdown::{MarkdownBlock, MarkdownParser},
};

use super::super::{controls::Palette, settings::font::CodeTypography};

pub(crate) fn render(
    text: &str,
    palette: Palette,
    code: &CodeTypography,
    _window: &Window,
) -> AnyElement {
    blocks(&MarkdownParser::parse(text), palette, code)
}

fn blocks(content: &[MarkdownBlock], p: Palette, code: &CodeTypography) -> AnyElement {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .children(content.iter().enumerate().map(|(i, block)| {
            div().id(ElementId::named_usize("markdown-block", i)).min_w_0().child(match block {
                MarkdownBlock::Paragraph(text) => inline("paragraph", text, p),
                MarkdownBlock::Heading { level, text } => div()
                    .text_size(px(if *level == 1 { 18. } else { 15. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(inline("heading", text, p))
                    .into_any_element(),
                MarkdownBlock::Code { language, text } => {
                    code_block(text, language.as_deref(), p, code)
                }
                MarkdownBlock::Suggestion(text) => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(p.muted).child("Suggested replacement"))
                    .child(code_block(text, None, p, code))
                    .into_any_element(),
                MarkdownBlock::Quote(inner) => div()
                    .border_l_2()
                    .border_color(p.border)
                    .pl_2()
                    .child(blocks(inner, p, code))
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
                            .child(div().text_color(p.muted).child(label))
                            .child(blocks(&item.blocks, p, code))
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
                                .child(inline("table-row", &row.join(" | "), p))
                        },
                    ))
                    .into_any_element(),
                MarkdownBlock::Rule => div().border_b_1().border_color(p.border).into_any_element(),
            })
        }))
        .into_any_element()
}

fn code_block(text: &str, language: Option<&str>, p: Palette, code: &CodeTypography) -> AnyElement {
    let spec = language.map(fence_language);
    let mut state = LexState::default();
    let mut styles = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        if matches!(language, Some("diff" | "patch")) {
            let color = match line.as_bytes().first() {
                Some(b'+') => Some(if p.bg.r < 0.5 { rgb(0x7ee787) } else { rgb(0x116329) }),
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
        .child(StyledText::new(text.to_owned()).with_highlights(styles))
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

fn inline(id: &'static str, text: &str, p: Palette) -> AnyElement {
    let (rendered, links) = inline_links(text);
    let base = StyledText::new(rendered);
    if links.is_empty() {
        return base.into_any_element();
    }
    let ranges: Vec<_> = links.iter().map(|(range, _)| range.clone()).collect();
    let style = HighlightStyle {
        underline: Some(UnderlineStyle {
            color: Some(p.accent.into()),
            thickness: px(1.),
            wavy: false,
        }),
        ..highlight(p.accent)
    };
    InteractiveText::new(
        id,
        base.with_highlights(ranges.iter().cloned().map(|range| (range, style))),
    )
    .on_click(ranges, move |i, _, cx| cx.open_url(&links[i].1))
    .into_any_element()
}

fn safe_url(url: &str) -> bool {
    let host = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    host.is_some_and(|host| !host.is_empty() && !host.starts_with(['/', '?', '#', '\\']))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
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

// shortcut: keep inline emphasis and unsupported markup as text until richer Markdown is needed.
fn inline_links(text: &str) -> (String, Vec<(Range<usize>, String)>) {
    let mut rest = text;
    let mut rendered = String::new();
    let mut links = Vec::new();
    while !rest.is_empty() {
        if rest.starts_with('`') {
            let ticks = rest.bytes().take_while(|b| *b == b'`').count();
            if let Some(end) = rest[ticks..].find(&rest[..ticks]) {
                rendered.push_str(&rest[ticks..ticks + end]);
                rest = &rest[ticks + end + ticks..];
                continue;
            }
        }
        let explicit = explicit_link(rest);
        let candidate = explicit.or_else(|| {
            if !rest.starts_with("http://") && !rest.starts_with("https://") {
                return None;
            }
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | '>' | '<' | '`'))
                .unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ';', ':']);
            Some((url, url, url.len()))
        });
        if let Some((label, url, advance)) = candidate {
            if safe_url(url) {
                let start = rendered.len();
                rendered.push_str(if label.is_empty() { url } else { label });
                links.push((start..rendered.len(), url.to_owned()));
            } else {
                rendered.push_str(&rest[..advance]);
            }
            rest = &rest[advance..];
        } else if let Some(c) = rest.chars().next() {
            rendered.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    (rendered, links)
}

#[test]
fn links_keep_unicode_ranges_and_do_not_activate_other_schemes() {
    let (body, links) = inline_links("α [説明](https://github.com/x(a)) [no](file:///tmp/x) `https://plain.test` https://ok.test.");
    assert_eq!(links.len(), 2);
    assert_eq!(&body[links[0].0.clone()], "説明");
    assert_eq!(&links[0].1, "https://github.com/x(a)");
    assert!(body.contains("[no](file:///tmp/x)"));
    assert_eq!(&body[links[1].0.clone()], "https://ok.test");
}

#[test]
fn language_names_use_the_shared_syntax_lexer() {
    assert_eq!(fence_language("rust").name, "Rust");
    let tokens =
        Lexer::new(fence_language("python")).tokenize("def run():", &mut LexState::default());
    assert_eq!(tokens[0].kind, TokenKind::Keyword);
}
