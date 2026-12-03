mod adf;
mod jira;
mod task_view;

use std::{collections::HashSet, time::Duration};

use gpui::{
    Action, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Render,
    SharedString, Subscription, Task, WeakEntity, Window, actions, px, rgb,
};
use settings::{RegisterSetting, Settings, SettingsStore};
use ui::{Disclosure, ListItem, ListItemSpacing, Tooltip, prelude::*};
use ui_input::InputField;
use util::ResultExt as _;
use workspace::{
    Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

use crate::{
    jira::{JiraIssue, JiraSettings, JiraUnauthorized},
    task_view::JiraTaskView,
};

const JIRA_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const JIRA_API_TOKENS_URL: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";
const JIRA_BLUE: u32 = 0x2684FF;

actions!(
    ctrl,
    [
        /// Toggles focus on the Ctrl panel.
        ToggleFocus,
    ]
);

#[derive(Clone, Debug, RegisterSetting)]
pub struct CtrlSettings {
    pub enabled: bool,
    pub jira: Option<JiraSettings>,
}

impl Settings for CtrlSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let ctrl = content.ctrl.as_ref();
        let jira = ctrl.and_then(|ctrl| ctrl.jira.as_ref()).and_then(|jira| {
            let site = jira.site.as_deref()?.trim();
            let email = jira.email.as_deref()?.trim();
            if site.is_empty() || email.is_empty() {
                return None;
            }
            Some(JiraSettings {
                site: site.to_string(),
                email: email.to_string(),
                statuses: jira.statuses.clone().unwrap_or_default(),
                projects: jira.projects.clone().unwrap_or_default(),
            })
        });
        Self {
            enabled: ctrl.and_then(|ctrl| ctrl.enabled).unwrap_or(true),
            jira,
        }
    }
}

pub fn init(cx: &mut App) {
    cx.observe_new(
        |workspace: &mut Workspace, window, cx: &mut Context<Workspace>| {
            let Some(window) = window else {
                return;
            };
            workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
                workspace.toggle_panel_focus::<CtrlPanel>(window, cx);
            });
            sync_panel_with_settings(workspace, window, cx);
            // Adding or removing the panel when the setting flips lets Ctrl be toggled without a restart.
            cx.observe_global_in::<SettingsStore>(window, sync_panel_with_settings)
                .detach();
        },
    )
    .detach();
}

fn sync_panel_with_settings(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let enabled = CtrlSettings::get_global(cx).enabled;
    match (enabled, workspace.panel::<CtrlPanel>(cx)) {
        (true, None) => {
            let workspace_handle = workspace.weak_handle();
            let panel = cx.new(|cx| CtrlPanel::new(workspace_handle, window, cx));
            workspace.add_panel(panel, window, cx);
        }
        (false, Some(panel)) => workspace.remove_panel(&panel, window, cx),
        _ => {}
    }
}

enum JiraState {
    NotConfigured,
    LoadingToken,
    NeedsToken { error: Option<SharedString> },
    Ready,
}

pub struct CtrlPanel {
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    position: DockPosition,
    jira_settings: Option<JiraSettings>,
    jira_state: JiraState,
    jira_token: Option<String>,
    jira_issues: Option<Vec<JiraIssue>>,
    jira_error: Option<SharedString>,
    jira_fetching: bool,
    collapsed_statuses: HashSet<String>,
    token_input: Entity<InputField>,
    token_task: Option<Task<()>>,
    fetch_task: Option<Task<()>>,
    _refresh_loop: Task<()>,
    _settings_subscription: Subscription,
}

