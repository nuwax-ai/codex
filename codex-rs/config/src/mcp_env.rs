//! Environment-variable interpolation for MCP server configuration values.
//!
//! Templates stay in the authored configuration. Resolution happens when an MCP
//! connection is created, so config reads, edits, and writes keep the original
//! template instead of materializing environment values.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::env;
use std::fmt;

use crate::McpServerConfig;
use crate::McpServerTransportConfig;

/// Environment lookup used while resolving an MCP configuration.
pub trait McpEnvResolver {
    fn get(&self, name: &str) -> Result<Option<String>, McpEnvLookupError>;
}

/// Resolves variables from the harness process environment.
#[derive(Debug, Default, Clone, Copy)]
pub struct HostEnvResolver;

impl McpEnvResolver for HostEnvResolver {
    fn get(&self, name: &str) -> Result<Option<String>, McpEnvLookupError> {
        match env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => {
                Err(McpEnvLookupError::NotUnicode(name.to_owned()))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpEnvLookupError {
    NotUnicode(String),
}

impl fmt::Display for McpEnvLookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotUnicode(name) => {
                write!(f, "environment variable `{name}` is not valid Unicode")
            }
        }
    }
}

impl std::error::Error for McpEnvLookupError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpEnvError {
    field: String,
    kind: McpEnvErrorKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum McpEnvErrorKind {
    MissingVariable(String),
    InvalidSyntax(String),
    Lookup(McpEnvLookupError),
}

impl McpEnvError {
    fn missing(field: &str, name: &str) -> Self {
        Self {
            field: field.to_owned(),
            kind: McpEnvErrorKind::MissingVariable(name.to_owned()),
        }
    }

    fn invalid(field: &str, reason: impl Into<String>) -> Self {
        Self {
            field: field.to_owned(),
            kind: McpEnvErrorKind::InvalidSyntax(reason.into()),
        }
    }

    fn lookup(field: &str, error: McpEnvLookupError) -> Self {
        Self {
            field: field.to_owned(),
            kind: McpEnvErrorKind::Lookup(error),
        }
    }
}

impl fmt::Display for McpEnvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            McpEnvErrorKind::MissingVariable(name) => write!(
                f,
                "{} references missing environment variable `{name}`",
                self.field
            ),
            McpEnvErrorKind::InvalidSyntax(reason) => {
                write!(
                    f,
                    "{} has an invalid environment template: {reason}",
                    self.field
                )
            }
            McpEnvErrorKind::Lookup(error) => write!(f, "{}: {error}", self.field),
        }
    }
}

impl std::error::Error for McpEnvError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TemplatePart {
    Literal(String),
    Variable {
        name: String,
        default: Option<String>,
    },
}

fn valid_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first == '_' || first.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn parse_template(input: &str, field: &str) -> Result<Vec<TemplatePart>, McpEnvError> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut index = 0;

    while index < input.len() {
        let rest = &input[index..];
        if let Some(after_backslash) = rest.strip_prefix('\\')
            && (after_backslash.starts_with("${") || after_backslash.starts_with("{env:"))
        {
            let Some(close) = after_backslash.find('}') else {
                return Err(McpEnvError::invalid(field, "unclosed escaped placeholder"));
            };
            literal.push_str(&after_backslash[..=close]);
            index += 1 + close + 1;
            continue;
        }

        if let Some(body_and_close) = rest.strip_prefix("${") {
            if !literal.is_empty() {
                parts.push(TemplatePart::Literal(std::mem::take(&mut literal)));
            }
            let Some(close) = body_and_close.find('}') else {
                return Err(McpEnvError::invalid(field, "unclosed `${...}` placeholder"));
            };
            let body = &body_and_close[..close];
            let (name, default) = match body.split_once(":-") {
                Some((name, default)) => (name, Some(default.to_owned())),
                None => (body, None),
            };
            if !valid_variable_name(name) {
                return Err(McpEnvError::invalid(
                    field,
                    format!("invalid variable name `{name}`"),
                ));
            }
            if default
                .as_deref()
                .is_some_and(|value| value.contains("${") || value.contains("{env:"))
            {
                return Err(McpEnvError::invalid(
                    field,
                    "nested defaults are not supported",
                ));
            }
            parts.push(TemplatePart::Variable {
                name: name.to_owned(),
                default,
            });
            index += 2 + close + 1;
            continue;
        }

        if let Some(name_and_close) = rest.strip_prefix("{env:") {
            if !literal.is_empty() {
                parts.push(TemplatePart::Literal(std::mem::take(&mut literal)));
            }
            let Some(close) = name_and_close.find('}') else {
                return Err(McpEnvError::invalid(
                    field,
                    "unclosed `{env:...}` placeholder",
                ));
            };
            let name = &name_and_close[..close];
            if !valid_variable_name(name) {
                return Err(McpEnvError::invalid(
                    field,
                    format!("invalid variable name `{name}`"),
                ));
            }
            parts.push(TemplatePart::Variable {
                name: name.to_owned(),
                default: None,
            });
            index += 5 + close + 1;
            continue;
        }

        let ch = rest.chars().next().ok_or_else(|| {
            McpEnvError::invalid(field, "template ended in the middle of a UTF-8 character")
        })?;
        literal.push(ch);
        index += ch.len_utf8();
    }

    if !literal.is_empty() {
        parts.push(TemplatePart::Literal(literal));
    }
    Ok(parts)
}

