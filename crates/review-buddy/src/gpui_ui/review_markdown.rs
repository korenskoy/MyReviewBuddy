use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    div, prelude::*, px, rgb, AnyElement, Div, ElementId, FontStyle, FontWeight, HighlightStyle,
    InteractiveText, SharedString, StrikethroughStyle, StyledText, TextAlign, TextStyle,
    UnderlineStyle, Window,
};
use review_buddy_core::{
    github::client::GitHubAPI,
    highlight::{
        language::{LanguageRegistry, LanguageSpec},
        lexer::{LexState, Lexer, TokenKind},
    },
    models::ReviewRevision,
    review::markdown::{
        decode_html_entities, inline_html, inline_images, InlineHtml, MarkdownBlock, MarkdownParser,
        MarkdownTable, TableAlignment,
    },
    PRDetail, PRRef,
};

use super::super::{
    controls::Palette,
    i18n::t,
    markdown_layout,
    markdown_media::MarkdownMedia,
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
    Renderer {
        palette,
        code,
        original,
        document: None,
        description: None,
        disclosures: None,
    }
    .render(text, window, "")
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
    Renderer {
        palette,
        code,
        original: &[],
        document: Some(document),
        description: None,
        disclosures: None,
    }
    .render(text, window, "\n\n")
}

type Disclosures = Rc<RefCell<HashMap<Vec<usize>, bool>>>;

struct ConversationBody {
    text: String,
    blocks: Vec<MarkdownBlock>,
    disclosures: Disclosures,
}

pub(crate) struct Description {
    pr: PRRef,
    revision: ReviewRevision,
    head_repo: Option<String>,
    github: Arc<dyn GitHubAPI>,
    body: String,
    blocks: OnceCell<Vec<MarkdownBlock>>,
    pub(in crate::gpui_ui) media: MarkdownMedia,
    issue_base: Option<String>,
    disclosures: Disclosures,
    conversation: RefCell<HashMap<String, ConversationBody>>,
}

impl Description {
    pub(crate) fn update(slot: &mut Option<Self>, detail: &PRDetail, github: &Arc<dyn GitHubAPI>) {
        if let Some(current) = slot.as_mut().filter(|current| {
            current.pr == detail.pr_ref
                && current.revision.base_oid == detail.base_oid
                && current.revision.head_oid == detail.head_oid
                && current.head_repo == detail.head_repo_name_with_owner
                && Arc::ptr_eq(&current.github, github)
        }) {
            if current.body != detail.body {
                current.body.clone_from(&detail.body);
                current.blocks.take();
                current.disclosures.borrow_mut().clear();
            }
            return;
        }
        let pr = &detail.pr_ref;
        let github = github.clone();
        let issue_base = (!pr.owner.is_empty()
            && pr
                .owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !matches!(pr.repo.as_str(), "" | "." | "..")
            && pr
                .repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
        .then(|| format!("https://github.com/{}/{}/issues", pr.owner, pr.repo));
        *slot = Some(Self {
            pr: pr.clone(),
            revision: detail.revision(),
            head_repo: detail.head_repo_name_with_owner.clone(),
            media: MarkdownMedia::new(detail, github.clone()),
            github,
            body: detail.body.clone(),
            blocks: OnceCell::new(),
            issue_base,
            disclosures: Default::default(),
            conversation: Default::default(),
        });
    }

    fn parsed_blocks(&self) -> &[MarkdownBlock] {
        self.blocks.get_or_init(|| MarkdownParser::parse(&self.body))
    }

    pub(crate) fn render(
        &self,
        palette: Palette,
        code: &CodeTypography,
        window: &Window,
        id: impl Into<SharedString>,
    ) -> AnyElement {
        self.render_document(self.parsed_blocks(), &self.disclosures, palette, code, window, id)
    }

    pub(crate) fn render_conversation(
        &self,
        id: &str,
        text: &str,
        palette: Palette,
        code: &CodeTypography,
        window: &Window,
    ) -> AnyElement {
        let mut cache = self.conversation.borrow_mut();
        let body = cache.entry(id.to_owned()).or_insert_with(|| ConversationBody {
            text: text.into(),
            blocks: MarkdownParser::parse(text),
            disclosures: Default::default(),
        });
        if body.text != text {
            body.text = text.into();
            body.blocks = MarkdownParser::parse(text);
            body.disclosures.borrow_mut().clear();
        }
        self.render_document(
            &body.blocks,
            &body.disclosures,
            palette,
            code,
            window,
            format!("conversation-markdown-{id}"),
        )
    }

    fn render_document(
        &self,
        blocks: &[MarkdownBlock],
        disclosures: &Disclosures,
        palette: Palette,
        code: &CodeTypography,
        window: &Window,
        id: impl Into<SharedString>,
    ) -> AnyElement {
        let mut document = Document::default();
        let body = Renderer {
            palette,
            code,
            original: &[],
            document: Some(&mut document),
            description: Some(self),
            disclosures: Some(disclosures),
        }
        .render_blocks(blocks, window, "");
        document.finish(id, body)
    }
}

struct Renderer<'a> {
    palette: Palette,
    code: &'a CodeTypography,
    original: &'a [String],
    document: Option<&'a mut Document>,
    description: Option<&'a Description>,
    disclosures: Option<&'a Disclosures>,
}

