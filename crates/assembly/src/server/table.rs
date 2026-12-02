//! 方法表：每个命名空间在 `methods/<ns>.rs` 里用一次 `rpc_methods!`，展开成元数据
//! 表 `METHODS` 和分派函数；这里把它们串成一张表。分派、`rpc.schema.json`、协议
//! 文档对账都从 [`methods`] 派生。`daemon.auth` 是连接握手（协议 §5.1），不在表里。

use super::DaemonServer;
use crate::rpc::{codes, Client, MethodInfo, RpcError, RpcRequest, RpcResponse};
use crate::session_pool::api::PoolError;
use serde_json::Value;
use std::sync::Arc;

/// One namespace's table. Each entry is
/// `"ns.method" => handler(Params) -> Result;`, optionally followed by
/// `[module, compiled]` for a method of an optional module; attributes before
/// an entry (a `#[cfg]`) apply to its dispatch arm only, so the method stays
/// listed in a build without the module.
///
/// A handler is `async fn(&DaemonServer, &Call, Params) -> R` where `R` is a
/// [`Reply`] of `Result`.
macro_rules! rpc_methods {
    (@module) => { None };
    (@module $module:literal) => { Some($module) };
    (@compiled) => { true };
    (@compiled $compiled:expr) => { $compiled };
    ($(
        $(#[$attr:meta])*
        $name:literal => $handler:ident($params:ty) -> $result:ty $([$module:literal, $compiled:expr])?;
    )*) => {
        pub(in crate::server) const METHODS: &[crate::rpc::MethodInfo] = &[$(
            crate::rpc::MethodInfo {
                name: $name,
                module: rpc_methods!(@module $($module)?),
                compiled: rpc_methods!(@compiled $($compiled)?),
                #[cfg(any(test, feature = "rpc-schema"))]
                params: crate::rpc::schema_of::<$params>,
                #[cfg(any(test, feature = "rpc-schema"))]
                result: crate::rpc::schema_of::<$result>,
            },
        )*];

        const _: () = {
            $({
                #[allow(dead_code)]
                fn _types(_: Option<$params>, _: Option<$result>) {}
            })*
        };

        #[allow(unused_variables)]
        pub(in crate::server) async fn dispatch(
            server: &crate::server::DaemonServer,
            cx: &crate::server::table::Call,
            params: serde_json::Value,
        ) -> Option<Result<serde_json::Value, crate::rpc::RpcError>> {
            match cx.method {
                $(
                    $(#[$attr])*
                    $name => Some(async {
                        let params: $params = crate::server::table::parse_params(cx.method, params)?;
                        let result: $result = crate::server::table::Reply::<$result>::into_reply(
                            $handler(server, cx, params).await,
                        )?;
                        crate::server::table::to_result(result)
                    }.await),
                )*
                _ => None,
            }
        }
    };
}

/// One request as a handler sees it.
pub(super) struct Call {
    pub id: Value,
    pub client: Arc<Client>,
    pub method: &'static str,
}

/// What a handler returns, as the result its table entry declares.
pub(super) trait Reply<R> {
    fn into_reply(self) -> Result<R, RpcError>;
}

impl<R> Reply<R> for Result<R, PoolError> {
    fn into_reply(self) -> Result<R, RpcError> {
        self.map_err(RpcError::from)
    }
}

impl<R> Reply<R> for Result<R, RpcError> {
    fn into_reply(self) -> Result<R, RpcError> {
        self
    }
}

pub(super) fn parse_params<P: serde::de::DeserializeOwned>(
    method: &str,
    params: Value,
) -> Result<P, RpcError> {
    let params = match params {
        Value::Null => Value::Object(Default::default()),
        other => other,
    };
    serde_json::from_value(params).map_err(|e| RpcError {
        code: codes::INVALID_PARAMS,
        message: format!("invalid params for {method}: {e}"),
        data: None,
    })
}

pub(super) fn to_result<R: serde::Serialize>(result: R) -> Result<Value, RpcError> {
    serde_json::to_value(result).map_err(|e| RpcError {
        code: codes::INTERNAL_ERROR,
        message: format!("could not serialize the result: {e}"),
        data: None,
    })
}

macro_rules! namespaces {
    ($($ns:ident),* $(,)?) => {
        /// Every method the daemon answers, namespace by namespace.
        pub fn methods() -> impl Iterator<Item = &'static MethodInfo> {
            [$(super::methods::$ns::METHODS),*].into_iter().flatten()
        }

        async fn route(
            server: &DaemonServer,
            cx: &Call,
            params: Value,
        ) -> Option<Result<Value, RpcError>> {
            $(
                if super::methods::$ns::METHODS.iter().any(|m| m.name == cx.method) {
                    return Box::pin(super::methods::$ns::dispatch(server, cx, params)).await;
                }
            )*
            None
        }
    };
}

namespaces!(
    daemon, config, project, import, scene, mcp, plugin, schedule, session, history, goal, turn,
    tasks, exec,
);

impl DaemonServer {
    pub(super) async fn dispatch(&self, req: RpcRequest, client: Arc<Client>) -> RpcResponse {
        let id = req.id.unwrap_or(Value::Null);
        let host_exec = self.host_exec_for(&client);
        let Some(info) = methods().find(|m| m.name == req.method && offered(m, host_exec)) else {
            return RpcResponse::err(
                id,
                codes::METHOD_NOT_FOUND,
                format!("unknown: {}", req.method),
            );
        };
        if !info.compiled {
            return super::errors::failure(
                id,
                PoolError::ModuleNotCompiled {
                    method: req.method,
                    module: info.module.unwrap_or_default(),
                },
            );
        }
        let cx = Call {
            id,
            client,
            method: info.name,
        };
        // Boxed so the future of a request does not nest every handler's: inlined, a
        // caller's async block awaiting `dispatch_public` overflows rustc's layout depth limit.
        let reply = Box::pin(route(self, &cx, req.params))
            .await
            .unwrap_or_else(|| {
                Err(RpcError {
                    code: codes::METHOD_NOT_FOUND,
                    message: format!("unknown: {}", cx.method),
                    data: None,
                })
            });
        match reply {
            Ok(result) => RpcResponse::ok(cx.id, result),
            Err(error) => RpcResponse {
                jsonrpc: "2.0",
                id: cx.id,
                result: None,
                error: Some(error),
            },
        }
    }
}

/// Whether `info` is answered on a connection that has `exec.*` or not:
/// an `exec.*` method only where the embedder opened it, except that a build
/// without its unit says so on every connection.
fn offered(info: &MethodInfo, host_exec: bool) -> bool {
    let exec = super::methods::exec::METHODS
        .iter()
        .any(|e| e.name == info.name);
    !exec || host_exec || !info.compiled
}

#[cfg(test)]
mod tests {
    use super::{methods, offered};

    #[test]
    fn exec_without_its_unit_names_the_unit_on_every_connection() {
        for name in ["exec.run", "exec.cancel"] {
            let info = methods().find(|m| m.name == name).unwrap();
            assert!(offered(info, true), "{name}");
            assert_eq!(offered(info, false), !info.compiled, "{name}");
            let unbuilt = crate::rpc::MethodInfo {
                compiled: false,
                ..*info
            };
            assert!(offered(&unbuilt, false), "{name}");
        }
        let core = methods().find(|m| m.name == "session.create").unwrap();
        assert!(offered(core, false));
    }

    #[test]
    fn a_method_of_an_optional_unit_names_its_unit_and_follows_its_feature() {
        let units = [
            ("schedule.create", "schedule", cfg!(feature = "schedule")),
            ("config.get", "admin-rpc", cfg!(feature = "admin-rpc")),
            ("project.status", "admin-rpc", cfg!(feature = "admin-rpc")),
            ("import.list", "admin-rpc", cfg!(feature = "admin-rpc")),
            ("scene.list", "admin-rpc", cfg!(feature = "admin-rpc")),
            ("daemon.doctor", "admin-rpc", cfg!(feature = "admin-rpc")),
            (
                "session.export",
                "history-archive",
                cfg!(feature = "history-archive"),
            ),
            (
                "session.import",
                "history-archive",
                cfg!(feature = "history-archive"),
            ),
            (
                "session.search",
                "history-archive",
                cfg!(feature = "history-archive"),
            ),
            ("session.calls", "telemetry", cfg!(feature = "telemetry")),
            ("session.call", "telemetry", cfg!(feature = "telemetry")),
            ("session.callBlob", "telemetry", cfg!(feature = "telemetry")),
            (
                "session.rerunCall",
                "telemetry",
                cfg!(feature = "telemetry"),
            ),
            ("daemon.setHooks", "hooks", cfg!(feature = "hooks")),
            ("session.respondHook", "hooks", cfg!(feature = "hooks")),
            (
                "session.setPermissionMode",
                "permissions",
                cfg!(feature = "permissions"),
            ),
            ("exec.run", "permissions", cfg!(feature = "permissions")),
            ("exec.cancel", "permissions", cfg!(feature = "permissions")),
        ];
        for (name, unit, compiled) in units {
            let info = methods()
                .find(|m| m.name == name)
                .unwrap_or_else(|| panic!("{name} is listed in every build"));
            assert_eq!(info.module, Some(unit), "{name}");
            assert_eq!(info.compiled, compiled, "{name}");
            assert_eq!(
                crate::modules::compiled().contains(&unit),
                compiled,
                "{unit} in daemon.ping's modules"
            );
        }
    }
}