/// Expands the three supported MCP environment-template syntaxes. Missing
/// variables without defaults are errors; use [`resolve_mcp_env_field`] for
/// optional fields that should be omitted instead.
pub fn expand_mcp_env(
    input: &str,
    field: &str,
    resolver: &dyn McpEnvResolver,
) -> Result<String, McpEnvError> {
    Ok(resolve_mcp_env_field(input, field, resolver, true)?.unwrap_or_default())
}

/// Resolves one configuration field, optionally omitting it when a referenced
/// variable is missing. A missing variable without a default omits the whole
/// field unless `required` is set.
pub fn resolve_mcp_env_field(
    input: &str,
    field: &str,
    resolver: &dyn McpEnvResolver,
    required: bool,
) -> Result<Option<String>, McpEnvError> {
    let parts = parse_template(input, field)?;
    let mut output = String::new();
    for part in parts {
        match part {
            TemplatePart::Literal(value) => output.push_str(&value),
            TemplatePart::Variable { name, default } => {
                let value = resolver
                    .get(&name)
                    .map_err(|error| McpEnvError::lookup(field, error))?;
                match value {
                    Some(value) if !value.is_empty() || default.is_none() => {
                        output.push_str(&value)
                    }
                    Some(_) | None => {
                        let Some(default) = default else {
                            if required {
                                return Err(McpEnvError::missing(field, &name));
                            }
                            return Ok(None);
                        };
                        output.push_str(&default);
                    }
                }
            }
        }
    }
    Ok(Some(output))
}

/// Returns the environment variables referenced by a template without resolving them.
pub fn referenced_mcp_env_vars(input: &str, field: &str) -> Result<BTreeSet<String>, McpEnvError> {
    let mut names = BTreeSet::new();
    for part in parse_template(input, field)? {
        if let TemplatePart::Variable { name, .. } = part {
            names.insert(name);
        }
    }
    Ok(names)
}

fn transport_field(server_name: &str, field: &str) -> String {
    format!("mcp_servers.{server_name}.{field}")
}

