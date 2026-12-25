//! Verifies MCP argument handling and managed networking in standalone commands.

use clap::Parser;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpError;
use codex_http_client::NetworkPolicyDenied;
use pretty_assertions::assert_eq;
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;

use super::McpCli;
use super::McpSubcommand;

#[test]
fn oauth_client_secret_is_redacted_in_parsed_command_debug() {
    let cli = McpCli::try_parse_from([
        "mcp",
        "add",
        "private",
        "--url",
        "https://example.com/mcp",
        "--oauth-client-id",
        "registered-client",
        "--oauth-client-secret",
        "cli-secret-marker",
    ])
    .expect("parse confidential client arguments");
    let debug = format!("{cli:?}");
    assert!(!debug.contains("cli-secret-marker"));
    assert!(debug.contains("oauth_client_secret: Some(<redacted>)"));
    let McpSubcommand::Add(add) = cli.subcommand else {
        panic!("expected MCP add");
    };
    let http = add.transport_args.streamable_http.expect("HTTP arguments");
    assert_eq!(
        http.oauth_client_secret
            .as_ref()
            .map(|secret| secret.as_str()),
        Some("cli-secret-marker")
    );
}

#[test]
fn oauth_client_secret_requires_url_and_client_id_without_disclosure() {
    for args in [
        vec!["--url", "https://example.com/mcp"],
        vec!["--oauth-client-id", "registered-client"],
    ] {
        let error = McpCli::try_parse_from(
            [
                "mcp",
                "add",
                "private",
                "--oauth-client-secret",
                "cli-secret-marker",
            ]
            .into_iter()
            .chain(args),
        )
        .expect_err("client secret requires both HTTP URL and client ID");
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
        assert!(!error.to_string().contains("cli-secret-marker"));
    }
}

async fn isolated_test_home(test_name: &str) -> anyhow::Result<Option<PathBuf>> {
    isolated_test_home_with_env(test_name, &[]).await
}

/// `extra_env` is handed to the child process only. Tests never mutate their own
/// environment: that needs `unsafe`, and other tests run in parallel in the same process.
async fn isolated_test_home_with_env(
    test_name: &str,
    extra_env: &[(&str, &str)],
) -> anyhow::Result<Option<PathBuf>> {
    const CHILD: &str = "CODEX_MCP_NETWORK_TEST_CHILD";
    let test_name = format!("mcp_cmd::tests::{test_name}");
    if std::env::var(CHILD).as_deref() == Ok(test_name.as_str()) {
        return Ok(Some(codex_core::config::find_codex_home()?.to_path_buf()));
    }

    // Only the child receives the temporary home; the production loader resolves
    // CODEX_HOME normally and the parent test process keeps its environment.
    let home = tempfile::tempdir()?;
    let output = timeout(
        Duration::from_secs(45),
        Command::new(std::env::current_exe()?)
            .args(["--exact", &test_name, "--nocapture"])
            .kill_on_drop(true)
            .env(CHILD, &test_name)
            .env("CODEX_HOME", home.path())
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_API_KEY")
            .env_remove("CODEX_ACCESS_TOKEN")
            .envs(extra_env.iter().copied())
            .current_dir(home.path())
            .output(),
    )
    .await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed; 0 failed"),
        "{test_name}: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(None)
}

async fn config_with_application_network(
    home: &std::path::Path,
    requirements: &str,
    extra_config: &str,
) -> anyhow::Result<codex_core::config::Config> {
    std::fs::write(
        home.join("config.toml"),
        format!(
            "forced_login_method = 'api'\n\
             cli_auth_credentials_store = 'file'\n\
             mcp_oauth_credentials_store = 'file'\n\
             [features]\nplugins = false\nrecommended_plugins = false\n\
             {extra_config}"
        ),
    )?;
    std::fs::write(home.join("requirements.toml"), requirements)?;
    load_isolated_config(home).await
}

/// Loads whatever configuration the isolated home currently holds, for assertions after a
/// command has had a chance to rewrite it.
async fn load_isolated_config(
    home: &std::path::Path,
) -> anyhow::Result<codex_core::config::Config> {
    crate::cloud_config::load_config(
        &codex_utils_cli::CliConfigOverrides::default(),
        codex_core::config::LoaderOverrides {
            system_config_path: Some(home.join("absent-system-config.toml")),
            system_requirements_path: Some(home.join("requirements.toml")),
            ignore_project_config: true,
            ..codex_core::config::LoaderOverrides::without_managed_config_for_tests()
        },
    )
    .await
}

