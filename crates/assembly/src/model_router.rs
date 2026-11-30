//! Builds the [`ProviderSet`] a pair's settings describe: one live client per
//! `providers` entry, the order of `model.order`, the tiers of `model.tasks`,
//! and the quota ledger under the state root.
//!
//! Which protocols can be built is not decided here. This assembles a
//! router from whatever is in a
//! [`ModelFactoryRegistry`](base::interface::model_factory::ModelFactoryRegistry);
//! `model::factory::builtin_registry()` is the default contents, and a host
//! that wants a third protocol adds to it rather than editing this file.

use base::interface::credentials::CredentialSource;
use base::interface::exec::{ExecError, HttpRequest, HttpResponse, HttpStream, Network, Origin};
use base::interface::model::Model;
use base::interface::model_factory::ModelFactoryRegistry;
use model::adapter::AnthropicModel;
use model::client::{AnthropicClient, NoCredentialsClient};
use model::routing::{ProviderSet, RoutedProvider};
use settings::quota::FileQuotaLedger;
use settings::Settings;
use std::sync::Arc;

/// Build the providers `settings` describe. The provider the engine supplies
/// when the settings define none talks through `builtin`; the rest are built
/// by the protocols this crate ships, with keys from `credentials`. Usage
/// against quotas is kept under `quota_dir`.
///
/// A provider whose key cannot be found is not an error here: its calls fail
/// with `no_credentials`, which hands them to the next provider in the order.
/// Anything else wrong with a provider — a tier outside its models, an `api`
/// nothing implements, a `base_url` that is not one — fails the build.
pub fn build_task_router(
    settings: &Settings,
    builtin: &Arc<dyn AnthropicClient>,
    credentials: &Arc<dyn CredentialSource>,
    layout: &base::paths::Layout,
    quota_dir: std::path::PathBuf,
) -> Result<ProviderSet, String> {
    let access = ProviderAccess {
        credentials: credentials.clone(),
        relay: None,
    };
    build_routes(settings, builtin, &access, layout, quota_dir)
}

/// How the engine reaches its providers: the keys it holds, and the network
/// an embedder relays `auth: "host"` providers' requests through.
#[derive(Clone)]
pub struct ProviderAccess {
    pub credentials: Arc<dyn CredentialSource>,
    pub relay: Option<Arc<dyn Network>>,
}

/// [`build_task_router`] with `access`'s relay serving the `auth: "host"`
/// providers.
pub fn build_routes(
    settings: &Settings,
    builtin: &Arc<dyn AnthropicClient>,
    access: &ProviderAccess,
    layout: &base::paths::Layout,
    quota_dir: std::path::PathBuf,
) -> Result<ProviderSet, String> {
    let factories = model::factory::builtin_registry()
        .with_credentials(access.credentials.clone())
        .with_network(Arc::new(
            platform::LocalNetwork::default().with_user_agent(layout.user_agent()),
        ));
    let relayed = access.relay.as_ref().map(relayed_registry);
    Ok(routed(settings, builtin, &factories, relayed.as_ref())?
        .with_quota(Arc::new(FileQuotaLedger::new(quota_dir))))
}

/// The protocols this crate ships, sending through `relay` with no
/// credentials on any request.
fn relayed_registry(relay: &Arc<dyn Network>) -> ModelFactoryRegistry {
    model::factory::builtin_registry()
        .with_credentials(Arc::new(Relayed))
        .with_network(Arc::new(WithoutCredentials(relay.clone())))
}

/// [`build_task_router`] against a registry the caller chose — the entry
/// point for a host that registered a protocol of its own — keeping usage
/// against quotas under `quota_dir` the same way.
pub fn build_task_router_with(
    settings: &Settings,
    builtin: &Arc<dyn AnthropicClient>,
    factories: &ModelFactoryRegistry,
    quota_dir: std::path::PathBuf,
) -> Result<ProviderSet, String> {
    Ok(routed(settings, builtin, factories, None)?
        .with_quota(Arc::new(FileQuotaLedger::new(quota_dir))))
}

