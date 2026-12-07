//! Block-level GitHub-flavored Markdown for comment bodies and Claude's replies. Inline
//! formatting (`code`, **bold**, links) is left to the UI; this handles structure:
//! headings, lists (nested, task), quotes, tables, code fences (including ```suggestion
//! blocks, which GitHub renders as a mini diff), disclosures and rules. Inline
//! images are exposed separately without interpreting arbitrary HTML.
//!
//! It must never fail: text streams in a token at a time, so half a table or an
//! unterminated fence has to render as something sensible.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlock {
    Paragraph(String),
    Heading { level: usize, text: String },
    Code { language: Option<String>, text: String },
    Suggestion(String),
    Quote(Vec<MarkdownBlock>),
    List(MarkdownList),
    Table(MarkdownTable),
    // An empty summary uses the interface language's default disclosure label.
    Details { summary: String, open: bool, blocks: Vec<MarkdownBlock> },
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownImage {
    pub source: String,
    pub alt: String,
    pub width: Option<u32>,
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownList {
    pub ordered: bool,
    /// Number of the first item (ordered lists).
    pub start: u64,
    pub items: Vec<MarkdownListItem>,
}

impl MarkdownList {
    pub fn new(ordered: bool, items: Vec<MarkdownListItem>) -> Self {
        MarkdownList { ordered, start: 1, items }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownListItem {
    /// `None` for a plain item; the checkbox state for a task item (`- [x] …`).
    pub checked: Option<bool>,
    pub blocks: Vec<MarkdownBlock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TableAlignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownTable {
    pub header: Vec<String>,
    pub alignments: Vec<TableAlignment>,
    /// Every row has exactly `header.len()` cells (short rows padded, long ones cut).
    pub rows: Vec<Vec<String>>,
}

impl MarkdownTable {
    pub fn column_count(&self) -> usize {
        self.header.len()
    }
}

/// Nesting deeper than this (quotes in lists in quotes…) is shown as plain text.
const MAX_DEPTH: usize = 16;

pub struct MarkdownParser;

impl MarkdownParser {
    pub fn parse(text: &str) -> Vec<MarkdownBlock> {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() {
            return Vec::new();
        }
        let lines: Vec<String> = normalized.split('\n').map(expand_leading_tabs).collect();
        parse_blocks(&lines, 0)
    }

    /// Text for a ```suggestion block replacing `lines`.
    pub fn suggestion_template<S: AsRef<str>>(lines: &[S]) -> String {
        let body: Vec<&str> = lines.iter().map(AsRef::as_ref).collect();
        format!("```suggestion\n{}\n```", body.join("\n"))
    }
}

// MARK: Blocks

fn parse_blocks(lines: &[String], depth: usize) -> Vec<MarkdownBlock> {
    if depth > MAX_DEPTH {
        let text = lines.iter().map(|l| trim_ws(l)).collect::<Vec<_>>().join("\n");
        let text = text.trim();
        return if text.is_empty() { Vec::new() } else { vec![MarkdownBlock::Paragraph(text.to_string())] };
    }
    let mut blocks = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let flush_para = |blocks: &mut Vec<MarkdownBlock>, para: &mut Vec<String>| {
        if !para.is_empty() {
            blocks.push(MarkdownBlock::Paragraph(para.join("\n")));
            para.clear();
        }
    };
    let n = lines.len();
    let mut i = 0;
    while i < n {
        let line = lines[i].as_str();
        let indent = leading_spaces(line);
        let t = trim_ws(line);
        if t.is_empty() {
            flush_para(&mut blocks, &mut para);
            i += 1;
            continue;
        }

        if let Some(fence) = opening_fence(t) {
            flush_para(&mut blocks, &mut para);
            let mut body: Vec<&str> = Vec::new();
            i += 1;
            while i < n && !is_closing_fence(&lines[i], &fence) {
                body.push(drop_spaces(&lines[i], indent));
                i += 1;
            }
            i += 1; // closing fence (or past the end when the fence is still streaming)
            let text = body.join("\n");
            if fence.language.as_deref() == Some("suggestion") {
                blocks.push(MarkdownBlock::Suggestion(text));
            } else {
                blocks.push(MarkdownBlock::Code { language: fence.language, text });
            }
            continue;
        }
        if let Some(mut comment) = t.strip_prefix("<!--") {
            flush_para(&mut blocks, &mut para);
            loop {
                if let Some((_, rest)) = comment.split_once("-->") {
                    let rest = trim_ws(rest);
                    if let Some(next) = rest.strip_prefix("<!--") {
                        comment = next;
                        continue;
                    }
                    // GitHub bots put hidden metadata before the visible label of a task.
                    if !rest.is_empty() {
                        para.push(rest.to_string());
                    }
                    i += 1;
                    break;
                }
                i += 1;
                let Some(next) = lines.get(i) else { break };
                comment = next;
            }
            continue;
        }
        if let Some((details, next)) = parse_details(lines, i, depth) {
            flush_para(&mut blocks, &mut para);
            blocks.push(details);
            i = next;
            continue;
        }
        if let Some(h) = heading(t) {
            flush_para(&mut blocks, &mut para);
            blocks.push(h);
            i += 1;
            continue;
        }
        if !para.is_empty() {
            if let Some(level) = setext_level(t) {
                blocks.push(MarkdownBlock::Heading { level, text: para.join(" ") });
                para.clear();
                i += 1;
                continue;
            }
        }
        if is_rule(t) {
            flush_para(&mut blocks, &mut para);
            blocks.push(MarkdownBlock::Rule);
            i += 1;
            continue;
        }
        if t.starts_with('>') {
            flush_para(&mut blocks, &mut para);
            let mut inner: Vec<String> = Vec::new();
            let mut last_blank = false;
            while i < n {
                let qt = trim_ws(&lines[i]);
                if let Some(rest) = qt.strip_prefix('>') {
                    let rest = rest.strip_prefix(' ').unwrap_or(rest);
                    inner.push(rest.to_string());
                    last_blank = trim_ws(rest).is_empty();
                } else if !qt.is_empty() && !last_blank && !starts_block(&lines[i]) {
                    inner.push(qt.to_string()); // lazy continuation of the quoted paragraph
                } else {
                    break;
                }
                i += 1;
            }
            blocks.push(MarkdownBlock::Quote(parse_blocks(&inner, depth + 1)));
            continue;
        }
        if i + 1 < n && t.contains('|') {
            if let Some(aligns) = delimiter_row(&lines[i + 1]) {
                let header = split_cells(t);
                if header.len() == aligns.len() {
                    flush_para(&mut blocks, &mut para);
                    i += 2;
                    let mut rows = Vec::new();
                    while i < n {
                        let rt = trim_ws(&lines[i]);
                        if rt.is_empty() || !rt.contains('|') || starts_block(&lines[i]) {
                            break;
                        }
                        let mut cells = split_cells(rt);
                        cells.resize(header.len(), String::new());
                        rows.push(cells);
                        i += 1;
                    }
                    blocks.push(MarkdownBlock::Table(MarkdownTable { header, alignments: aligns, rows }));
                    continue;
                }
            }
        }
        if let Some(m) = list_marker(line) {
            if para.is_empty() || m.can_interrupt_paragraph() {
                flush_para(&mut blocks, &mut para);
                blocks.push(MarkdownBlock::List(parse_list(lines, &mut i, depth)));
                continue;
            }
        }
        para.push(t.to_string());
        i += 1;
    }
    flush_para(&mut blocks, &mut para);
    blocks
}

/// Consumes one list starting at `lines[*i]`.
fn parse_list(lines: &[String], i: &mut usize, depth: usize) -> MarkdownList {
    let first = list_marker(&lines[*i]).expect("parse_list starts at a list marker");
    let mut items: Vec<MarkdownListItem> = Vec::new();
    let mut cur: Vec<String> = vec![first.content.clone()];
    let mut content_col = first.content_column;
    let mut saw_blank = false;

    fn finish_item(mut cur: Vec<String>, items: &mut Vec<MarkdownListItem>, depth: usize) {
        while cur.last().is_some_and(|l| trim_ws(l).is_empty()) {
            cur.pop();
        }
        let mut checked = None;
        if let Some(head) = cur.first().cloned() {
            for (bx, state) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
                if head == bx || head.starts_with(&format!("{bx} ")) {
                    checked = Some(state);
                    cur[0] = trim_ws(&head[bx.len()..]).to_string();
                    break;
                }
            }
        }
        items.push(MarkdownListItem { checked, blocks: parse_blocks(&cur, depth + 1) });
    }

    *i += 1;
    while *i < lines.len() {
        let line = lines[*i].as_str();
        let t = trim_ws(line);
        if t.is_empty() {
            cur.push(String::new());
            saw_blank = true;
            *i += 1;
            continue;
        }
        let ind = leading_spaces(line);
        if ind <= first.indent + 1 {
            if let Some(m) = list_marker(line).filter(|_| !is_rule(t)) {
                if m.ordered != first.ordered {
                    break;
                }
                finish_item(std::mem::replace(&mut cur, vec![m.content]), &mut items, depth);
                content_col = m.content_column;
                saw_blank = false;
                *i += 1;
                continue;
            }
            // Not indented under the item: a lazy paragraph continuation, unless a blank
            // line or another block ends the list.
            if saw_blank || starts_block(line) || is_table_start(lines, *i) {
                break;
            }
            cur.push(t.to_string());
            *i += 1;
            continue;
        }
        // Indented under the item (nested list, code, continuation paragraph). Models
        // nest with 2, 3 or 4 spaces regardless of the marker width, so be lenient.
        cur.push(drop_spaces(line, ind.min(content_col)).to_string());
        saw_blank = false;
        *i += 1;
    }
    finish_item(cur, &mut items, depth);
    MarkdownList { ordered: first.ordered, start: first.start, items }
}

// MARK: Disclosures

fn details_start(text: &str) -> Option<(bool, &str)> {
    if !html_head(text, "details") {
        return None;
    }
    let tag = html_tag(text)?;
    if tag.self_closing {
        return None;
    }
    let open = tag.attributes.iter().any(|(name, _)| name.eq_ignore_ascii_case("open"));
    Some((open, trim_ws(&text[tag.len..])))
}

fn details_end(text: &str) -> Option<&str> {
    let start = text.rfind('<')?;
    let tag = html_tag(&text[start..])?;
    (tag.closing && tag.name.eq_ignore_ascii_case("details") && start + tag.len == text.len())
        .then(|| trim_ws(&text[..start]))
}

fn parse_details(lines: &[String], at: usize, depth: usize) -> Option<(MarkdownBlock, usize)> {
    let (open, mut first) = details_start(trim_ws(&lines[at]))?;
    let mut next = at + 1;
    if first.is_empty() {
        let header = (next..lines.len()).find(|&i| !trim_ws(&lines[i]).is_empty());
        if let Some(i) = header.filter(|&i| html_head(trim_ws(&lines[i]), "summary")) {
            first = trim_ws(&lines[i]);
            next = i + 1;
        }
    }
    let summary = if html_head(first, "summary") {
        let tag = html_tag(first)?;
        if tag.self_closing {
            return None;
        }
        let mut tail = &first[tag.len..];
        let mut summary = String::new();
        loop {
            if let Some((end, len)) = summary_end(tail) {
                summary.push_str(trim_ws(&tail[..end]));
                first = trim_ws(&tail[end + len..]);
                break summary.trim().to_string();
            }
            summary.push_str(trim_ws(tail));
            summary.push('\n');
            tail = trim_ws(lines.get(next)?);
            if details_start(tail).is_some() || details_end(tail) == Some("") {
                return None;
            }
            next += 1;
        }
    } else {
        String::new()
    };

    let mut body = Vec::new();
    if let Some(last) = details_end(first) {
        if !last.is_empty() {
            body.push(last.to_string());
        }
    } else {
        let start = next;
        let mut nesting = 1;
        let mut fence = opening_fence(first);
        let mut comment = first.starts_with("<!--") && !first.contains("-->");
        if !first.is_empty() {
            body.push(first.to_string());
        }
        while let Some(line) = lines.get(next) {
            let t = trim_ws(line);
            if let Some(current) = &fence {
                if is_closing_fence(t, current) {
                    fence = None;
                }
            } else if comment || t.starts_with("<!--") {
                comment = !t.contains("-->");
            } else if let Some(new_fence) = opening_fence(t) {
                fence = Some(new_fence);
            } else if let Some((_, tail)) = details_start(t) {
                if details_end(tail).is_none() {
                    nesting += 1;
                }
            } else if details_end(t) == Some("") {
                nesting -= 1;
                if nesting == 0 {
                    break;
                }
            }
            next += 1;
        }
        body.extend_from_slice(&lines[start..next]);
        if next < lines.len() {
            next += 1;
        }
    }
    let blocks = parse_blocks(&body, depth + 1);
    Some((MarkdownBlock::Details { summary, open, blocks }, next))
}

fn summary_end(mut text: &str) -> Option<(usize, usize)> {
    let len = text.len();
    while !text.is_empty() {
        let step = if let Some(span) = code_span_len(text) {
            span
        } else if let Some(tag) = html_tag(text) {
            if tag.closing && tag.name.eq_ignore_ascii_case("summary") {
                return Some((len - text.len(), tag.len));
            }
            tag.len
        } else {
            inline_char_len(text)
        };
        text = &text[step..];
    }
    None
}

// MARK: Line classifiers

struct Fence {
    ch: char,
    count: usize,
    language: Option<String>,
}

fn opening_fence(t: &str) -> Option<Fence> {
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let count = t.chars().take_while(|&x| x == c).count();
    if count < 3 {
        return None;
    }
    let info = trim_ws(&t[count..]);
    if c == '`' && info.contains('`') {
        return None; // inline code like ```x```
    }
    let language = info.split(' ').find(|s| !s.is_empty()).map(str::to_string);
    Some(Fence { ch: c, count, language })
}

fn is_closing_fence(line: &str, f: &Fence) -> bool {
    let t = trim_ws(line);
    t.chars().count() >= f.count && t.chars().all(|c| c == f.ch)
}

fn heading(s: &str) -> Option<MarkdownBlock> {
    let level = s.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &s[level..];
    if !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    let mut text = trim_ws(rest);
    // Optional closing sequence: "## Title ##".
    if text.ends_with('#') {
        let before = text.trim_end_matches('#');
        if before.is_empty() || before.ends_with(char::is_whitespace) {
            text = trim_ws(before);
        }
    }
    Some(MarkdownBlock::Heading { level, text: text.to_string() })
}

fn setext_level(t: &str) -> Option<usize> {
    if t.chars().count() < 3 {
        return None;
    }
    if t.chars().all(|c| c == '=') {
        return Some(1);
    }
    if t.chars().all(|c| c == '-') {
        return Some(2);
    }
    None
}

fn is_rule(t: &str) -> bool {
    let mut chars = t.chars().filter(|&c| c != ' ');
    let Some(c) = chars.next() else { return false };
    if c != '-' && c != '*' && c != '_' {
        return false;
    }
    let mut count = 1;
    for x in chars {
        if x != c {
            return false;
        }
        count += 1;
    }
    count >= 3
}

struct ListMarker {
    indent: usize,
    ordered: bool,
    start: u64,
    content_column: usize,
    content: String,
}

impl ListMarker {
    /// CommonMark: an empty item, or an ordered list not starting at 1, can't interrupt a paragraph.
    fn can_interrupt_paragraph(&self) -> bool {
        !self.content.is_empty() && (!self.ordered || self.start == 1)
    }
}

fn list_marker(line: &str) -> Option<ListMarker> {
    let indent = leading_spaces(line);
    let s = &line[indent..];
    let c = s.chars().next()?;
    let marker_len;
    let mut ordered = false;
    let mut start = 1;
    if c == '-' || c == '*' || c == '+' {
        marker_len = 1;
    } else {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        let after = s[digits..].chars().next();
        if after != Some('.') && after != Some(')') {
            return None;
        }
        ordered = true;
        start = s[..digits].parse().unwrap_or(1);
        marker_len = digits + 1;
    }
    let rest = &s[marker_len..];
    if let Some(f) = rest.chars().next() {
        if f != ' ' && f != '\t' {
            return None;
        }
    }
    let spaces = if rest.starts_with('\t') { 1 } else { leading_spaces(rest) };
    let content = trim_ws(rest).to_string();
    // 1–4 spaces after the marker set the content column; more means indented content.
    let gap = if content.is_empty() || spaces > 4 { 1 } else { spaces };
    Some(ListMarker { indent, ordered, start, content_column: indent + marker_len + gap, content })
}

/// Whether `line` opens a block that ends a paragraph, list item or table.
fn starts_block(line: &str) -> bool {
    let t = trim_ws(line);
    opening_fence(t).is_some()
        || heading(t).is_some()
        || is_rule(t)
        || t.starts_with('>')
        || t.starts_with("<!--")
        || details_start(t).is_some()
        || list_marker(line).is_some_and(|m| m.can_interrupt_paragraph())
}

fn is_table_start(lines: &[String], i: usize) -> bool {
    if i + 1 >= lines.len() || !lines[i].contains('|') {
        return false;
    }
    match delimiter_row(&lines[i + 1]) {
        Some(a) => split_cells(trim_ws(&lines[i])).len() == a.len(),
        None => false,
    }
}

// MARK: Inline images

/// Finds image syntax in inline Markdown (such as a table cell), in source order.
/// Ranges are UTF-8 byte offsets into `text`. Pass only inline text, not fenced code bodies.
/// Sources are untrusted strings. The caller must validate them before opening or loading them.
pub fn inline_images(text: &str) -> Vec<(Range<usize>, MarkdownImage)> {
    let mut images = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(len) = code_span_len(rest) {
            i += len;
        } else if let Some(tail) = rest.strip_prefix("<!--") {
            i += tail.find("-->").map_or(rest.len(), |end| end + 7);
        } else if let Some(tag) = html_tag(rest) {
            if !tag.closing {
                if let Some((len, image)) = html_media(rest, &tag) {
                    images.push((i..i + len, image));
                    i += len;
                    continue;
                }
                if let Some(len) = hidden_html(rest, &tag) {
                    i += len;
                    continue;
                }
            }
            i += tag.len;
        } else if html_tag_start(rest).is_some() {
            // A half-streamed tag must not produce an image from its attribute text.
            break;
        } else if let Some((len, image)) = markdown_image(rest) {
            images.push((i..i + len, image));
            i += len;
        } else {
            i += inline_char_len(rest);
        }
    }
    images
}

fn markdown_image(text: &str) -> Option<(usize, MarkdownImage)> {
    let label = text.strip_prefix("![")?;
    let alt_end = delimiter(label, '[', ']', false)?;
    let tail = label[alt_end + 1..].strip_prefix('(')?.trim_start();
    let (source, after) = if let Some(angle) = tail.strip_prefix('<') {
        let end = delimiter(angle, '<', '>', false)?;
        let source = &angle[..end];
        if source.contains(['\n', '\r', '<']) {
            return None;
        }
        (source, &angle[end + 1..])
    } else {
        let end = delimiter(tail, '(', ')', true)?;
        (&tail[..end], &tail[end..])
    };
    if source.is_empty() {
        return None;
    }
    let mut close = after.trim_start();
    if close.len() != after.len() && !close.starts_with(')') {
        let quote = close.chars().next()?;
        let end_char = match quote {
            '\'' | '"' => quote,
            '(' => ')',
            _ => return None,
        };
        let title = &close[1..];
        let end = delimiter(title, quote, end_char, false)?;
        close = title[end + 1..].trim_start();
    }
    let remaining = close.strip_prefix(')')?;
    Some((text.len() - remaining.len(), MarkdownImage {
        source: unescape_markdown(source),
        alt: unescape_markdown(&label[..alt_end]),
        width: None,
        link: None,
    }))
}

fn delimiter(mut text: &str, open: char, close: char, stop_at_space: bool) -> Option<usize> {
    let len = text.len();
    let mut depth = 0;
    while let Some(c) = text.chars().next() {
        if c == close || (stop_at_space && c.is_whitespace()) {
            if depth == 0 {
                return Some(len - text.len());
            }
            if c != close {
                return None;
            }
            depth -= 1;
        } else if c == open {
            depth += 1;
            if depth > MAX_DEPTH {
                return None;
            }
        }
        let step = if open == '[' { code_span_len(text) } else { None };
        text = &text[step.unwrap_or_else(|| inline_char_len(text))..];
    }
    None
}

fn unescape_markdown(mut text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    while !text.is_empty() {
        let len = inline_char_len(text);
        out.push_str(if text.starts_with('\\') && len == 2 { &text[1..2] } else { &text[..len] });
        text = &text[len..];
    }
    out
}

// A backslash escapes ASCII punctuation. A run of unmatched backticks stays literal.
fn inline_char_len(text: &str) -> usize {
    match text.as_bytes() {
        [b'\\', c, ..] if c.is_ascii_punctuation() => 2,
        [b'`', ..] => backticks(text),
        _ => text.chars().next().unwrap().len_utf8(),
    }
}

fn backticks(text: &str) -> usize {
    text.bytes().take_while(|&b| b == b'`').count()
}

fn code_span_len(text: &str) -> Option<usize> {
    let count = backticks(text);
    if count == 0 {
        return None;
    }
    let mut i = count;
    while let Some(next) = text[i..].find('`') {
        i += next;
        let run = backticks(&text[i..]);
        i += run;
        if count == run {
            return Some(i);
        }
    }
    None
}

// MARK: Inert HTML tokens

struct HtmlTag<'a> {
    name: &'a str,
    attributes: Vec<(&'a str, Option<&'a str>)>,
    len: usize,
    closing: bool,
    self_closing: bool,
}

impl<'a> HtmlTag<'a> {
    fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    fn attr(&self, key: &str) -> Option<&'a str> {
        self.attributes.iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).and_then(|(_, value)| *value)
    }
}