fn http_add_args(url: &str) -> super::AddArgs {
    http_add_args_with_client(url, /*oauth_client_id*/ None)
}

fn http_add_args_with_client(url: &str, oauth_client_id: Option<&str>) -> super::AddArgs {
    let mut arguments = vec!["mcp", "add", "policy-probe", "--url", url];
    if let Some(client_id) = oauth_client_id {
        arguments.extend(["--oauth-client-id", client_id]);
    }
    let cli = McpCli::try_parse_from(arguments).expect("parse HTTP add arguments");
    let McpSubcommand::Add(args) = cli.subcommand else {
        panic!("expected MCP add");
    };
    args
}

#[tokio::test]
async fn application_network_mcp_add_denies_initial_oauth_discovery_before_connect()
-> anyhow::Result<()> {
    let Some(home) = isolated_test_home(
        "application_network_mcp_add_denies_initial_oauth_discovery_before_connect",
    )
    .await?
    else {
        return Ok(());
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("https://{}/mcp", listener.local_addr()?);
    let config = config_with_application_network(&home, "[application.network]\n", "").await?;

    // Add deliberately saves the server when discovery is unknown. A successful
    // command is therefore not evidence that its network request was permitted.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        super::run_add(&config, http_add_args(&url)),
    )
    .await??;
    let saved: toml::Value = toml::from_str(&std::fs::read_to_string(home.join("config.toml"))?)?;
    assert_eq!(
        saved["mcp_servers"]["policy-probe"]["url"].as_str(),
        Some(url.as_str())
    );
    // No accepted TCP connection also proves no HTTP discovery request arrived.
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[tokio::test]
async fn application_network_mcp_add_discovers_when_policy_is_disabled() -> anyhow::Result<()> {
    let Some(home) =
        isolated_test_home("application_network_mcp_add_discovers_when_policy_is_disabled").await?
    else {
        return Ok(());
    };
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let url = format!("{}/mcp", server.uri());
    let config =
        config_with_application_network(&home, "[application.network]\nenabled = false\n", "")
            .await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        super::run_add(&config, http_add_args(&url)),
    )
    .await??;
    let requests = server.received_requests().await.expect("recorded requests");
    assert!(
        requests.iter().any(|request| request.url.path() == "/mcp"),
        "the positive control must perform real OAuth discovery"
    );
    // The 404 response has no OAuth support, so this cannot open a browser.
    Ok(())
}

#[tokio::test]
async fn mcp_add_rejects_invalid_template_syntax_before_saving() -> anyhow::Result<()> {
    let Some(home) =
        isolated_test_home("mcp_add_rejects_invalid_template_syntax_before_saving").await?
    else {
        return Ok(());
    };
    let config =
        config_with_application_network(&home, "[application.network]\nenabled = false\n", "")
            .await?;

    for template in [
        "https://example.invalid/${UNCLOSED/mcp",
        "https://example.invalid/{env:BAD-NAME}/mcp",
    ] {
        for client_id in [None, Some("registered-client")] {
            let error = super::run_add(&config, http_add_args_with_client(template, client_id))
                .await
                .expect_err("invalid template syntax must be rejected before saving");
            let message = format!("{error:#}");
            assert!(
                message.contains("invalid environment template"),
                "{template} with client_id={client_id:?}: {message}"
            );
        }
    }
    assert!(
        !std::fs::read_to_string(home.join("config.toml"))?.contains("[mcp_servers.policy-probe]"),
        "no invalid server may be persisted"
    );
    Ok(())
}

