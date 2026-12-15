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

/// Whether a declared-tier model accepts turning reasoning off on this
/// provider — the second of three independent axes (which tiers, whether off
/// is possible, how off is spelled), fork 2026-12-04.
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
/// 4. Otherwise `false`.
///
/// What the answer governs (2026-12-14): it becomes the model spec's
/// `can_disable` on rig's typed Anthropic channel, where rig refuses an `Off`
/// the spec does not take. The bridge no longer sends `Off` on this answer —
/// [`resolve_off_decision`] decides what an explicit off request sends on
/// every wire, and only its `ProtocolDefault` result reaches rig as `Off` —
/// so a `false` here never refuses an explicit off request. That refusal is
/// the decision's `Refuse`, which listens to the explicit
/// `reasoning_can_disable` alone.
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

/// Whether the request asks to turn reasoning off: `reasoning.effort = none`,
/// the only intent the off decision governs. A positive tier, or no effort at
/// all, never consults it.
pub(crate) fn is_explicit_off(request: &codex_api::ResponsesApiRequest) -> bool {
    matches!(
        request
            .reasoning
            .as_ref()
            .and_then(|reasoning| reasoning.effort.as_ref()),
        Some(ReasoningEffort::None)
    )
}

/// What the three wires do with an explicit "reasoning off" intent on one
/// route, decided once per request and shared by the gate, the encoder and
/// the notice (fork 2026-12-04, plan §2.0; revised 2026-12-05 and
/// 2026-12-14). Resolution, first match wins:
///
/// 1. `reasoning_can_disable = false` → [`Self::Refuse`], on every wire: the
///    operator said this route cannot be turned off; refuse before anything
///    is sent.
/// 2. A `thinking_off` entry for the exact model, Chat wire →
///    [`Self::Mechanism`]: the operator declared how off is spelled there
///    (`chat_template_kwargs`, `none`, …); send exactly that and nothing
///    else.
/// 3. `reasoning_can_disable = true`, Anthropic and Responses wires →
///    [`Self::ProtocolDefault`]: each has one standard off spelling, so
///    stating the capability is stating that spelling is accepted. Chat has
///    none and falls through with the reason that says so.
/// 4. The vendor catalog states `reasoning: false` for the model under a
///    single vendor → [`Self::Omit`] with no notice: the model never thought,
///    and a warning would mislead.
/// 5. Otherwise [`Self::Omit`] with a notice: send nothing, let the
///    deployment default decide, and tell the user this request was not
///    explicitly turned off.
///
/// There is deliberately no built-in table of endpoints or model names. What
/// a self-hosted vLLM/sglang deployment accepts for "off" is a property of
/// its template and startup flags, not of the model, and it changes when the
/// deployment does; the only evidence the engine acts on is the operator's
/// own declaration. The catalog is read for the notice alone and never
/// decides what is sent. Real-gateway probes live in the plan document as a
/// record, not in code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffDecision {
    Refuse,
    Mechanism(codex_client::ThinkingOff),
    ProtocolDefault,
    /// Send nothing. `notice` is the reason to report, or `None` to stay
    /// silent.
    Omit {
        notice: Option<ReasoningControlFallbackReason>,
    },
}

impl OffDecision {
    /// The switch and settings that can produce an off request, for a refusal
    /// to name: the operator looking at the error needs to know what to unset.
    const OFF_REQUEST_SOURCES: &'static str = "NUWAX_DISABLE_THINKING (alias \
        CODEX_DISABLE_THINKING), a `none` reasoning effort such as \
        model_reasoning_effort = none, or force_off in NUWAX_THINKING_CONFIG";

    /// The refusal text for [`Self::Refuse`] on a wire with declared tiers:
    /// the tiers, the provider's declaration that caused the refusal, the
    /// requests to stop making and the knob to change.
    ///
    /// `Refuse` only follows an explicit `reasoning_can_disable = false`, so
    /// the text says that rather than suggesting a `thinking_off` entry — that
    /// cannot coexist with `false`, the loader refuses the pair.
    pub(crate) fn refusal_message(source: &str, declared: &[Effort], model: &str) -> String {
        format!(
            "{source} say this gateway's models take {}, and this provider declares \
             reasoning_can_disable = false, so reasoning cannot be turned off for \
             `{model}`. To stop asking, unset {}. To allow it, set \
             model_providers.<id>.reasoning_can_disable = true",
            tier_list(declared),
            Self::OFF_REQUEST_SOURCES
        )
    }

