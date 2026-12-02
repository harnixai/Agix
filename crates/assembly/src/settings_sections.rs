//! The settings keys the modules own, registered once: every load of settings
//! passes [`all`], so the keys are known to the loader, the trust gate, the
//! unknown-key report and the published schema alike.

use base::interface::script::ScriptBinding;
use settings::keys::{Key, Scope};
use settings::section::{Section, Sections};

/// Scripts bound to extension points — see [`ScriptBinding`]. Empty by
/// default. A build without a script engine refuses a binding to a guard
/// point and runs without the others.
#[derive(
    Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(transparent)]
#[schemars(inline)]
pub struct ScriptBindings(pub Vec<ScriptBinding>);

impl Section for ScriptBindings {
    const KEY: &'static str = "scripts";
    const KEYS: &'static [Key] = &[Key::at("").scope(Scope::Pair).withheld()];
}

impl ScriptBindings {
    pub fn of(settings: &settings::Settings) -> Vec<ScriptBinding> {
        settings.section::<Self>().0
    }
}

pub fn all() -> Sections {
    let sections = Sections::none()
        .with::<crate::plugins::PluginsConfig>()
        .with::<runtime::checkpoint_settings::CheckpointSettings>()
        .with::<ScriptBindings>();
    #[cfg(feature = "agents")]
    let sections = sections.with::<agents::TeamSettings>();
    #[cfg(not(feature = "agents"))]
    let sections = sections.with_spec(settings::section::SectionSpec::inert("team"));
    sections
}

/// Whether `value` can be taken whole as this build's managed settings layer,
/// read exactly as a managed settings file is; the error is what the layer's
/// error would say after the file's path.
pub fn check_managed(value: &serde_json::Value) -> Result<(), String> {
    settings::managed::check(value, &all())
}
