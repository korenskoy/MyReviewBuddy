use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

use gpui::{
    div, prelude::*, px, transparent_black, AnyElement, ClipboardItem, Context, Div, Entity,
    Focusable, FontWeight, PromptLevel, SharedString, Stateful, Subscription, Window,
};
use review_buddy_core::{
    diff::layout::{InlineBlockKind, InlineBlockRef},
    review::markdown::MarkdownParser,
    CodeAnchor, DiffSide, PRRef, ReviewEvent, ReviewThread,
};

use crate::{
    app::AppState,
    pr_store::{Composer, ComposerKind, PRStore, TaskState},
};

use super::{
    controls::{button, ButtonKind, Palette},
    i18n::{is_russian, plural, t},
    markdown_media::{avatar, MarkdownMedia},
    settings::font::CodeTypography,
    shell::ReviewBuddyWindow,
    text_editor::{TextEditor, TextEditorEvent},
};

#[path = "review_markdown.rs"]
pub(crate) mod markdown;

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "review_tests.rs"]
mod tests;

#[derive(Default)]
pub(crate) struct ViewState {
    pr: Option<PRRef>,
    body: Option<EditorSlot>,
    composers: HashMap<String, EditorSlot>,
    expanded_resolved: HashSet<String>,
}

struct EditorSlot {
    editor: Entity<TextEditor>,
    _subscription: Subscription,
}

impl ViewState {
    fn sync_pr(&mut self, store: &PRStore) {
        if self.pr.as_ref() != Some(&store.pr_ref) {
            self.pr = Some(store.pr_ref.clone());
            self.body = None;
            self.composers.clear();
            self.expanded_resolved.clear();
        }
    }

    fn resolved_expanded(&mut self, store: &PRStore, thread: &ReviewThread) -> bool {
        if !thread.is_resolved {
            self.expanded_resolved.remove(&thread.id);
            return false;
        }
        if self.expanded_resolved.contains(&thread.id) {
            return true;
        }
        // Navigation sets the focused thread. A keyboard reply can start while the row is folded.
        if store.focused_thread_id.as_deref() == Some(&thread.id)
            || store.composers.values().any(|draft| {
                draft.wants_focus
                    && matches!(&draft.kind,
                        ComposerKind::Reply { thread_id } | ComposerKind::Edit { thread_id, .. }
                            if thread_id == &thread.id)
                    && !store.draft_is_stale(draft)
            })
        {
            self.expanded_resolved.insert(thread.id.clone());
            return true;
        }
        false
    }
}

fn action(
    id: &'static str,
    label: &'static str,
    kind: ButtonKind,
    p: Palette,
    store: &PRStore,
    cx: &Context<ReviewBuddyWindow>,
    on_click: impl Fn(&mut PRStore) + 'static,
) -> Stateful<Div> {
    let pr = store.pr_ref.clone();
    button(id, label, kind, p).debug_selector(|| id.to_owned()).on_click(cx.listener(
        move |root, _, _, cx| {
            if let Some(store) = active_store(&mut root.state, &pr) {
                on_click(store);
                cx.notify();
            }
        },
    ))
}

fn active_store<'a>(app: &'a mut AppState, pr: &PRRef) -> Option<&'a mut PRStore> {
    (app.current.as_ref() == Some(pr)).then(|| app.prs.get_mut(pr)).flatten()
}

fn stack() -> Div {
    div().w_full().min_w_0().flex().flex_col().gap_2()
}

fn bar() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn submit_hint(p: Palette) -> Div {
    div().text_color(p.muted).child(if cfg!(target_os = "macos") { "⌘↵" } else { "Ctrl+Enter" })
}

fn card(p: Palette) -> Div {
    stack().p_3().border_1().border_color(p.border).rounded_md().bg(p.panel).text_color(p.text)
}

fn inline_panel(p: Palette) -> Div {
    stack()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(p.border)
        .bg(p.panel)
        .text_color(p.text)
}

fn quiet_button(button: Stateful<Div>, p: Palette) -> Stateful<Div> {
    button
        .bg(transparent_black())
        .border_color(transparent_black())
        .text_color(p.muted)
        .h(px(24.))
}

fn copy_button(id: &'static str, label: &'static str, value: &str, p: Palette) -> Stateful<Div> {
    let value = value.to_owned();
    button(id, label, ButtonKind::Normal, p)
        .debug_selector(|| id.into())
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
        })
}

fn thread_anchor(thread: &ReviewThread) -> Option<CodeAnchor> {
    let line = thread.line.or(thread.original_line)?;
    Some(CodeAnchor::new(thread.path.clone(), thread.side, thread.start_line.unwrap_or(line), line))
}

