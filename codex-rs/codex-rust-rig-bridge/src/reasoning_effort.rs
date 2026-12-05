//! The Anthropic wire's reasoning control, routed through rig's typed
//! `GenerationOptions` channel instead of a raw body injection.
//!
//! Why the typed channel matters: rig answers `Reasoning` from the model's
//! catalog entry (`ReasoningSupport::Listed { levels, can_disable, .. }`), and
//! an option the model cannot take fails the request build — the default
//! policy is [`OnUnsupported::Error`], "never silently dropped". So an effort
//! level the model does not take, or turning thinking off on a model that
//! cannot, is refused *before* anything is sent. Injecting
//! `output_config.effort` into the serialized body instead skips that check
//! entirely: the gateway may accept an unknown level and silently apply a
//! different one, which is how `medium` reached GLM-5.3-Flash (a model whose
//! real tiers are `low`/`high`/`max`) and came back as low-effort output.
//!
//! The tier list is ours to declare, not rig's catalog's: a fork provider's
//! model is spelled however its gateway spells it, so `ProviderInfo` carries
//! the levels explicitly (see `reasoning_effort_levels`). Without them the
//! wire stays permissive — rig's default for a model it does not list.
//!
//! [`OnUnsupported::Error`]: rig_core::completion::OnUnsupported::Error

use std::sync::Arc;
use std::sync::LazyLock;

use codex_api::ApiError;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::ReasoningControlFallbackReason;
use reqwest_rig as reqwest13;
use rig_core::catalog::ModelSpec;
use rig_core::catalog::ReasoningSupport;
use rig_core::completion::Effort;
use rig_core::completion::Reasoning;
use rig_core::providers::registry::ProviderId;

/// Fork (nuwax-codex, 2026-11-13): a lenient re-build of rig 0.46's builtin
/// catalog. rig 0.46's `Catalog::builtin()` panics on first use when its
/// bundled models.dev snapshot has rows the deserializer cannot read — and in
/// this workspace it always has: `exec-server-protocol` enables serde_json's
/// `arbitrary_precision`, which (unified across the workspace) buffers numbers
/// as maps and breaks rig's flattened `CostTier` rows (`invalid type: map,
/// expected f64`; 191 of 1744 rows). Vendoring the same snapshot and parsing
/// it through the lenient `from_models_dev` keeps the 1553 readable rows and
/// drops the 191 vendor rows we do not serve (claude/gpt/...), independent of
/// serde_json features. Revisit when rig fixes the flatten interaction.
static NUWAX_CATALOG: LazyLock<rig_core::catalog::Catalog> = LazyLock::new(|| {
    match rig_core::catalog::Catalog::from_models_dev(include_str!("catalog_models.json")) {
        Ok((catalog, skipped)) => {
            if !skipped.is_empty() {
                tracing::warn!(
                    skipped = skipped.len(),
                    "nuwax catalog: skipped models.dev rows unreadable under                      arbitrary_precision (expected: vendor rows we do not serve)"
                );
            }
            catalog
        }
        Err(error) => panic!("nuwax catalog snapshot does not parse: {error}"),
    }
});

/// The catalog backing reasoning-effort binding and any wire that would
/// otherwise answer from rig's builtin data: rig's builtin rows, parsed
/// leniently so one unreadable vendor row cannot take down the process.
pub(crate) fn nuwax_catalog() -> &'static rig_core::catalog::Catalog {
    &NUWAX_CATALOG
}
use serde::de::Deserialize;

/// Codex's effort vocabulary onto rig's portable levels. `Ultra` has no rig
/// level (Anthropic's scale stops at `max`), so it clamps with a warning
/// rather than inventing a wire word; `None`, `Persistent` and `Custom` carry
/// no level and map to `Reasoning::Off`, which rig answers per model.
pub(crate) fn rig_effort(effort: &ReasoningEffort) -> Option<Effort> {
    match effort {
        ReasoningEffort::Minimal | ReasoningEffort::Low => Some(Effort::Low),
        ReasoningEffort::Medium => Some(Effort::Medium),
        ReasoningEffort::High => Some(Effort::High),
        ReasoningEffort::XHigh => Some(Effort::XHigh),
        ReasoningEffort::Max | ReasoningEffort::Ultra => {
            if matches!(effort, ReasoningEffort::Ultra) {
                tracing::warn!(
                    "reasoning effort `ultra` has no Anthropic level above `max`; clamping to `max`"
                );
            }
            Some(Effort::Max)
        }
        ReasoningEffort::None | ReasoningEffort::Persistent | ReasoningEffort::Custom(_) => None,
    }
}

/// The wire's `Reasoning` for a codex effort: a level when the effort names
/// one, otherwise `Off` (no level to send). No effort configured says nothing
/// and lets the model default.
pub(crate) fn rig_reasoning(effort: Option<&ReasoningEffort>) -> Option<Reasoning> {
    effort.map(|effort| match rig_effort(effort) {
        Some(level) => Reasoning::Effort(level),
        None => Reasoning::Off,
    })
}

