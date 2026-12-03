use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, Render,
    SharedString, Task, Window, rgb,
};
use markdown::{Markdown, MarkdownElement, MarkdownFont, MarkdownStyle};
use ui::{ButtonLike, Divider, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::item::{Item, ItemEvent};

use crate::{
    JIRA_BLUE,
    jira::{self, JiraIssueDetails, JiraSettings},
    status_emoji,
};

/// A read-only editor tab showing one Jira task.
pub struct JiraTaskView {
    focus_handle: FocusHandle,
    settings: JiraSettings,
    api_token: String,
    key: String,
    summary: String,
    details: Option<JiraIssueDetails>,
    description: Option<Entity<Markdown>>,
    error: Option<SharedString>,
    loading: bool,
    fetch_task: Option<Task<()>>,
}

impl JiraTaskView {
    pub fn new(
        settings: JiraSettings,
        api_token: String,
        key: String,
        summary: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            focus_handle: cx.focus_handle(),
            settings,
            api_token,
            key,
            summary,
            details: None,
            description: None,
            error: None,
            loading: false,
            fetch_task: None,
        };
        this.refresh(cx);
        this
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        let fetch = cx.background_spawn(jira::fetch_issue_details(
            cx.http_client(),
            self.settings.clone(),
            self.api_token.clone(),
            self.key.clone(),
        ));
        self.fetch_task = Some(cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(details) => {
                        this.summary = details.summary.clone();
                        let description = details.description_markdown.clone();
                        this.description =
                            Some(cx.new(|cx| Markdown::new(description.into(), None, None, cx)));
                        this.details = Some(details);
                        this.error = None;
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.emit(ItemEvent::UpdateTab);
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.key.clone();
        let branch_name = jira::branch_name(&self.key, &self.summary);
        let issue_url = self.settings.issue_url(&self.key);

        h_flex()
            .w_full()
            .justify_between()
            .child(
                h_flex()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::Jira)
                            .size(IconSize::Small)
                            .color(Color::Custom(rgb(JIRA_BLUE).into())),
                    )
                    .child(Label::new(self.key.clone()).color(Color::Muted)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        IconButton::new("jira-task-copy-key", IconName::Key)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text(format!("Copy Key: {key}")))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(key.clone()))
                            }),
                    )
                    .child(
                        IconButton::new("jira-task-copy-branch", IconName::GitBranch)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text(format!("Copy Branch Name: {branch_name}")))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    branch_name.clone(),
                                ))
                            }),
                    )
                    .child(
                        ButtonLike::new("jira-task-open")
                            .style(ButtonStyle::Subtle)
                            .child(
                                h_flex()
                                    .gap_0p5()
                                    .child(
                                        Icon::new(IconName::Jira)
                                            .size(IconSize::Small)
                                            .color(Color::Custom(rgb(JIRA_BLUE).into())),
                                    )
                                    .child(
                                        Icon::new(IconName::ArrowUpRight)
                                            .size(IconSize::XSmall)
                                            .color(Color::Muted),
                                    ),
                            )
                            .tooltip(Tooltip::text("Open in Jira"))
                            .on_click(move |_, _, cx| cx.open_url(&issue_url)),
                    )
                    .child(
                        IconButton::new("jira-task-refresh", IconName::RotateCw)
                            .icon_size(IconSize::Small)
                            .disabled(self.loading)
                            .tooltip(Tooltip::text("Refresh Task"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
    }

    fn render_details(&self, details: &JiraIssueDetails, cx: &App) -> impl IntoElement {
        let chip = |text: String| {
            h_flex()
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().colors().border_variant)
                .bg(cx.theme().colors().element_background)
                .child(Label::new(text).size(LabelSize::Small))
        };
        let status = match status_emoji(&details.status) {
            Some(emoji) => format!("{emoji} {}", details.status),
            None => details.status.clone(),
        };
        let field = |name: &'static str, value: Option<String>| {
            h_flex()
                .gap_1()
                .child(Label::new(name).size(LabelSize::Small).color(Color::Muted))
                .child(Label::new(value.unwrap_or_else(|| "—".to_string())).size(LabelSize::Small))
        };

        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1p5()
                    .when(!details.status.is_empty(), |this| this.child(chip(status)))
                    .when_some(details.issue_type.clone(), |this, issue_type| {
                        this.child(chip(issue_type))
                    })
                    .when_some(details.priority.clone(), |this, priority| {
                        this.child(chip(format!("Priority: {priority}")))
                    }),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_4()
                    .gap_y_1()
                    .child(field("Assignee", details.assignee.clone()))
                    .child(field("Reporter", details.reporter.clone()))
                    .child(field(
                        "Created",
                        details.created.as_deref().map(jira::format_jira_date),
                    ))
                    .child(field(
                        "Updated",
                        details.updated.as_deref().map(jira::format_jira_date),
                    )),
            )
    }
}

impl EventEmitter<ItemEvent> for JiraTaskView {}

impl Focusable for JiraTaskView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for JiraTaskView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let description = match (&self.description, &self.details) {
            (Some(markdown), Some(details)) if !details.description_markdown.is_empty() => {
                MarkdownElement::new(
                    markdown.clone(),
                    MarkdownStyle::themed(MarkdownFont::Preview, window, cx),
                )
                .into_any_element()
            }
            (_, Some(_)) => Label::new("No description.")
                .color(Color::Muted)
                .into_any_element(),
            (_, None) if self.error.is_none() => Label::new("Loading task…")
                .color(Color::Muted)
                .into_any_element(),
            (_, None) => div().into_any_element(),
        };

        v_flex()
            .id("jira-task-view")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_y_scroll()
            .bg(cx.theme().colors().editor_background)
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(56.))
                    .mx_auto()
                    .px_8()
                    .py_6()
                    .gap_4()
                    .child(self.render_toolbar(cx))
                    .child(Headline::new(self.summary.clone()).size(HeadlineSize::Large))
                    .when_some(self.details.as_ref(), |this, details| {
                        this.child(self.render_details(details, cx))
                    })
                    .when_some(self.error.clone(), |this, error| {
                        this.child(Label::new(error).color(Color::Error))
                    })
                    .child(Divider::horizontal())
                    .child(description),
            )
    }
}

impl Item for JiraTaskView {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        self.key.clone().into()
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Jira).color(Color::Custom(rgb(JIRA_BLUE).into())))
    }

    fn tab_tooltip_text(&self, _cx: &App) -> Option<SharedString> {
        Some(format!("{} {}", self.key, self.summary).into())
    }

    fn show_toolbar(&self) -> bool {
        false
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(*event)
    }
}