impl McpServerTransportConfig {
    /// Resolves environment templates in a copy of this transport.
    pub fn resolve_env(
        &self,
        server_name: &str,
        resolver: &dyn McpEnvResolver,
    ) -> Result<Cow<'_, Self>, McpEnvError> {
        match self {
            Self::Stdio {
                command,
                args,
                env,
                cwd,
                ..
            } => {
                let command =
                    expand_mcp_env(command, &transport_field(server_name, "command"), resolver)?;
                let args = args
                    .iter()
                    .enumerate()
                    .filter_map(|(index, value)| {
                        match resolve_mcp_env_field(
                            value,
                            &transport_field(server_name, &format!("args[{index}]")),
                            resolver,
                            false,
                        ) {
                            Ok(Some(value)) => Some(Ok(value)),
                            Ok(None) => None,
                            Err(error) => Some(Err(error)),
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let env = env
                    .as_ref()
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(|(key, value)| {
                                match resolve_mcp_env_field(
                                    value,
                                    &transport_field(server_name, &format!("env.{key}")),
                                    resolver,
                                    false,
                                ) {
                                    Ok(Some(value)) => Some(Ok((key.clone(), value))),
                                    Ok(None) => None,
                                    Err(error) => Some(Err(error)),
                                }
                            })
                            .collect::<Result<HashMap<_, _>, McpEnvError>>()
                    })
                    .transpose()?;
                let cwd = cwd
                    .as_ref()
                    .map(|value| {
                        resolve_mcp_env_field(
                            value.as_str(),
                            &transport_field(server_name, "cwd"),
                            resolver,
                            false,
                        )
                    })
                    .transpose()?
                    .flatten()
                    .map(codex_utils_path_uri::LegacyAppPathString::from_string);
                let resolved = Self::Stdio {
                    command,
                    args,
                    env,
                    env_vars: self.env_vars().to_vec(),
                    cwd,
                };
                if &resolved == self {
                    Ok(Cow::Borrowed(self))
                } else {
                    Ok(Cow::Owned(resolved))
                }
            }
            Self::StreamableHttp {
                url, http_headers, ..
            } => {
                let url = expand_mcp_env(url, &transport_field(server_name, "url"), resolver)?;
                let http_headers = http_headers
                    .as_ref()
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(|(key, value)| {
                                match resolve_mcp_env_field(
                                    value,
                                    &transport_field(server_name, &format!("http_headers.{key}")),
                                    resolver,
                                    false,
                                ) {
                                    Ok(Some(value)) => Some(Ok((key.clone(), value))),
                                    Ok(None) => None,
                                    Err(error) => Some(Err(error)),
                                }
                            })
                            .collect::<Result<HashMap<_, _>, McpEnvError>>()
                    })
                    .transpose()?;
                let resolved = Self::StreamableHttp {
                    url,
                    bearer_token_env_var: self.bearer_token_env_var().map(str::to_owned),
                    http_headers,
                    env_http_headers: self.env_http_headers().cloned(),
                    http_headers_helper: self.http_headers_helper().map(str::to_owned),
                };
                if &resolved == self {
                    Ok(Cow::Borrowed(self))
                } else {
                    Ok(Cow::Owned(resolved))
                }
            }
        }
    }

    /// Returns all environment variables referenced by this transport.
    pub fn referenced_env_vars(&self, server_name: &str) -> Result<BTreeSet<String>, McpEnvError> {
        let mut names = BTreeSet::new();
        match self {
            Self::Stdio {
                command,
                args,
                env,
                cwd,
                ..
            } => {
                names.extend(referenced_mcp_env_vars(
                    command,
                    &transport_field(server_name, "command"),
                )?);
                for (index, value) in args.iter().enumerate() {
                    names.extend(referenced_mcp_env_vars(
                        value,
                        &transport_field(server_name, &format!("args[{index}]")),
                    )?);
                }
                if let Some(values) = env {
                    for (key, value) in values {
                        names.extend(referenced_mcp_env_vars(
                            value,
                            &transport_field(server_name, &format!("env.{key}")),
                        )?);
                    }
                }
                if let Some(cwd) = cwd {
                    names.extend(referenced_mcp_env_vars(
                        cwd.as_str(),
                        &transport_field(server_name, "cwd"),
                    )?);
                }
            }
            Self::StreamableHttp {
                url, http_headers, ..
            } => {
                names.extend(referenced_mcp_env_vars(
                    url,
                    &transport_field(server_name, "url"),
                )?);
                if let Some(values) = http_headers {
                    for (key, value) in values {
                        names.extend(referenced_mcp_env_vars(
                            value,
                            &transport_field(server_name, &format!("http_headers.{key}")),
                        )?);
                    }
                }
            }
        }
        Ok(names)
    }

    fn env_vars(&self) -> &[crate::McpServerEnvVar] {
        match self {
            Self::Stdio { env_vars, .. } => env_vars,
            Self::StreamableHttp { .. } => &[],
        }
    }

    fn bearer_token_env_var(&self) -> Option<&str> {
        match self {
            Self::Stdio { .. } => None,
            Self::StreamableHttp {
                bearer_token_env_var,
                ..
            } => bearer_token_env_var.as_deref(),
        }
    }

    fn env_http_headers(&self) -> Option<&HashMap<String, String>> {
        match self {
            Self::Stdio { .. } => None,
            Self::StreamableHttp {
                env_http_headers, ..
            } => env_http_headers.as_ref(),
        }
    }

    fn http_headers_helper(&self) -> Option<&str> {
        match self {
            Self::Stdio { .. } => None,
            Self::StreamableHttp {
                http_headers_helper,
                ..
            } => http_headers_helper.as_deref(),
        }
    }
}