/// The usual way to write a templated server is `${BASE_URL}/mcp`, which is not a URL at
/// all until the environment fills it in. `mcp add --oauth-client-id` must still succeed,
/// persist the template, and derive the registered client's callback from the real URL.
#[tokio::test]
async fn mcp_add_registers_a_client_for_a_base_url_taken_from_the_environment() -> anyhow::Result<()>
{
    use codex_config::McpServerTransportConfig;
    use codex_rmcp_client::McpOAuthCallbackMode;
    use codex_rmcp_client::resolve_mcp_oauth_callback_url;

    const BASE_VAR: &str = "CODEX_TEST_MCP_ADD_TEMPLATE_BASE";
    // Nothing listens on the discard port; discovery fails fast and stays "unknown".
    const BASE_URL: &str = "http://127.0.0.1:9";
    let Some(home) = isolated_test_home_with_env(
        "mcp_add_registers_a_client_for_a_base_url_taken_from_the_environment",
        &[(BASE_VAR, BASE_URL)],
    )
    .await?
    else {
        return Ok(());
    };
    let template = format!("${{{BASE_VAR}}}/mcp");
    let config =
        config_with_application_network(&home, "[application.network]\nenabled = false\n", "")
            .await?;

    tokio::time::timeout(
        Duration::from_secs(5),
        super::run_add(
            &config,
            http_add_args_with_client(&template, Some("registered-client")),
        ),
    )
    .await??;

    let saved = load_isolated_config(&home).await?;
    let saved_server = saved
        .mcp_servers
        .get()
        .get("policy-probe")
        .expect("the server was saved");
    let McpServerTransportConfig::StreamableHttp { url, .. } = &saved_server.transport else {
        panic!("the server was added as a streamable HTTP server");
    };
    assert_eq!(url, &template, "the template is what gets persisted");
    let expected_callback = resolve_mcp_oauth_callback_url(
        &format!("{BASE_URL}/mcp"),
        /*global_callback*/ None,
        McpOAuthCallbackMode::CallbackSpecific,
    )?;
    assert_eq!(
        saved_server
            .oauth
            .as_ref()
            .and_then(|oauth| oauth.callback_url.as_deref()),
        Some(expected_callback.as_str()),
        "the callback must be derived from the resolved URL, not from the template text",
    );
    Ok(())
}

/// `mcp add` persists the URL exactly as written, but the redirect of a pre-registered
/// OAuth client is derived while adding, so the template has to resolve for that command.
#[tokio::test]
async fn mcp_add_resolves_templates_to_derive_a_registered_clients_callback() -> anyhow::Result<()>
{
    use codex_config::McpServerTransportConfig;
    use codex_rmcp_client::McpOAuthCallbackMode;
    use codex_rmcp_client::resolve_mcp_oauth_callback_url;

    const PATH_VAR: &str = "CODEX_TEST_MCP_ADD_TEMPLATE_PATH";
    let Some(home) = isolated_test_home_with_env(
        "mcp_add_resolves_templates_to_derive_a_registered_clients_callback",
        &[(PATH_VAR, "mcp")],
    )
    .await?
    else {
        return Ok(());
    };
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let template = format!("{}/${{{PATH_VAR}}}", server.uri());
    let config =
        config_with_application_network(&home, "[application.network]\nenabled = false\n", "")
            .await?;

    tokio::time::timeout(
        Duration::from_secs(5),
        super::run_add(
            &config,
            http_add_args_with_client(&template, Some("registered-client")),
        ),
    )
    .await??;

    // Discovery ran against the resolved URL rather than failing on the template text.
    let requests = server.received_requests().await.expect("recorded requests");
    assert!(
        requests.iter().any(|request| request.url.path() == "/mcp"),
        "{:?}",
        requests
            .iter()
            .map(|request| request.url.to_string())
            .collect::<Vec<_>>()
    );
    let saved = load_isolated_config(&home).await?;
    let saved_server = saved
        .mcp_servers
        .get()
        .get("policy-probe")
        .expect("the server was saved");
    let McpServerTransportConfig::StreamableHttp { url, .. } = &saved_server.transport else {
        panic!("the server was added as a streamable HTTP server");
    };
    assert_eq!(url, &template, "the template is what gets persisted");
    let expected_callback = resolve_mcp_oauth_callback_url(
        &format!("{}/mcp", server.uri()),
        /*global_callback*/ None,
        McpOAuthCallbackMode::CallbackSpecific,
    )?;
    assert_eq!(
        saved_server
            .oauth
            .as_ref()
            .and_then(|oauth| oauth.callback_url.as_deref()),
        Some(expected_callback.as_str()),
    );
    Ok(())
}

