use codex_protocol::config_types::Personality;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::openai_models::ApplyPatchToolType;
use codex_protocol::openai_models::ConfigShellToolType;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelMessages;
use codex_protocol::openai_models::ModelOrigin;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::TruncationMode;
use codex_protocol::openai_models::TruncationPolicyConfig;
use codex_protocol::openai_models::WebSearchToolType;
use codex_protocol::openai_models::default_input_modalities;

use crate::config::ModelsManagerConfig;
use codex_utils_output_truncation::approx_bytes_for_tokens;
use tracing::debug;
use tracing::warn;

pub const BASE_INSTRUCTIONS: &str = include_str!("../prompt.md");
/// 分块写大文件的指引，按输出上限决定是否追加（见 [`large_file_guidance`]）。
const LARGE_FILE_GUIDANCE: &str = include_str!("../prompt-large-files.md");
const PERSONALITY_SECTION_HEADER: &str = "# Personality";

pub fn with_config_overrides(
    mut model: ModelInfo,
    origin: &ModelOrigin,
    config: &ModelsManagerConfig,
) -> ModelInfo {
    if let Some(context_window) = config.model_context_window {
        if context_window <= 0 {
            warn!(
                context_window,
                "model_context_window must be a positive token count; ignoring it"
            );
        } else if matches!(origin, ModelOrigin::Synthetic | ModelOrigin::Vendor { .. }) {
            // Fork (nuwax-codex): fallback and vendor-catalog models both take
            // an explicit override in full. Fallback metadata carries only a
            // synthetic 272k placeholder, not vendor knowledge; a vendor
            // catalog entry is a *default*, while the operator may hold newer
            // facts (configurable-window deployments, e.g. a server-side 1M
            // upgrade on a catalog-listed 131k model). Raising above the
            // catalog value warns — it is never silently clamped. Official
            // catalog models keep the upstream clamp below. An over-large
            // override self-heals: bridge vendors report the over-window
            // error as `ContextWindowExceeded`, which drives the drop-oldest
            // compact retry instead of wedging the session.
            if let Some(catalog_window) = model.max_context_window
                && catalog_window > 0
                && context_window > catalog_window
                && matches!(origin, ModelOrigin::Vendor { .. })
            {
                warn!(
                    model = %model.slug,
                    configured = context_window,
                    catalog_window,
                    "model_context_window exceeds the vendor catalog value; applying \
                     the configured window — verify the model really accepts it"
                );
            }
            model.context_window = Some(context_window);
            model.max_context_window = Some(context_window);
        } else {
            model.context_window = Some(
                model
                    .max_context_window
                    .map_or(context_window, |max_context_window| {
                        context_window.min(max_context_window)
                    }),
            );
        }
    }
    // Fork (nuwax-codex): a non-positive absolute limit would force compaction
    // every turn; ignore it with a warning (config load already rejects these
    // for the TOML/-c path, but ModelsManagerConfig can be constructed
    // directly by app-server paths). With the invalid value dropped, a
    // configured ratio still derives the limit.
    let absolute_compact_limit = match config.model_auto_compact_token_limit {
        Some(limit) if limit <= 0 => {
            warn!(
                limit,
                "model_auto_compact_token_limit must be a positive token count; ignoring it"
            );
            None
        }
        other => other,
    };
    if let Some(auto_compact_token_limit) = absolute_compact_limit {
        // Fork (nuwax-codex): an explicit limit is authoritative — it is not
        // capped by the derived ratio anymore — so surface, rather than clamp,
        // a value that reaches the full-window compaction line: routine
        // auto-compaction would never fire before the full-window backstop.
        if let Some(context_window) = model.context_window {
            let percent = model.effective_context_window_percent.clamp(0, 100);
            let full_window_line = context_window.saturating_mul(percent) / 100;
            if auto_compact_token_limit >= full_window_line {
                warn!(
                    auto_compact_token_limit,
                    context_window,
                    effective_context_window_percent = percent,
                    full_window_line,
                    "model_auto_compact_token_limit reaches the model's full-window \
                     compaction line; routine auto-compaction will not trigger before \
                     the full-window backstop"
                );
            }
        }
        model.auto_compact_token_limit = Some(auto_compact_token_limit);
    } else if let Some(ratio) = config.model_auto_compact_ratio {
        // Fork (nuwax-codex): ratio-based threshold derives from the
        // effective context window (the override above already applied), so
        // deployments can say "compact at 80% of the window" without
        // hardcoding per-vendor token counts. An explicit absolute limit
        // always wins; an out-of-range ratio is ignored with a warning
        // rather than silently clamping a typo.
        if !(0.0..=1.0).contains(&ratio) {
            warn!(
                ratio,
                "model_auto_compact_ratio must be within (0, 1]; ignoring it"
            );
        } else if ratio > 0.0
            && let Some(context_window) = model.context_window
        {
            let derived = (context_window as f64 * ratio) as i64;
            if derived <= 0 {
                // A zero threshold would compact every turn; treat the same
                // as an unusable ratio and keep the model's own limit.
                warn!(
                    ratio,
                    context_window,
                    "model_auto_compact_ratio derives a zero token limit; ignoring it"
                );
            } else {
                model.auto_compact_token_limit = Some(derived);
            }
        }
    }
    if let Some(token_limit) = config.tool_output_token_limit {
        model.truncation_policy = match model.truncation_policy.mode {
            TruncationMode::Bytes => {
                let byte_limit =
                    i64::try_from(approx_bytes_for_tokens(token_limit)).unwrap_or(i64::MAX);
                TruncationPolicyConfig::bytes(byte_limit)
            }
            TruncationMode::Tokens => {
                let limit = i64::try_from(token_limit).unwrap_or(i64::MAX);
                TruncationPolicyConfig::tokens(limit)
            }
        };
    }

    // Fork (nuwax-codex): `[tools] tool_search = false` advertises this model
    // as lacking the search-tool capability, which routes MCP tools directly
    // into the initial tool list instead of deferring them behind tool_search.
    // Only forced OFF: forcing it ON for a model without wire support would
    // emit a tool the backend cannot answer.
    // 显式 true 也生效：自定义网关的模型不在 catalog 里，没有权威声明。
    // chat 协议下桥会把 tool_search 降级成普通 function，因此这条路径可用。
    match config.tool_search_enabled {
        Some(enabled) => model.supports_search_tool = enabled,
        None => {}
    }

    if let Some(base_instructions) = &config.base_instructions {
        let model_messages = model.model_messages.get_or_insert_default();
        model_messages.instructions_template = Some(base_instructions.clone());
    } else if config.personality == Some(Personality::None)
        && let Some(instructions_template) = model
            .model_messages
            .as_mut()
            .and_then(|messages| messages.instructions_template.as_mut())
    {
        *instructions_template = strip_personality_section(std::mem::take(instructions_template));
    }

    model
}