fn suggestion_lines(store: &PRStore, thread: &ReviewThread) -> Vec<String> {
    let Some(end) = thread.line.filter(|_| !thread.is_outdated) else { return vec![] };
    let anchor =
        CodeAnchor::new(thread.path.clone(), thread.side, thread.start_line.unwrap_or(end), end);
    let lines = store.lines_for(&anchor);
    let count = anchor.end_line.saturating_sub(anchor.start_line).saturating_add(1);
    if usize::try_from(count) == Ok(lines.len()) {
        lines
    } else {
        vec![]
    }
}

fn location(anchor: &CodeAnchor) -> String {
    let side = if anchor.side == DiffSide::Left {
        t("base", "база")
    } else {
        t("head", "версия PR")
    };
    if anchor.is_multiline() {
        format!("{} · {side} {}–{}", anchor.path, anchor.start_line, anchor.end_line)
    } else {
        format!("{} · {side} {}", anchor.path, anchor.start_line)
    }
}

pub(crate) fn render_inline_block(
    view: &mut ViewState,
    block: &InlineBlockRef,
    store: &PRStore,
    media: Option<&MarkdownMedia>,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    inline_block(view, block, store, media, Palette::for_window(window), window, cx)
}

fn inline_block(
    view: &mut ViewState,
    block: &InlineBlockRef,
    store: &PRStore,
    media: Option<&MarkdownMedia>,
    p: Palette,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    view.sync_pr(store);
    let content = match block.kind {
        InlineBlockKind::Composer => {
            let Some(draft) = store.composers.get(&block.id) else {
                return div().into_any_element();
            };
            inline_panel(p)
                .child(composer(view, store, draft, p, window, cx))
                .into_any_element()
        }
        InlineBlockKind::ReviewThread => {
            let Some(thread) = store.threads.get(&block.id) else {
                return div().into_any_element();
            };
            thread_card(view, store, thread, media, p, window, cx)
        }
        _ => return div().into_any_element(),
    };
    div()
        .id(SharedString::from(block.id.clone()))
        .w_full()
        .min_w_0()
        .max_w(px(784.))
        .px_3()
        .py_1()
        .child(content)
        .into_any_element()
}

