use gpui::{prelude::*, *};
use review_buddy_core::{ai::Action, diff::layout::DiffViewMode, PRDetail};

use super::{ButtonKind, Palette, ReviewBuddyWindow};
use crate::gpui_ui::{
    controls::{button, icon, Icon, Tooltip},
    i18n::{plural, t},
    settings::font::CodeTypography,
};

type Cx<'a> = Context<'a, ReviewBuddyWindow>;

const TIGHT_TOOLBAR: Pixels = px(720.);
pub(super) const INBOX_WIDTH: Pixels = px(220.);
pub(super) const DISCUSS_MIN: Pixels = px(290.);
const DISCUSS_MAX: Pixels = px(600.);
const FILES_MIN: Pixels = px(610.);

pub(super) fn discuss_limit(workspace_width: Pixels) -> Option<Pixels> {
    let available = (workspace_width - FILES_MIN).min(DISCUSS_MAX);
    (available >= DISCUSS_MIN).then_some(available)
}

pub(super) struct DiscussResize;

impl Render for DiscussResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub(super) fn discuss_grip(p: Palette) -> Stateful<Div> {
    div()
        .id("discuss-resize")
        .debug_selector(|| "discuss-resize".into())
        .w(px(6.))
        .h_full()
        .flex_none()
        .cursor(CursorStyle::ResizeLeftRight)
        .border_r_1()
        .border_color(p.border)
        .hover(move |d| d.bg(p.selected).border_color(p.accent))
        .on_drag(DiscussResize, |_, _, _, cx| cx.new(|_| DiscussResize))
}

fn quiet(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    p: Palette,
) -> Stateful<Div> {
    quiet_control(id, active, p).child(label.into())
}

fn quiet_control(id: &'static str, active: bool, p: Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .items_center()
        .flex_none()
        .h(px(26.))
        .px(px(7.))
        .rounded_md()
        .border_1()
        .border_color(transparent_black())
        .text_size(px(12.))
        .whitespace_nowrap()
        .text_color(if active { p.accent } else { p.text })
        .when(active, |d| d.bg(p.selected))
        .hover(move |d| d.bg(p.hover))
        .focus(move |d| d.border_color(p.accent))
}

fn disclosure(
    id: &'static str,
    mark: Icon,
    label: &'static str,
    open: bool,
    p: Palette,
) -> Stateful<Div> {
    quiet_control(id, open, p)
        .gap(px(5.))
        .child(icon(mark, if open { p.accent } else { p.muted }))
        .child(label)
}