#[tokio::test]
async fn mcp_add_with_a_registered_client_needs_a_resolvable_url() -> anyhow::Result<()> {
    const MISSING: &str = "CODEX_TEST_MCP_ADD_TEMPLATE_MISSING";
    let Some(home) =
        isolated_test_home("mcp_add_with_a_registered_client_needs_a_resolvable_url").await?
    else {
        return Ok(());
    };
    assert!(
        std::env::var_os(MISSING).is_none(),
        "the probe variable must be unset for this test to mean anything"
    );
    let template = format!("https://example.invalid/${{{MISSING}}}/mcp");
    let config =
        config_with_application_network(&home, "[application.network]\nenabled = false\n", "")
            .await?;

    let error = tokio::time::timeout(
        Duration::from_secs(5),
        super::run_add(
            &config,
            http_add_args_with_client(&template, Some("registered-client")),
        ),
    )
    .await?
    .expect_err("a persisted redirect needs a concrete URL");

    let message = format!("{error:#}");
    assert!(
        message.contains("cannot derive the OAuth callback"),
        "{message}"
    );
    assert!(message.contains(MISSING), "{message}");
    assert!(
        !std::fs::read_to_string(home.join("config.toml"))?.contains("[mcp_servers.policy-probe]")
    );
    Ok(())
}

#[tokio::test]
async fn mcp_add_without_a_registered_client_saves_an_unresolvable_template() -> anyhow::Result<()>
{
    use codex_config::McpServerTransportConfig;

    const MISSING: &str = "CODEX_TEST_MCP_ADD_TEMPLATE_UNSET";
    let Some(home) =
        isolated_test_home("mcp_add_without_a_registered_client_saves_an_unresolvable_template")
            .await?
    else {
        return Ok(());
    };
    assert!(
        std::env::var_os(MISSING).is_none(),
        "the probe variable must be unset for this test to mean anything"
    );
    // Dynamic registration learns its callback at login time, so nothing about this server
    // needs the URL before the environment that provides it exists.
    let template = format!("https://example.invalid/${{{MISSING}}}/mcp");
    let config =
        config_with_application_network(&home, "[application.network]\nenabled = false\n", "")
            .await?;

    tokio::time::timeout(
        Duration::from_secs(5),
        super::run_add(&config, http_add_args(&template)),
    )
    .await??;

    let saved = load_isolated_config(&home).await?;
    let saved_server = saved
        .mcp_servers
        .get()
        .get("policy-probe")
        .expect("the server was saved");
    let McpServerTransportConfig::StreamableHttp { url, .. } = &saved_server.transport else {
        panic!("the server was added as a streamable HTTP server");
    };
    assert_eq!(url, &template);
    Ok(())
}

/// An environment value is data. `mcp login` resolves the configuration once; the scope
/// discovery it runs next must take that result as-is, or it would probe a different URL
/// than the one it then logs in to.
#[tokio::test]
async fn mcp_login_does_not_expand_environment_values_a_second_time() -> anyhow::Result<()> {
    const LITERAL: &str = "CODEX_TEST_MCP_LOGIN_LITERAL";
    const SECOND: &str = "CODEX_TEST_MCP_LOGIN_SECOND";
    let Some(home) = isolated_test_home_with_env(
        "mcp_login_does_not_expand_environment_values_a_second_time",
        &[
            (LITERAL, "${CODEX_TEST_MCP_LOGIN_SECOND}"),
            (SECOND, "expanded-twice"),
        ],
    )
    .await?
    else {
        return Ok(());
    };
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let url = format!("{}/mcp/${{{LITERAL}}}", server.uri());
    let config = config_with_application_network(
        &home,
        "[application.network]\nenabled = false\n",
        &format!("[mcp_servers.policy-probe]\nurl = {url:?}\n"),
    )
    .await?;

    // The mock advertises no OAuth support, so the login cannot succeed; what matters is
    // where its requests went.
    tokio::time::timeout(
        Duration::from_secs(5),
        super::run_login(
            &config,
            super::LoginArgs {
                name: "policy-probe".to_string(),
                no_browser: true,
                scopes: Vec::new(),
                oauth_client_registration: None,
            },
        ),
    )
    .await?
    .expect_err("the mock has no OAuth support");

    let paths: Vec<String> = server
        .received_requests()
        .await
        .expect("recorded requests")
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect();
    assert!(!paths.is_empty(), "the login must have reached the mock");
    // Some discovery probes target origin-level well-known URLs, so only the absence of
    // the twice-expanded value is decisive.
    assert!(
        paths.iter().any(|path| path.contains(SECOND)),
        "the value read from the environment must reach the server as literal data: {paths:?}"
    );
    assert!(
        paths.iter().all(|path| !path.contains("expanded-twice")),
        "a second expansion must not happen: {paths:?}"
    );
    Ok(())
}