fn thread_card(
    view: &mut ViewState,
    store: &PRStore,
    thread: &ReviewThread,
    media: Option<&MarkdownMedia>,
    p: Palette,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    let expanded = view.resolved_expanded(store, thread);
    if thread.is_resolved && !expanded {
        return resolved_header(store, thread, false, p, cx).into_any_element();
    }

    let code = CodeTypography::from_settings(&store.services.settings(), window);
    let mut panel = inline_panel(p)
        .debug_selector(|| format!("review-thread-{}", thread.id))
        .when(expanded, |panel| {
            panel.child(resolved_header(store, thread, true, p, cx))
        })
        .when(thread.is_outdated && !expanded, |panel| {
            panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted)
                    .child(t("Outdated", "Устарело")),
            )
        });
    let original = std::cell::OnceCell::new();
    for comment in &thread.comments {
        let identity = bar()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .child(avatar(
                        media,
                        &comment.id,
                        &comment.author,
                        comment.author_avatar_url.as_deref(),
                        p,
                    ))
                    .child(
                        div()
                            .debug_selector(|| format!("review-author-{}", comment.id))
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("@{}", comment.author)),
                    ),
            )
            .when(comment.is_pending, |identity| {
                identity.child(
                    div()
                        .debug_selector(|| format!("review-pending-{}", comment.id))
                        .text_color(p.accent)
                        .child(t("Pending review", "Ревью не опубликовано")),
                )
            });
        let mut tools = bar().gap_1();
        let edit = store.composer_for_edit(&comment.id);
        if comment.viewer_did_author && edit.is_none() {
            let (thread_id, comment_id) = (thread.id.clone(), comment.id.clone());
            let edit_button = action(
                "edit-comment",
                t("Edit", "Изменить"),
                ButtonKind::Normal,
                p,
                store,
                cx,
                move |store| {
                    if let Some(comment) = store
                        .threads
                        .get(&thread_id)
                        .and_then(|thread| {
                            thread
                                .comments
                                .iter()
                                .find(|c| c.id == comment_id && c.viewer_did_author)
                        })
                        .cloned()
                    {
                        if store.composer_for_edit(&comment.id).is_none() {
                            store.start_edit(&thread_id, &comment);
                        }
                    }
                },
            );
            tools = tools.child(quiet_button(edit_button, p));
        }
        if comment.viewer_did_author && !store.review_mutation_running() {
            let (thread_id, comment_id) = (thread.id.clone(), comment.id.clone());
            let delete_button = action(
                "delete-comment",
                t("Delete comment", "Удалить комментарий"),
                ButtonKind::Normal,
                p,
                store,
                cx,
                move |store| {
                    if !store.review_mutation_running()
                        && store.threads.get(&thread_id).is_some_and(|thread| {
                            thread
                                .comments
                                .iter()
                                .any(|c| c.id == comment_id && c.viewer_did_author)
                        })
                    {
                        store.delete_comment(&thread_id, &comment_id);
                    }
                },
            );
            tools = tools.child(quiet_button(delete_button, p));
        }
        if let Some(url) = &comment.url {
            let copy_link = copy_button(
                "copy-comment-link",
                t("Copy link", "Копировать ссылку"),
                url,
                p,
            );
            tools = tools.child(quiet_button(copy_link, p));
        }
        let body = if let Some(edit) = edit {
            composer(view, store, edit, p, window, cx)
        } else if comment.body.contains("suggestion") {
            markdown::render_with_anchor(
                &comment.body,
                p,
                &code,
                window,
                original.get_or_init(|| suggestion_lines(store, thread)),
            )
        } else {
            markdown::render(&comment.body, p, &code, window)
        };
        panel = panel.child(
            stack()
                .id(SharedString::from(comment.id.clone()))
                .gap_1()
                .child(
                    bar()
                        .gap_1()
                        .justify_between()
                        .text_size(px(12.))
                        .child(identity)
                        .child(tools),
                )
                .child(
                    div()
                        .min_w_0()
                        .debug_selector(|| format!("review-body-{}", comment.id))
                        .child(body),
                ),
        );
    }
    if let Some(reply) = store.composer_for_reply(&thread.id) {
        panel = panel.child(
            div()
                .border_t_1()
                .border_color(p.border)
                .pt_2()
                .child(composer(view, store, reply, p, window, cx)),
        );
    } else {
        let id = thread.id.clone();
        panel = panel.child(
            bar()
                .border_t_1()
                .border_color(p.border)
                .pt_2()
                .child(action(
                    "reply",
                    t("Reply", "Ответить"),
                    ButtonKind::Normal,
                    p,
                    store,
                    cx,
                    move |store| {
                        if store.threads.contains_key(&id) {
                            store.start_reply(&id);
                        }
                    },
                ))
                .when(!thread.is_pending(), |bar| {
                    let id = thread.id.clone();
                    let title = if thread.is_resolved {
                        t("Reopen thread", "Возобновить обсуждение")
                    } else {
                        t("Resolve thread", "Закрыть обсуждение")
                    };
                    let resolve_button = action(
                        "resolve",
                        title,
                        ButtonKind::Normal,
                        p,
                        store,
                        cx,
                        move |store| {
                            if let Some(thread) = store.threads.get(&id) {
                                let resolve = !thread.is_resolved;
                                if resolve && store.focused_thread_id.as_deref() == Some(&id) {
                                    store.focused_thread_id = None;
                                }
                                store.set_resolved(&id, resolve);
                            }
                        },
                    );
                    bar.child(quiet_button(resolve_button, p).h(px(28.)))
                }),
        );
    }
    panel.into_any_element()
}