fn html_head(text: &str, name: &str) -> bool {
    html_tag_start(text).is_some_and(|(head, _, closing)| !closing && head.eq_ignore_ascii_case(name))
}

fn html_tag_start(text: &str) -> Option<(&str, &str, bool)> {
    let mut rest = text.strip_prefix('<')?;
    let closing = rest.starts_with('/');
    if closing {
        rest = &rest[1..];
    }
    if !rest.as_bytes().first()?.is_ascii_alphabetic() {
        return None;
    }
    let end = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'-').count();
    let name = &rest[..end];
    rest = &rest[end..];
    rest.bytes().next().is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
        .then_some((name, rest, closing))
}

fn html_tag(text: &str) -> Option<HtmlTag<'_>> {
    let (name, mut rest, closing) = html_tag_start(text)?;
    let mut attributes = Vec::new();
    loop {
        let tail = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let self_closing = !closing && tail.starts_with("/>");
        if self_closing || tail.starts_with('>') {
            let len = text.len() - tail.len() + if self_closing { 2 } else { 1 };
            return Some(HtmlTag { name, attributes, len, closing, self_closing });
        }
        if closing || tail.len() == rest.len() {
            return None;
        }
        let end = tail.bytes().take_while(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.')
        }).count();
        if end == 0 {
            return None;
        }
        let key = &tail[..end];
        rest = &tail[end..];
        let value = if let Some(after) = rest.trim_start_matches(|c: char| c.is_ascii_whitespace()).strip_prefix('=') {
            let after = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let first = after.chars().next()?;
            if first == '"' || first == '\'' {
                let end = after[1..].find(first)? + 1;
                rest = &after[end + 1..];
                Some(&after[1..end])
            } else {
                let end = after.find(|c: char| c.is_ascii_whitespace() || c == '>').unwrap_or(after.len());
                let value = &after[..end];
                if value.is_empty() || value.contains(['<', '"', '\'', '`']) {
                    return None;
                }
                rest = &after[end..];
                Some(value)
            }
        } else {
            None
        };
        attributes.push((key, value));
    }
}