/// Whether a request may turn `model`'s reasoning off on this provider — the
/// second of three independent axes (which tiers, whether off is possible,
/// how off is spelled), fork 2026-12-04.
///
/// Resolution, first match wins:
/// 1. `reasoning_can_disable` on the provider — the operator said so. It is
///    provider-wide and overrides the per-model catalog inference for every
///    model this provider serves.
/// 2. A `thinking_off` map for this model — a mechanism to turn reasoning off
///    only makes sense where it can be turned off.
/// 3. The vendor catalog's `reasoning_options` records a `toggle` for the
///    model (DeepSeek-V4, Kimi K2.6 and MiMo do; Qwen4 has no catalog row
///    and reaches step 2 through `thinking_off` instead).
/// 4. Otherwise `false`: declared tiers mean always thinking, the
///    pre-existing rule, so GLM-5.3 and every self-hosted model without a
///    catalog row keep refusing an explicit off request.
///
/// The gate consults this axis only when tiers are declared and the request
/// is an explicit off intent; an undeclared wire stays permissive as before.
pub(crate) fn resolve_can_disable(provider: &codex_api::Provider, model: &str) -> bool {
    if let Some(explicit) = provider.reasoning_can_disable {
        return explicit;
    }
    if thinking_off_for(provider, model).is_some() {
        return true;
    }
    if let Some(toggle) = codex_models_manager::vendor_catalog::reasoning_toggle_for(model) {
        return toggle;
    }
    false
}

/// What the Chat wire does with an explicit "reasoning off" intent on one
/// route, decided once per request and shared by the gate and the encoder
/// (fork 2026-12-04, plan §2.0). Resolution, first match wins:
///
/// 1. `reasoning_can_disable = false` → [`Self::Refuse`]: the operator said
///    this route cannot be turned off; refuse before anything is sent.
/// 2. A `thinking_off` entry for the exact model → [`Self::Mechanism`].
/// 3. `reasoning_can_disable = true` → only skips step 4's *forbidden*
///    records; encoding records in step 4 still apply.
/// 4. The verified-route table ([`verified_route`]): a `none` record →
///    [`Self::EffortNone`]; a forbidden record (not skipped) → [`Self::Refuse`].
/// 5. Otherwise [`Self::VendorDefault`]: send nothing, let the deployment
///    default decide, and tell the user this request was not explicitly
///    turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OffDecision {
    Refuse,
    Mechanism(codex_client::ThinkingOff),
    EffortNone,
    VendorDefault(ReasoningControlFallbackReason),
}

impl OffDecision {
    /// The refusal text for [`Self::Refuse`], naming the knob to change.
    pub(crate) fn refusal_message(source: &str, declared: &[Effort], model: &str) -> String {
        format!(
            "{source} say this gateway's models always think, so reasoning cannot be \
             turned off for `{model}`; this model takes {}. Set \
             model_providers.<id>.reasoning_can_disable = true if this model can be \
             turned off, or declare a thinking_off entry for it",
            tier_list(declared)
        )
    }
}

/// A verified Chat route: exact request model, wire, and the normalized base
/// URL (scheme, host, port, path; no query — the bridge appends query params
/// separately and a gateway may route on them). Same model on another
/// endpoint is a different route and gets no record.
struct VerifiedRoute {
    base_url: &'static str,
    model: &'static str,
    off: VerifiedOff,
}

enum VerifiedOff {
    /// The gateway takes `reasoning_effort:"none"` for thinking off.
    EffortNone,
    /// The gateway refuses to turn thinking off for this model.
    Forbidden,
}

/// Routes with real-gateway evidence for how they spell "reasoning off".
/// Every entry needs a recorded probe (see plan §7.1); never infer from a
/// model name. Keep sorted by base URL for review.
const VERIFIED_ROUTES: &[VerifiedRoute] = &[
    // 2026-12-04: `reasoning_effort:"none"`, `thinking.type=disabled` and
    // `chat_template_kwargs.enable_thinking=false` all produced
    // `reasoning_chars=0` on both mimo-v2.6-flash and mimo-v2.6-pro.
    VerifiedRoute {
        base_url: "https://token-plan-cn.xiaomimimo.com/v1",
        model: "mimo-v2.6-flash",
        off: VerifiedOff::EffortNone,
    },
    VerifiedRoute {
        base_url: "https://token-plan-cn.xiaomimimo.com/v1",
        model: "mimo-v2.6-pro",
        off: VerifiedOff::EffortNone,
    },
    // 2026-12-05: qwen3.8-27b on the nuwao link. The template defaults to
    // thinking ON (`/tokenize` renders a bare `<think>` prefill, 53 tokens;
    // 442 earlier `none` requests were 200 but never checked for effect).
    // `reasoning_effort:"none"` and `chat_template_kwargs.enable_thinking
    // =false` both produced `reasoning_tokens=0` with the closed `<think>
    // </think>` prefill (13 tokens); omitting the field still reasoned
    // (`reasoning_tokens` 25–96), and `thinking.type=disabled` was ignored.
    // So this route keeps the old `none` word: it is verified, and an
    // omission-based fallback would silently leave thinking on.
    VerifiedRoute {
        base_url: "https://505fa7696d4844e6963414c4b68f6538-link.nuwao.com/v1",
        model: "qwen3.8-27b",
        off: VerifiedOff::EffortNone,
    },
    // GLM-5.3 on the Coding Plan rejects thinking off with a 400 that names
    // the model; refuse here instead of paying for that round trip.
    VerifiedRoute {
        base_url: "https://open.bigmodel.cn/api/coding/paas/v4",
        model: "GLM-5.3-Flash",
        off: VerifiedOff::Forbidden,
    },
];

/// The normalized base URL a request goes to, matching what the bridge
/// actually dials: scheme (ws→http), host, port and path, no query or
/// fragment, no trailing slash.
pub(crate) fn normalized_base_url(base_url: &str) -> Option<String> {
    let mut url = reqwest13::Url::parse(base_url).ok()?;
    match url.scheme() {
        "ws" => {
            let _ = url.set_scheme("http");
        }
        "wss" => {
            let _ = url.set_scheme("https");
        }
        _ => {}
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string().trim_end_matches('/').to_owned())
}