fn resolved_header(
    store: &PRStore,
    thread: &ReviewThread,
    expanded: bool,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> impl IntoElement {
    let pr = store.pr_ref.clone();
    let id = thread.id.clone();
    let disclosure = if expanded { "Hide" } else { "Show" };
    let label = if expanded {
        t("Hide resolved thread", "Скрыть закрытое обсуждение")
    } else {
        t("Show resolved thread", "Показать закрытое обсуждение")
    };
    let excerpt = if expanded { None } else { thread_excerpt(thread) };
    div()
        .id(SharedString::from(format!("resolved-{}", thread.id)))
        .debug_selector(|| format!("resolved-row-{}", thread.id))
        .w_full()
        .min_w_0()
        .h(px(if expanded { 24. } else { 30. }))
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(12.))
        .when(!expanded, |row| {
            row.px_2()
                .bg(p.bg)
                .border_1()
                .border_color(p.border)
                .rounded_md()
        })
        .child(
            div()
                .flex_shrink_0()
                .text_color(p.muted)
                .font_weight(FontWeight::SEMIBOLD)
                .child(t("✓ Resolved", "✓ Закрыто")),
        )
        .children(thread.is_outdated.then(|| {
            div()
                .flex_shrink_0()
                .text_color(p.muted)
                .child(t("Outdated", "Устарело"))
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(p.muted)
                .children(excerpt),
        )
        .child(
            div()
                .id("disclose-resolved")
                .debug_selector(|| format!("resolved-{disclosure}-{}", thread.id))
                .tab_index(0)
                .cursor_pointer()
                .flex_shrink_0()
                .h_full()
                .flex()
                .items_center()
                .gap_1()
                .px_1()
                .text_color(p.accent)
                .hover(|style| style.underline())
                .focus(|style| style.underline())
                .child(if expanded { "▾" } else { "▸" })
                .child(
                    div()
                        .whitespace_nowrap()
                        .debug_selector(|| format!("resolved-label-{}", thread.id))
                        .child(label),
                )
                .on_click(cx.listener(move |root, _, _, cx| {
                    let Some(store) = active_store(&mut root.state, &pr) else { return };
                    if !store.threads.get(&id).is_some_and(|thread| thread.is_resolved) {
                        return;
                    }
                    if expanded {
                        root.review.expanded_resolved.remove(&id);
                        if store.focused_thread_id.as_deref() == Some(&id) {
                            store.focused_thread_id = None;
                        }
                    } else {
                        root.review.expanded_resolved.insert(id.clone());
                    }
                    cx.notify();
                })),
        )
}

fn thread_excerpt(thread: &ReviewThread) -> Option<String> {
    let first = thread.comments.first()?;
    let text = first.body.lines().map(str::trim).find(|line| !line.is_empty())?;
    let limit = text.char_indices().nth(140).map(|(byte, _)| byte);
    Some(match limit {
        Some(byte) => format!("@{}: {}…", first.author, &text[..byte]),
        None => format!("@{}: {text}", first.author),
    })
}

fn composer(
    view: &mut ViewState,
    store: &PRStore,
    draft: &Composer,
    p: Palette,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    // Drop editor entities for drafts that were published, discarded, or evicted.
    view.composers.retain(|id, _| store.composers.contains_key(id));
    let pr = store.pr_ref.clone();
    let id = draft.id.clone();
    let slot = view.composers.entry(id.clone()).or_insert_with(|| {
        let editor = cx.new(|cx| TextEditor::new(draft.text.clone(), cx));
        let target = id.clone();
        let subscription = cx.subscribe(&editor, move |root, editor, event, cx| {
            match event {
                TextEditorEvent::Changed => {
                    if let Some(store) = root.state.prs.get_mut(&pr) {
                        store.update_composer(&target, editor.read(cx).value().to_owned());
                    }
                }
                TextEditorEvent::Submit => {
                    if let Some(store) = active_store(&mut root.state, &pr) {
                        store.submit_composer(&target, false);
                    }
                }
            }
            cx.notify();
        });
        EditorSlot { editor, _subscription: subscription }
    });
    let editor = slot.editor.clone();
    let stale = store.detached_draft(draft);
    let can_submit = !stale && !draft.text.trim().is_empty() && !store.review_mutation_running();
    editor.update(cx, |editor, cx| {
        if editor.value() != draft.text {
            editor.set_value(draft.text.clone(), cx);
        }
        editor.set_submit_enabled(can_submit, cx);
        editor.set_read_only(draft.is_submitting, cx);
    });
    if draft.wants_focus {
        let pr = store.pr_ref.clone();
        let id = id.clone();
        let focus = editor.clone();
        cx.defer_in(window, move |root, window, cx| {
            if let Some(c) =
                active_store(&mut root.state, &pr).and_then(|store| store.composers.get_mut(&id))
            {
                c.wants_focus = false;
                window.focus(&focus.focus_handle(cx), cx);
            }
        });
    }

    let edit = matches!(draft.kind, ComposerKind::Edit { .. });
    let pending = store.pending_review_id.is_some();
    let primary_label = if edit {
        t("Update comment", "Обновить комментарий")
    } else if pending {
        t("Add to pending review", "Добавить в ревью")
    } else {
        t("Start pending review", "Начать ревью")
    };
    let label = match &draft.kind {
        ComposerKind::NewThread(anchor) => location(anchor),
        ComposerKind::Reply { .. } => t("Reply", "Ответить").into(),
        ComposerKind::Edit { .. } => t("Edit comment", "Изменить комментарий").into(),
    };
    let mut tools = bar();
    if can_submit {
        let target = id.clone();
        tools = tools
            .child(action(
                "submit-composer",
                primary_label,
                ButtonKind::Primary,
                p,
                store,
                cx,
                move |store| store.submit_composer(&target, false),
            ))
            .child(submit_hint(p));
        if !edit && !pending {
            let target = id.clone();
            tools = tools.child(action(
                "publish-single",
                t("Publish comment now", "Опубликовать сразу"),
                ButtonKind::Normal,
                p,
                store,
                cx,
                move |store| {
                    if store.pending_review_id.is_none() {
                        store.submit_composer(&target, true);
                    }
                },
            ));
        }
    }
    if !draft.is_submitting {
        if draft.anchor().is_some() && !draft.anchor_lines.is_empty() && !stale {
            let suggestion = MarkdownParser::suggestion_template(&draft.anchor_lines);
            let editor = editor.clone();
            tools = tools.child(
                button(
                    "insert-suggestion",
                    t("Insert suggestion", "Вставить шаблон правки"),
                    ButtonKind::Normal,
                    p,
                )
                .debug_selector(|| "insert-suggestion".into())
                .on_click(move |_, window, cx| {
                    editor.update(cx, |editor, cx| {
                        // A fenced block must start on its own line. Preserve the existing draft and anchor text verbatim.
                        let mut value = editor.value().to_owned();
                        if !value.is_empty() && !value.ends_with('\n') {
                            value.push('\n');
                        }
                        editor.set_value("", cx);
                        editor.insert(&(value + &suggestion), window, cx);
                        editor.focus(window, cx);
                    })
                }),
            );
        }
        tools = tools.child(action(
            "cancel-composer",
            t("Discard draft", "Удалить черновик"),
            ButtonKind::Normal,
            p,
            store,
            cx,
            move |store| store.cancel_composer(&id),
        ));
    }
    stack()
        .id(SharedString::from(draft.id.clone()))
        .child(div().text_color(p.muted).child(format!(
            "{} · {label}",
            t("Local draft", "Локальный черновик")
        )))
        .when_some(draft.origin.clone(), |panel, origin| {
            let origin = if let Some(source) = origin.strip_prefix("Drafted from Discuss · ") {
                format!(
                    "{}{source}",
                    t("Drafted from Discuss · ", "Черновик из обсуждения · ")
                )
            } else if origin == "From AI pre-review" {
                t("From AI pre-review", "Из предварительной проверки AI").to_owned()
            } else {
                origin
            };
            panel.child(div().text_color(p.muted).child(origin))
        })
        .when(stale, |panel| {
            panel.child(div().text_color(p.danger).child(t(
                "Stale draft. Copy its text to a new draft after checking the diff.",
                "Черновик устарел. Проверьте изменения и скопируйте текст в новый черновик.",
            )))
        })
        .child(editor)
        .when(draft.is_submitting, |panel| {
            panel.child(
                div()
                    .text_color(p.accent)
                    .child(t("Sending to GitHub…", "Отправка на GitHub…")),
            )
        })
        .when_some(draft.error.clone(), |panel, error| {
            panel.child(
                div()
                    .text_color(p.danger)
                    .child(review_message(&error).into_owned()),
            )
        })
        .child(tools)
        .into_any_element()
}

fn review_event_title(event: ReviewEvent) -> &'static str {
    t(
        event.title(),
        match event {
            ReviewEvent::Comment => "Комментарий",
            ReviewEvent::Approve => "Одобрить",
            ReviewEvent::RequestChanges => "Запросить правки",
        },
    )
}

pub(super) fn published_review_banner(message: &str) -> Option<&'static str> {
    match message {
        "Approved ✓" => Some(t(
            "Review published · Approved ✓",
            "Ревью опубликовано · Одобрено ✓",
        )),
        "Review submitted" => Some(t("Review published", "Ревью опубликовано")),
        _ => None,
    }
}