fn strip_personality_section(mut instructions: String) -> String {
    let mut section_start = None;
    let mut section_end = None;
    let mut offset = 0;

    for line_with_ending in instructions.split_inclusive('\n') {
        let line = match line_with_ending.strip_suffix('\n') {
            Some(line) => line.strip_suffix('\r').unwrap_or(line),
            None => line_with_ending,
        };
        if section_start.is_some() {
            if is_h1_heading(line) {
                section_end = Some(offset);
                break;
            }
        } else if line == PERSONALITY_SECTION_HEADER {
            section_start = Some(offset);
        }
        offset += line_with_ending.len();
    }

    if let Some(section_start) = section_start {
        let section_end = section_end.unwrap_or(instructions.len());
        instructions.replace_range(section_start..section_end, "");
    }

    instructions
}

fn is_h1_heading(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('#') else {
        return false;
    };
    rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')
}

/// Build a minimal fallback model descriptor for missing/unknown slugs.
/// Warns, once per process per slug, that a model resolved to fallback
/// placeholder metadata. The placeholder window (272k) silently budgeting a
/// session was invisible to users; the warning names the knob to set.
pub fn model_info_from_slug(slug: &str) -> ModelInfo {
    model_info_from_slug_with_context_window(slug, /*context_window*/ None)
}