impl McpServerConfig {
    /// Resolves environment templates without mutating the authored configuration.
    pub fn resolve_env(
        &self,
        server_name: &str,
        resolver: &dyn McpEnvResolver,
    ) -> Result<Cow<'_, Self>, McpEnvError> {
        let transport = self.transport.resolve_env(server_name, resolver)?;
        if let Cow::Borrowed(_) = transport {
            Ok(Cow::Borrowed(self))
        } else {
            let mut resolved = self.clone();
            resolved.transport = transport.into_owned();
            Ok(Cow::Owned(resolved))
        }
    }

    /// Returns all environment variables referenced by this server's transport.
    pub fn referenced_env_vars(&self, server_name: &str) -> Result<BTreeSet<String>, McpEnvError> {
        self.transport.referenced_env_vars(server_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::McpServerTransportConfig;
    use std::collections::HashMap;

    #[derive(Default)]
    struct FakeEnv(HashMap<String, String>);

    impl McpEnvResolver for FakeEnv {
        fn get(&self, name: &str) -> Result<Option<String>, McpEnvLookupError> {
            Ok(self.0.get(name).cloned())
        }
    }

    #[test]
    fn expands_supported_syntaxes_and_defaults() {
        let env = FakeEnv(HashMap::from([
            ("SET".to_owned(), "value".to_owned()),
            ("EMPTY".to_owned(), String::new()),
        ]));
        assert_eq!(
            expand_mcp_env("a/${SET}/b/{env:SET}/c", "field", &env).unwrap(),
            "a/value/b/value/c"
        );
        assert_eq!(
            expand_mcp_env("${MISSING:-fallback}", "field", &env).unwrap(),
            "fallback"
        );
        assert_eq!(
            expand_mcp_env("${EMPTY:-fallback}", "field", &env).unwrap(),
            "fallback"
        );
        assert_eq!(expand_mcp_env("${EMPTY}", "field", &env).unwrap(), "");
    }

    #[test]
    fn missing_required_variables_fail_fast() {
        let env = FakeEnv::default();
        let error = expand_mcp_env("${MISSING}", "field", &env).unwrap_err();
        assert!(error.to_string().contains("MISSING"));
        let error = expand_mcp_env("{env:MISSING}", "field", &env).unwrap_err();
        assert!(error.to_string().contains("MISSING"));
    }

    #[test]
    fn escaped_placeholders_remain_literal() {
        let env = FakeEnv::default();
        assert_eq!(
            expand_mcp_env(r"\${SET} \{env:SET}", "field", &env).unwrap(),
            "${SET} {env:SET}"
        );
    }

    #[test]
    fn malformed_and_nested_templates_fail_fast() {
        let env = FakeEnv::default();
        for input in ["${SET", "{env:SET", "${}", "${A:-${B}}", "${BAD-NAME}"] {
            assert!(expand_mcp_env(input, "field", &env).is_err(), "{input}");
        }
    }

    #[test]
    fn referenced_variables_are_collected_without_resolution() {
        let vars = referenced_mcp_env_vars("${A}-{env:B}-${C:-x}", "field").unwrap();
        assert_eq!(
            vars,
            BTreeSet::from(["A".to_owned(), "B".to_owned(), "C".to_owned()])
        );
    }

    #[test]
    fn optional_missing_fields_are_omitted_but_required_fields_fail() {
        let env = FakeEnv::default();
        assert_eq!(
            resolve_mcp_env_field("Bearer ${MISSING}", "header", &env, false).unwrap(),
            None
        );
        assert_eq!(
            resolve_mcp_env_field("${MISSING:-fallback}", "header", &env, false).unwrap(),
            Some("fallback".to_owned())
        );
        assert!(resolve_mcp_env_field("${MISSING}", "url", &env, true).is_err());
    }

    #[test]
    fn stdio_resolution_filters_missing_args_env_and_cwd_without_mutating_raw_config() {
        let config: McpServerConfig = toml::from_str(
            r#"
            command = "npx"
            args = ["${MISSING_ARG}", "-y", "{env:MISSING_PACKAGE}"]
            cwd = "${MISSING_CWD}"
            env = { DROP = "${MISSING_ENV}", KEEP = "value" }
            "#,
        )
        .unwrap();
        let env = FakeEnv::default();
        let resolved = config.resolve_env("demo", &env).unwrap();
        let McpServerTransportConfig::Stdio { args, env, cwd, .. } = &resolved.transport else {
            panic!("expected stdio transport");
        };
        assert_eq!(args, &vec!["-y".to_owned()]);
        assert_eq!(
            env.as_ref().unwrap().get("KEEP").map(String::as_str),
            Some("value")
        );
        assert!(!env.as_ref().unwrap().contains_key("DROP"));
        assert!(cwd.is_none());
        let McpServerTransportConfig::Stdio { args: raw_args, .. } = &config.transport else {
            panic!("expected raw stdio transport");
        };
        assert_eq!(
            raw_args,
            &vec![
                "${MISSING_ARG}".to_owned(),
                "-y".to_owned(),
                "{env:MISSING_PACKAGE}".to_owned()
            ]
        );
    }

    #[test]
    fn http_resolution_filters_missing_headers_and_requires_url() {
        let config: McpServerConfig = toml::from_str(
            r#"
            url = "https://example.test/mcp"
            http_headers = { "X-Drop" = "${MISSING}", "X-Keep" = "value" }
            "#,
        )
        .unwrap();
        let env = FakeEnv::default();
        let resolved = config.resolve_env("demo", &env).unwrap();
        let McpServerTransportConfig::StreamableHttp { http_headers, .. } = &resolved.transport
        else {
            panic!("expected HTTP transport");
        };
        let headers = http_headers.as_ref().unwrap();
        assert!(!headers.contains_key("X-Drop"));
        assert_eq!(headers.get("X-Keep").map(String::as_str), Some("value"));

        let missing_url: McpServerConfig = toml::from_str(r#"url = "${MISSING_URL}""#).unwrap();
        assert!(missing_url.resolve_env("demo", &env).is_err());
    }
}