fn verified_route(base_url: &str, model: &str) -> Option<&'static VerifiedOff> {
    // A base URL with its own query is not a verified route: the bridge moves
    // the query onto every request and a gateway may route on it, so the
    // evidence does not transfer. Check before normalizing, which drops it.
    let parsed = reqwest13::Url::parse(base_url).ok()?;
    if parsed.query().is_some() {
        return None;
    }
    let normalized = normalized_base_url(base_url)?;
    VERIFIED_ROUTES
        .iter()
        .find(|route| route.base_url == normalized && route.model == model)
        .map(|route| &route.off)
}

/// Resolve the Chat wire's response to an explicit off intent. `base_url` is
/// the provider's configured base URL (query included); `model` is the exact
/// request model.
pub(crate) fn resolve_off_decision(
    provider: &codex_api::Provider,
    base_url: &str,
    model: &str,
) -> OffDecision {
    if provider.reasoning_can_disable == Some(false) {
        return OffDecision::Refuse;
    }
    if let Some(mechanism) = thinking_off_for(provider, model) {
        return OffDecision::Mechanism(mechanism);
    }
    let skip_forbidden = provider.reasoning_can_disable == Some(true);
    match verified_route(base_url, model) {
        Some(VerifiedOff::EffortNone) => OffDecision::EffortNone,
        Some(VerifiedOff::Forbidden) if !skip_forbidden => OffDecision::Refuse,
        _ => OffDecision::VendorDefault(if provider.reasoning_can_disable == Some(true) {
            ReasoningControlFallbackReason::CapabilityWithoutEncoding
        } else {
            ReasoningControlFallbackReason::OffEncodingUnknown
        }),
    }
}

/// The Chat wire's way to turn reasoning off for `model`, as this provider
/// declares it (`model_providers.<id>.thinking_off`).
///
/// Keyed by the exact model id sent on the wire: a provider serving several
/// models must not apply one model's mechanism to another. `None` keeps the
/// pre-existing behavior — an explicit off request still goes out as
/// `reasoning_effort: "none"`. The Chat wire is the only one that reads it;
/// Anthropic answers "off" through rig's typed channel and Responses is a
/// verbatim passthrough.
pub(crate) fn thinking_off_for(
    provider: &codex_api::Provider,
    model: &str,
) -> Option<codex_client::ThinkingOff> {
    provider
        .thinking_off
        .as_ref()
        .and_then(|mechanisms| mechanisms.get(model).copied())
}

/// The tiers `words` names, as rig's effort levels, in the order given and
/// without repeats. `None` — the field unset — is an empty list, which leaves
/// the wire permissive.
///
/// `source` is where the list came from — `NUWAX_REASONING_EFFORT_LEVELS` or
/// `model_providers.<id>.reasoning_effort_levels` — so a rejected word says
/// which knob to fix. Each word is read through rig's own `Effort`
/// deserializer, the same one rig reads a catalog row's effort values with
/// (`rig-core/src/catalog/row.rs`), so the accepted vocabulary is rig's and
/// cannot drift from it: a word rig does not spell fails here, naming rig's
/// own list, instead of reaching the gateway.
///
/// A list that is set but names no tier is refused rather than returned: it
/// would refuse every effort, which is indistinguishable in effect from a typo
/// and nothing like leaving the field unset.
pub(crate) fn parse_levels(
    source: &str,
    words: Option<&[String]>,
) -> Result<Vec<Effort>, ApiError> {
    let Some(words) = words else {
        return Ok(Vec::new());
    };
    let mut levels: Vec<Effort> = Vec::with_capacity(words.len());
    for word in words {
        let level = rig_level(source, word)?;
        if !levels.contains(&level) {
            levels.push(level);
        }
    }
    if levels.is_empty() {
        return Err(ApiError::InvalidRequest {
            message: format!(
                "{source} declares no effort tier, which would refuse every effort; \
                 list the tiers the model takes, such as `low,high,max`, or unset the field \
                 to leave the wire permissive"
            ),
        });
    }
    Ok(levels)
}

/// Refuses an effort the declared tiers do not cover, before the request is
/// built.
///
/// This is the Chat wire's gate. Chat cannot take rig's typed channel — rig's
/// `Rewrite::OutputCapRename` reads the same `reasons(facts, model)` answer
/// that the typed channel turns on, and renames `max_tokens` to the
/// OpenAI-only `max_completion_tokens`, which a compatible gateway ignores, so
/// the configured output cap would silently stop applying. rig couples the two
/// on purpose ("this same wire reaches compatible servers"), and an unbound
/// wire is what keeps the rename scoped. So the tier list is checked here
/// instead, in rig's vocabulary: the list is our configuration, so the rule
/// that governs it is ours to state — only the words are rig's.
///
/// `declared` empty means nothing is declared, which stays permissive.
pub(crate) fn check_declared(
    source: &str,
    declared: &[Effort],
    requested: Option<&ReasoningEffort>,
    can_disable: bool,
) -> Result<(), ApiError> {
    if declared.is_empty() {
        return Ok(());
    }
    // Only an explicit off intent is governed by the "can it be turned off"
    // axis. `persistent` and an unknown custom name also carry no tier, but
    // they are not "off" and stay refused below.
    if matches!(requested, Some(ReasoningEffort::None)) {
        if can_disable {
            return Ok(());
        }
        return Err(ApiError::InvalidRequest {
            message: format!(
                "{source} say this gateway's models always think, so reasoning cannot be \
                 turned off; this model takes {}. Set \
                 model_providers.<id>.reasoning_can_disable = true if this model can be \
                 turned off",
                tier_list(declared)
            ),
        });
    }
    let Some(effort) = requested else {
        return Ok(());
    };
    match rig_effort(effort) {
        Some(level) if declared.contains(&level) => Ok(()),
        Some(level) => Err(ApiError::InvalidRequest {
            message: format!(
                "{source} do not include `{}`; this model takes {}",
                level.as_str(),
                tier_list(declared)
            ),
        }),
        // `persistent` and an unknown custom name carry no level and are not
        // the off intent; on the Anthropic wire rig answers from the model's
        // tiers, here the same answer is stated once.
        None => Err(ApiError::InvalidRequest {
            message: format!(
                "{source} do not name `{effort}` as a tier; this model takes {}",
                tier_list(declared)
            ),
        }),
    }
}