fn closing_tag(text: &str, name: &str) -> Option<(usize, usize)> {
    text.match_indices("</").find_map(|(start, _)| {
        let tag = html_tag(&text[start..])?;
        (tag.closing && tag.name.eq_ignore_ascii_case(name)).then_some((start, tag.len))
    })
}

// Only the img fallback of a picture is a loadable resource. A source may refer
// to an SVG, arbitrary host, or list of URLs. Never fetch it from the PR viewer.
fn html_media(text: &str, tag: &HtmlTag<'_>) -> Option<(usize, MarkdownImage)> {
    fn picture_or_img(text: &str, tag: &HtmlTag<'_>) -> Option<(usize, MarkdownImage)> {
        if !tag.closing && tag.is("img") {
            return Some((tag.len, html_image(tag)?));
        }
        if tag.closing || tag.self_closing || !tag.is("picture") {
            return None;
        }
        let mut tail = &text[tag.len..];
        let mut image = None;
        loop {
            tail = tail.trim_start();
            let child = html_tag(tail)?;
            if child.closing && child.is("picture") {
                return Some((text.len() - tail.len() + child.len, image?));
            } else if !child.closing && child.is("img") && image.is_none() {
                image = html_image(&child);
            } else if child.closing || !child.is("source") {
                return None;
            }
            tail = &tail[child.len..];
        }
    }
    if !tag.closing && !tag.self_closing && tag.is("a") {
        let tail = text[tag.len..].trim_start();
        let (len, mut image) = picture_or_img(tail, &html_tag(tail)?)?;
        let end = tail[len..].trim_start();
        let closing = html_tag(end)?;
        if !closing.closing || !closing.is("a") {
            return None;
        }
        image.link = tag.attr("href").map(decode_html_entities);
        Some((text.len() - end.len() + closing.len, image))
    } else {
        picture_or_img(text, tag)
    }
}

