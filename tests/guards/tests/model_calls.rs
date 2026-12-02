//! MODEL-1: a call goes out to a model in a few known places, so a model
//! interceptor sees "every model call" — the turn's own calls in
//! `turn::request` and every side call through `runtime::side_model`.
//!
//! syn cannot tell `Model::stream` from any other `stream`, but it is the one
//! that takes five arguments (prompt, tools, messages, params, cancel). Every
//! production place that makes such a call is listed with why it may: the
//! two gateways, the wrappers that hand a call on to the model they wrap, a
//! provider's own client, and the side callers whose model is handed to them
//! already decorated by `side_model`. A new place is a model call nothing
//! intercepts until it is put through a gateway.

use guards::allow::{self, Finding};
use guards::scan::{self, Callee};
use guards::{par_flat_map, ws, Hit, SourceFile, View};

/// `file::function` around `hit`, or `file` at its top level.
fn place(f: &SourceFile, hit: &Hit) -> String {
    let around = scan::fns(f, View::Prod)
        .into_iter()
        .filter(|func| func.hit.line <= hit.line && hit.line < func.hit.line + func.lines)
        .max_by_key(|func| func.hit.line);
    match around {
        Some(func) => format!("{}::{}", f.rel, func.qual),
        None => f.rel.clone(),
    }
}

const CALLS_A_MODEL: &[(&str, &str)] = &[
    (
        "crates/runtime/src/agent/turn/request.rs::Agent::send",
        "gateway: the turn's own calls, intercepted just before",
    ),
    (
        "crates/runtime/src/side_model.rs::Intercepted::stream",
        "gateway: every side call, intercepted here",
    ),
    (
        "crates/runtime/src/telemetry_model.rs::TelemetryModel::stream",
        "wrapper: hands the call on to the model it wraps",
    ),
    (
        "crates/runtime/src/agent/turn/metered.rs::Metered::stream",
        "wrapper: hands the call on to the model it wraps",
    ),
    (
        "crates/runtime/src/agent/turn/side_spend.rs::SpentModel::stream",
        "wrapper: hands the call on to the model it wraps",
    ),
    (
        "crates/telemetry/src/recorder/mod.rs::RecorderModel::stream",
        "wrapper: records or replays the call it hands on to the model it wraps",
    ),
    (
        "crates/telemetry/src/recorder/mod.rs::RecorderModel::record",
        "wrapper: the recording half of `RecorderModel::stream`",
    ),
    (
        "crates/model/src/routing.rs::RoutedModel::send",
        "a router handing the call to one provider's client",
    ),
    (
        "crates/telemetry/src/recorder/rerun.rs::rerun_one",
        "a recorded request re-sent on the host's demand, outside any session",
    ),
    (
        "crates/runtime/src/hook_executors.rs::ModelPromptHookExecutor::execute",
        "side call; its model comes from `side_model` (`wire_hooks`)",
    ),
    (
        "crates/runtime/src/agent/turn/memory_extraction.rs::ask_for_memories",
        "side call; its model comes from `side_model` (`Agent::model_for_task`)",
    ),
    (
        "crates/compaction/src/llm_summary.rs::LlmSummarizer::summarize_with",
        "side call; its model comes from `side_model` (`Agent::model_for_task`)",
    ),
    (
        "crates/memory/src/select.rs::select_memories_from",
        "side call; its model comes from `side_model` (`Agent::side_model`)",
    ),
    (
        "crates/tools/src/native_search.rs::NativeSearchProvider::search",
        "side call; its model comes from `side_model` (`register_session_tools`)",
    ),
    (
        "crates/tools/src/page_extract.rs::PageExtractor::extract",
        "side call; its model comes from `side_model` (`register_session_tools`)",
    ),
    (
        "crates/assembly/src/session_pool/parts/factory/namer.rs::SessionNamer::name",
        "side call; its model comes from `side_model` (`Agent::model_for_task`)",
    ),
    (
        "crates/team/src/coordinator/judge.rs::drain",
        "side call; its model comes from `side_model` (`SessionContext::side_model`)",
    ),
];

#[test]
fn a_model_is_called_only_where_its_interceptors_see_the_call() {
    let found = par_flat_map(ws().production(), |f| {
        scan::calls(f, View::Prod)
            .into_iter()
            .filter(|c| {
                matches!(&c.callee, Callee::Method(m) if m == "stream") && c.args.len() == 5
            })
            .map(|c| Finding {
                key: place(f, &c.hit),
                hit: c.hit,
            })
            .collect()
    });
    allow::non_vacuous("model_calls::CALLS_A_MODEL", found.len(), 10);
    allow::check(
        "model_calls::CALLS_A_MODEL",
        found,
        CALLS_A_MODEL,
        "send the call through a gateway: a side call takes its model from \
         `runtime::side_model::SideModels::decorate` (`Agent::model_for_task`, \
         `Agent::side_model`, `SessionContext::side_model`), so the session's model \
         interceptors see it",
    );
}