impl CtrlPanel {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let token_input =
            cx.new(|cx| InputField::new(window, cx, "Paste your Jira API token").masked(true));
        let settings_subscription =
            cx.observe_global::<SettingsStore>(|this, cx| this.apply_settings(cx));
        let refresh_loop = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(JIRA_REFRESH_INTERVAL).await;
                if this.update(cx, |this, cx| this.refresh_jira(cx)).is_err() {
                    break;
                }
            }
        });

        let mut this = Self {
            workspace,
            focus_handle: cx.focus_handle(),
            position: DockPosition::Left,
            jira_settings: None,
            jira_state: JiraState::NotConfigured,
            jira_token: None,
            jira_issues: None,
            jira_error: None,
            jira_fetching: false,
            collapsed_statuses: HashSet::default(),
            token_input,
            token_task: None,
            fetch_task: None,
            _refresh_loop: refresh_loop,
            _settings_subscription: settings_subscription,
        };
        this.apply_settings(cx);
        this
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let jira_settings = CtrlSettings::get_global(cx).jira.clone();
        if jira_settings == self.jira_settings {
            return;
        }
        let previous_settings = std::mem::replace(&mut self.jira_settings, jira_settings.clone());
        self.jira_issues = None;
        self.jira_error = None;
        self.jira_fetching = false;
        self.fetch_task = None;

        match jira_settings {
            None => {
                self.jira_token = None;
                self.token_task = None;
                self.jira_state = JiraState::NotConfigured;
            }
            Some(settings) => {
                let same_account = previous_settings.is_some_and(|previous| {
                    previous.base_url() == settings.base_url() && previous.email == settings.email
                });
                if same_account && self.jira_token.is_some() {
                    self.refresh_jira(cx);
                } else {
                    self.jira_token = None;
                    self.load_jira_token(settings, cx);
                }
            }
        }
        cx.notify();
    }

    fn load_jira_token(&mut self, settings: JiraSettings, cx: &mut Context<Self>) {
        self.jira_state = JiraState::LoadingToken;
        let credentials_provider = zed_credentials_provider::global(cx);
        self.token_task = Some(cx.spawn(async move |this, cx| {
            let credentials = credentials_provider
                .read_credentials(&settings.base_url(), cx)
                .await;
            this.update(cx, |this, cx| {
                this.jira_state = match credentials {
                    Ok(Some((username, secret))) if username == settings.email => {
                        match String::from_utf8(secret) {
                            Ok(token) => {
                                this.jira_token = Some(token);
                                this.refresh_jira(cx);
                                JiraState::Ready
                            }
                            Err(_) => JiraState::NeedsToken {
                                error: Some(
                                    "The stored token is unreadable. Paste it again.".into(),
                                ),
                            },
                        }
                    }
                    Ok(_) => JiraState::NeedsToken { error: None },
                    Err(error) => JiraState::NeedsToken {
                        error: Some(format!("Couldn't read the keychain: {error:#}").into()),
                    },
                };
                cx.notify();
            })
            .log_err();
        }));
    }

    fn save_jira_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.jira_settings.clone() else {
            return;
        };
        let token = self.token_input.read(cx).text(cx).trim().to_string();
        if token.is_empty() {
            return;
        }
        self.token_input
            .update(cx, |input, cx| input.clear(window, cx));
        self.jira_state = JiraState::LoadingToken;

        let credentials_provider = zed_credentials_provider::global(cx);
        self.token_task = Some(cx.spawn(async move |this, cx| {
            let result = credentials_provider
                .write_credentials(&settings.base_url(), &settings.email, token.as_bytes(), cx)
                .await;
            this.update(cx, |this, cx| {
                this.jira_state = match result {
                    Ok(()) => {
                        this.jira_token = Some(token);
                        this.refresh_jira(cx);
                        JiraState::Ready
                    }
                    Err(error) => JiraState::NeedsToken {
                        error: Some(format!("Couldn't save the token: {error:#}").into()),
                    },
                };
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn refresh_jira(&mut self, cx: &mut Context<Self>) {
        let (Some(settings), Some(token)) = (self.jira_settings.clone(), self.jira_token.clone())
        else {
            return;
        };
        if self.jira_fetching {
            return;
        }
        self.jira_fetching = true;

        let fetch = cx.background_spawn(jira::fetch_assigned_issues(
            cx.http_client(),
            settings,
            token,
        ));
        self.fetch_task = Some(cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| {
                this.jira_fetching = false;
                match result {
                    Ok(issues) => {
                        this.jira_issues = Some(issues);
                        this.jira_error = None;
                    }
                    Err(error) if error.is::<JiraUnauthorized>() => {
                        this.jira_token = None;
                        this.jira_issues = None;
                        this.jira_state = JiraState::NeedsToken {
                            error: Some(error.to_string().into()),
                        };
                    }
                    Err(error) => this.jira_error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn render_jira_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_refresh = matches!(self.jira_state, JiraState::Ready) && !self.jira_fetching;
        h_flex()
            .w_full()
            .px_3()
            .py_2()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                h_flex()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::Jira)
                            .size(IconSize::Small)
                            .color(Color::Custom(rgb(JIRA_BLUE).into())),
                    )
                    .child(Label::new("Jira tasks"))
                    .when_some(self.jira_issues.as_ref(), |this, issues| {
                        this.child(Label::new(issues.len().to_string()).color(Color::Muted))
                    }),
            )
            .child(
                IconButton::new("ctrl-refresh-jira", IconName::RotateCw)
                    .icon_size(IconSize::Small)
                    .disabled(!can_refresh)
                    .tooltip(Tooltip::text("Refresh Jira Tasks"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_jira(cx))),
            )
    }

    fn render_jira_body(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.jira_state {
            JiraState::NotConfigured => v_flex()
                .p_3()
                .gap_2()
                .child(
                    Label::new("Add your Jira site to settings.json to see your tasks here:")
                        .color(Color::Muted),
                )
                .child(
                    Label::new(r#""ctrl": { "jira": { "site": "…", "email": "…" } }"#)
                        .size(LabelSize::Small),
                )
                .into_any_element(),
            JiraState::LoadingToken => v_flex()
                .p_3()
                .child(Label::new("Loading…").color(Color::Muted))
                .into_any_element(),
            JiraState::NeedsToken { error } => {
                let email = self
                    .jira_settings
                    .as_ref()
                    .map(|settings| settings.email.clone())
                    .unwrap_or_default();
                v_flex()
                    .p_3()
                    .gap_2()
                    .child(Label::new(format!("Paste a Jira API token for {email}.")))
                    .child(
                        Label::new("It's stored in your keychain, never in settings.")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(self.token_input.clone())
                    .when_some(error.clone(), |this, error| {
                        this.child(Label::new(error).size(LabelSize::Small).color(Color::Error))
                    })
                    .child(
                        Button::new("ctrl-save-jira-token", "Save Token")
                            .style(ButtonStyle::Filled)
                            .full_width()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_jira_token(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("ctrl-create-jira-token", "Create an API token")
                            .style(ButtonStyle::Subtle)
                            .full_width()
                            .on_click(|_, _, cx| cx.open_url(JIRA_API_TOKENS_URL)),
                    )
                    .into_any_element()
            }
            JiraState::Ready => self.render_jira_issues(cx),
        }
    }

    fn open_task(&mut self, issue: &JiraIssue, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(settings), Some(api_token)) =
            (self.jira_settings.clone(), self.jira_token.clone())
        else {
            return;
        };
        let key = issue.key.clone();
        let summary = issue.summary.clone();
        self.workspace
            .update(cx, |workspace, cx| {
                let existing = workspace
                    .items_of_type::<JiraTaskView>(cx)
                    .find(|view| view.read(cx).key() == key);
                match existing {
                    Some(existing) => {
                        workspace.activate_item(&existing, true, true, window, cx);
                    }
                    None => {
                        let view =
                            cx.new(|cx| JiraTaskView::new(settings, api_token, key, summary, cx));
                        workspace.add_item_to_active_pane(Box::new(view), None, true, window, cx);
                    }
                }
            })
            .log_err();
    }

    fn toggle_status_collapsed(&mut self, status: &str, cx: &mut Context<Self>) {
        if !self.collapsed_statuses.remove(status) {
            self.collapsed_statuses.insert(status.to_string());
        }
        cx.notify();
    }

    fn render_jira_issues(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.jira_settings.as_ref() else {
            return div().into_any_element();
        };
        let message = match (&self.jira_issues, &self.jira_error) {
            (_, Some(error)) => Some(Label::new(error.clone()).color(Color::Error)),
            (None, None) => Some(Label::new("Loading tasks…").color(Color::Muted)),
            (Some(issues), None) if issues.is_empty() => {
                Some(Label::new("No tasks in these statuses.").color(Color::Muted))
            }
            (Some(_), None) => None,
        };

        let hover_background = cx.theme().colors().ghost_element_hover;

        v_flex()
            .id("ctrl-jira-issues")
            .flex_1()
            .overflow_y_scroll()
            .when_some(message, |this, message| {
                this.child(div().p_3().child(message.size(LabelSize::Small)))
            })
            .children(
                group_by_status(self.jira_issues.as_deref().unwrap_or_default(), settings)
                    .into_iter()
                    .map(|(status, issues)| {
                        let is_open = !self.collapsed_statuses.contains(&status);
                        let toggle = || {
                            let status = status.clone();
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_status_collapsed(&status, cx)
                            })
                        };
                        let toggle_from_row = toggle();
                        let toggle_from_arrow = toggle();
                        v_flex()
                            .px_1()
                            .pb_1()
                            .child(
                                h_flex()
                                    .id(SharedString::from(format!("jira-status-{status}")))
                                    .mt_1()
                                    .px_1()
                                    .py_0p5()
                                    .gap_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(hover_background))
                                    .on_click(toggle_from_row)
                                    .child(
                                        Disclosure::new(
                                            SharedString::from(format!(
                                                "jira-status-disclosure-{status}"
                                            )),
                                            is_open,
                                        )
                                        .on_click(toggle_from_arrow),
                                    )
                                    .when_some(status_emoji(&status), |this, emoji| {
                                        this.child(Label::new(emoji).size(LabelSize::Small))
                                    })
                                    .child(
                                        Label::new(status)
                                            .size(LabelSize::Small)
                                            .color(Color::Muted),
                                    )
                                    .child(
                                        Label::new(issues.len().to_string())
                                            .size(LabelSize::Small)
                                            .color(Color::Disabled),
                                    ),
                            )
                            .when(is_open, |this| {
                                this.children(issues.into_iter().map(|issue| {
                                    let url = settings.issue_url(&issue.key);
                                    let clicked_issue = issue.clone();
                                    ListItem::new(SharedString::from(format!("jira-{}", issue.key)))
                                        .spacing(ListItemSpacing::Sparse)
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .min_w_0()
                                                .child(
                                                    Label::new(issue.key.clone())
                                                        .size(LabelSize::Small)
                                                        .color(Color::Muted),
                                                )
                                                .child(
                                                    Label::new(issue.summary.clone())
                                                        .size(LabelSize::Small)
                                                        .truncate(),
                                                ),
                                        )
                                        .on_click(cx.listener(
                                            move |this, event: &ClickEvent, window, cx| {
                                                if event.modifiers().platform {
                                                    cx.open_url(&url);
                                                } else {
                                                    this.open_task(&clicked_issue, window, cx);
                                                }
                                            },
                                        ))
                                }))
                            })
                    }),
            )
            .into_any_element()
    }
}

/// Matches on keywords rather than exact names because Jira workflows name
/// their statuses differently per project. The order matters: a status like
/// "Ready for review" should read as review, not ready.
fn status_emoji(status: &str) -> Option<&'static str> {
    const KEYWORD_EMOJIS: &[(&[&str], &str)] = &[
        (&["block"], "⛔"),
        (&["review"], "👀"),
        (&["test", "qa"], "🧪"),
        (&["progress"], "🚧"),
        (&["ready"], "🟢"),
        (&["done", "closed", "resolved"], "✅"),
        (&["to do", "todo", "backlog"], "📋"),
    ];
    let status = status.to_lowercase();
    KEYWORD_EMOJIS
        .iter()
        .find(|(keywords, _)| keywords.iter().any(|keyword| status.contains(keyword)))
        .map(|(_, emoji)| *emoji)
}

/// Groups issues in the configured status order; statuses missing from the
/// configuration follow in the order they first appear.
fn group_by_status<'a>(
    issues: &'a [JiraIssue],
    settings: &JiraSettings,
) -> Vec<(String, Vec<&'a JiraIssue>)> {
    let mut groups: Vec<(String, Vec<&JiraIssue>)> = settings
        .statuses
        .iter()
        .map(|status| (status.clone(), Vec::new()))
        .collect();
    for issue in issues {
        match groups
            .iter_mut()
            .find(|(status, _)| status.eq_ignore_ascii_case(&issue.status))
        {
            Some((_, group)) => group.push(issue),
            None => groups.push((issue.status.clone(), vec![issue])),
        }
    }
    groups.retain(|(_, group)| !group.is_empty());
    groups
}