/// Fallback descriptor for an unknown slug, aware of a configured window.
///
/// Fork (2026-11-18): the placeholder warning used to fire even when
/// `model_context_window` (or `NUWAX_MODEL_CONTEXT_WINDOW`) was set and in
/// effect, telling the operator to configure a knob they had already
/// configured — the override is applied *after* this fallback, so runtime
/// data showed `model_context_window_effective: 190000` next to a
/// "set NUWAX_MODEL_CONTEXT_WINDOW" warning. Only warn when no override
/// exists; otherwise the placeholder is a temporary value the caller replaces.
static WARNED_SLUGS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();
static DEBUGGED_SLUGS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

/// 记录"这个 slug 已经报过一次"，返回是否为首次。
///
/// 关键：调用方只在**确实要输出**时才登记——先登记再判断会让"配了窗口"的
/// provider A 把 slug 占掉，导致后来没配窗口的 provider B 不再告警。
fn note_placeholder_once(warn: bool, slug: &str) -> bool {
    let seen = if warn {
        WARNED_SLUGS.get_or_init(Default::default)
    } else {
        DEBUGGED_SLUGS.get_or_init(Default::default)
    };
    seen.lock()
        .map(|mut seen| seen.insert(slug.to_string()))
        .unwrap_or(false)
}

pub fn model_info_from_slug_with_context_window(
    slug: &str,
    context_window: Option<i64>,
) -> ModelInfo {
    // Fork (2026-11-19): 去重必须按"实际告警"登记，不能先登记再判断。
    // 否则 provider A 配了窗口（只写 debug）会把同名 slug 登记掉，后来
    // 未配窗口的 provider B 就再也不会 WARN。debug 与 warn 各自去重。
    if context_window.is_some() {
        if note_placeholder_once(/*warn*/ false, slug) {
            debug!(
                slug,
                "model `{slug}` is not in any catalog; the placeholder window is \
                 replaced by the configured `model_context_window`"
            );
        }
    } else {
        if note_placeholder_once(/*warn*/ true, slug) {
            warn!(
                slug,
                placeholder_context_window = 272_000,
                "model `{slug}` is not in any catalog; using fallback placeholder \
                 metadata with a 272,000-token context window — set \
                 `model_context_window` (or NUWAX_MODEL_CONTEXT_WINDOW) to the \
                 model's real window so budgets and compaction are derived from it"
            );
        }
    }
    debug!("Unknown model {slug} is used. This will use fallback model metadata.");
    ModelInfo {
        slug: slug.to_string(),
        display_name: slug.to_string(),
        description: None,
        default_reasoning_level: None,
        supported_reasoning_levels: Vec::new(),
        shell_type: ConfigShellToolType::UnifiedExec,
        visibility: ModelVisibility::None,
        supported_in_api: true,
        priority: 99,
        additional_speed_tiers: Vec::new(),
        service_tiers: Vec::new(),
        default_service_tier: None,
        available_access_programs: None,
        availability_nux: None,
        upgrade: None,
        model_messages: Some(local_model_messages(slug)),
        // Applied in `manager::construct_model_info::apply_user_overlay`.
        include_skills_usage_instructions: false,
        include_plugin_usage_instructions: false,
        include_apps_usage_instructions: false,
        supports_reasoning_summary_parameter: true,
        default_reasoning_summary: ReasoningSummary::Auto,
        support_verbosity: false,
        default_verbosity: None,
        // Fork (nuwax-codex): same as the vendor catalog — an unknown model
        // still gets the patch tool so file edits stay atomic.
        apply_patch_tool_type: Some(ApplyPatchToolType::Freeform),
        web_search_tool_type: WebSearchToolType::Text,
        web_search_provider: None,
        truncation_policy: TruncationPolicyConfig::bytes(/*limit*/ 10_000),
        // Fork (nuwax-codex): an unknown model is treated as image-capable,
        // `detail: original` included, instead of hiding the capability behind
        // a catalog entry the user cannot write for a vendor model. The wire
        // still decides what survives (`Chat` rewrites original to `high`), and
        // the per-image byte budget follows the wire — see
        // `core/src/image_preparation.rs::wire_honors_original_detail`.
        supports_image_detail_original: true,
        context_window: Some(272_000),
        max_context_window: Some(272_000),
        auto_compact_token_limit: None,
        comp_hash: None,
        effective_context_window_percent: 95,
        experimental_supported_tools: Vec::new(),
        input_modalities: default_input_modalities(),
        supports_search_tool: false,
        supports_experimental_context: false,
        use_responses_lite: false,
        supports_reasoning_effort_updates: false,
        guardian: None,
        node_repl_auto_review_required: false,
        node_repl_disabled: false,
        auto_review_model_override: None,
        model_specialty: None,
        tool_mode: None,
        multi_agent_version: None,
        multi_agent_reasoning_effort: None,
    }
}