    /// The refusal text for [`Self::Refuse`] on a wire without declared tiers
    /// (Responses).
    pub(crate) fn declared_false_message(model: &str) -> String {
        format!(
            "reasoning cannot be turned off for `{model}`: this provider declares \
             model_providers.<id>.reasoning_can_disable = false. To stop asking, \
             unset {}. To allow it, set reasoning_can_disable = true",
            Self::OFF_REQUEST_SOURCES
        )
    }

    /// The event that reports an omitted off request, when this decision
    /// reports one. Sent once the request has been accepted, before the first
    /// model event; core dedupes it per turn.
    pub(crate) fn omission_notice(self) -> Option<codex_api::ResponseEvent> {
        let Self::Omit {
            notice: Some(reason),
        } = self
        else {
            return None;
        };
        Some(codex_api::ResponseEvent::ReasoningControl(
            codex_api::ReasoningControlEvent {
                requested: ReasoningEffort::None,
                effective: codex_protocol::protocol::ReasoningControlEffective::VendorDefault,
                reason: Some(reason),
            },
        ))
    }
}

/// Resolve the wires' response to an explicit off intent. `model` is the exact
/// request model; `wire` is the protocol it is about to travel on. Only call
/// it for a request that [`is_explicit_off`].
pub fn resolve_off_decision(
    provider: &codex_api::Provider,
    model: &str,
    wire: crate::client::RigProtocol,
) -> OffDecision {
    if provider.reasoning_can_disable == Some(false) {
        return OffDecision::Refuse;
    }
    if wire == crate::client::RigProtocol::Chat
        && let Some(mechanism) = thinking_off_for(provider, model)
    {
        return OffDecision::Mechanism(mechanism);
    }
    if provider.reasoning_can_disable == Some(true) {
        return if wire == crate::client::RigProtocol::Chat {
            OffDecision::Omit {
                notice: Some(ReasoningControlFallbackReason::CapabilityWithoutEncoding),
            }
        } else {
            OffDecision::ProtocolDefault
        };
    }
    // Step 4 silences the notice; step 5 keeps it.
    let notice = (!codex_models_manager::vendor_catalog::states_no_reasoning(model))
        .then_some(ReasoningControlFallbackReason::OffEncodingUnknown);
    OffDecision::Omit { notice }
}