fn review_message(message: &str) -> Cow<'_, str> {
    if !is_russian() {
        return message.into();
    }
    match message {
        "Submitting…" => "Публикация ревью…",
        "Discarding…" => "Удаление ревью…",
        "Refresh the pull request before submitting a review." =>
            "Обновите PR перед публикацией ревью.",
        "The pending review belongs to an older or unknown revision. Copy its text before discarding it." =>
            "Неопубликованное ревью относится к старой или неизвестной версии. Скопируйте текст перед удалением.",
        "The review text belongs to an older revision. Copy it into a new review after checking the diff." =>
            "Текст ревью относится к старой версии. Проверьте изменения и скопируйте текст в новое ревью.",
        "This draft or pending review is from an older or unknown revision. Refresh before publishing." =>
            "Черновик или неопубликованное ревью относится к старой или неизвестной версии. Обновите PR перед публикацией.",
        _ => {
            if let Some(raw) = message.strip_prefix("Couldn't discard review: ") {
                return format!("Не удалось удалить ревью. {raw}").into();
            }
            message
        }
    }.into()
}

fn review_counts(pending: usize, drafts: usize) -> String {
    if is_russian() {
        let comments = plural(
            pending,
            "comment",
            "comments",
            "комментарий",
            "комментария",
            "комментариев",
        );
        let local = plural(
            drafts,
            "draft",
            "drafts",
            "локальный черновик",
            "локальных черновика",
            "локальных черновиков",
        );
        format!("Не опубликовано на GitHub · {pending} {comments}. Вне ревью · {drafts} {local}.")
    } else {
        format!("{pending} pending on GitHub · {drafts} local drafts not included")
    }
}

