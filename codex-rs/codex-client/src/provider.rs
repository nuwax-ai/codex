//! Endpoint configuration and request construction shared by API clients.

use crate::Request;
use crate::RequestCompression;
use crate::RetryOn;
use crate::RetryPolicy;
use http::Method;
use http::header::HeaderMap;
use std::collections::HashMap;
use std::time::Duration;
use url::Url;

/// High-level retry configuration for a provider.
///
/// This is converted into a `RetryPolicy` used by `codex-client` to drive
/// transport-level retries for both unary and streaming calls.
#[derive(Debug, Clone)]
pub struct RetryConfig {
    pub max_attempts: u64,
    pub base_delay: Duration,
    pub retry_429: bool,
    pub retry_5xx: bool,
    pub retry_transport: bool,
}

impl RetryConfig {
    pub fn to_policy(&self) -> RetryPolicy {
        RetryPolicy {
            max_attempts: self.max_attempts,
            base_delay: self.base_delay,
            retry_on: RetryOn {
                retry_429: self.retry_429,
                retry_5xx: self.retry_5xx,
                retry_transport: self.retry_transport,
            },
        }
    }
}

/// How a provider's model turns reasoning off on the Chat wire.
///
/// Fork (nuwax-codex, 2026-12-04): what a self-hosted vLLM/sglang deployment
/// accepts for "off" is a property of its template and startup flags, not of
/// the model, so the engine infers nothing from endpoints or model names: the
/// operator declares the spelling per exact model id (see
/// `Provider::thinking_off`), and only an explicit off request consults it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThinkingOff {
    /// `chat_template_kwargs: {"enable_thinking": false}` beside `model`, as
    /// vLLM and the Qwen templates take it. A deployment can validate
    /// `reasoning_effort` in two layers whose vocabularies disagree — the
    /// request schema accepts `none` and rejects `off`, the template the
    /// reverse — so no effort word expresses "off" there.
    ChatTemplateKwargs,
    /// `reasoning_effort: "none"`, the OpenAI spelling, for a gateway verified
    /// to take it (GPT-5.1+, DeepSeek's official Chat API, some vLLM
    /// deployments whose template defaults thinking on). Declaring it is a
    /// statement about the deployment; the engine does not decide it.
    EffortNone,
}

impl ThinkingOff {
    /// The config value, as
    /// `model_providers.<id>.thinking_off = { "<model>" = "<value>" }` spells it.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ChatTemplateKwargs => "chat_template_kwargs",
            Self::EffortNone => "none",
        }
    }
}

impl std::str::FromStr for ThinkingOff {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "chat_template_kwargs" => Ok(Self::ChatTemplateKwargs),
            "none" => Ok(Self::EffortNone),
            other => Err(format!(
                "unknown thinking-off mechanism `{other}`; expected `chat_template_kwargs` or `none`"
            )),
        }
    }
}

/// How a provider's model spells a positive reasoning effort on the
/// Anthropic (Messages) wire.
///
/// Fork (nuwax-codex, 2026-12-06): the Messages gateways disagree on which
/// shape carries an effort, and they accept all of them with a 200 while
/// applying only one — probed 2026-12-05: GLM-5.3 honours
/// `output_config.effort` alone, MiMo and MiniMax only honour it beside
/// `thinking: {"type": "adaptive"}`, and none of them documents it. rig
/// answers from a catalog row's `compat.adaptive_thinking`, which a gateway's
/// own model id does not have; so, as with [`ThinkingOff`], the operator
/// states the spelling for this deployment and the engine infers nothing
/// from endpoints or model names. Unset keeps the pre-existing shape
/// (`output_config.effort` alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThinkingEffortStyle {
    /// `thinking: {"type": "adaptive"}` beside `output_config.effort` —
    /// MiMo Token Plan and MiniMax (M3 / M3.1-Flash) Messages endpoints.
    Adaptive,
    /// `output_config.effort` alone — GLM-5.3-Flash on the Coding Plan, and
    /// the shape every undeclared gateway got before this field existed.
    OutputConfig,
}

impl ThinkingEffortStyle {
    /// The config value, as
    /// `model_providers.<id>.thinking_effort_style = "<value>"` spells it.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Adaptive => "adaptive",
            Self::OutputConfig => "output_config",
        }
    }
}

impl std::str::FromStr for ThinkingEffortStyle {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "adaptive" => Ok(Self::Adaptive),
            "output_config" => Ok(Self::OutputConfig),
            other => Err(format!(
                "unknown thinking-effort style `{other}`; expected `adaptive` or `output_config`"
            )),
        }
    }
}

