use codex_protocol::config_types::Personality;
use codex_protocol::openai_models::ModelsResponse;

#[derive(Debug, Clone, Default)]
pub struct ModelsManagerConfig {
    pub model_context_window: Option<i64>,
    pub model_auto_compact_token_limit: Option<i64>,
    /// Fork (nuwax-codex): fraction of the effective context window that
    /// derives `auto_compact_token_limit` when no absolute limit is set.
    pub model_auto_compact_ratio: Option<f64>,
    pub tool_output_token_limit: Option<usize>,
    /// Fork (nuwax-codex): `Some(false)` strips the search-tool capability
    /// from model metadata so MCP tools are advertised directly; `None` keeps
    /// the catalog's own value. Never forces the capability ON.
    pub tool_search_enabled: Option<bool>,
    /// 单次输出上限（tokens）。用于判断是否需要「分块写大文件」的提示：
    /// 上限小的模型一次吐不完大文件，会被服务端截断成半截文件。
    pub max_output_tokens: Option<u64>,
    pub base_instructions: Option<String>,
    pub personality: Option<Personality>,
    pub model_catalog: Option<ModelsResponse>,
    /// Fork (nuwax-codex): parsed `$CODEX_HOME/models.d/*.toml` documents,
    /// merged field-by-field over the committed overlay (Spec §7).
    pub user_overlay: Option<crate::vendor_catalog::Overlay>,
    /// Fork (nuwax-codex): the provider id this session actually requests with
    /// (`config.model_provider_id`), used to match `[provider.<id>]` overlay
    /// entries. Model resolution itself is slug-only, so the id has to ride
    /// along here; matching on the catalog's vendor id would bind the switch to
    /// an id the operator never writes.
    pub model_provider_id: Option<String>,
    /// Fork (2026-12-06): the active provider's declared tier list
    /// (`model_providers.<id>.reasoning_effort_levels`). A model with no tiers of
    /// its own — a gateway model, which no catalog lists — advertises these, so
    /// a host can offer them to the user. A cataloged model keeps its own list:
    /// the provider list gates the wire, it does not replace the catalog's.
    pub model_provider_effort_levels: Option<Vec<String>>,
}
