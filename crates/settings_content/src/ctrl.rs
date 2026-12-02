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
}