fn html_image(tag: &HtmlTag<'_>) -> Option<MarkdownImage> {
    let source = tag.attr("src")?.trim();
    if source.is_empty() {
        return None;
    }
    let width = tag.attr("width").map(str::trim).filter(|w| w.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|w| w.parse::<u32>().ok()).filter(|w| *w > 0);
    Some(MarkdownImage {
        source: decode_html_entities(source),
        alt: tag.attr("alt").map(decode_html_entities).unwrap_or_default(),
        width,
        link: None,
    })
}

fn hidden_html(text: &str, tag: &HtmlTag<'_>) -> Option<usize> {
    ["script", "style", "textarea", "title", "iframe", "object", "svg", "template"]
        .iter().any(|name| tag.is(name) && !tag.closing)
        .then(|| {
            if tag.self_closing {
                return tag.len;
            }
            closing_tag(&text[tag.len..], tag.name)
                .map_or(text.len(), |(end, len)| tag.len + end + len)
        })
}

/// Inert GitHub HTML read inline. Attributes are ignored except the href of a
/// paired anchor. The caller must enforce the same URL policy as Markdown links.
#[derive(Debug, PartialEq, Eq)]
pub enum InlineHtml<'a> {
    Ignored,
    Break,
    Styled { tag: &'a str, body: &'a str, href: Option<String> },
}

