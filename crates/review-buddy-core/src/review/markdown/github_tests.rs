use super::{MarkdownBlock, MarkdownImage, MarkdownListItem, MarkdownParser, inline_images};
use MarkdownBlock::*;

#[test]
fn details_contain_normal_markdown_and_default_to_closed() {
    let text = concat!(
        "Intro\n<details>\n<summary>Build **output**</summary>\n\n",
        "### Status\n- [x] Built\n  - [ ] Shipped\n\n",
        "<details open>\n\nLogs\n</details>\n\n",
        "```suggestion\nreplace()\n```\n</details>\nTail",
    );
    let doc = MarkdownParser::parse(text);
    let [
        Paragraph(intro),
        Details {
            summary,
            open,
            blocks,
        },
        Paragraph(tail),
    ] = doc.as_slice()
    else {
        panic!("unexpected blocks: {doc:?}");
    };
    assert_eq!(
        (intro.as_str(), summary.as_str(), *open, tail.as_str()),
        ("Intro", "Build **output**", false, "Tail")
    );
    let [
        Heading { level: 3, .. },
        List(list),
        Details {
            summary,
            open: true,
            blocks,
        },
        Suggestion(suggestion),
    ] = blocks.as_slice()
    else {
        panic!("unexpected disclosure contents: {blocks:?}")
    };
    assert_eq!(list.items[0].checked, Some(true));
    let List(nested) = &list.items[0].blocks[1] else {
        panic!("missing nested list")
    };
    assert_eq!(nested.items[0].checked, Some(false));
    assert!(summary.is_empty());
    assert_eq!(blocks, &[Paragraph("Logs".into())]);
    assert_eq!(suggestion, "replace()");
}

#[test]
fn compact_and_multiline_details_keep_summary_markup() {
    let expected = vec![Details {
        summary: "See `</summary>`".into(),
        open: true,
        blocks: vec![Paragraph("Body".into())],
    }];
    assert_eq!(
        MarkdownParser::parse("<DETAILS OPEN><summary>See `</summary>`</summary>Body</DETAILS>"),
        expected,
    );
    assert_eq!(
        MarkdownParser::parse(
            "<details open>\n<summary>\nSee `</summary>`\n</summary>\nBody\n</details>"
        ),
        expected,
    );
}

#[test]
fn details_do_not_end_inside_fences_or_comments() {
    let text = "<details>\n<summary>Details</summary>\n```html\n</details>\n<img src='x'>\n```\n<!--\n</details>\n-->\n</details>\nAfter";
    let blocks = MarkdownParser::parse(text);
    assert_eq!(
        blocks,
        vec![
            Details {
                summary: "Details".into(),
                open: false,
                blocks: vec![Code {
                    language: Some("html".into()),
                    text: "</details>\n<img src='x'>".into()
                }],
            },
            Paragraph("After".into()),
        ]
    );
    assert!(matches!(
        MarkdownParser::parse("```\n<details>\n</details>\n```").as_slice(),
        [Code { .. }]
    ));
}

#[test]
fn list_after_paragraph_keeps_nested_task_structure() {
    let blocks = MarkdownParser::parse(
        "What changed\n- Added screen\n  - [x] Preview\n    - [ ] Try it\n  - Plain\n- Kept history\n\nDone",
    );
    let [Paragraph(_), List(list), Paragraph(_)] = blocks.as_slice() else {
        panic!("{blocks:?}")
    };
    assert_eq!(list.items.len(), 2);
    let [Paragraph(_), List(children)] = list.items[0].blocks.as_slice() else {
        panic!("expected children")
    };
    assert_eq!(children.items.len(), 2);
    assert_eq!(children.items[0].checked, Some(true));
    assert_eq!(children.items[1].checked, None);
    let [Paragraph(_), List(child)] = children.items[0].blocks.as_slice() else {
        panic!("expected child")
    };
    assert_eq!(child.items[0].checked, Some(false));
}

#[test]
fn bot_tasks_keep_labels_after_hidden_html_comments() {
    let blocks = MarkdownParser::parse(concat!(
        "> [!IMPORTANT]\n>\n> - [ ] <!-- hidden action --> Retry review\n\n",
        "- [x] <!-- marker --> <!-- second marker --> **Autofix** completed.\n",
        "- [ ] <!--\n  multiline metadata\n  --> Request a review\n\n",
        "After the tasks.",
    ));
    let [Quote(quote), List(tasks), Paragraph(after)] = blocks.as_slice() else {
        panic!("{blocks:?}");
    };
    let [Paragraph(_), List(quoted_tasks)] = quote.as_slice() else {
        panic!("{quote:?}");
    };
    let check = |task: &MarkdownListItem, checked, text: &str| {
        assert_eq!(task.checked, Some(checked));
        assert_eq!(task.blocks, [Paragraph(text.into())]);
    };
    check(&quoted_tasks.items[0], false, "Retry review");
    check(&tasks.items[0], true, "**Autofix** completed.");
    check(&tasks.items[1], false, "Request a review");
    assert_eq!(after, "After the tasks.");
    assert_eq!(
        MarkdownParser::parse("<!-- metadata --> Body\n\n<!-- unclosed\nHidden"),
        [Paragraph("Body".into())],
    );
}