impl std::fmt::Display for ThinkingEffortStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::fmt::Display for ThinkingOff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// HTTP endpoint configuration used to talk to a concrete API deployment.
///
/// Encapsulates base URL, default headers, query params, retry policy, and
/// stream idle timeout, plus helper methods for building requests.
#[derive(Debug, Clone)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    pub query_params: Option<HashMap<String, String>>,
    pub headers: HeaderMap,
    pub retry: RetryConfig,
    pub stream_idle_timeout: Duration,
    /// Fork (nuwax-codex): optional per-provider output budget. The chat
    /// bridge maps it to Chat/Anthropic output caps; typed Responses requests
    /// use it as the default `max_output_tokens` when no request cap is set.
    pub max_output_tokens: Option<u64>,
    /// Fork (nuwax-codex): whether the Anthropic bridge replays persisted
    /// web-search wire blocks into follow-up requests (default true).
    pub hosted_results_replay: Option<bool>,
    /// Fork (nuwax-codex): opt-in for Anthropic prompt caching. When true the
    /// rig bridge places `cache_control` breakpoints (system tail, final
    /// tool, conversation tail) with the 5-minute TTL. Default off so
    /// gateways that reject the markers stay unaffected.
    pub anthropic_prompt_caching: Option<bool>,
    /// Fork (nuwax-codex): Responses gateway compatibility shims — image
    /// detail `original` downgrades to `auto`, tool-result image arrays move
    /// into a follow-up user message, and a trailing `function_call_output`
    /// gains a minimal user turn. Default ON; `Some(false)` opts a
    /// spec-faithful gateway back to verbatim passthrough. See
    /// `ModelProviderInfo::responses_trailing_tool_result_user_turn`.
    pub trailing_tool_result_user_turn: Option<bool>,
    /// The reasoning-effort tiers this provider's models take (fork
    /// extension). See `ModelProviderInfo::reasoning_effort_levels`.
    pub reasoning_effort_levels: Option<Vec<String>>,
    /// The Chat wire's way to turn reasoning off, by model id (fork
    /// extension). Unset, nothing is inferred from the model name: an
    /// explicit off request goes out with no reasoning field, unless the
    /// provider declares `reasoning_can_disable = false`, which refuses it.
    /// See `ThinkingOff` and `ModelProviderInfo::thinking_off`.
    pub thinking_off: Option<HashMap<String, ThinkingOff>>,
    /// Whether a request may turn this provider's models' reasoning off
    /// (fork extension). `None`: a `thinking_off` entry still applies on
    /// Chat; otherwise no off parameter goes out and the deployment default
    /// decides. A declared tier list alone never refuses an off request. See
    /// `ModelProviderInfo::reasoning_can_disable`.
    pub reasoning_can_disable: Option<bool>,
    /// How a positive effort is spelled on the Anthropic wire (fork
    /// extension, 2026-12-06). Unset: `output_config.effort` alone. See
    /// `ThinkingEffortStyle` and `ModelProviderInfo::thinking_effort_style`.
    pub thinking_effort_style: Option<ThinkingEffortStyle>,
    /// Fork (2026-12-11): the deployment's template prefills the opening
    /// `<think>` tag; the Chat bridge splits the inline thinking out of the
    /// content. See `ModelProviderInfo::thinking_inline`.
    pub thinking_inline: bool,
    /// Whether `thinking_inline` was declared (`Some` on the config). `false`
    /// lets the engine ask the deployment whether its template prefills a
    /// bare `<think>`; `true` means the operator's value is final.
    pub thinking_inline_declared: bool,
}

impl Provider {
    pub fn url_for_path(&self, path: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        let path = path.trim_start_matches('/');
        let mut url = if path.is_empty() {
            base.to_string()
        } else {
            format!("{base}/{path}")
        };

        if let Some(params) = &self.query_params
            && !params.is_empty()
        {
            let qs = params
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&");
            url.push('?');
            url.push_str(&qs);
        }

        url
    }

    pub fn build_request(&self, method: Method, path: &str) -> Request {
        Request {
            method,
            url: self.url_for_path(path),
            headers: self.headers.clone(),
            body: None,
            compression: RequestCompression::None,
            timeout: None,
            response_body_limit_bytes: None,
        }
    }

    pub fn websocket_url_for_path(&self, path: &str) -> Result<Url, url::ParseError> {
        let mut url = Url::parse(&self.url_for_path(path))?;

        let scheme = match url.scheme() {
            "http" => "ws",
            "https" => "wss",
            "ws" | "wss" => return Ok(url),
            _ => return Ok(url),
        };
        let _ = url.set_scheme(scheme);
        Ok(url)
    }
}
