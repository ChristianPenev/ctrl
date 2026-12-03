use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use settings_macros::{MergeFrom, with_fallible_options};

/// Settings for Ctrl's own features, layered on top of the editor.
#[with_fallible_options]
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, MergeFrom, PartialEq)]
pub struct CtrlSettingsContent {
    /// Whether Ctrl's panels and features are enabled.
    ///
    /// Default: true
    pub enabled: Option<bool>,
    /// Jira Cloud tasks shown in the Ctrl panel.
    pub jira: Option<CtrlJiraSettingsContent>,
}

/// Which Jira Cloud tasks the Ctrl panel shows. The API token is stored in the
/// system keychain, never in settings.
#[with_fallible_options]
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, MergeFrom, PartialEq)]
pub struct CtrlJiraSettingsContent {
    /// The Jira Cloud site, e.g. "yourcompany.atlassian.net".
    pub site: Option<String>,
    /// The email of the Atlassian account that the API token belongs to.
    pub email: Option<String>,
    /// Only show tasks in these statuses, grouped in this order.
    ///
    /// Default: every status that isn't done
    pub statuses: Option<Vec<String>>,
    /// Only show tasks from these project keys, e.g. ["PRD"].
    ///
    /// Default: all projects
    pub projects: Option<Vec<String>>,
}