fn tier_list(declared: &[Effort]) -> String {
    if declared.is_empty() {
        return "no effort tier".to_owned();
    }
    declared
        .iter()
        .map(|level| format!("`{}`", level.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn rig_level(source: &str, word: &str) -> Result<Effort, ApiError> {
    // Answered apart from the deserializer: rig reads a `none` in a vendor's
    // effort list as "thinking can be turned off", a different axis from the
    // tiers themselves, and the gateways this bridge serves are
    // always-thinking. Silently dropping the word would leave the operator
    // believing they configured something.
    if matches!(word, "none" | "off") {
        return Err(ApiError::InvalidRequest {
            message: format!(
                "{source} lists `{word}`, which is not an effort tier: it says whether \
                 thinking can be turned off, and these gateways are always-thinking. \
                 List the tiers the model takes, such as `low,high,max`."
            ),
        });
    }
    use serde::de::IntoDeserializer;
    let word_de: serde::de::value::StrDeserializer<'_, serde::de::value::Error> =
        word.into_deserializer();
    Effort::deserialize(word_de).map_err(|error| ApiError::InvalidRequest {
        message: format!("{source} lists an effort tier rig does not spell, `{word}`: {error}"),
    })
}

/// A `ModelSpec` for `model` as the `vendor` wire speaks it, declaring the
/// tiers `levels` names. An empty `levels` means no tiers are declared, so rig
/// answers as it does for a model it does not list. `None` only if the vendor
/// name is refused, which a literal cannot be.
///
/// The spec starts from rig's own catalog row for the model when it has one:
/// the row decides the wire's shape — `compat.adaptive_thinking` (whether an
/// effort travels with a `thinking` sibling), `binds_context`, the output
/// limit — and a fork gateway that serves a real Claude or GPT id must keep
/// those facts. A gateway's own model has no row and starts from "nothing
/// known", whose `adaptive_thinking` is false: `output_config.effort` alone,
/// which is the shape these gateways take.
///
/// Binding matters even with no tiers declared. Left unbound, rig answers from
/// its catalog, and for an Anthropic-dialect model it does not list that means
/// the newest models' shape — `thinking: {"type": "adaptive"}` beside the
/// effort — which is not what a GLM or MiMo endpoint takes. So the same
/// request would change shape depending on whether the operator declared
/// tiers, which is precisely the "configured one thing, sent another" split
/// this channel exists to remove.
///
/// `can_disable` when tiers are declared comes from
/// [`resolve_can_disable`] (fork 2026-12-04): the provider's explicit
/// `reasoning_can_disable`, else a `thinking_off` mechanism, else the vendor
/// catalog's `toggle`, else `false` — the always-thinking default these
/// gateways had before, kept for every model that says nothing. The provider id is
/// *declared* rather than a catalog vendor, so the bound spec answers under
/// any vendor a wire asks about — ours is a custom base URL, not rig's row.
pub(crate) fn effort_spec(
    vendor: &str,
    model: &str,
    levels: &[Effort],
    can_disable: bool,
) -> Option<Arc<ModelSpec>> {
    let declared = ProviderId::declare("nuwax").ok()?;
    let catalog_vendor = ProviderId::catalog(vendor)?;
    let mut spec = nuwax_catalog()
        .get(catalog_vendor, model)
        .map(|resolved| resolved.shared())
        .unwrap_or_else(|| Arc::new(ModelSpec::new(declared, model)));
    // `make_mut` copies a row the catalog shares, so rig's own entry is never
    // written through.
    let spec = Arc::make_mut(&mut spec);
    spec.provider = declared;
    spec.reasoning = if levels.is_empty() {
        ReasoningSupport::Unknown { default: None }
    } else {
        ReasoningSupport::Listed {
            levels: levels.to_vec(),
            budget: None,
            can_disable,
            default: None,
        }
    };
    Some(Arc::new(spec.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(words: &[&str]) -> Result<Vec<Effort>, ApiError> {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        parse_levels("NUWAX_REASONING_EFFORT_LEVELS", Some(&words))
    }

    /// The field unset, which must stay permissive rather than reading as
    /// "takes no tier".
    fn unset() -> Result<Vec<Effort>, ApiError> {
        parse_levels("NUWAX_REASONING_EFFORT_LEVELS", None)
    }

    fn message_of(error: &ApiError) -> String {
        match error {
            ApiError::InvalidRequest { message } => message.clone(),
            other => panic!("expected an invalid-request error, got {other:?}"),
        }
    }

    fn declared(words: &[&str]) -> Arc<ModelSpec> {
        let parsed = levels(words).expect("declared tiers");
        effort_spec("anthropic", "GLM-5.3-Flash", &parsed, false).expect("a declared vendor")
    }

    /// A gateway model rig does not list, with no tiers declared: the spec must
    /// stay permissive about which level it takes, while still saying the
    /// gateway's own wire shape (no `thinking` sibling beside the effort).
    fn undeclared() -> Arc<ModelSpec> {
        let empty = unset().expect("an unset field is permissive");
        effort_spec("anthropic", "GLM-5.3-Flash", &empty, false).expect("a declared vendor")
    }

    #[test]
    fn codex_effort_maps_onto_rig_levels() {
        assert_eq!(rig_effort(&ReasoningEffort::Low), Some(Effort::Low));
        assert_eq!(rig_effort(&ReasoningEffort::Medium), Some(Effort::Medium));
        assert_eq!(rig_effort(&ReasoningEffort::High), Some(Effort::High));
        assert_eq!(rig_effort(&ReasoningEffort::XHigh), Some(Effort::XHigh));
        assert_eq!(rig_effort(&ReasoningEffort::Max), Some(Effort::Max));
        // Ultra clamps: Anthropic's scale stops at max.
        assert_eq!(rig_effort(&ReasoningEffort::Ultra), Some(Effort::Max));
        // No level to send.
        assert_eq!(rig_effort(&ReasoningEffort::None), None);
        assert_eq!(rig_effort(&ReasoningEffort::Persistent), None);
    }

    #[test]
    fn reasoning_is_off_only_when_an_effort_names_no_level() {
        assert!(matches!(
            rig_reasoning(Some(&ReasoningEffort::High)),
            Some(Reasoning::Effort(Effort::High))
        ));
        assert!(matches!(
            rig_reasoning(Some(&ReasoningEffort::None)),
            Some(Reasoning::Off)
        ));
        // Unset stays unset: the model's own default applies.
        assert!(rig_reasoning(None).is_none());
    }

    #[test]
    fn a_declared_spec_answers_under_any_vendor() {
        let spec = declared(&["low", "high", "max"]);
        let facts = rig_core::catalog::ModelFacts::new(spec);
        // The wire asks under its own vendor ("anthropic"); a declared
        // provider's bound spec must still answer.
        let resolved = facts.for_model("anthropic", "GLM-5.3-Flash");
        assert!(resolved.is_some(), "bound spec must answer for its model");
        assert_eq!(
            resolved
                .and_then(|spec| spec.reasoning.levels())
                .map(<[Effort]>::len),
            Some(3)
        );
    }

    /// The regression this pins: an unbound spec makes rig answer from its
    /// catalog, and for an Anthropic-dialect model it does not list that is
    /// the newest models' shape — `thinking: {"type":"adaptive"}` beside the
    /// effort. A GLM or MiMo endpoint takes `output_config.effort` alone, so
    /// the gateway's own shape must survive whether or not tiers are declared.
    #[test]
    fn a_gateway_model_keeps_its_wire_shape_with_or_without_declared_tiers() {
        for spec in [declared(&["low", "high", "max"]), undeclared()] {
            assert!(
                !spec.compat.adaptive_thinking,
                "a gateway model sends no `thinking` sibling: {}",
                spec.reference()
            );
        }
    }

    /// The Anthropic wire's typed channel reads the same axis the Chat gate
    /// does: with tiers declared, `can_disable` is whatever the caller resolved,
    /// so a model that can be turned off is no longer forced to always think.
    #[test]
    fn the_anthropic_spec_carries_the_resolved_can_disable_axis() {
        let parsed = levels(&["low", "high", "max"]).expect("tiers");
        let always = effort_spec("anthropic", "glm-5.3", &parsed, false).expect("spec");
        assert_eq!(always.reasoning.can_disable(), Some(false));
        let toggle = effort_spec("anthropic", "deepseek-v4-pro", &parsed, true).expect("spec");
        assert_eq!(toggle.reasoning.can_disable(), Some(true));
        // rig's own refusal logic then answers the off intent from that axis.
        assert!(toggle.reasoning.refusal(&Reasoning::Off).is_none());
        assert!(always.reasoning.refusal(&Reasoning::Off).is_some());
        // Positive tiers are still gated by the list on both.
        assert!(
            toggle
                .reasoning
                .refusal(&Reasoning::Effort(Effort::Medium))
                .is_some()
        );
    }

    /// A model rig does list keeps that row's facts, so a fork gateway serving
    /// a real Claude id is not downgraded to "nothing known" by binding.
    #[test]
    fn a_model_rig_lists_keeps_its_catalog_row() {
        // Claude Opus 4.8 is a listed Anthropic row; its adaptive thinking is
        // what makes rig pair the effort with `thinking: {"type":"adaptive"}`.
        let listed = effort_spec("anthropic", "claude-opus-4-8", &[], false)
            .expect("a listed model still gets a bound spec");
        assert!(
            listed.compat.adaptive_thinking,
            "the catalog row's compat must survive binding: {}",
            listed.reference()
        );
        // The bound spec answers under any vendor, declared or not.
        let facts = rig_core::catalog::ModelFacts::new(listed);
        assert!(
            facts.for_model("anthropic", "claude-opus-4-8").is_some(),
            "the bound row must still answer"
        );
    }

    /// Binding a spec must not cost the request its images: rig reads a bound
    /// spec's modalities to decide whether to drop image blocks. The Anthropic
    /// dialect passes no naming rule, so images are accepted whatever a spec
    /// says — asserted here so a future rig change that consults it fails
    /// loudly instead of stripping every attachment.
    #[test]
    fn a_bound_spec_does_not_claim_a_gateway_model_is_text_only() {
        // rig exposes no modalities builder and `ModelSpec::new` starts
        // text-only, so this is a statement about what rig reads rather than
        // something the bridge sets. The wire-level proof is
        // `declaring_effort_tiers_does_not_drop_images` in the wire suite.
        let spec = undeclared();
        assert!(
            !spec.input.image,
            "the bare spec is text-only; the Anthropic wire must ignore that"
        );
    }

    #[test]
    fn the_tier_words_are_read_through_rigs_own_vocabulary() {
        assert_eq!(
            levels(&["low", "high", "max"]).expect("GLM-5.3-Flash's real tiers"),
            vec![Effort::Low, Effort::High, Effort::Max]
        );
        // Repeated words collapse rather than widening the declared list.
        assert_eq!(
            levels(&["high", "high"]).expect("a repeated tier"),
            vec![Effort::High]
        );
    }

    #[test]
    fn a_tier_rig_does_not_spell_is_refused_naming_the_variable_and_rigs_words() {
        let error = levels(&["low", "hih", "max"]).expect_err("a typo must not pass");
        let message = message_of(&error);
        assert!(
            message.contains("NUWAX_REASONING_EFFORT_LEVELS"),
            "the knob to fix must be named: {message}"
        );
        assert!(
            message.contains("`hih`"),
            "the offending word must be named: {message}"
        );
        // rig's own deserializer lists what it does spell, so the accepted
        // vocabulary is never a copy kept in step by hand.
        assert!(
            message.contains("`max`") && message.contains("`xhigh`"),
            "rig's accepted words must be shown: {message}"
        );
    }

    #[test]
    fn none_is_not_a_tier_and_says_which_axis_it_belongs_to() {
        for word in ["none", "off"] {
            let error = levels(&["low", word]).expect_err("`none` is not a tier");
            let message = message_of(&error);
            assert!(
                message.contains("turned off") && message.contains("always-thinking"),
                "the message must name the axis it belongs to: {message}"
            );
        }
    }

    #[test]
    fn a_tier_the_model_lacks_is_refused_before_the_request_is_built() {
        // The whole point of the typed channel: rig's own gate, driven by the
        // declared tiers, refuses a level the model does not take.
        let facts = rig_core::catalog::ModelFacts::new(declared(&["low", "high", "max"]));
        let spec = facts
            .for_model("anthropic", "GLM-5.3-Flash")
            .expect("the bound spec answers");

        assert_eq!(
            spec.reasoning
                .refusal(&Reasoning::Effort(Effort::Medium))
                .as_deref(),
            Some("the model has no `medium` effort level")
        );
        assert_eq!(
            spec.reasoning.refusal(&Reasoning::Off).as_deref(),
            Some("reasoning cannot be turned off on this model")
        );
        for taken in [Effort::Low, Effort::High, Effort::Max] {
            assert_eq!(
                spec.reasoning.refusal(&Reasoning::Effort(taken)),
                None,
                "`{}` is a real tier and must be sent",
                taken.as_str()
            );
        }
    }

    /// The Chat wire's gate. rig's Chat dialect couples "may I validate this
    /// effort" to "rename the output cap", so the tier rule is stated here
    /// instead — in rig's vocabulary, before anything is built.
    #[test]
    fn the_chat_gate_refuses_a_tier_the_model_lacks() {
        let declared = levels(&["low", "high", "max"]).expect("GLM-5.3-Flash's tiers");
        for taken in [
            ReasoningEffort::Low,
            ReasoningEffort::High,
            ReasoningEffort::Max,
        ] {
            check_declared(
                "NUWAX_REASONING_EFFORT_LEVELS",
                &declared,
                Some(&taken),
                false,
            )
            .expect("a declared tier is sent");
        }
        let error = check_declared(
            "NUWAX_REASONING_EFFORT_LEVELS",
            &declared,
            Some(&ReasoningEffort::Medium),
            false,
        )
        .expect_err("medium is not a GLM-5.3-Flash tier");
        let message = message_of(&error);
        assert!(
            message.contains("`medium`") && message.contains("`max`"),
            "the missing tier and the ones the model takes must both be named: {message}"
        );
        // `ultra` clamps to `max`, which IS declared, so it is accepted.
        check_declared(
            "NUWAX_REASONING_EFFORT_LEVELS",
            &declared,
            Some(&ReasoningEffort::Ultra),
            false,
        )
        .expect("ultra clamps onto a declared tier");
    }

    #[test]
    fn the_chat_gate_refuses_turning_reasoning_off() {
        let declared = levels(&["low", "high", "max"]).expect("GLM-5.3-Flash's tiers");
        // An explicit off intent is refused by the "can it be turned off"
        // axis, naming the knob that declares otherwise.
        let error = check_declared(
            "the effort tiers declared for model `glm-5.3-flash` (vendor catalog overlay)",
            &declared,
            Some(&ReasoningEffort::None),
            false,
        )
        .expect_err("these gateways always think");
        let message = message_of(&error);
        assert!(
            message.contains("glm-5.3-flash"),
            "the refusal must name the model: {message}"
        );
        assert!(
            message.contains("always think") && message.contains("reasoning_can_disable"),
            "the refusal must say why and name the knob: {message}"
        );
        // `persistent` and an unknown custom name are not the off intent and
        // not a tier either.
        for effort in [
            ReasoningEffort::Persistent,
            ReasoningEffort::Custom("deep".into()),
        ] {
            let error = check_declared(
                "the effort tiers declared for model `glm-5.3-flash` (vendor catalog overlay)",
                &declared,
                Some(&effort),
                true,
            )
            .expect_err("not a tier, and not off either");
            assert!(
                message_of(&error).contains("as a tier"),
                "{effort:?} must be refused as an unnamed tier: {}",
                message_of(&error)
            );
        }
    }

    /// The "can it be turned off" axis lets exactly the explicit off intent
    /// through. It does not make `persistent`, a custom name, or an
    /// undeclared tier legal.
    #[test]
    fn the_can_disable_axis_exempts_only_the_explicit_off_intent() {
        let declared = levels(&["low", "high", "max"]).expect("a tier list");
        check_declared(
            "NUWAX_REASONING_EFFORT_LEVELS",
            &declared,
            Some(&ReasoningEffort::None),
            true,
        )
        .expect("the axis says this model can be turned off");
        check_declared(
            "NUWAX_REASONING_EFFORT_LEVELS",
            &declared,
            Some(&ReasoningEffort::None),
            false,
        )
        .expect_err("the axis says this model always thinks");
        for effort in [
            ReasoningEffort::Persistent,
            ReasoningEffort::Custom("deep".into()),
        ] {
            check_declared(
                "NUWAX_REASONING_EFFORT_LEVELS",
                &declared,
                Some(&effort),
                true,
            )
            .expect_err("only an explicit off intent is governed by the axis");
        }
        check_declared(
            "NUWAX_REASONING_EFFORT_LEVELS",
            &declared,
            Some(&ReasoningEffort::Medium),
            true,
        )
        .expect_err("the axis does not make an undeclared tier legal");
    }

    /// Resolution order of the axis: an explicit provider setting wins; a
    /// `thinking_off` mechanism implies true; the vendor catalog's `toggle` is
    /// consulted for a listed model; everything else is always-thinking.
    #[test]
    fn resolve_can_disable_follows_explicit_then_mechanism_then_catalog() {
        let mut provider = codex_api::Provider {
            name: "test".into(),
            base_url: "http://127.0.0.1:1/v1".into(),
            query_params: None,
            headers: http::HeaderMap::new(),
            retry: codex_api::RetryConfig {
                max_attempts: 1,
                base_delay: std::time::Duration::ZERO,
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: std::time::Duration::from_secs(1),
            max_output_tokens: None,
            hosted_results_replay: None,
            anthropic_prompt_caching: None,
            trailing_tool_result_user_turn: None,
            reasoning_effort_levels: None,
            thinking_off: None,
            reasoning_can_disable: None,
        };
        // No catalog row, nothing declared: the pre-existing rule.
        assert!(!resolve_can_disable(&provider, "qwen4-35b-a3b"));
        // A catalog `toggle` row: DeepSeek-V4 records toggle + tiers.
        assert!(resolve_can_disable(&provider, "deepseek-v4-pro"));
        // A catalog row without toggle: GLM-5.3 records effort tiers only.
        assert!(!resolve_can_disable(&provider, "glm-5.3"));
        // A mechanism implies the axis, even for a model with no row.
        provider.thinking_off = Some(
            [(
                "qwen4-35b-a3b".to_owned(),
                codex_client::ThinkingOff::ChatTemplateKwargs,
            )]
            .into_iter()
            .collect(),
        );
        assert!(resolve_can_disable(&provider, "qwen4-35b-a3b"));
        // The explicit setting wins over both the catalog and the mechanism.
        provider.reasoning_can_disable = Some(false);
        assert!(!resolve_can_disable(&provider, "deepseek-v4-pro"));
        assert!(!resolve_can_disable(&provider, "qwen4-35b-a3b"));
        provider.reasoning_can_disable = Some(true);
        assert!(resolve_can_disable(&provider, "glm-5.3"));
    }

    /// Nothing declared means nothing to check — the wire stays permissive,
    /// exactly as before any of this existed.
    #[test]
    fn the_chat_gate_is_permissive_when_nothing_is_declared() {
        let undeclared = unset().expect("an unset field is permissive");
        for effort in [
            ReasoningEffort::None,
            ReasoningEffort::Medium,
            ReasoningEffort::Ultra,
        ] {
            check_declared(
                "NUWAX_REASONING_EFFORT_LEVELS",
                &undeclared,
                Some(&effort),
                false,
            )
            .expect("an undeclared provider checks nothing");
        }
    }

    #[test]
    fn a_list_set_but_naming_no_tier_is_refused_rather_than_permissive() {
        let error = parse_levels(
            "NUWAX_REASONING_EFFORT_LEVELS",
            Some(&["none".to_owned(), "off".to_owned()]),
        )
        .expect_err("a list of non-tiers must not pass");
        assert!(
            message_of(&error).contains("`none`"),
            "the offending word must be named: {}",
            message_of(&error)
        );
        // An empty list is set-but-empty, which is not the same as unset.
        let error = parse_levels("NUWAX_REASONING_EFFORT_LEVELS", Some(&[]))
            .expect_err("an empty list must not read as permissive");
        assert!(
            message_of(&error).contains("declares no effort tier"),
            "the message must say what an empty list would mean: {}",
            message_of(&error)
        );
    }

    fn test_provider(base_url: &str) -> codex_api::Provider {
        codex_api::Provider {
            name: "test".into(),
            base_url: base_url.into(),
            query_params: None,
            headers: http::HeaderMap::new(),
            retry: codex_api::RetryConfig {
                max_attempts: 1,
                base_delay: std::time::Duration::ZERO,
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: std::time::Duration::from_secs(1),
            max_output_tokens: None,
            hosted_results_replay: None,
            anthropic_prompt_caching: None,
            trailing_tool_result_user_turn: None,
            reasoning_effort_levels: None,
            thinking_off: None,
            reasoning_can_disable: None,
        }
    }

    fn mimo(base_url: &str) -> codex_api::Provider {
        test_provider(base_url)
    }

    /// The Chat wire's response to an explicit off intent, in decision order.
    #[test]
    fn off_decision_follows_the_five_steps() {
        // 1. Explicit `false` refuses, whatever else is declared.
        let mut provider = mimo("https://token-plan-cn.xiaomimimo.com/v1");
        provider.reasoning_can_disable = Some(false);
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "mimo-v2.6-flash"),
            OffDecision::Refuse
        );
        // 2. An exact-model mechanism is encoded as that mechanism.
        let mut provider = test_provider("https://m10092.nuwax.com/v1");
        provider.thinking_off = Some(
            [(
                "qwen4-35b-a3b".to_owned(),
                codex_client::ThinkingOff::ChatTemplateKwargs,
            )]
            .into_iter()
            .collect(),
        );
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "qwen4-35b-a3b"),
            OffDecision::Mechanism(codex_client::ThinkingOff::ChatTemplateKwargs)
        );
        // 3. `true` does not stop the lookup: the verified `none` record still applies.
        let mut provider = mimo("https://token-plan-cn.xiaomimimo.com/v1");
        provider.reasoning_can_disable = Some(true);
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "mimo-v2.6-flash"),
            OffDecision::EffortNone
        );
        // 4. Verified routes: `none` on MiMo, forbidden on GLM-5.3-Flash's
        //    Coding Plan, and `true` skips only the forbidden record.
        let provider = mimo("https://token-plan-cn.xiaomimimo.com/v1");
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "mimo-v2.6-pro"),
            OffDecision::EffortNone
        );
        let provider = test_provider("https://open.bigmodel.cn/api/coding/paas/v4");
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "GLM-5.3-Flash"),
            OffDecision::Refuse
        );
        let mut provider = test_provider("https://open.bigmodel.cn/api/coding/paas/v4");
        provider.reasoning_can_disable = Some(true);
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "GLM-5.3-Flash"),
            OffDecision::VendorDefault(ReasoningControlFallbackReason::CapabilityWithoutEncoding)
        );
        // qwen3.8-27b on the nuwao link is a verified `none` route (2026-12-05):
        // the template defaults thinking ON, so omission would leave it on.
        assert_eq!(
            resolve_off_decision(
                &test_provider("https://505fa7696d4844e6963414c4b68f6538-link.nuwao.com/v1"),
                "https://505fa7696d4844e6963414c4b68f6538-link.nuwao.com/v1",
                "qwen3.8-27b",
            ),
            OffDecision::EffortNone
        );
        // 5. Everything else falls back to the vendor default, with the
        //    reason naming which axis was missing.
        let provider = test_provider("https://m10092.nuwax.com/v1");
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "qwen4-35b-a3b"),
            OffDecision::VendorDefault(ReasoningControlFallbackReason::OffEncodingUnknown)
        );
        let mut provider = test_provider("https://m10092.nuwax.com/v1");
        provider.reasoning_can_disable = Some(true);
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "qwen4-35b-a3b"),
            OffDecision::VendorDefault(ReasoningControlFallbackReason::CapabilityWithoutEncoding)
        );
    }

    /// Verified records are bound to the exact endpoint: same model on another
    /// host, port or path inherits nothing, and a base URL with its own query
    /// does not match (the bridge appends query params separately).
    #[test]
    fn verified_routes_match_the_normalized_endpoint_only() {
        let mimo_route = "https://token-plan-cn.xiaomimimo.com/v1";
        let provider = test_provider("https://token-plan-cn.xiaomimimo.com/v1/");
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "mimo-v2.6-flash"),
            OffDecision::EffortNone,
            "a trailing slash is the same endpoint"
        );
        for other in [
            "https://token-plan-cn.xiaomimimo.com",
            "https://token-plan-cn.xiaomimimo.com/anthropic",
            "https://token-plan-cn.xiaomimimo.com:8443/v1",
            "https://example.xiaomimimo.com/v1",
        ] {
            let provider = test_provider(other);
            assert_eq!(
                resolve_off_decision(&provider, &provider.base_url, "mimo-v2.6-flash"),
                OffDecision::VendorDefault(ReasoningControlFallbackReason::OffEncodingUnknown),
                "{other} must not inherit the record"
            );
        }
        let provider = test_provider(&format!("{mimo_route}?tenant=other"));
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "mimo-v2.6-flash"),
            OffDecision::VendorDefault(ReasoningControlFallbackReason::OffEncodingUnknown),
            "a base URL with its own query is not a verified route"
        );
        // An explicit default port is the same endpoint after normalization.
        let provider = test_provider("https://token-plan-cn.xiaomimimo.com:443/v1");
        assert_eq!(
            resolve_off_decision(&provider, &provider.base_url, "mimo-v2.6-flash"),
            OffDecision::EffortNone
        );
    }

    /// The refusal names the model, the tiers and the knob to change.
    #[test]
    fn off_refusal_names_model_tiers_and_knob() {
        let provider = test_provider("https://open.bigmodel.cn/api/coding/paas/v4");
        let declared = levels(&["low", "high", "max"]).expect("tiers");
        let message = OffDecision::refusal_message(
            "the effort tiers declared for model `GLM-5.3-Flash`",
            &declared,
            "GLM-5.3-Flash",
        );
        assert!(message.contains("GLM-5.3-Flash"));
        assert!(message.contains("`max`"));
        assert!(message.contains("reasoning_can_disable"));
    }
}
