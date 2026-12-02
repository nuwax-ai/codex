use super::*;
use anyhow::Result;
use codex_config::ConfigLayerSource;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn deferred_provider_startup_does_not_fetch_chatgpt_managed_config() -> Result<()> {
    let server = wiremock::MockServer::start().await;
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join("config.toml"),
        format!("chatgpt_base_url = '{}/backend-api'", server.uri()),
    )?;
    let manager = ConfigManager::without_managed_config_for_tests(home.path().to_path_buf())
        .with_provider_selection_deferred(true);
    let config = manager.load_startup_config(None).await?.config;
    let auth = AuthManager::from_auth_for_testing(
        codex_login::CodexAuth::create_dummy_chatgpt_auth_for_testing(),
    );

    manager.update_managed_startup_config_loader(auth, &config);
    let snapshot = manager.current_managed_config_loader().get_snapshot().await;

    assert!(snapshot.bundle.is_ok());
    assert!(
        server
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn company_config_server_keeps_acp_provider_selection_deferred() -> Result<()> {
    let home = tempfile::tempdir()?;
    let requirements = home.path().join("requirements.toml");
    std::fs::write(
        &requirements,
        "[config_server]\nbase_url = 'https://company.example/team/'\n",
    )?;
    let mut overrides = LoaderOverrides::without_managed_config_for_tests();
    overrides.system_requirements_path = Some(requirements);
    let manager = ConfigManager::new_for_tests(
        home.path().to_path_buf(),
        Vec::new(),
        overrides,
        CloudConfigBundleLoader::default(),
    )
    .with_provider_selection_deferred(true);
    let config = manager.load_startup_config(None).await?.config;
    let auth = manager.auth_manager_for_startup(&config).await?;

    manager.update_managed_startup_config_loader(auth, &config);

    assert!(
        manager
            .current_managed_config_loader()
            .config_server()
            .is_some()
    );
    assert!(manager.provider_selection_is_deferred());
    Ok(())
}

#[tokio::test]
async fn startup_config_fallback_preserves_environment_provider_seeds() -> Result<()> {
    let home = tempfile::tempdir()?;
    let config_path = home.path().join("config.toml");
    let invalid_config = "[invalid";
    std::fs::write(&config_path, invalid_config)?;
    let seeds = vec![
        (
            "model_providers.nuwax_env".into(),
            toml::from_str(
                "name = 'Environment provider'\nbase_url = 'https://gateway.example/v1'\nwire_api = 'chat'\nenv_key = 'NUWAX_API_KEY'",
            )?,
        ),
        (
            "model_provider".into(),
            TomlValue::String("nuwax_env".into()),
        ),
        (
            "model".into(),
            TomlValue::String("environment-model".into()),
        ),
    ];
    for cli_overrides in [
        Vec::new(),
        vec![(
            "model_provider".into(),
            TomlValue::String("nuwax_env".into()),
        )],
    ] {
        let mut manager = ConfigManager::new_for_tests(
            home.path().to_path_buf(),
            cli_overrides,
            LoaderOverrides::without_managed_config_for_tests(),
            CloudConfigBundleLoader::default(),
        );
        manager.env_seed_overrides = seeds.clone();
        assert!(
            manager
                .load_latest_config(/*fallback_cwd*/ None)
                .await
                .is_err()
        );
        let startup = manager.load_startup_config(/*fallback_cwd*/ None).await?;
        assert!(startup.used_defaults);
        let config = startup.config;
        assert_eq!(
            (
                config.model_provider_id.as_str(),
                config.model.as_deref(),
                config.model_provider.base_url.as_deref(),
                config.model_provider.env_key.as_deref(),
            ),
            (
                "nuwax_env",
                Some("environment-model"),
                Some("https://gateway.example/v1"),
                Some("NUWAX_API_KEY"),
            ),
        );
        assert!(config.config_layer_stack.layers_high_to_low().any(|layer| {
            layer.name == ConfigLayerSource::EnvSeed
                && layer.config.get("model_providers").is_some()
        }));
        assert_eq!(std::fs::read_to_string(&config_path)?, invalid_config);
    }
    Ok(())
}