impl ReviewBuddyWindow {
    pub(super) fn toolbar(
        &self,
        width: Pixels,
        compact_inbox: bool,
        p: Palette,
        cx: &mut Cx<'_>,
    ) -> Div {
        let settings = self.state.ui.show_settings;
        let inbox_open = !settings
            && if compact_inbox {
                self.compact_inbox
            } else {
                self.state.ui.show_sidebar
            };
        let pr = self.state.current_pr();
        let setup = div()
            .flex()
            .gap_1()
            .items_center()
            .child(
                quiet("inbox", t("Inbox", "Входящие"), inbox_open, p)
                    .on_click(cx.listener(|root, _, w, cx| root.toggle_inbox(w, cx))),
            )
            .child(
                quiet(
                    "open-pr",
                    t("Open…", "Открыть…"),
                    self.state.ui.show_open_url,
                    p,
                )
                .on_click(cx.listener(|root, _, w, cx| root.open_prompt(w, cx))),
            );
        let title = div()
            .flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .items_center()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        pr.and_then(|pr| pr.detail.as_ref())
                            .map_or_else(|| "Review Buddy".to_owned(), |d| d.title.clone()),
                    ),
            )
            .children(pr.map(|pr| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(p.muted)
                    .child(pr.pr_ref.to_string())
            }));

        let mut actions = div().flex().flex_wrap().items_center().gap_1();
        if let Some(pr) = pr.filter(|_| !settings) {
            let pre_review = self.ai.selected() == Some(Action::PreReview);
            let reviewing = self.state.ui.show_submit_review;
            actions = actions
                .child(
                    div()
                        .flex()
                        .gap_0()
                        .items_center()
                        .rounded_md()
                        .bg(p.bg)
                        .children(
                            [
                                ("files-tab", t("Files", "Файлы"), false),
                                ("overview-tab", t("Overview", "Обзор"), true),
                            ]
                            .map(|(id, label, overview)| {
                                quiet(
                                    id,
                                    label,
                                    pr.show_overview == overview && !reviewing && !pre_review,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |root, _, w, cx| root.switch_tab(overview, w, cx),
                                ))
                            }),
                        ),
                )
                .when(
                    pr.diff.is_some() && !pr.show_overview && !reviewing && !pre_review,
                    |row| {
                        row.child(
                            div().flex().items_center().rounded_md().bg(p.bg).children(
                                [
                                    (
                                        "diff-unified",
                                        t("Unified", "Вместе"),
                                        DiffViewMode::Unified,
                                    ),
                                    ("diff-split", t("Split", "Раздельно"), DiffViewMode::Split),
                                ]
                                .map(|(id, label, mode)| {
                                    let hint = if mode == DiffViewMode::Split {
                                        t("Old lines on the left, new lines on the right", "Старые строки слева, новые справа")
                                    } else {
                                        t("Old and new lines in one column", "Старые и новые строки в одной колонке")
                                    };
                                    quiet(id, label, mode == pr.view_mode(), p)
                                        .tooltip(move |_, cx| cx.new(|_| Tooltip(hint.into())).into())
                                        .on_click(cx.listener(move |root, _, _, cx| {
                                            crate::gpui_ui::files_changed::set_mode(root, mode);
                                            cx.notify();
                                        }))
                                }),
                            ),
                        )
                    },
                )
                .when(pr.detail.is_some(), |row| {
                    let pending = pr.pending_comment_count();
                    row.child(
                        quiet(
                            "discuss-toggle",
                            t("Discuss", "Обсудить"),
                            self.state.ui.show_discuss_panel && !reviewing && !pre_review,
                            p,
                        )
                        .on_click(cx.listener(|root, _, w, cx| root.toggle_discuss(w, cx))),
                    )
                    .when(!pr.local_commits.is_empty(), |row| {
                        row.child(
                            quiet(
                                "push-tab",
                                format!("{} {}…", t("Push", "Отправить"), pr.local_commits.len()),
                                self.state.ui.show_push_sheet,
                                p,
                            )
                            .on_click(cx.listener(|root, _, _, cx| {
                                root.state.ui.show_push_sheet = true;
                                cx.notify();
                            })),
                        )
                    })
                    .child(
                        button(
                            "review-tab",
                            if pending == 0 {
                                t("Review", "Ревью").into()
                            } else {
                                format!("{} · {pending}", t("Review", "Ревью"))
                            },
                            if reviewing {
                                ButtonKind::Selected
                            } else {
                                ButtonKind::Primary
                            },
                            p,
                        )
                        .debug_selector(|| "review-tab".into())
                        .on_click(cx.listener(|root, _, w, cx| {
                            root.ai.close_pre_review();
                            root.state.ui.show_submit_review = !root.state.ui.show_submit_review;
                            w.focus(&root.focus);
                            cx.notify();
                        })),
                    )
                });
        }
        let actions = actions.child(
            quiet("settings", t("Settings", "Настройки"), settings, p)
                .on_click(cx.listener(|root, _, w, cx| root.settings(w, cx))),
        );
        let left = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(setup)
            .child(title);
        div()
            .flex()
            .flex_none()
            .gap_2()
            .px_3()
            .py_1()
            .bg(p.panel)
            .border_b_1()
            .border_color(p.border)
            .when(width < TIGHT_TOOLBAR, |d| d.flex_col().gap_1())
            .when(width >= TIGHT_TOOLBAR, |d| d.items_center())
            .child(left)
            .child(actions)
    }

    pub(super) fn pr_metadata(
        &self,
        detail: &PRDetail,
        width: Pixels,
        p: Palette,
        cx: &mut Cx<'_>,
    ) -> Div {
        let (label, color) = match (detail.is_draft, detail.state.as_str()) {
            (true, _) => (t("Draft", "Черновик"), p.muted),
            (_, "MERGED") => (
                t("Merged", "Слит"),
                rgb(if p.bg.r < 0.5 { 0xcaa7fb } else { 0x6941a5 }),
            ),
            (_, "CLOSED") => (t("Closed", "Закрыт"), p.danger),
            _ => (t("Open", "Открыт"), additions_color(p)),
        };
        let metrics = div()
            .flex()
            .flex_none()
            .gap_2()
            .child(
                div()
                    .text_color(additions_color(p))
                    .child(format!("+{}", detail.additions)),
            )
            .child(
                div()
                    .text_color(p.danger)
                    .child(format!("−{}", detail.deletions)),
            )
            .child(format!(
                "{} {}",
                detail.changed_files,
                plural(
                    detail.changed_files as usize,
                    "file",
                    "files",
                    "файл",
                    "файла",
                    "файлов"
                )
            ));
        let fields = div()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .gap_2()
            .text_color(p.muted)
            .child(
                div()
                    .px_1()
                    .flex_none()
                    .rounded_sm()
                    .bg(Hsla::from(color).opacity(0.12))
                    .text_color(color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
            .when(!detail.author.is_empty(), |row| {
                row.child(
                    div()
                        .max_w(px(95.))
                        .min_w_0()
                        .truncate()
                        .text_color(p.text)
                        .child(detail.author.clone()),
                )
            })
            .child(
                div()
                    .truncate()
                    .min_w_0()
                    .child(detail.base_ref_name.clone()),
            )
            .child(div().flex_none().child("←"))
            .child(
                div()
                    .truncate()
                    .min_w_0()
                    .child(detail.head_ref_name.clone()),
            )
            .child(metrics);
        let summary_open = self.ai.summary_open();
        let disclosures = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .when(!detail.body.trim().is_empty(), |row| {
                row.child(
                    disclosure(
                        "pr-description",
                        Icon::Description,
                        t("Description", "Описание"),
                        self.description_open,
                        p,
                    )
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.description_open = !root.description_open;
                        cx.notify();
                    })),
                )
            })
            .child(
                disclosure(
                    "ai-summary-tab",
                    Icon::Summary,
                    t("AI summary", "Сводка AI"),
                    summary_open,
                    p,
                )
                .on_click(cx.listener(|root, _, _, cx| {
                    root.ai.toggle_summary();
                    cx.notify();
                })),
            );
        div()
            .flex()
            .flex_none()
            .gap_2()
            .px_3()
            .py_1()
            .text_size(px(12.))
            .border_b_1()
            .border_color(p.border)
            .when(width < px(595.), |d| d.flex_col().gap_0())
            .when(width >= px(595.), |d| d.items_center())
            .child(fields)
            .child(disclosures)
    }

    pub(super) fn overview_pre_review(&self, p: Palette, cx: &mut Cx<'_>) -> Div {
        div()
            .flex()
            .flex_none()
            .justify_end()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(
                quiet(
                    "ai-pre-review-tab",
                    t("AI pre-review…", "Предварительная проверка AI…"),
                    false,
                    p,
                )
                .on_click(cx.listener(|root, _, w, cx| root.show_ai(Action::PreReview, w, cx))),
            )
    }

    pub(super) fn disclosures(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Cx<'_>,
    ) -> Option<Div> {
        let pr = self.state.current_pr()?;
        let detail = pr.detail.as_ref()?;
        let description = self.description.as_ref()
            .filter(|_| self.description_open && !detail.body.trim().is_empty());
        let summary = self.ai.summary_open();
        if description.is_none() && !summary {
            return None;
        }
        // Share one height budget. Opening both disclosures still leaves the diff most of the window.
        let cap = (window.viewport_size().height * 0.4).min(px(440.));
        let cap = if description.is_some() && summary {
            (cap - px(8.)) / 2.
        } else {
            cap
        };
        let mut panel = div().flex().flex_col().flex_none().gap_2().px_3().py_2();
        if let Some(description) = description {
            let code = CodeTypography::from_settings(&pr.services.settings(), window);
            panel = panel.child(
                div()
                    .id("pr-description-body")
                    .debug_selector(|| "pr-description-body".into())
                    .max_h(cap)
                    .w_full()
                    .min_w_0()
                    .overflow_y_scroll()
                    .rounded_md()
                    .border_1()
                    .border_color(p.border)
                    .p_2()
                    .child(description.render(
                        p,
                        &code,
                        window,
                        format!("description-selection-{}", pr.pr_ref),
                    )),
            );
        }
        if summary {
            panel = panel.child(super::super::ai::render(
                &mut self.ai,
                &mut self.state,
                cap,
                window,
                cx,
            ));
        }
        Some(panel)
    }
}

fn additions_color(p: Palette) -> Rgba {
    rgb(if p.bg.r < 0.5 { 0x80d89e } else { 0x187843 })
}
