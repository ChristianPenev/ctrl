use gpui::{
    Action, App, Context, EventEmitter, FocusHandle, Focusable, Pixels, Render, Window, actions, px,
};
use settings::{RegisterSetting, Settings, SettingsStore};
use ui::prelude::*;
use workspace::{
    Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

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
}

impl Settings for CtrlSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        Self {
            enabled: content
                .ctrl
                .as_ref()
                .and_then(|ctrl| ctrl.enabled)
                .unwrap_or(true),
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
            let panel = cx.new(CtrlPanel::new);
            workspace.add_panel(panel, window, cx);
        }
        (false, Some(panel)) => workspace.remove_panel(&panel, window, cx),
        _ => {}
    }
}

pub struct CtrlPanel {
    focus_handle: FocusHandle,
    position: DockPosition,
}

impl CtrlPanel {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            position: DockPosition::Left,
        }
    }
}

impl EventEmitter<PanelEvent> for CtrlPanel {}

impl Focusable for CtrlPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CtrlPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .track_focus(&self.focus_handle)
            .size_full()
            .p_4()
            .gap_2()
            .child(Label::new("Ctrl").size(LabelSize::Large))
            .child(
                Label::new("Your agents, tasks and reviews will live here.").color(Color::Muted),
            )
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

    fn set_position(&mut self, position: DockPosition, _window: &mut Window, cx: &mut Context<Self>) {
        self.position = position;
        cx.notify();
    }

    fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
        px(300.)
    }

    fn icon(&self, _window: &Window, _cx: &App) -> Option<IconName> {
        Some(IconName::Control)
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