/// Whether the providers `settings` describe route and build, in their order.
/// No key is asked of anyone: every client is built with a placeholder and
/// thrown away, so a provider's definition is checked without a credential
/// source ever seeing it.
pub fn check_routing(
    settings: &Settings,
    builtin: &Arc<dyn AnthropicClient>,
    relay: Option<&Arc<dyn Network>>,
) -> Result<Vec<String>, String> {
    let factories = model::factory::builtin_registry().with_credentials(Arc::new(Placeholder));
    let relayed = relay.map(relayed_registry);
    Ok(routed(settings, builtin, &factories, relayed.as_ref())?
        .order()
        .to_vec())
}

fn routed(
    settings: &Settings,
    builtin: &Arc<dyn AnthropicClient>,
    factories: &ModelFactoryRegistry,
    relayed: Option<&ModelFactoryRegistry>,
) -> Result<ProviderSet, String> {
    let order = settings.routing()?;
    let mut providers = Vec::with_capacity(settings.providers.len());
    for config in &settings.providers {
        let tiers = config.resolved_tiers()?;
        let client: Arc<dyn Model> = if config.builtin {
            Arc::new(AnthropicModel::new(builtin.clone()))
        } else if config.auth == base::provider::ProviderAuth::Host {
            relayed
                .ok_or_else(|| {
                    format!(
                        "provider `{}` has `auth: \"host\"`, which only an engine whose embedder \
                         relays its model requests (EmbedConfig.model_network) can serve",
                        config.id
                    )
                })?
                .build(&config.id, config)?
        } else if let Some(missing) = factories.missing_credential(&config.id, config) {
            factories
                .clone()
                .with_credentials(Arc::new(Placeholder))
                .build(&config.id, config)?;
            Arc::new(
                AnthropicModel::new(Arc::new(NoCredentialsClient::new(format!(
                    "provider `{}` has no API key ({missing}): set its `api_key_env`, or have \
                     the host supply one through its CredentialSource; the request was not sent",
                    config.id
                ))))
                .with_provenance(&config.id),
            )
        } else {
            factories.build(&config.id, config)?
        };
        providers.push(RoutedProvider {
            config: config.clone(),
            tiers,
            client,
        });
    }
    ProviderSet::new(
        providers,
        order.iter().map(|(p, _)| p.id.clone()).collect(),
        settings.model.tasks.clone(),
    )
}

/// What the clients of a relayed provider are built with: never sent, since
/// [`WithoutCredentials`] takes it off every request.
struct Relayed;

impl CredentialSource for Relayed {
    fn api_key(
        &self,
        _provider_id: &str,
        _config: &base::provider::ProviderConfig,
    ) -> Result<base::interface::credentials::Secret, String> {
        Ok(base::interface::credentials::Secret::new("relayed-by-host"))
    }
}

/// The embedder's network, handed each request with every header that could
/// carry a credential taken off.
struct WithoutCredentials(Arc<dyn Network>);

const CREDENTIAL_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api-key",
    "x-goog-api-key",
];

fn bare(mut req: HttpRequest) -> HttpRequest {
    req.headers
        .retain(|name, _| !CREDENTIAL_HEADERS.contains(&name.to_ascii_lowercase().as_str()));
    req
}

#[async_trait::async_trait]
impl Network for WithoutCredentials {
    async fn send(&self, req: HttpRequest, origin: Origin) -> Result<HttpResponse, ExecError> {
        self.0.send(bare(req), origin).await
    }

    async fn open(&self, req: HttpRequest, origin: Origin) -> Result<HttpStream, ExecError> {
        self.0.open(bare(req), origin).await
    }

    fn permits(&self, host: &str, origin: Origin) -> bool {
        self.0.permits(host, origin)
    }
}

/// A key for checking that a provider builds; the client built with it is
/// thrown away.
struct Placeholder;

impl CredentialSource for Placeholder {
    fn api_key(
        &self,
        _provider_id: &str,
        _config: &base::provider::ProviderConfig,
    ) -> Result<base::interface::credentials::Secret, String> {
        Ok(base::interface::credentials::Secret::new("placeholder"))
    }
}

#[cfg(test)]
mod tests;