impl Renderer<'_> {
    fn render(&mut self, text: &str, window: &Window, separator: &str) -> Div {
        self.render_blocks(&MarkdownParser::parse(text), window, separator)
    }

    fn render_blocks(&mut self, blocks: &[MarkdownBlock], window: &Window, separator: &str) -> Div {
        let style = TextStyle {
            color: self.palette.text.into(),
            ..window.text_style()
        };
        self.blocks(blocks, &style, separator, &mut Vec::new())
    }

    fn blocks(
        &mut self,
        content: &[MarkdownBlock],
        style: &TextStyle,
        first_separator: &str,
        path: &mut Vec<usize>,
    ) -> Div {
        let p = self.palette;
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(if self.description.is_some() { px(10.) } else { px(4.) })
            .children(content.iter().enumerate().map(|(i, block)| {
                let separator = if i == 0 { first_separator } else { "\n\n" };
                path.push(i);
                let body = match block {
                    MarkdownBlock::Paragraph(text) => self.inline(text, style, separator, None),
                    MarkdownBlock::Heading { level, text } => {
                        markdown_layout::heading(*level, style, |style| {
                            self.inline(text, style, separator, None)
                        })
                        .when(i != 0, |heading| heading.mt_2())
                        .into_any_element()
                    }
                    MarkdownBlock::Code { language, text } => code_block(
                        text,
                        language.as_deref(),
                        p,
                        self.code,
                        &mut self.document,
                        separator,
                    ),
                    MarkdownBlock::Suggestion(text) => div()
                        .py(px(2.))
                        .child(suggestion(
                            self.original,
                            text,
                            p,
                            self.code,
                            &mut self.document,
                            separator,
                        ))
                        .into_any_element(),
                    MarkdownBlock::Quote(inner) => {
                        self.quote(inner, style, separator, path).into_any_element()
                    }
                    MarkdownBlock::List(list) => div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(list.items.iter().enumerate().map(|(i, item)| {
                            path.push(i);
                            let body = self.blocks(
                                &item.blocks,
                                style,
                                if i == 0 { separator } else { "\n" },
                                path,
                            );
                            path.pop();
                            let id = ("markdown-list-item", i);
                            if let Some(checked) = item.checked {
                                markdown_layout::task_row(id, checked, body.into_any_element(), p)
                                    .debug_selector(|| format!("markdown-task-{path:?}-{i}"))
                            } else {
                                let marker = if list.ordered {
                                    format!("{}.", list.start.saturating_add(i as u64)).into()
                                } else {
                                    "•".into()
                                };
                                markdown_layout::list_row(id, marker, body.into_any_element(), p)
                            }
                        }))
                        .into_any_element(),
                    MarkdownBlock::Table(table) => self.table(table, style, separator, path),
                    MarkdownBlock::Details {
                        summary,
                        open,
                        blocks,
                    } => self.details(summary, *open, blocks, style, separator, path),
                    MarkdownBlock::Rule => {
                        div().border_b_1().border_color(p.border).into_any_element()
                    }
                };
                let node = div()
                    .id(ElementId::named_usize("markdown-block", i))
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .debug_selector(|| format!("markdown-block-{path:?}"))
                    .child(body);
                path.pop();
                node
            }))
    }

    fn quote(
        &mut self,
        blocks: &[MarkdownBlock],
        style: &TextStyle,
        separator: &str,
        path: &mut Vec<usize>,
    ) -> Div {
        let p = self.palette;
        let quote = div().flex().flex_col().min_w_0().border_l_2().pl_2();
        let Some((label, color, rest)) = alert(blocks, p) else {
            return quote
                .border_color(p.border)
                .child(self.blocks(blocks, style, separator, path));
        };
        quote
            .border_color(color)
            .gap_1()
            .child(
                div()
                    .text_color(color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .debug_selector(|| "markdown-alert".into())
                    .child(label),
            )
            .child(self.blocks(&rest, style, separator, path))
    }

    fn table(
        &mut self,
        table: &MarkdownTable,
        style: &TextStyle,
        separator: &str,
        path: &[usize],
    ) -> AnyElement {
        let header_style = TextStyle {
            font_weight: FontWeight::SEMIBOLD,
            ..style.clone()
        };
        let mut row = |r: usize, cells: &[String], style: &TextStyle| {
            cells
                .iter()
                .enumerate()
                .map(|(c, text)| {
                    let alignment = match table.alignments.get(c) {
                        Some(TableAlignment::Center) => TextAlign::Center,
                        Some(TableAlignment::Right) => TextAlign::Right,
                        _ => TextAlign::Left,
                    };
                    let separator = match (r, c) {
                        (0, 0) => separator,
                        (_, 0) => "\n",
                        _ => "\t",
                    };
                    let body = if text.trim_start().get(..8).is_some_and(|s| s.eq_ignore_ascii_case("<details")) {
                        let blocks = MarkdownParser::parse(text);
                        let mut cell_path = path.to_vec();
                        cell_path.extend([r, c]);
                        self.blocks(&blocks, style, separator, &mut cell_path).into_any_element()
                    } else {
                        self.inline(text, style, separator, Some(alignment))
                    };
                    div()
                        .min_w_0()
                        .debug_selector(|| format!("markdown-cell-{path:?}-{r}-{c}"))
                        .child(body)
                        .into_any_element()
                })
                .collect()
        };
        let header = row(0, &table.header, &header_style);
        let rows = table
            .rows
            .iter()
            .enumerate()
            .map(|(i, cells)| row(i + 1, cells, style))
            .collect();
        markdown_layout::table("markdown-table", header, rows, self.palette)
            .debug_selector(|| format!("markdown-table-{path:?}"))
            .into_any_element()
    }

    fn details(
        &mut self,
        summary: &str,
        default_open: bool,
        blocks: &[MarkdownBlock],
        style: &TextStyle,
        separator: &str,
        path: &mut Vec<usize>,
    ) -> AnyElement {
        let p = self.palette;
        let key = path.clone();
        let disclosures = self.disclosures.cloned();
        let open = disclosures
            .as_ref()
            .and_then(|state| state.borrow().get(&key).copied())
            .unwrap_or(default_open);
        let summary = if summary.is_empty() {
            t("Details", "Подробности")
        } else {
            summary
        };
        let label = div()
            .w_full()
            .min_w_0()
            .debug_selector(|| format!("markdown-details-label-{summary}"))
            .child(Inline::parse(summary, None).text);
        let control = markdown_layout::marked_row(
            "markdown-details-toggle",
            SharedString::from(if open { "▾" } else { "▸" }),
            17.,
            label.into_any_element(),
            p,
        )
        .debug_selector(|| format!("markdown-details-{summary}"))
        .text_color(p.text)
        .font_weight(FontWeight::SEMIBOLD)
        .when_some(disclosures, |button, state| {
            button
                .tab_index(0)
                .cursor_pointer()
                .hover(|hover| hover.text_color(p.accent))
                .focus(|focus| focus.text_color(p.accent))
                .on_click(move |_, window, _| {
                    state.borrow_mut().insert(key.clone(), !open);
                    window.refresh();
                })
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .min_w_0()
            .child(control)
            .when(open, |view| {
                view.child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .border_l_1()
                        .border_color(p.border)
                        .pl_2()
                        .child(self.blocks(blocks, style, separator, path)),
                )
            })
            .into_any_element()
    }

    fn inline(
        &mut self,
        text: &str,
        style: &TextStyle,
        separator: &str,
        alignment: Option<TextAlign>,
    ) -> AnyElement {
        let images = inline_images(text);
        let p = self.palette;
        let issue_base = self
            .description
            .and_then(|description| description.issue_base.as_deref());
        let mut render_text = |text, separator| {
            inline(
                "markdown-inline",
                text,
                style,
                p,
                self.code,
                &mut self.document,
                separator,
                issue_base,
            )
        };
        // GPUI aligns paint but not caret hit testing for text-align. Align the
        // text element instead, so ordinary links and drag selection agree with paint.
        let column = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .when(alignment == Some(TextAlign::Center), |view| {
                view.items_center()
            })
            .when(alignment == Some(TextAlign::Right), |view| view.items_end());
        let aligned_text = |index, text| {
            div()
                .id(("markdown-inline-part", index))
                .when(!matches!(alignment, Some(TextAlign::Center | TextAlign::Right)), |view| view.w_full())
                .max_w_full()
                .min_w_0()
                .child(text)
                .into_any_element()
        };
        let gallery = |thumbnails| {
            markdown_layout::thumbnail_row(thumbnails)
                .when(alignment == Some(TextAlign::Center), |view| {
                    view.justify_center()
                })
                .when(alignment == Some(TextAlign::Right), |view| {
                    view.justify_end()
                })
                .into_any_element()
        };
        if images.is_empty() {
            return column
                .child(aligned_text(0, render_text(text, separator)))
                .into_any_element();
        }
        let mut parts = Vec::new();
        let mut thumbnails = Vec::new();
        let mut end = 0;
        let mut next_separator = separator;
        for (range, image) in images {
            let before = text[end..range.start].trim();
            if !before.is_empty() {
                if !thumbnails.is_empty() {
                    parts.push(gallery(std::mem::take(&mut thumbnails)));
                }
                parts.push(aligned_text(
                    parts.len(),
                    render_text(before, next_separator),
                ));
                next_separator = "\n";
            }
            let link = image.link.filter(|url| safe_url(url));
            thumbnails.push(if let Some(description) = self.description {
                description.media.image(&image.source, &image.alt, image.width, link)
            } else {
                let fallback = if image.alt.is_empty() {
                    t("Image unavailable", "Изображение недоступно").to_owned()
                } else {
                    image.alt.chars().take(160).collect()
                };
                div().max_w_full().whitespace_nowrap().text_ellipsis().text_color(p.muted)
                    .text_sm().child(fallback).into_any_element()
            });
            end = range.end;
        }
        if !thumbnails.is_empty() {
            parts.push(gallery(thumbnails));
        }
        let after = text[end..].trim();
        if !after.is_empty() {
            parts.push(aligned_text(
                parts.len(),
                render_text(after, next_separator),
            ));
        }
        column.children(parts).into_any_element()
    }
}

fn alert(
    blocks: &[MarkdownBlock],
    p: Palette,
) -> Option<(&'static str, gpui::Rgba, Vec<MarkdownBlock>)> {
    let [MarkdownBlock::Paragraph(first), rest @ ..] = blocks else {
        return None;
    };
    let (marker, content) = first.split_once('\n').unwrap_or((first, ""));
    let (label, color) = match marker.trim() {
        "[!NOTE]" => (t("Note", "Примечание"), p.accent),
        "[!TIP]" => (t("Tip", "Совет"), p.accent),
        "[!IMPORTANT]" => (
            t("Important", "Важно"),
            rgb(if p.bg.r < 0.5 { 0xb69bff } else { 0x7044c2 }),
        ),
        "[!WARNING]" => (t("Warning", "Предупреждение"), p.danger),
        "[!CAUTION]" => (t("Caution", "Осторожно"), p.danger),
        _ => return None,
    };
    let mut body = Vec::with_capacity(rest.len() + usize::from(!content.is_empty()));
    if !content.is_empty() {
        body.push(MarkdownBlock::Paragraph(content.to_owned()));
    }
    body.extend_from_slice(rest);
    Some((label, color, body))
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
                .bg(p.bg)
                .text_size(px(12.))
                .text_color(p.muted)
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
    issue_base: Option<&str>,
) -> AnyElement {
    let Inline { text, spans } = Inline::parse(text, issue_base);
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
            if span.style.small {
                style.font_size = px(12.).into();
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
    small: bool,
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
    fn parse(text: &str, issue_base: Option<&str>) -> Self {
        let mut parsed = Self::default();
        parsed.scan(text, InlineStyle::default(), 0, issue_base);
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

    fn push_prose(&mut self, text: &str, style: InlineStyle) {
        if text.contains('&') {
            self.push(&decode_html_entities(text), style, None);
        } else {
            self.push(text, style, None);
        }
    }

    fn scan(&mut self, text: &str, style: InlineStyle, depth: usize, issue_base: Option<&str>) {
        let mut i = 0;
        let mut start = 0;
        while i < text.len() {
            let rest = &text[i..];
            if issue_base.is_some() && rest.starts_with("\\#") || rest.starts_with("\\<") {
                self.push_prose(&text[start..i], style);
                self.push(&rest[1..2], style, None);
                i += 2;
                start = i;
                continue;
            }
            if rest.starts_with('`') {
                let ticks = rest.bytes().take_while(|b| *b == b'`').count();
                if let Some(end) = code_end(&rest[ticks..], ticks) {
                    self.push_prose(&text[start..i], style);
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
            if let Some((len, html)) = inline_html(rest) {
                self.push_prose(&text[start..i], style);
                match html {
                    InlineHtml::Ignored => {}
                    InlineHtml::Break => self.push("\n", style, None),
                    InlineHtml::Styled { tag, body, href } => {
                        let tag = tag.to_ascii_lowercase();
                        let nested = InlineStyle {
                            bold: style.bold || matches!(tag.as_str(), "b" | "strong" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"),
                            italic: style.italic || matches!(tag.as_str(), "i" | "em"),
                            strike: style.strike || matches!(tag.as_str(), "s" | "del"),
                            code: style.code || tag == "code",
                            small: style.small || matches!(tag.as_str(), "sub" | "sup" | "small"),
                        };
                        let first = self.spans.len();
                        if depth < 8 && !nested.code {
                            self.scan(body, nested, depth + 1, issue_base);
                        } else {
                            self.push_prose(body, nested);
                        }
                        if let Some(href) = href.filter(|url| safe_url(url)) {
                            for span in &mut self.spans[first..] {
                                span.url = Some(href.clone());
                            }
                        }
                    }
                }
                i += len;
                start = i;
                continue;
            }
            let previous = text[..i].chars().next_back();
            let candidate = explicit_link(rest).or_else(|| {
                let inner = rest.strip_prefix('<')?;
                let (url, _) = inner.split_once('>')?;
                safe_url(url).then_some((url, url, url.len() + 2))
            }).or_else(|| {
                if previous.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '<'))
                {
                    bare_link(rest)
                } else {
                    None
                }
            });
            if let Some((label, url, len)) = candidate {
                if safe_url(url) {
                    self.push_prose(&text[start..i], style);
                    self.push(if label.is_empty() { url } else { label }, style, Some(url));
                    start = i + len;
                }
                i += len;
                continue;
            }
            if let Some(base) = issue_base {
                if let Some(number) = issue_reference(rest, previous) {
                    self.push_prose(&text[start..i], style);
                    i += number.len() + 1;
                    self.push(&rest[..number.len() + 1], style, Some(&format!("{base}/{number}")));
                    start = i;
                    continue;
                }
            }
            if depth < 8 {
                let in_word = previous.is_some_and(char::is_alphanumeric);
                if let Some((marker, inner, nested)) = emphasis(rest, in_word, style) {
                    self.push_prose(&text[start..i], style);
                    self.scan(inner, nested, depth + 1, issue_base);
                    i += marker.len() * 2 + inner.len();
                    start = i;
                    continue;
                }
            }
            i += rest.chars().next().unwrap().len_utf8();
        }
        self.push_prose(&text[start..], style);
    }
}

fn issue_reference(rest: &str, previous: Option<char>) -> Option<&str> {
    if previous.is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | '[' | '{' | '"' | '\'')) {
        return None;
    }
    let rest = rest.strip_prefix('#')?;
    let end = rest.bytes().take_while(u8::is_ascii_digit).count();
    let number = &rest[..end];
    if number.parse::<u64>().ok()? == 0
        || rest[end..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(number)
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
    let parsed = Inline::parse("α [説明](https://github.com/x(a)) [no](file:///tmp/x) [no](javascript:alert(1)) `https://plain.test` https://ok.test.", None);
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
fn issue_references_use_only_the_base_repo_and_skip_explicit_links_and_code() {
    let source =
        r"See **#42** and (#7), not `#8`, [#9](https://example.test/9), \#10 or color#123.";
    let parsed = Inline::parse(source, Some("https://github.com/demo/repo/issues"));
    let links: Vec<_> = parsed
        .spans
        .iter()
        .filter_map(|span| Some((&parsed.text[span.range.clone()], span.url.as_deref()?)))
        .collect();
    assert_eq!(
        links,
        [
            ("#42", "https://github.com/demo/repo/issues/42"),
            ("#7", "https://github.com/demo/repo/issues/7"),
            ("#9", "https://example.test/9"),
        ]
    );
    assert!(parsed.text.contains("not #8, #9, #10 or color#123."));
}

#[test]
fn inline_formats_text_without_rewriting_source() {
    let source = "**жирный** *курсив* ~~старое~~ ``a_`б`` ***оба*** обычный_текст";
    let parsed = Inline::parse(source, None);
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
fn github_bot_inline_html_is_readable_without_attributes_or_execution() {
    let markup = concat!(
        r#"<span aria-hidden="true">✅</span> <strong>Preview</strong> &amp; "#,
        r#"<a href="https://example.test/preview?x=1&amp;y=2"><em>details</em></a><br>"#,
        r#"<sub>Review effort</sub><script>hidden</script><!-- metadata --> "#,
        r#"<a href="file:///not-a-web-link">local</a> `<span>` <https://example.test/> \<tag>"#,
    );
    let parsed = Inline::parse(markup, None);
    assert_eq!(
        parsed.text,
        "✅ Preview & details\nReview effort local <span> https://example.test/ <tag>"
    );
    let is_styled = |text, matches: fn(&InlineStyle) -> bool| {
        parsed.spans.iter().any(|span| &parsed.text[span.range.clone()] == text && matches(&span.style))
    };
    assert!(is_styled("Preview", |s| s.bold));
    assert!(is_styled("details", |s| s.italic));
    assert!(is_styled("Review effort", |s| s.small));
    assert!(is_styled("<span>", |s| s.code));
    assert_eq!(
        parsed.spans.iter().filter_map(|s| s.url.as_deref()).collect::<Vec<_>>(),
        ["https://example.test/preview?x=1&y=2", "https://example.test/"]
    );
}

#[cfg(all(test, feature = "gpui-test-support"))]
#[gpui::test]
fn github_conversation_renders_linked_badge_and_table_disclosures_at_narrow_width(cx: &mut gpui::TestAppContext) {
    const NOTE: &str = concat!(
        r#"<a href="https://example.test/report"><picture><source srcset="https://example.test/dark.svg">"#,
        r#"<img alt="Open report" src="https://example.test/report.svg"></picture></a>"#, "\n\n",
        "## <span aria-hidden=\"true\">✅</span> Preview available\n\n",
        "| Name | Link |\n| --- | --- |\n",
        "| Mobile preview | <details><summary>Open preview details</summary>Additional text</details> |\n\n",
        "<sub>Review effort</sub>",
    );
    struct Fixture(Description);
    impl gpui::Render for Fixture {
        fn render(&mut self, w: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let p = Palette::for_window(w);
            let typography = CodeTypography::from_settings(&Default::default(), w);
            div().w_full().min_w_0().flex().flex_col().p_3()
                .child(self.0.render_conversation("fixture", NOTE, p, &typography, w))
                .child(div().debug_selector(|| "following-entry".into()).child("Next comment"))
        }
    }

    let github: Arc<dyn GitHubAPI> = Arc::new(crate::demo::DemoGitHub::synthetic(
        review_buddy_core::support::synthetic::Shape::SMALL, 0,
    ));
    let detail = github.pull_request(&PRRef::new("demo", "synthetic", 1)).unwrap();
    let mut description = None;
    Description::update(&mut description, &detail, &github);
    let platform = cx.clone();
    let (_, cx) = cx.add_window_view(|_, _| Fixture(description.unwrap()));
    cx.simulate_resize(gpui::size(px(400.), px(700.)));
    cx.update(|window, app| window.draw(app).clear(app));
    let badge = cx.debug_bounds("markdown-image-link-fallback").unwrap();
    assert!(badge.size.width > px(40.) && badge.size.height < px(35.), "{badge:?}");
    cx.simulate_mouse_move(badge.center(), None, gpui::Modifiers::none());
    cx.simulate_click(badge.center(), gpui::Modifiers::none());
    assert_eq!(platform.opened_url().as_deref(), Some("https://example.test/report"));
    let label = cx.debug_bounds("markdown-details-Open preview details").unwrap();
    assert!(label.size.width > px(90.) && label.size.height < px(65.), "{label:?}");
    let before = cx.debug_bounds("following-entry").unwrap().top();
    cx.simulate_mouse_move(label.center(), None, gpui::Modifiers::none());
    cx.simulate_click(label.center(), gpui::Modifiers::none());
    cx.update(|window, app| window.draw(app).clear(app));
    assert!(cx.debug_bounds("following-entry").unwrap().top() >= before + px(12.));
}

#[test]
fn language_names_use_the_shared_syntax_lexer() {
    assert_eq!(fence_language("rust").name, "Rust");
    let tokens =
        Lexer::new(fence_language("python")).tokenize("def run():", &mut LexState::default());
    assert_eq!(tokens[0].kind, TokenKind::Keyword);
}

#[test]
fn description_reuses_parsed_blocks_until_the_body_changes() {
    let demo = Arc::new(crate::demo::DemoGitHub::synthetic(
        review_buddy_core::support::synthetic::Shape::SMALL,
        0,
    ));
    let mut detail = demo
        .pull_request(&PRRef::new("demo", "synthetic", 1))
        .unwrap();
    let github: Arc<dyn GitHubAPI> = demo;
    let mut description = None;
    Description::update(&mut description, &detail, &github);
    let current = description.as_ref().unwrap();
    assert!(current.blocks.get().is_none());
    let parsed = current.parsed_blocks().as_ptr();
    Description::update(&mut description, &detail, &github);
    assert_eq!(description.as_ref().unwrap().parsed_blocks().as_ptr(), parsed);

    detail.body = "Updated description".into();
    Description::update(&mut description, &detail, &github);
    let current = description.as_ref().unwrap();
    assert!(current.blocks.get().is_none());
    assert!(matches!(current.parsed_blocks(), [MarkdownBlock::Paragraph(text)] if text == "Updated description"));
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
                        .child(inline(id, text, &style, p, &code, &mut None, "", None))
                }),
            )
        }
    }

    let platform = cx.clone();
    let (_, cx) = cx.add_window_view(|_, _| Fixture);
    cx.update(|window, app| window.draw(app).clear(app));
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