#[tokio::test]
async fn application_network_mcp_login_denies_even_an_allowed_mcp_server() -> anyhow::Result<()> {
    let Some(home) =
        isolated_test_home("application_network_mcp_login_denies_even_an_allowed_mcp_server")
            .await?
    else {
        return Ok(());
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("https://{}/mcp", listener.local_addr()?);
    let requirements =
        format!("[application.network]\n[mcp_servers.policy-probe.identity]\nurl = {url:?}\n");
    let extra_config = format!("[mcp_servers.policy-probe]\nurl = {url:?}\n");
    let config = config_with_application_network(&home, &requirements, &extra_config).await?;
    let server = &config.mcp_servers.get()["policy-probe"];
    assert!(
        server.enabled,
        "MCP identity allowlist must permit this server"
    );
    assert!(server.disabled_reason.is_none());
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        super::run_login(
            &config,
            super::LoginArgs {
                name: "policy-probe".to_string(),
                no_browser: true,
                scopes: Vec::new(),
                oauth_client_registration: None,
            },
        ),
    )
    .await?
    .expect_err("MCP permission must not override application network restrictions");
    let message = format!("{error:#}");
    assert!(
        message.contains("destination denied by application network policy"),
        "{message}"
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[tokio::test]
async fn application_network_loader_denies_unlisted_destination_before_connect()
-> anyhow::Result<()> {
    let Some(home) =
        isolated_test_home("application_network_loader_denies_unlisted_destination_before_connect")
            .await?
    else {
        return Ok(());
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("https://{}/must-not-connect", listener.local_addr()?);
    let config = config_with_application_network(
        &home,
        "[application.network.domains]\n'allowed.example' = 'allow'\n",
        "",
    )
    .await?;
    let factory = config.http_client_factory();
    factory
        .network_policy()
        .acquire(&"https://allowed.example/v1".parse()?)?;
    let client = factory.build_client(&url, ClientRouteClass::Other)?;
    assert!(matches!(
        timeout(Duration::from_secs(2), client.get(&url).send()).await?,
        Err(HttpError::Policy(NetworkPolicyDenied::Destination))
    ));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[tokio::test]
async fn application_network_loader_allows_listed_https_destination_to_connect()
-> anyhow::Result<()> {
    let Some(home) =
        isolated_test_home("application_network_loader_allows_listed_https_destination_to_connect")
            .await?
    else {
        return Ok(());
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("https://{}/allowed", listener.local_addr()?);
    let config = config_with_application_network(
        &home,
        "[application.network.domains]\n'127.0.0.1' = 'allow'\n",
        "",
    )
    .await?;
    let client = config
        .http_client_factory()
        .build_client(&url, ClientRouteClass::Other)?;
    let (response, connection) = timeout(Duration::from_secs(2), async {
        tokio::join!(client.get(&url).send(), async {
            let (stream, _) = listener.accept().await?;
            // This listener proves TCP permission; it deliberately does not provide TLS.
            drop(stream);
            Ok::<_, std::io::Error>(())
        })
    })
    .await?;
    connection?;
    assert!(response.is_err(), "the raw listener cannot complete TLS");
    assert!(!matches!(response, Err(HttpError::Policy(_))));
    Ok(())
}

#[tokio::test]
async fn application_network_loader_rejects_malformed_managed_policy() -> anyhow::Result<()> {
    let Some(home) =
        isolated_test_home("application_network_loader_rejects_malformed_managed_policy").await?
    else {
        return Ok(());
    };
    let error = config_with_application_network(
        &home,
        "[application.network.domains]\n'*.example.com' = 'allow'\n",
        "",
    )
    .await
    .expect_err("invalid application policy must not load as unrestricted");
    let message = format!("{error:#}");
    assert!(message.contains("requirements.toml"), "{message}");
    assert!(
        message.contains("application.network.domains requires exact ASCII domain names"),
        "{message}"
    );
    Ok(())
}

/// `mcp add`/`mcp remove` must accept the same names the catalog does, or a server
/// that registers and lists successfully cannot be addressed by its own name.
#[test]
fn server_name_validation_matches_the_runtime() {
    use super::validate_server_name;
    assert!(validate_server_name("github").is_ok());
    assert!(validate_server_name("图像服务").is_ok());
    assert!(validate_server_name("my server").is_ok());
    assert!(validate_server_name("").is_err());
}