pub fn inline_html(text: &str) -> Option<(usize, InlineHtml<'_>)> {
    if let Some(tail) = text.strip_prefix("<!--") {
        return Some((tail.find("-->").map_or(text.len(), |end| end + 7), InlineHtml::Ignored));
    }
    let tag = html_tag(text)?;
    if let Some(len) = hidden_html(text, &tag) {
        return Some((len, InlineHtml::Ignored));
    }
    if !tag.closing && tag.is("br") {
        return Some((tag.len, InlineHtml::Break));
    }
    if !tag.closing && !tag.self_closing && [
        "a", "strong", "b", "em", "i", "s", "del", "sub", "sup", "small", "code",
        "h1", "h2", "h3", "h4", "h5", "h6",
    ].iter().any(|name| tag.is(name)) {
        let tail = &text[tag.len..];
        if let Some((end, len)) = closing_tag(tail, tag.name) {
            return Some((tag.len + end + len, InlineHtml::Styled {
                tag: tag.name,
                body: &tail[..end],
                href: tag.is("a").then(|| tag.attr("href").map(decode_html_entities)).flatten(),
            }));
        }
    }
    Some((tag.len, InlineHtml::Ignored))
}

pub fn decode_html_entities(mut text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    while let Some(amp) = text.find('&') {
        out.push_str(&text[..amp]);
        let tail = &text[amp + 1..];
        let end = tail.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'#').count();
        if tail.as_bytes().get(end) == Some(&b';') {
            let entity = &tail[..end];
            let decoded = match entity {
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "nbsp" => Some('\u{a0}'),
                _ => entity.strip_prefix('#').and_then(|n| {
                    let (digits, radix) = n.strip_prefix(['x', 'X']).map_or((n, 10), |hex| (hex, 16));
                    u32::from_str_radix(digits, radix).ok().and_then(char::from_u32)
                }),
            };
            if let Some(c) = decoded {
                out.push(c);
                text = &tail[end + 1..];
                continue;
            }
        }
        out.push('&');
        text = tail;
    }
    out.push_str(text);
    out
}

// MARK: Tables

/// `| :--- | :---: | ---: |` → alignments, or `None` if the line isn't a delimiter row.
fn delimiter_row(line: &str) -> Option<Vec<TableAlignment>> {
    let t = trim_ws(line);
    if !(t.contains('|') || t.contains(':')) || !t.contains('-') {
        return None;
    }
    let mut cells: Vec<&str> = t.split('|').map(trim_ws).collect();
    if t.starts_with('|') {
        cells.remove(0);
    }
    if t.ends_with('|') && !cells.is_empty() {
        cells.pop();
    }
    if cells.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(cells.len());
    for c in cells {
        let left = c.starts_with(':');
        let right = c.ends_with(':') && c.chars().count() > 1;
        let dashes = &c[usize::from(left)..c.len() - usize::from(right)];
        if dashes.is_empty() || !dashes.chars().all(|x| x == '-') {
            return None;
        }
        out.push(match (left, right) {
            (true, true) => TableAlignment::Center,
            (true, false) => TableAlignment::Left,
            (false, true) => TableAlignment::Right,
            (false, false) => TableAlignment::None,
        });
    }
    // A lone `---` is a rule or a setext underline, not a one-column table.
    if !t.contains('|') {
        return None;
    }
    Some(out)
}

/// Splits a row without touching closed code spans or image attributes.
fn split_cells(row: &str) -> Vec<String> {
    let mut rest = trim_ws(row);
    rest = rest.strip_prefix("|").unwrap_or(rest);
    if rest.ends_with("|") && !rest.ends_with("\\|") {
        rest = &rest[..rest.len() - 1];
    }
    let mut cells = Vec::new();
    let mut cell = String::new();
    while !rest.is_empty() {
        let len = if let Some(len) = code_span_len(rest) {
            cell.push_str(&rest[..len]);
            len
        } else if let Some(tag) = html_tag(rest) {
            if tag.name.eq_ignore_ascii_case("br") && !tag.closing && tag.attributes.is_empty() {
                cell.push('\n');
            } else {
                cell.push_str(&rest[..tag.len]);
            }
            tag.len
        } else if rest.starts_with("\\|") {
            cell.push('|');
            2
        } else if rest.starts_with("|") {
            cells.push(trim_ws(&cell).to_string());
            cell.clear();
            1
        } else {
            let len = inline_char_len(rest);
            cell.push_str(&rest[..len]);
            len
        };
        rest = &rest[len..];
    }
    cells.push(trim_ws(&cell).to_string());
    cells
}