/// Fork (nuwax-codex): unknown models render the bundled template with their
/// own slug in the identity line, so the model reports what it actually is
/// (e.g. "GLM-5.3-Flash running in nuwax-harness") instead of inheriting the
/// upstream Codex/OpenAI identity, which third-party vendor models were never
/// told apart from and would happily claim as their own.
pub(crate) fn local_model_messages(slug: &str) -> ModelMessages {
    ModelMessages {
        instructions_template: Some(fallback_instructions_template(slug)),
        ..Default::default()
    }
}

/// 分块写大文件的提示模板。只注入给「输出上限小」的模型。
///
/// 上限小的模型（如 8192）一次吐不完一个完整网页，会被服务端截断成半截文件；
/// 上限大的模型（如 272k）一次就能写完，加上这段只会白占上下文。阈值按
/// `max_output_tokens` 判断，与上下文窗口无关——窗口管输入，输出上限才决定
/// 「一次能吐多少」。`None`（未配置）按保守的 8192 处理，宁可多注入。
pub(crate) fn large_file_guidance(
    max_output_tokens: Option<u64>,
    context_window: Option<i64>,
) -> Option<String> {
    const SMALL_OUTPUT_THRESHOLD: u64 = 32_768;
    // 实际生效的输出上限与 `wire_output_cap` 保持同一套规则：未配置时取窗口一半，
    // 配置了也不超过窗口一半。直接用 8192 会误判——64k 窗口未配置时其实是 32768，
    // 已经够写 800 行，按 8192 算就会多注入一段没必要的约束。
    let effective = match context_window.filter(|window| *window > 0) {
        Some(window) => {
            let half = u64::try_from(window).unwrap_or(u64::MAX) / 2;
            Some(max_output_tokens.map_or(half.max(1), |cap| cap.min(half).max(1)))
        }
        None => max_output_tokens,
    };
    let Some(cap) = effective else {
        // 既没有窗口也没有配置：无法判断，保持不注入。
        return None;
    };
    if cap >= SMALL_OUTPUT_THRESHOLD {
        return None;
    }
    // 与模型一次能输出的正文量挂钩：一行按约 40 tokens、一个字符按约 1/3 token 估。
    let lines = (cap / 40).max(50);
    let chars = (cap.saturating_mul(3)).max(5_000);
    Some(
        LARGE_FILE_GUIDANCE
            .replace("{{large_file_lines}}", &lines.to_string())
            .replace("{{large_file_chars}}", &chars.to_string()),
    )
}

/// Renders [`BASE_INSTRUCTIONS`] with the `{{model}}` identity placeholder
/// replaced by the model's slug. The placeholder appears exactly once, in the
/// first line.
fn fallback_instructions_template(slug: &str) -> String {
    BASE_INSTRUCTIONS.replace("{{model}}", slug)
}

/// True when `text` is [`BASE_INSTRUCTIONS`] rendered for some slug. Used by
/// test-snapshot normalization to recognize fallback instructions without
/// knowing the slug. The placeholder occupies the first line, so the rendered
/// slug must be non-empty and newline-free; braces are rejected so the
/// unreplaced `{{model}}` literal itself does not count as a slug.
pub fn is_fallback_model_instructions(text: &str) -> bool {
    let Some((prefix, suffix)) = BASE_INSTRUCTIONS.split_once("{{model}}") else {
        return false;
    };
    if !text.starts_with(prefix) {
        return false;
    }
    // 拆分写大文件的指引会追加在模板之后，所以用「首次出现」而非「结尾」判断。
    let rest = &text[prefix.len()..];
    let Some(idx) = rest.find(suffix) else {
        return false;
    };
    let slug = &rest[..idx];
    !slug.is_empty() && !slug.contains(['{', '}', '\n'])
}

#[cfg(test)]
#[path = "model_info_tests.rs"]
mod tests;