impl EventEmitter<PanelEvent> for CtrlPanel {}

impl Focusable for CtrlPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CtrlPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .track_focus(&self.focus_handle)
            .size_full()
            .child(self.render_jira_header(cx))
            .child(self.render_jira_body(cx))
    }
}

impl Panel for CtrlPanel {
    fn persistent_name() -> &'static str {
        "CtrlPanel"
    }

    fn panel_key() -> &'static str {
        "CtrlPanel"
    }

    fn position(&self, _window: &Window, _cx: &App) -> DockPosition {
        self.position
    }

    fn position_is_valid(&self, _position: DockPosition) -> bool {
        true
    }

    fn set_position(
        &mut self,
        position: DockPosition,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.position = position;
        cx.notify();
    }

    fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
        px(300.)
    }

    fn icon(&self, _window: &Window, _cx: &App) -> Option<IconName> {
        Some(IconName::Ctrl)
    }

    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some("Ctrl")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        ToggleFocus.boxed_clone()
    }

    fn activation_priority(&self) -> u32 {
        8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(key: &str, status: &str) -> JiraIssue {
        JiraIssue {
            key: key.into(),
            summary: String::new(),
            status: status.into(),
        }
    }

    #[test]
    fn test_status_emoji() {
        assert_eq!(status_emoji("In Progress"), Some("🚧"));
        assert_eq!(status_emoji("Ready for dev"), Some("🟢"));
        assert_eq!(status_emoji("Waiting review"), Some("👀"));
        assert_eq!(status_emoji("Ready for review"), Some("👀"));
        assert_eq!(status_emoji("Blocked"), Some("⛔"));
        assert_eq!(status_emoji("In QA"), Some("🧪"));
        assert_eq!(status_emoji("To Do"), Some("📋"));
        assert_eq!(status_emoji("Done"), Some("✅"));
        assert_eq!(status_emoji("Something custom"), None);
    }

    #[test]
    fn test_group_by_status_follows_configured_order() {
        let settings = JiraSettings {
            site: "example.atlassian.net".into(),
            email: "me@example.com".into(),
            statuses: vec![
                "In Progress".into(),
                "Ready for dev".into(),
                "Blocked".into(),
            ],
            projects: Vec::new(),
        };
        let issues = [
            issue("PRD-1", "Ready for dev"),
            issue("PRD-2", "in progress"),
            issue("PRD-3", "Ready for dev"),
            issue("PRD-4", "Waiting review"),
        ];
        let groups = group_by_status(&issues, &settings);
        let summary: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(status, issues)| {
                (
                    status.as_str(),
                    issues.iter().map(|issue| issue.key.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("In Progress", vec!["PRD-2"]),
                ("Ready for dev", vec!["PRD-1", "PRD-3"]),
                ("Waiting review", vec!["PRD-4"]),
            ]
        );
    }
}