// MARK: Helpers

/// Swift's `CharacterSet.whitespaces`: whitespace other than line breaks.
fn is_ws(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn trim_ws(s: &str) -> &str {
    s.trim_matches(is_ws)
}

fn leading_spaces(s: &str) -> usize {
    s.bytes().take_while(|&b| b == b' ').count()
}

fn drop_spaces(s: &str, n: usize) -> &str {
    &s[n.min(leading_spaces(s))..]
}

fn expand_leading_tabs(s: &str) -> String {
    if !(s.starts_with('\t') || (s.starts_with(' ') && s.contains('\t'))) {
        return s.to_string();
    }
    let mut out = String::new();
    let mut idx = 0;
    for b in s.bytes() {
        match b {
            b'\t' => out.push_str(&" ".repeat(4 - out.len() % 4)),
            b' ' => out.push(' '),
            _ => break,
        }
        idx += 1;
    }
    out.push_str(&s[idx..]);
    out
}

#[cfg(test)]
mod github_tests;

#[cfg(test)]
mod tests {
    use super::MarkdownBlock::*;
    use super::*;

    fn parse(s: &str) -> Vec<MarkdownBlock> {
        MarkdownParser::parse(s)
    }
    fn p(s: &str) -> MarkdownBlock {
        Paragraph(s.into())
    }
    fn h(level: usize, s: &str) -> MarkdownBlock {
        Heading { level, text: s.into() }
    }
    fn code(lang: Option<&str>, s: &str) -> MarkdownBlock {
        Code { language: lang.map(Into::into), text: s.into() }
    }
    fn item(text: &str, checked: Option<bool>) -> MarkdownListItem {
        MarkdownListItem { checked, blocks: vec![p(text)] }
    }
    fn table(b: &[MarkdownBlock], i: usize) -> Option<&MarkdownTable> {
        match b.get(i) {
            Some(Table(t)) => Some(t),
            _ => None,
        }
    }
    fn list(b: &[MarkdownBlock], i: usize) -> Option<&MarkdownList> {
        match b.get(i) {
            Some(List(l)) => Some(l),
            _ => None,
        }
    }
    fn rows(r: &[&[&str]]) -> Vec<Vec<String>> {
        r.iter().map(|row| row.iter().map(|s| s.to_string()).collect()).collect()
    }
    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    // MARK: MarkdownAndKeysTests

    #[test]
    fn mixed_document() {
        let md = "# Title\nFirst line\nsecond line\n\n```swift\nlet x = 1\n```\n\n```suggestion\nlet y = 2\n```\n> quoted\n> more\n- a\n- b\n1. one\n2) two\n- [ ] todo\n- [x] done\n---\n### Small";
        assert_eq!(
            parse(md),
            vec![
                h(1, "Title"),
                p("First line\nsecond line"),
                code(Some("swift"), "let x = 1"),
                Suggestion("let y = 2".into()),
                Quote(vec![p("quoted\nmore")]),
                List(MarkdownList::new(false, vec![item("a", None), item("b", None)])),
                List(MarkdownList::new(true, vec![item("one", None), item("two", None)])),
                List(MarkdownList::new(false, vec![item("todo", Some(false)), item("done", Some(true))])),
                Rule,
                h(3, "Small"),
            ]
        );
    }

    #[test]
    fn edge_cases() {
        assert_eq!(parse(""), vec![]);
        assert_eq!(parse("#nospace"), vec![p("#nospace")]);
        assert_eq!(parse("a\r\nb\r\n\r\nc"), vec![p("a\nb"), p("c")]);
        assert_eq!(parse("```\nunterminated\ncode"), vec![code(None, "unterminated\ncode")]);
        assert_eq!(parse("~~~\nx\n~~~"), vec![code(None, "x")]);
        assert_eq!(parse("```suggestion\n```"), vec![Suggestion(String::new())]);
        assert_eq!(
            parse("- [ ] a\n- b"),
            vec![List(MarkdownList::new(false, vec![item("a", Some(false)), item("b", None)]))]
        );
    }

    #[test]
    fn suggestion_template_round_trips() {
        let t = MarkdownParser::suggestion_template(&["a", "  b"]);
        assert_eq!(t, "```suggestion\na\n  b\n```");
        assert_eq!(parse(&t), vec![Suggestion("a\n  b".into())]);
    }

    // MARK: Tables

    #[test]
    fn basic_table_with_alignment() {
        let b = parse("| Left | Center | Right | None |\n|:-----|:------:|------:|------|\n| a | **b** | `c` | d |");
        assert_eq!(b.len(), 1);
        let t = table(&b, 0).unwrap();
        assert_eq!(t.header, strs(&["Left", "Center", "Right", "None"]));
        assert_eq!(
            t.alignments,
            vec![TableAlignment::Left, TableAlignment::Center, TableAlignment::Right, TableAlignment::None]
        );
        assert_eq!(t.rows, rows(&[&["a", "**b**", "`c`", "d"]]));
        assert_eq!(t.column_count(), 4);
    }

    #[test]
    fn missing_outer_pipes_and_ragged_rows() {
        let b = parse("a | b | c\n--|---|--\n1 | 2\n1 | 2 | 3 | 4\n| only |");
        let t = table(&b, 0).unwrap();
        assert_eq!(t.header, strs(&["a", "b", "c"]));
        assert_eq!(t.rows, rows(&[&["1", "2", ""], &["1", "2", "3"], &["only", "", ""]]));
    }

    #[test]
    fn escaped_pipes_and_pipes_in_code() {
        let b = parse(
            "| Expr | Meaning |\n|---|---|\n| `a | b` | bitwise or |\n| a \\| b | escaped |\n| `x` | unclosed ` tick | extra |",
        );
        let t = table(&b, 0).unwrap();
        assert_eq!(t.rows[0], strs(&["`a | b`", "bitwise or"]));
        assert_eq!(t.rows[1], strs(&["a | b", "escaped"]));
        assert_eq!(t.rows[2], strs(&["`x`", "unclosed ` tick"]));
    }

    #[test]
    fn header_and_delimiter_counts_must_match() {
        let b = parse("| a | b | c |\n|---|---|");
        assert!(table(&b, 0).is_none());
        assert!(b.iter().all(|x| matches!(x, Paragraph(_))));
    }

    #[test]
    fn table_ends_at_blank_line_and_before_list() {
        let b = parse("| k | v |\n|---|---|\n| 1 | 2 |\n- after\n- list\n\ntail");
        assert_eq!(table(&b, 0).unwrap().rows, rows(&[&["1", "2"]]));
        assert_eq!(list(&b, 1).unwrap().items.len(), 2);
        assert_eq!(b.last(), Some(&p("tail")));
    }

    #[test]
    fn table_interrupts_paragraph() {
        let b = parse("Values:\n| a | b |\n|---|---|\n| 1 | 2 |");
        assert_eq!(b.first(), Some(&p("Values:")));
        assert_eq!(table(&b, 1).unwrap().header, strs(&["a", "b"]));
    }

    #[test]
    fn br_tags_become_line_breaks_in_cells() {
        let b = parse("| a |\n|---|\n| one<br>two<br/>three<BR />four |");
        assert_eq!(table(&b, 0).unwrap().rows, rows(&[&["one\ntwo\nthree\nfour"]]));
    }

    #[test]
    fn lone_dashes_are_not_a_table() {
        assert_eq!(parse("a\n---"), vec![h(2, "a")]);
        assert_eq!(parse("---"), vec![Rule]);
    }

    #[test]
    fn every_streaming_prefix_parses() {
        let full = "| Значение | Где пишется | Когда |\n|---|---|---|\n| KICKED | src/domain/affiliates/kickAffiliate.ts:33 | Оператор кикает аффилиата |\n| REINSTATED | src/domain/affiliates/reinstateAffiliate.ts:18 | Оператор восстанавливает |";
        for (idx, _) in full.char_indices() {
            let _ = parse(&full[..idx]);
        }
        assert_eq!(table(&parse(full), 0).unwrap().rows.len(), 2);
        // Half a delimiter row is a (body-less) table as soon as every column has a dash.
        assert_eq!(table(&parse("| a | b |\n|---|-"), 0).unwrap().rows, Vec::<Vec<String>>::new());
        // Half a body row is padded.
        assert_eq!(table(&parse("| a | b |\n|---|---|\n| x"), 0).unwrap().rows, rows(&[&["x", ""]]));
    }

    // MARK: Code fences

    #[test]
    fn language_and_info_string() {
        assert_eq!(parse("```swift title=x\nlet a = 1\n```"), vec![code(Some("swift"), "let a = 1")]);
        assert_eq!(parse("````\n```\ninner\n```\n````"), vec![code(None, "```\ninner\n```")]);
    }

    #[test]
    fn closing_fence_must_be_bare_and_long_enough() {
        assert_eq!(parse("```\na\n```swift\nb\n```"), vec![code(None, "a\n```swift\nb")]);
        assert_eq!(parse("~~~~\na\n~~~\n~~~~"), vec![code(None, "a\n~~~")]);
        assert_eq!(parse("~~~\na\n```\n~~~"), vec![code(None, "a\n```")]);
    }

    #[test]
    fn unterminated_fence_keeps_everything() {
        assert_eq!(
            parse("text\n```ts\nconst a = 1\n\n| not | a table |"),
            vec![p("text"), code(Some("ts"), "const a = 1\n\n| not | a table |")]
        );
        assert_eq!(parse("```"), vec![code(None, "")]);
    }

    #[test]
    fn markdown_inside_code_is_literal() {
        assert_eq!(
            parse("```md\n# not heading\n- not list\n<!-- kept -->\n```"),
            vec![code(Some("md"), "# not heading\n- not list\n<!-- kept -->")]
        );
    }

    #[test]
    fn indented_fence_strips_its_indent() {
        assert_eq!(parse("  ```\n  a\n    b\n  ```"), vec![code(None, "a\n  b")]);
    }

    #[test]
    fn inline_triple_backticks_are_not_a_fence() {
        assert_eq!(parse("```x``` is inline"), vec![p("```x``` is inline")]);
    }

    // MARK: Lists

    #[test]
    fn nested_lists_with_two_three_and_four_spaces() {
        let b = parse("- a\n  - a1\n    - a1x\n- b\n1. one\n   - one-a\n2. two\n    1. two-1");
        let outer = list(&b, 0).unwrap();
        assert!(!outer.ordered && outer.items.len() == 2);
        let a = &outer.items[0].blocks;
        assert_eq!(a.first(), Some(&p("a")));
        let a1 = list(a, 1).unwrap();
        assert_eq!(a1.items[0].blocks.first(), Some(&p("a1")));
        assert_eq!(list(&a1.items[0].blocks, 1).unwrap().items[0].blocks, vec![p("a1x")]);
        let ordered = list(&b, 1).unwrap();
        assert!(ordered.ordered && ordered.items.len() == 2);
        assert_eq!(list(&ordered.items[0].blocks, 1).unwrap().items[0].blocks, vec![p("one-a")]);
        let two1 = list(&ordered.items[1].blocks, 1).unwrap();
        assert!(two1.ordered);
        assert_eq!(two1.items[0].blocks, vec![p("two-1")]);
    }

    #[test]
    fn two_space_nesting_under_ordered_item() {
        let b = parse("1. top\n  - child\n2. next");
        let l = list(&b, 0).unwrap();
        assert_eq!(l.items.len(), 2);
        assert_eq!(list(&l.items[0].blocks, 1).unwrap().items[0].blocks, vec![p("child")]);
    }

    #[test]
    fn start_number_and_lazy_continuation() {
        let b = parse("3. three\ncontinued\n4. four");
        let l = list(&b, 0).unwrap();
        assert_eq!(l.start, 3);
        let blocks: Vec<_> = l.items.iter().map(|i| i.blocks.clone()).collect();
        assert_eq!(blocks, vec![vec![p("three\ncontinued")], vec![p("four")]]);
    }

    #[test]
    fn loose_list_and_paragraph_after_blank() {
        let b = parse("- a\n\n- b\n\n  more b\n\nafter");
        let l = list(&b, 0).unwrap();
        let blocks: Vec<_> = l.items.iter().map(|i| i.blocks.clone()).collect();
        assert_eq!(blocks, vec![vec![p("a")], vec![p("b"), p("more b")]]);
        assert_eq!(b.last(), Some(&p("after")));
    }

    #[test]
    fn code_and_table_inside_items() {
        let b = parse("- step:\n  ```sh\n  make\n  ```\n- table:\n  | a | b |\n  |---|---|\n  | 1 | 2 |");
        let l = list(&b, 0).unwrap();
        assert_eq!(l.items[0].blocks, vec![p("step:"), code(Some("sh"), "make")]);
        assert_eq!(table(&l.items[1].blocks, 1).unwrap().rows, rows(&[&["1", "2"]]));
    }

    #[test]
    fn task_items_mix_with_plain_items() {
        let b = parse("- [x] done\n- [ ] todo\n- plain\n- [X]");
        let l = list(&b, 0).unwrap();
        let checked: Vec<_> = l.items.iter().map(|i| i.checked).collect();
        assert_eq!(checked, vec![Some(true), Some(false), None, Some(true)]);
        assert_eq!(l.items[3].blocks, vec![]);
    }

    #[test]
    fn markers_that_are_not_lists() {
        assert_eq!(parse("**bold** start"), vec![p("**bold** start")]);
        assert_eq!(parse("-1 is negative"), vec![p("-1 is negative")]);
        assert_eq!(parse("* * *"), vec![Rule]);
        // An ordered item not starting at 1 doesn't interrupt a paragraph.
        assert_eq!(parse("in 2024\n2. not a list"), vec![p("in 2024\n2. not a list")]);
        assert!(list(&parse("text\n- interrupts"), 1).is_some());
    }

    #[test]
    fn different_list_types_split() {
        let b = parse("- a\n1. b");
        assert!(!list(&b, 0).unwrap().ordered);
        assert!(list(&b, 1).unwrap().ordered);
    }

    // MARK: Misc

    #[test]
    fn quotes_nest_and_contain_blocks() {
        let b = parse("> # Title\n> - a\n> > inner\nlazy");
        let Some(Quote(q)) = b.first() else { panic!("no quote") };
        assert_eq!(q.first(), Some(&h(1, "Title")));
        assert!(list(q, 1).is_some());
        let Some(Quote(inner)) = q.last() else { panic!("no inner quote") };
        assert_eq!(inner, &vec![p("inner\nlazy")]);
    }

    #[test]
    fn headings_variants() {
        assert_eq!(parse("## Title ##"), vec![h(2, "Title")]);
        assert_eq!(parse("#"), vec![h(1, "")]);
        assert_eq!(parse("####### seven"), vec![p("####### seven")]);
        assert_eq!(parse("Big\n==="), vec![h(1, "Big")]);
        assert_eq!(parse("C# is a language"), vec![p("C# is a language")]);
        assert_eq!(parse("# C#"), vec![h(1, "C#")]);
    }

    #[test]
    fn html_comments_are_hidden() {
        assert_eq!(parse("<!-- template\nhint -->\nBody"), vec![p("Body")]);
        assert_eq!(parse("Body\n<!-- never closed\nhidden"), vec![p("Body")]);
    }

    #[test]
    fn tabs_and_cr_lines() {
        assert_eq!(parse("-\ta\r\n\t- b"), parse("- a\n    - b"));
        assert_eq!(parse("a\rb"), vec![p("a\nb")]);
    }

    #[test]
    fn deep_nesting_does_not_blow_the_stack() {
        let deep = "> ".repeat(500) + "x";
        assert!(!parse(&deep).is_empty());
        let deep_list: Vec<String> = (0..300).map(|i| format!("{}- l{}", "  ".repeat(i), i)).collect();
        assert!(list(&parse(&deep_list.join("\n")), 0).is_some());
    }

    /// The reply from the bug report: a paragraph, a table, a list, paragraphs.
    #[test]
    fn claude_reply_from_screenshot() {
        let md = "В AffiliateEventType (prisma/schema.prisma:202) четыре значения:

| Значение | Где пишется | Когда |
|---|---|---|
| KICKED | src/domain/affiliates/kickAffiliate.ts:33 | Оператор кикает аффилиата (status → KICKED) |
| REINSTATED | src/domain/affiliates/reinstateAffiliate.ts:18 | Оператор восстанавливает кикнутого аффилиата |
| TIER_CHANGED | src/domain/affiliates/updateAffiliateTier.ts:29 | Оператор меняет currentTierIndex |
| REFERRAL_BOUND | src/domain/graph/bindReferral.ts:29 | **Новое в этом PR.** Оператор привязал юзера. В payload лежит `{ referredUserId, reason }` |

Откуда они в базе:

- Первые три появились в init-миграции: `prisma/migrations/20260721150000_init/migration.sql:20`.
- REFERRAL_BOUND добавляет миграция `prisma/migrations/20261103120000_referral_bound_event/migration.sql:2` через `ALTER TYPE … ADD VALUE`.

В OpenAPI-схеме админки enum дописан вручную, в `src/routes/admin.ts:131`.

Не путать с HqEventType.";
        let b = parse(md);
        assert_eq!(b.len(), 6);
        assert_eq!(b[0], p("В AffiliateEventType (prisma/schema.prisma:202) четыре значения:"));
        let t = table(&b, 1).unwrap();
        assert_eq!(t.header, strs(&["Значение", "Где пишется", "Когда"]));
        assert_eq!(t.rows.len(), 4);
        assert_eq!(t.rows[3][0], "REFERRAL_BOUND");
        assert!(t.rows[3][2].ends_with("`{ referredUserId, reason }`"));
        assert_eq!(b[2], p("Откуда они в базе:"));
        assert_eq!(list(&b, 3).unwrap().items.len(), 2);
        assert_eq!(b[5], p("Не путать с HqEventType."));
    }

    #[test]
    fn random_input_never_traps() {
        let pieces = [
            "|", "-", ":", "`", "```", "~~~", ">", "#", " ", "  ", "\n", "\t", "1.", "*", "[x]", "a", "Ж", "<!--",
            "-->", "\\", "<br>", "\r", "\u{3000}",
        ];
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2000 {
            let len = (next() % 60) as usize;
            let s: String = (0..len).map(|_| pieces[(next() % pieces.len() as u64) as usize]).collect();
            let _ = parse(&s);
        }
    }
}
