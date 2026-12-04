use anyhow::Context;
use anyhow::Result;
use codex_app_server::in_process::EmbeddedNetworkPolicy;
use codex_cloud_config::managed_config_bundle_loader_for_storage;
use codex_config::CloudConfigBundleLoader;
use codex_config::ConfigLayerSource;
use codex_config::ConfigLoadOptions;
use codex_core::config::Config;
use codex_core::config::ConfigBuilder;
use codex_core::config::ConfigOverrides;
use codex_core::config::ConfigTomlLoadResult;
use codex_core::config::LoaderOverrides;
use codex_core::config::bootstrap_auth_config;
use codex_core::config::find_codex_home;
use codex_core::config::load_config_toml_with_layer_stack_and_env_seed;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_cli::CliConfigOverrides;

pub async fn load_config(
    config_overrides: &CliConfigOverrides,
    loader_overrides: LoaderOverrides,
) -> Result<Config> {
    let mut config = config_builder(
        config_overrides,
        loader_overrides,
        ConfigOverrides::default(),
    )
    .await?
    .build()
    .await
    .context("failed to load configuration")?;
    config.config_layer_stack.ensure_config_server_applied()?;
    EmbeddedNetworkPolicy::default().activate(&mut config);
    Ok(config)
}

/// How the config builder may reach managed (remote) configuration.
///
/// Fork (2026-12-02): `doctor` used to resolve the managed bundle unconditionally,
/// and `managed_config_bundle_loader_for_storage` falls back to the ChatGPT
/// backend whenever a stored ChatGPT login exists — so a leftover login made a
/// "local" diagnostic contact chatgpt.com. Diagnostics now choose explicitly.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloudConfigPolicy {
    /// Company configuration or the ChatGPT backend for first-party model authentication.
    Managed,
    /// Diagnostics use a configured service or an explicitly selected ChatGPT base URL.
    ExplicitOnly,
    /// Read only local configuration layers.
    Local,
}

pub async fn config_builder(
    config_overrides: &CliConfigOverrides,
    loader_overrides: LoaderOverrides,
    harness_overrides: ConfigOverrides,
) -> Result<ConfigBuilder> {
    let cli_overrides = config_overrides
        .parse_overrides()
        .map_err(anyhow::Error::msg)?;
    let env_seed_overrides = codex_utils_cli::nuwax_env_overrides(
        codex_utils_cli::nuwax_env_from_process(),
        harness_overrides.model.as_deref(),
        harness_overrides.model_provider.as_deref(),
        &cli_overrides,
    )
    .map_err(anyhow::Error::msg)?;
    config_builder_from_parsed_overrides(
        codex_config::LaunchOverrides {
            cli_overrides,
            env_seed_overrides,
        },
        loader_overrides,
        harness_overrides,
        CloudConfigPolicy::Managed,
    )
    .await
}

pub async fn config_builder_from_parsed_overrides(
    launch_overrides: codex_config::LaunchOverrides,
    loader_overrides: LoaderOverrides,
    harness_overrides: ConfigOverrides,
    cloud_policy: CloudConfigPolicy,
) -> Result<ConfigBuilder> {
    config_builder_and_config_toml_from_parsed_overrides(
        launch_overrides,
        loader_overrides,
        harness_overrides,
        cloud_policy,
    )
    .await
    .map(|(builder, _)| builder)
}

pub async fn config_builder_and_config_toml_from_parsed_overrides(
    launch_overrides: codex_config::LaunchOverrides,
    loader_overrides: LoaderOverrides,
    harness_overrides: ConfigOverrides,
    cloud_policy: CloudConfigPolicy,
) -> Result<(ConfigBuilder, ConfigTomlLoadResult)> {
    let codex_config::LaunchOverrides {
        cli_overrides,
        env_seed_overrides,
    } = launch_overrides;
    let codex_home = find_codex_home().context("failed to resolve CODEX_HOME")?;
    let network_policy = EmbeddedNetworkPolicy::load(&loader_overrides).await;
    let cwd = match harness_overrides.cwd.as_deref() {
        Some(cwd) => AbsolutePathBuf::relative_to_current_dir(cwd),
        None => AbsolutePathBuf::current_dir(),
    }
    .context("failed to resolve current directory")?;
    let bootstrap_config = load_config_toml_with_layer_stack_and_env_seed(
        codex_home.as_path(),
        Some(&cwd),
        cli_overrides.clone(),
        env_seed_overrides.clone(),
        ConfigLoadOptions {
            loader_overrides: loader_overrides.clone(),
            strict_config: false,
            cloud_config_bundle: CloudConfigBundleLoader::default(),
        },
    )
    .await
    .context("failed to load bootstrap configuration")?;
    let cloud_config_bundle = cloud_bundle_for_policy(
        cloud_policy,
        &network_policy,
        codex_home.as_path(),
        &bootstrap_config,
        harness_overrides.model_provider.as_deref(),
    )
    .await?;

    Ok((
        ConfigBuilder::default()
            .codex_home(codex_home.to_path_buf())
            .cli_overrides(cli_overrides)
            .env_seed_overrides(env_seed_overrides)
            .loader_overrides(loader_overrides)
            .harness_overrides(harness_overrides)
            .cloud_config_bundle(cloud_config_bundle)
            .fallback_cwd(Some(cwd.to_path_buf())),
        bootstrap_config,
    ))
}

/// Resolves the managed-config bundle according to the caller's policy.
async fn cloud_bundle_for_policy(
    policy: CloudConfigPolicy,
    network_policy: &EmbeddedNetworkPolicy,
    codex_home: &std::path::Path,
    bootstrap_config: &ConfigTomlLoadResult,
    provider_override: Option<&str>,
) -> Result<CloudConfigBundleLoader> {
    let requirements = bootstrap_config.config_layer_stack.requirements_toml();
    let configured_service = requirements.config_server.is_some()
        || requirements.chatgpt_base_url.is_some()
        || bootstrap_config
            .config_layer_stack
            .layers_high_to_low()
            .any(|layer| {
                !matches!(layer.name, ConfigLayerSource::PackagedDefaults { .. })
                    && layer.config.get("chatgpt_base_url").is_some()
            });
    let allow_remote = match policy {
        CloudConfigPolicy::Managed => {
            requirements.config_server.is_some()
                || bootstrap_config.uses_first_party_auth(provider_override)
        }
        CloudConfigPolicy::ExplicitOnly => configured_service,
        CloudConfigPolicy::Local => false,
    };
    if !allow_remote {
        return Ok(CloudConfigBundleLoader::default());
    }
    managed_config_bundle_loader_for_storage(
        network_policy.bind_bootstrap_auth(
            bootstrap_auth_config(codex_home, bootstrap_config)
                .context("failed to resolve cloud configuration authentication")?,
        ),
        requirements,
        /*enable_codex_api_key_env*/ false,
    )
    .await
    .context("failed to initialize cloud configuration authentication")
}