fn selected_event(store: &PRStore) -> ReviewEvent {
    let own = store.detail.as_ref().is_some_and(|d| d.author == d.viewer_login);
    if own {
        ReviewEvent::Comment
    } else {
        store.review_event.unwrap_or(ReviewEvent::Comment)
    }
}

fn can_submit_review(store: &PRStore) -> bool {
    !store.review_mutation_running()
        && store.review_publish_problem().is_none()
        && (selected_event(store) != ReviewEvent::Comment
            || !store.review_body.trim().is_empty()
            || store.pending_comment_count() > 0)
}

fn submit_review(store: &mut PRStore) {
    if can_submit_review(store) {
        store.submit_review(selected_event(store), |_, _| {});
    }
}

pub(crate) fn render(
    view: &mut ViewState,
    app: &mut AppState,
    window: &mut Window,
    cx: &mut Context<ReviewBuddyWindow>,
) -> AnyElement {
    let Some(store) = app.current_pr().filter(|_| app.ui.show_submit_review) else {
        return div().into_any_element();
    };
    view.sync_pr(store);
    let p = Palette::for_window(window);
    let pr = store.pr_ref.clone();
    let first_open = view.body.is_none();
    let slot = view.body.get_or_insert_with(|| {
        let editor = cx.new(|cx| TextEditor::new(store.review_body.clone(), cx));
        let subscription = cx.subscribe(&editor, move |root, editor, event, cx| {
            match event {
                TextEditorEvent::Changed => {
                    if let Some(store) = root.state.prs.get_mut(&pr) {
                        store.update_review_body(editor.read(cx).value().to_owned());
                    }
                }
                TextEditorEvent::Submit => {
                    if root.state.ui.show_submit_review {
                        if let Some(store) = active_store(&mut root.state, &pr) {
                            submit_review(store);
                        }
                    }
                }
            }
            cx.notify();
        });
        EditorSlot { editor, _subscription: subscription }
    });
    let ready = can_submit_review(store);
    slot.editor.update(cx, |editor, cx| {
        if editor.value() != store.review_body {
            editor.set_value(store.review_body.clone(), cx);
        }
        editor.set_read_only(store.review_mutation_running(), cx);
        editor.set_submit_enabled(ready, cx);
    });
    if first_open {
        let editor = slot.editor.clone();
        cx.defer_in(window, move |root, window, cx| {
            if root.state.ui.show_submit_review {
                window.focus(&editor.focus_handle(cx), cx);
            }
        });
    }

    let own = store.detail.as_ref().is_some_and(|d| d.author == d.viewer_login);
    let mut choices = bar();
    if store.review_mutation_running() {
        choices = choices.child(
            div()
                .text_color(p.muted)
                .child(review_event_title(selected_event(store))),
        );
    } else {
        for event in ReviewEvent::ALL {
            if event != ReviewEvent::Comment && own {
                continue;
            }
            let kind = if event == selected_event(store) {
                ButtonKind::Selected
            } else {
                ButtonKind::Normal
            };
            choices = choices.child(action(
                event.as_str(),
                review_event_title(event),
                kind,
                p,
                store,
                cx,
                move |store| {
                    if !store.review_mutation_running() {
                        store.review_event = Some(event);
                        store.persist();
                    }
                },
            ));
        }
    }
    let mut controls = bar().child(
        button("close-review", t("Close", "Закрыть"), ButtonKind::Normal, p).on_click(cx.listener(
            |root, _, _, cx| {
                root.state.ui.show_submit_review = false;
                cx.notify();
            },
        )));
    if ready {
        controls = controls
            .child(action(
                "submit-review",
                t("Publish review", "Опубликовать ревью"),
                ButtonKind::Primary,
                p,
                store,
                cx,
                submit_review,
            ))
            .child(submit_hint(p));
    }
    if !store.review_mutation_running()
        && (store.pending_review_id.is_some() || !store.review_body.is_empty())
    {
        controls = controls.child(discard_button(store, p, cx));
    }
    let mut panel = card(p)
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t("Finish your review", "Завершить ревью")),
        )
        .child(div().text_color(p.muted).child(review_counts(
            store.pending_comment_count(),
            store.composers.len(),
        )))
        .child(
            div()
                .text_color(p.muted)
                .child(t("Review summary (Markdown)", "Итог ревью (Markdown)")),
        )
        .child(slot.editor.clone())
        .child(choices)
        .when_some(store.review_publish_problem(), |panel, error| {
            panel.child(
                div()
                    .text_color(p.danger)
                    .child(review_message(error).into_owned()),
            )
        });
    panel = match &store.submit_state {
        TaskState::Running(reason) => panel.child(
            div()
                .text_color(p.accent)
                .child(review_message(reason).into_owned()),
        ),
        TaskState::Failed(error) => panel.child(
            div()
                .text_color(p.danger)
                .child(review_message(error).into_owned()),
        ),
        _ => panel,
    };
    if let Some(banner) = &store.banner {
        if let Some(message) = published_review_banner(banner) {
            if matches!(store.submit_state, TaskState::Idle) {
                panel = panel.child(
                    div()
                        .debug_selector(|| "review-published-status".into())
                        .text_color(p.success())
                        .child(message),
                );
            }
        } else {
            panel = panel.child(
                div()
                    .text_color(p.muted)
                    .child(review_message(banner).into_owned()),
            );
        }
    }
    div()
        .id("finish-review")
        .size_full()
        .overflow_y_scroll()
        .p_3()
        .child(panel.child(controls).child(draft_list(store, p, window, cx)))
        .into_any_element()
}

