//! 可选单元在装配层的选择点：每个单元一对同签名的 `live.rs`（编进来时）与 `off.rs`（没编进来时），
//! 这里按 feature 选其一，别处只经 `units::<单元>` 调用，不再写这些单元的 `cfg`。
//! `compiled()` 并入 `modules::compiled()`（`daemon.ping` 的 `modules`）；`check()` 在启动时裁决
//! 设置里引用了未编入单元的段：护栏类单元返回错误，观测类单元警告并忽略。脚本载体 `scripts`
//! 不是单元，但绑在守卫点上的脚本同样是护栏，没有载体时也在这里拒绝。
//! 设计见 `docs/build_profiles.md`。

use base::interface::script::ScriptBinding;
use settings::LoadedSettings;

#[cfg_attr(feature = "hooks", path = "hooks/live.rs")]
#[cfg_attr(not(feature = "hooks"), path = "hooks/off.rs")]
pub(crate) mod hooks;

#[cfg_attr(feature = "permissions", path = "permissions/live.rs")]
#[cfg_attr(not(feature = "permissions"), path = "permissions/off.rs")]
pub(crate) mod permissions;

#[cfg_attr(feature = "telemetry", path = "telemetry/live.rs")]
#[cfg_attr(not(feature = "telemetry"), path = "telemetry/off.rs")]
pub(crate) mod telemetry;

#[cfg_attr(feature = "memory", path = "memory/live.rs")]
#[cfg_attr(not(feature = "memory"), path = "memory/off.rs")]
pub(crate) mod memory;

/// A setting or option that only a unit this build does not include can honour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnitMissing {
    pub(crate) unit: &'static str,
    /// Dotted, as the settings file or `options` spells it.
    pub(crate) setting: String,
}

impl std::fmt::Display for UnitMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`{}` needs the `{}` unit, which this build does not include",
            self.setting, self.unit
        )
    }
}

impl std::error::Error for UnitMissing {}

/// The units compiled into this build.
pub(crate) fn compiled() -> Vec<&'static str> {
    [
        (cfg!(feature = "telemetry"), "telemetry"),
        (cfg!(feature = "hooks"), "hooks"),
        (cfg!(feature = "memory"), "memory"),
        (cfg!(feature = "permissions"), "permissions"),
    ]
    .into_iter()
    .filter_map(|(compiled, unit)| compiled.then_some(unit))
    .collect()
}

/// What the settings ask of units this build does not include: `Err` for one
/// that cannot be ignored, a warning for each section that is.
pub(crate) fn check(settings: &LoadedSettings) -> Result<(), UnitMissing> {
    refuse_unrunnable_scripts(settings, cfg!(feature = "scripts"))?;
    for (unit, ignored) in [
        ("telemetry", telemetry::ignored_settings(settings)?),
        ("hooks", hooks::ignored_settings(settings)?),
        ("memory", memory::ignored_settings(settings)?),
        ("permissions", permissions::ignored_settings(settings)?),
    ] {
        for section in ignored {
            tracing::warn!(
                section,
                unit,
                "settings configure a unit this build does not include; ignored"
            );
        }
    }
    Ok(())
}

/// What [`check`] refuses, without its warnings: for each engine built, whose
/// settings may carry a project's layers startup never read.
pub(crate) fn refuse_unbuilt(settings: &LoadedSettings) -> Result<(), UnitMissing> {
    refuse_unrunnable_scripts(settings, cfg!(feature = "scripts"))?;
    hooks::ignored_settings(settings)?;
    permissions::ignored_settings(settings).map(drop)
}

/// The script points that refuse or rewrite a tool or model call, or what a
/// recall hands the model: the ones that follow a session into the agents it
/// spawns, since a policy that lapses there is none. A session must not run
/// without such a script, as it must not without the hooks or deny rules its
/// settings configure. The prompt points only shape one session's prompt and
/// drop out with an error logged.
const SCRIPT_GUARD_POINTS: &[&str] = &[
    "tool.around",
    "tool.result",
    "model.request",
    "model.message",
    "memory.retrieval_hook",
];

/// The index and point of the first of `bindings` that is a guard, when this
/// build has no script `carrier` to run it.
pub(crate) fn unrunnable_script_guard(
    bindings: &[ScriptBinding],
    carrier: bool,
) -> Option<(usize, &str)> {
    if carrier {
        return None;
    }
    bindings
        .iter()
        .enumerate()
        .find(|(_, b)| SCRIPT_GUARD_POINTS.contains(&b.point.as_str()))
        .map(|(i, b)| (i, b.point.as_str()))
}

fn refuse_unrunnable_scripts(settings: &LoadedSettings, carrier: bool) -> Result<(), UnitMissing> {
    let bindings = crate::settings_sections::ScriptBindings::of(&settings.values);
    match unrunnable_script_guard(&bindings, carrier) {
        Some((i, point)) => Err(UnitMissing {
            unit: "scripts",
            setting: format!("scripts[{i}].point = \"{point}\""),
        }),
        None => Ok(()),
    }
}

/// `Err` for a settings write that only a unit this build does not include
/// could honour.
pub(crate) fn check_write(
    changes: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), UnitMissing> {
    changes.iter().try_for_each(|(key, value)| {
        hooks::check_write(key, value)?;
        permissions::check_write(key, value)
    })
}

#[cfg(test)]
mod tests;