/// The Chat wire's way to turn reasoning off for `model`, as this provider
/// declares it (`model_providers.<id>.thinking_off`).
///
/// Keyed by the exact model id sent on the wire: a provider serving several
/// models must not apply one model's mechanism to another. `None` — no entry
/// for the model — leaves the request to the remaining steps of
/// [`resolve_off_decision`], which send nothing unless the operator declared
/// the capability. The Chat wire is the only one that reads it; Anthropic
/// answers "off" through rig's typed channel and Responses passes the request
/// through.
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
/// `declared` empty means nothing is declared, which stays permissive. The
/// off intent is never this gate's to refuse: [`resolve_off_decision`] answers
/// it first on every wire, so a tier list alone cannot turn "always thinks"
/// back on (fork 2026-12-14).
pub(crate) fn check_declared(
    source: &str,
    declared: &[Effort],
    requested: Option<&ReasoningEffort>,
) -> Result<(), ApiError> {
    if declared.is_empty() {
        return Ok(());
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
        // The off intent carries no level and is not refused here; see above.
        None if matches!(effort, ReasoningEffort::None) => Ok(()),
        // `persistent` and an unknown custom name carry no level either. On
        // the Anthropic wire rig answers from the model's tiers, here the same
        // answer is stated once.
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
    // tiers themselves. Silently dropping the word would leave the operator
    // believing they configured something.
    if matches!(word, "none" | "off") {
        return Err(ApiError::InvalidRequest {
            message: format!(
                "{source} lists `{word}`, which is not an effort tier: it says whether \
                 thinking can be turned off. That is declared by reasoning_can_disable \
                 instead. List the tiers the model takes, such as `low,high,max`."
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
    effort_style: Option<codex_client::ThinkingEffortStyle>,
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
    // Fork (2026-12-06): the operator's spelling for a positive effort
    // overrides whatever row or default decided `adaptive_thinking` — the
    // statement is about this deployment, which the catalog cannot know.
    // Unset leaves the row's (or "nothing known"'s) shape alone.
    if let Some(style) = effort_style {
        spec.compat.adaptive_thinking = match style {
            codex_client::ThinkingEffortStyle::Adaptive => true,
            codex_client::ThinkingEffortStyle::OutputConfig => false,
        };
    }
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
        effort_spec("anthropic", "GLM-5.3-Flash", &parsed, false, None).expect("a declared vendor")
    }

    /// A gateway model rig does not list, with no tiers declared: the spec must
    /// stay permissive about which level it takes, while still saying the
    /// gateway's own wire shape (no `thinking` sibling beside the effort).
    fn undeclared() -> Arc<ModelSpec> {
        let empty = unset().expect("an unset field is permissive");
        effort_spec("anthropic", "GLM-5.3-Flash", &empty, false, None).expect("a declared vendor")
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
        let always = effort_spec("anthropic", "glm-5.3", &parsed, false, None).expect("spec");
        assert_eq!(always.reasoning.can_disable(), Some(false));
        let toggle =
            effort_spec("anthropic", "deepseek-v4-pro", &parsed, true, None).expect("spec");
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
        let listed = effort_spec("anthropic", "claude-opus-4-8", &[], false, None)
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

    /// Fork (2026-12-06): the operator's effort spelling overrides whatever the
    /// row or "nothing known" decided, in both directions; unset keeps it.
    #[test]
    fn a_declared_effort_style_overrides_the_rows_adaptive_thinking() {
        use codex_client::ThinkingEffortStyle;
        let parsed = levels(&["low", "high"]).expect("tiers");
        // A gateway model (no row) defaults to the effort alone.
        let unset =
            effort_spec("anthropic", "mimo-v2.6-flash", &parsed, false, None).expect("spec");
        assert!(!unset.compat.adaptive_thinking);
        // Declared adaptive: the effort travels beside `thinking: adaptive`.
        let adaptive = effort_spec(
            "anthropic",
            "mimo-v2.6-flash",
            &parsed,
            false,
            Some(ThinkingEffortStyle::Adaptive),
        )
        .expect("spec");
        assert!(adaptive.compat.adaptive_thinking);
        // Declared output_config wins over a row that says adaptive.
        let alone = effort_spec(
            "anthropic",
            "claude-opus-4-8",
            &[],
            false,
            Some(ThinkingEffortStyle::OutputConfig),
        )
        .expect("spec");
        assert!(!alone.compat.adaptive_thinking);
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
                message.contains("turned off") && message.contains("reasoning_can_disable"),
                "the message must name the axis it belongs to and where it is declared: \
                 {message}"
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
            check_declared("NUWAX_REASONING_EFFORT_LEVELS", &declared, Some(&taken))
                .expect("a declared tier is sent");
        }
        let error = check_declared(
            "NUWAX_REASONING_EFFORT_LEVELS",
            &declared,
            Some(&ReasoningEffort::Medium),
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
        )
        .expect("ultra clamps onto a declared tier");
    }

    /// A tier list is about tiers alone (fork 2026-12-14). It never refuses
    /// the off intent — the off decision answers that first, whatever the
    /// tiers — and still refuses `persistent` and an unknown custom name,
    /// which are not the off intent and not a tier either.
    #[test]
    fn a_tier_list_never_refuses_the_off_intent_and_still_refuses_an_unnamed_tier() {
        let declared = levels(&["low", "high", "max"]).expect("GLM-5.3-Flash's tiers");
        check_declared(
            "the effort tiers declared for model `glm-5.3-flash` (vendor catalog overlay)",
            &declared,
            Some(&ReasoningEffort::None),
        )
        .expect("a declared tier list must not turn `always thinks` back on");
        for effort in [
            ReasoningEffort::Persistent,
            ReasoningEffort::Custom("deep".into()),
        ] {
            let error = check_declared(
                "the effort tiers declared for model `glm-5.3-flash` (vendor catalog overlay)",
                &declared,
                Some(&effort),
            )
            .expect_err("not a tier");
            assert!(
                message_of(&error).contains("as a tier"),
                "{effort:?} must be refused as an unnamed tier: {}",
                message_of(&error)
            );
        }
    }

    /// Resolution order of the axis: an explicit provider setting wins; a
    /// `thinking_off` mechanism implies true; the vendor catalog's `toggle` is
    /// consulted for a listed model; everything else answers `false`.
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
            thinking_effort_style: None,
            thinking_inline: false,
            thinking_inline_declared: false,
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
            check_declared("NUWAX_REASONING_EFFORT_LEVELS", &undeclared, Some(&effort))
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
            thinking_effort_style: None,
            thinking_inline: false,
            thinking_inline_declared: false,
        }
    }

    const CHAT: crate::client::RigProtocol = crate::client::RigProtocol::Chat;

    fn omit(reason: ReasoningControlFallbackReason) -> OffDecision {
        OffDecision::Omit {
            notice: Some(reason),
        }
    }

    /// The Chat wire's response to an explicit off intent, in decision order.
    /// No endpoint or model-name inference: only what the operator declared,
    /// plus the catalog's "does not reason" fact for the notice alone.
    #[test]
    fn off_decision_follows_the_steps_on_the_chat_wire() {
        // 1. Explicit `false` refuses, whatever else is declared.
        let mut provider = test_provider("https://gw.example/v1");
        provider.reasoning_can_disable = Some(false);
        provider.thinking_off = Some(
            [(
                "m".to_owned(),
                codex_client::ThinkingOff::ChatTemplateKwargs,
            )]
            .into_iter()
            .collect(),
        );
        assert_eq!(
            resolve_off_decision(&provider, "m", CHAT),
            OffDecision::Refuse
        );
        // 2. An exact-model mechanism is encoded as that mechanism — any of them.
        let mut provider = test_provider("https://gw.example/v1");
        provider.thinking_off = Some(
            [
                (
                    "template".to_owned(),
                    codex_client::ThinkingOff::ChatTemplateKwargs,
                ),
                ("word".to_owned(), codex_client::ThinkingOff::EffortNone),
            ]
            .into_iter()
            .collect(),
        );
        assert_eq!(
            resolve_off_decision(&provider, "template", CHAT),
            OffDecision::Mechanism(codex_client::ThinkingOff::ChatTemplateKwargs)
        );
        assert_eq!(
            resolve_off_decision(&provider, "word", CHAT),
            OffDecision::Mechanism(codex_client::ThinkingOff::EffortNone)
        );
        // The entry is bound to the exact model id.
        assert_eq!(
            resolve_off_decision(&provider, "word-Other", CHAT),
            omit(ReasoningControlFallbackReason::OffEncodingUnknown)
        );
        // 3. `true` states the capability but names no encoding: nothing is
        //    inferred from the endpoint or the model name, so it falls back
        //    and says why.
        let mut provider = test_provider("https://gw.example/v1");
        provider.reasoning_can_disable = Some(true);
        for model in [
            "qwen3.8-27b",
            "mimo-v2.6-flash",
            "GLM-5.3-Flash",
            "anything",
        ] {
            assert_eq!(
                resolve_off_decision(&provider, model, CHAT),
                omit(ReasoningControlFallbackReason::CapabilityWithoutEncoding),
                "{model}: no built-in knowledge of endpoints or names"
            );
        }
        // 4. Nothing declared and the catalog says the model never thinks:
        //    nothing is sent and nothing is reported.
        let provider = test_provider("https://gw.example/v1");
        assert_eq!(
            resolve_off_decision(&provider, "MiniMaxAI/MiniMax-M2.5", CHAT),
            OffDecision::Omit { notice: None }
        );
        // 5. Nothing declared: the deployment default decides, and the user
        //    is told. A catalog `toggle` or tiers alone decide nothing.
        for model in ["m", "deepseek-v4-pro", "glm-5.3", "qwen3-coder-plus"] {
            assert_eq!(
                resolve_off_decision(&provider, model, CHAT),
                omit(ReasoningControlFallbackReason::OffEncodingUnknown),
                "{model}"
            );
        }
    }

    /// The same decision on the two wires with one standard off spelling. A
    /// `thinking_off` entry is not read there (the startup validation refuses
    /// it on these wires), and a catalog `toggle` alone sends nothing.
    #[test]
    fn off_decision_on_the_anthropic_and_responses_wires() {
        for wire in [
            crate::client::RigProtocol::Anthropic,
            crate::client::RigProtocol::Responses,
        ] {
            // 1. Explicit `false` refuses before anything is sent.
            let mut provider = test_provider("https://gw.example/v1");
            provider.reasoning_can_disable = Some(false);
            assert_eq!(
                resolve_off_decision(&provider, "m", wire),
                OffDecision::Refuse
            );
            // 2 is Chat-only: an entry here is not a mechanism on this wire.
            let mut provider = test_provider("https://gw.example/v1");
            provider.thinking_off = Some(
                [(
                    "m".to_owned(),
                    codex_client::ThinkingOff::ChatTemplateKwargs,
                )]
                .into_iter()
                .collect(),
            );
            assert_eq!(
                resolve_off_decision(&provider, "m", wire),
                omit(ReasoningControlFallbackReason::OffEncodingUnknown)
            );
            // 3. Explicit `true`: the wire's standard spelling.
            let mut provider = test_provider("https://gw.example/v1");
            provider.reasoning_can_disable = Some(true);
            for model in ["m", "glm-5.3", "MiniMaxAI/MiniMax-M2.5"] {
                assert_eq!(
                    resolve_off_decision(&provider, model, wire),
                    OffDecision::ProtocolDefault,
                    "{model}"
                );
            }
            // 4 and 5 as on Chat.
            let provider = test_provider("https://gw.example/v1");
            assert_eq!(
                resolve_off_decision(&provider, "MiniMaxAI/MiniMax-M2.5", wire),
                OffDecision::Omit { notice: None }
            );
            for model in ["m", "deepseek-v4-pro", "glm-5.3"] {
                assert_eq!(
                    resolve_off_decision(&provider, model, wire),
                    omit(ReasoningControlFallbackReason::OffEncodingUnknown),
                    "{model}"
                );
            }
        }
    }

    /// Only `effort = none` is an off intent: a positive tier, or no effort
    /// at all, never reaches the decision.
    #[test]
    fn only_the_none_effort_is_an_explicit_off_request() {
        let request = |effort: Option<ReasoningEffort>| codex_api::ResponsesApiRequest {
            model: "m".into(),
            stream: true,
            service_tier: None,
            input: vec![],
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: false,
            max_output_tokens: None,
            reasoning: effort.map(|effort| codex_api::Reasoning {
                effort: Some(effort),
                summary: None,
                context: None,
            }),
            store: false,
            stream_options: None,
            include: vec![],
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        };
        assert!(is_explicit_off(&request(Some(ReasoningEffort::None))));
        assert!(!is_explicit_off(&request(Some(ReasoningEffort::High))));
        assert!(!is_explicit_off(&request(Some(ReasoningEffort::Low))));
        assert!(!is_explicit_off(&request(None)));
    }

    /// The notice exists only for an omission that carries a reason.
    #[test]
    fn the_notice_is_emitted_only_by_an_omission_that_has_one() {
        for reason in [
            ReasoningControlFallbackReason::OffEncodingUnknown,
            ReasoningControlFallbackReason::CapabilityWithoutEncoding,
        ] {
            let Some(codex_api::ResponseEvent::ReasoningControl(event)) =
                omit(reason).omission_notice()
            else {
                panic!("an omitted off request with a reason is reported");
            };
            assert_eq!(event.requested, ReasoningEffort::None);
            assert_eq!(
                event.effective,
                codex_protocol::protocol::ReasoningControlEffective::VendorDefault
            );
            assert_eq!(event.reason, Some(reason));
        }
        assert!(
            OffDecision::Omit { notice: None }
                .omission_notice()
                .is_none()
        );
        assert!(OffDecision::ProtocolDefault.omission_notice().is_none());
        assert!(OffDecision::Refuse.omission_notice().is_none());
        assert!(
            OffDecision::Mechanism(codex_client::ThinkingOff::ChatTemplateKwargs)
                .omission_notice()
                .is_none()
        );
    }

    /// The refusal names the model, the tiers, the knob to change and the
    /// requests to stop making; the wire without tiers names the rest.
    #[test]
    fn off_refusal_names_model_tiers_knob_and_the_switch() {
        let declared = levels(&["low", "high", "max"]).expect("tiers");
        let message = OffDecision::refusal_message(
            "the effort tiers declared for model `GLM-5.3-Flash`",
            &declared,
            "GLM-5.3-Flash",
        );
        assert!(message.contains("GLM-5.3-Flash"));
        assert!(message.contains("`max`"));
        assert!(message.contains("reasoning_can_disable"));
        assert!(message.contains("NUWAX_DISABLE_THINKING"));
        assert!(message.contains("CODEX_DISABLE_THINKING"));

        let message = OffDecision::declared_false_message("glm-5.3");
        assert!(message.contains("`glm-5.3`"));
        assert!(message.contains("reasoning_can_disable = false"));
        assert!(message.contains("reasoning_can_disable = true"));
        assert!(message.contains("NUWAX_DISABLE_THINKING"));
    }
}