#[test]
fn table_cells_keep_side_by_side_images_and_utf8_ranges() {
    let html = r#"<IMG alt='До | после > 2 <br> &amp; ещё' WIDTH = "320" src='https://example.test/a.png?x=1&amp;y=2' onerror='ignore()' />"#;
    let md = r#"![猫 \[2\]](<https://example.test/b(2).png> "Title")"#;
    let text = format!(
        "| Before | After |\n|---|---|\n| 🎨 {html} {md} | <img src=https://example.test/c.png width=90 alt=ok> |"
    );
    let doc = MarkdownParser::parse(&text);
    let [Table(table)] = doc.as_slice() else {
        panic!("{doc:?}")
    };
    let first = &table.rows[0][0];
    let second = &table.rows[0][1];
    let images = inline_images(first);
    assert_eq!(images.len(), 2);
    assert_eq!(&first[images[0].0.clone()], html);
    assert_eq!(&first[images[1].0.clone()], md);
    assert_eq!(
        images[0].1,
        MarkdownImage {
            source: "https://example.test/a.png?x=1&y=2".into(),
            alt: "До | после > 2 <br> & ещё".into(),
            width: Some(320),
            link: None,
        }
    );
    assert_eq!(
        images[1].1,
        MarkdownImage {
            source: "https://example.test/b(2).png".into(),
            alt: "猫 [2]".into(),
            width: None,
            link: None,
        }
    );
    assert_eq!(inline_images(second)[0].1.width, Some(90));
}

#[test]
fn linked_picture_uses_only_the_img_fallback() {
    let markup = concat!(
        r#"<a href="https://example.test/guide?view=1&amp;mode=2"><picture>"#,
        r#"<source media="(prefers-color-scheme: dark)" srcset="https://example.test/dark.svg">"#,
        r#"<source srcset="https://example.test/light.svg">"#,
        r#"<img alt="Open report" src="https://example.test/report.png" width="160">"#,
        "</picture></a>",
    );
    let doc = format!("Before {markup} after");
    let (range, image) = &inline_images(&doc)[0];
    assert_eq!(&doc[range.clone()], markup);
    assert_eq!(image.source, "https://example.test/report.png");
    assert_eq!(image.alt, "Open report");
    assert_eq!(image.width, Some(160));
    assert_eq!(image.link.as_deref(), Some("https://example.test/guide?view=1&mode=2"));
}

#[test]
fn code_comments_and_untrusted_attributes_do_not_create_images() {
    let text = concat!(
        "`` literal ` ![code](x) <img src='x'> `` \\![escaped](x) \\<img src='x'> ",
        "<!-- ![hidden](x) --> <script>const text = '<img src=x>';</script> ",
        "<div title=\"<img src=x>\">plain</div> <img src='' missing> ",
        "![visible](https://example.test/x(a).png) <img src=ok width=12%>",
    );
    let images = inline_images(text);
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].1.source, "https://example.test/x(a).png");
    assert_eq!(images[1].1.width, None);
    let doc = MarkdownParser::parse("| a |\n|---|\n| `<br> ![literal](x)` |");
    let Table(table) = &doc[0] else {
        panic!("{doc:?}")
    };
    assert_eq!(table.rows[0][0], "`<br> ![literal](x)`");
    assert!(inline_images(&table.rows[0][0]).is_empty());
}

#[test]
fn every_streaming_prefix_is_safe() {
    let image = "<img src='https://example.test/a.png' alt=\"é > ![fake](x)\" width=200>";
    for (end, _) in image.char_indices() {
        assert!(
            inline_images(&image[..end]).is_empty(),
            "{:?}",
            &image[..end]
        );
    }
    let markdown = "![説明](https://example.test/a(b).png)";
    for (end, _) in markdown.char_indices() {
        assert!(
            inline_images(&markdown[..end]).is_empty(),
            "{:?}",
            &markdown[..end]
        );
    }
    let disclosure = format!("<details open>\n<summary>中文</summary>\n{image}\n</details>");
    for (end, _) in disclosure.char_indices() {
        assert!(!MarkdownParser::parse(&disclosure[..end]).is_empty() || end == 0);
    }
}