fn discard_button(store: &PRStore, p: Palette, cx: &Context<ReviewBuddyWindow>) -> Stateful<Div> {
    let pr = store.pr_ref.clone();
    let pending = store.pending_review_id.clone();
    let saved_body = store.review_body.clone();
    let (label, detail) = if pending.is_some() {
        (t("Discard pending review", "Удалить черновик ревью"), t("This deletes the pending comments on GitHub. Your local text and unsent drafts stay here.", "Это удалит неопубликованные комментарии на GitHub. Локальный текст и неотправленные черновики сохранятся."))
    } else {
        (
            t("Discard review summary", "Удалить итог ревью"),
            t("This deletes the local review summary. Your unsent inline drafts stay here.", "Это удалит локальный итог ревью. Неотправленные черновики в строках кода сохранятся."),
        )
    };
    button("discard-review", label, ButtonKind::Normal, p)
        .debug_selector(|| "discard-review".into())
        .on_click(cx.listener(move |_, _, window, cx| {
            let answer = window.prompt(
                PromptLevel::Warning,
                label,
                Some(detail),
                &[t("Cancel", "Отмена"), label],
                cx,
            );
            let (pr, pending, saved_body) = (pr.clone(), pending.clone(), saved_body.clone());
            cx.spawn(async move |root, cx| {
                if !matches!(answer.await, Ok(1)) {
                    return;
                }
                let _ = root.update(cx, |root, cx| {
                    if let Some(store) = active_store(&mut root.state, &pr) {
                        if !store.review_mutation_running() && store.pending_review_id == pending {
                            if pending.is_some() {
                                store.discard_pending_review();
                            } else if store.review_body == saved_body {
                                store.update_review_body(String::new());
                                store.review_event = None;
                                store.persist();
                            }
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
        }))
}

fn draft_list(
    store: &PRStore,
    p: Palette,
    window: &Window,
    cx: &Context<ReviewBuddyWindow>,
) -> Div {
    let typography = CodeTypography::from_settings(&store.services.settings(), window);
    let mut rows = stack();
    let mut pending: Vec<_> =
        store.threads.values().filter(|t| t.comments.iter().any(|c| c.is_pending)).collect();
    pending.sort_by_key(|t| (&t.path, t.anchor_line(), &t.id));
    for thread in pending {
        let anchor = thread_anchor(thread);
        for comment in thread.comments.iter().filter(|c| c.is_pending) {
            let has_location = store
                .diff
                .as_ref()
                .is_some_and(|diff| diff.file_index(&thread.path).is_some());
            let row = draft_row(
                p,
                t("Pending on GitHub", "Не опубликовано на GitHub"),
                &thread.path,
                anchor.as_ref(),
                &comment.body,
            );
            let row = row.id(SharedString::from(comment.id.clone())).child(
                bar()
                    .when(has_location, |tools| {
                        tools.child(jump_button(
                            store,
                            anchor.clone(),
                            thread.id.clone(),
                            false,
                            p,
                            cx,
                        ))
                    })
                    .child(copy_button(
                        "copy-pending",
                        t("Copy comment", "Копировать комментарий"),
                        &comment.body,
                        p,
                    )),
            );
            rows = rows.child(row);
        }
    }

    let mut local: Vec<_> = store.composers.values().collect();
    local.sort_by_key(|draft| {
        (draft.anchor().map(|anchor| (&anchor.path, anchor.start_line)), &draft.id)
    });
    for draft in local {
        let (thread_id, kind) = match &draft.kind {
            ComposerKind::NewThread(_) => (&draft.id, t("Local comment", "Локальный комментарий")),
            ComposerKind::Reply { thread_id } => (thread_id, t("Local reply", "Локальный ответ")),
            ComposerKind::Edit { thread_id, .. } => {
                (thread_id, t("Local edit", "Локальная правка"))
            }
        };
        let thread = store.threads.get(thread_id);
        let anchor = draft.anchor().cloned().or_else(|| thread.and_then(thread_anchor));
        let detached = store.detached_draft(draft);
        let status = if store.draft_is_stale(draft) {
            t(
                "Stale draft · older or unknown revision",
                "Устаревший черновик · версия старая или неизвестна",
            )
        } else if detached {
            t(
                "Detached draft · no current location",
                "Черновик без привязки · нет строки в текущей версии",
            )
        } else {
            kind
        };
        let target = draft.id.clone();
        let path = thread.map_or(
            t("Location unavailable", "Место недоступно"),
            |thread| thread.path.as_str(),
        );
        let mut row = draft_row(p, status, path, anchor.as_ref(), &draft.text)
            .id(SharedString::from(draft.id.clone()));
        if let Some(first) = draft.anchor_lines.first() {
            row = row.child(
                div()
                    .bg(p.bg)
                    .p_1()
                    .font(typography.font.clone())
                    .text_size(typography.size)
                    .child(first.clone()),
            );
        }
        if detached {
            if let Some(rev) = &draft.revision {
                row = row.child(
                    div()
                        .text_color(p.muted)
                        .child(format!("{:.7} → {:.7}", rev.base_oid, rev.head_oid)),
                );
            }
        }
        if let Some(error) = &draft.error {
            row = row.child(
                div()
                    .text_color(p.danger)
                    .child(review_message(error).into_owned()),
            );
        }
        let jumpable = !detached
            && anchor.as_ref().is_some_and(|a| {
                store.diff.as_ref().is_some_and(|d| d.file_index(&a.path).is_some())
            });
        row = row.child(
            bar()
                .when(jumpable, |tools| {
                    tools.child(jump_button(store, anchor, thread_id.clone(), true, p, cx))
                })
                .child(copy_button(
                    "copy-local",
                    t("Copy draft", "Копировать черновик"),
                    &draft.text,
                    p,
                ))
                .when(!draft.is_submitting, |tools| {
                    tools.child(action(
                        "discard-local",
                        t("Discard draft", "Удалить черновик"),
                        ButtonKind::Normal,
                        p,
                        store,
                        cx,
                        move |store| store.cancel_composer(&target),
                    ))
                }),
        );
        rows = rows.child(row);
    }
    rows
}

fn draft_row(
    p: Palette,
    status: &str,
    fallback_path: &str,
    anchor: Option<&CodeAnchor>,
    text: &str,
) -> Div {
    stack()
        .p_2()
        .border_t_1()
        .border_color(p.border)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(anchor.map_or_else(|| fallback_path.to_owned(), location)),
        )
        .child(div().text_color(p.muted).child(status.to_owned()))
        .child(div().child(if text.is_empty() {
            t("Empty draft", "Пустой черновик").to_owned()
        } else {
            text.to_owned()
        }))
}

fn jump_button(
    store: &PRStore,
    anchor: Option<CodeAnchor>,
    id: String,
    draft: bool,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> Stateful<Div> {
    let pr = store.pr_ref.clone();
    button(
        "review-jump",
        t("Go to diff", "К изменениям"),
        ButtonKind::Normal,
        p,
    )
    .on_click(cx.listener(move |root, _, _, cx| {
        if let Some(store) = active_store(&mut root.state, &pr) {
            if let Some(anchor) = &anchor {
                store.scroll_to_anchor(anchor);
            }
            store.scroll_to_block(&id);
            if draft {
                if let Some(composer) = store.composers.get_mut(&id) {
                    composer.wants_focus = true;
                }
            }
            root.state.ui.show_submit_review = false;
            cx.notify();
        }
    }))
}
