//! Configured inputs retained independently of future thread settings.

use crate::config::Constrained;
use crate::config::ConstraintError;
use crate::config::ConstraintResult;
use codex_config::ConfigRequirements;
use codex_features::Features;
use codex_models_manager::ModelsManagerConfig;
use codex_models_manager::manager::ModelsManager;
use codex_otel::SessionTelemetry;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::Personality;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::SERVICE_TIER_DEFAULT_REQUEST_VALUE;
use codex_protocol::config_types::ServiceTier;
use codex_protocol::openai_models::CatalogModel;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::AskForApproval;
use std::sync::Arc;

/// Model and execution settings selected for an individual model step within
/// a turn. A turn may contain several steps, each using its own captured settings.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StepSettings {
    pub(crate) collaboration_mode: CollaborationMode,
    /// `None` follows the pinned model's default.
    pub(crate) reasoning_summary: Option<ReasoningSummary>,
    /// Normalized requested tier; resolution filters it against the pinned model.
    pub(crate) service_tier: Option<String>,
    pub(crate) personality: Option<Personality>,
    pub(crate) approval_policy: Constrained<AskForApproval>,
    pub(crate) approvals_reviewer: ApprovalsReviewer,
}

/// Immutable configured choices, pinned model metadata, and effective request values.
///
/// One snapshot may produce several fresh `StepContext`s. Replacing the
/// snapshot does not change steps or actions that have already captured it.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedStepSettings {
    /// Inputs for later sparse patches. Unset defaults and unsupported requested
    /// tiers must not be reconstructed from the effective values below.
    selected: Arc<StepSettings>,
    pub(crate) model_info: Arc<CatalogModel>,
    /// Effective request summary: the configured value or the pinned model's default.
    pub(crate) reasoning_summary: ReasoningSummary,
    /// Tier sent on requests, filtered by feature and model support.
    pub(crate) service_tier: Option<String>,
    /// MCP historically follows refreshed thread defaults. Preserve that behavior
    /// for older clients until this turn receives an explicit live reviewer update.
    pub(crate) mcp_approvals_reviewer_override: Option<ApprovalsReviewer>,
    /// Fork (2026-12-06): the deployment's lock was applied to `selected`. A
    /// rebuild from this instance (an in-turn settings update) must keep it —
    /// rebuilding through `new` from the raw update would silently drop the pin
    /// and the next request of the same turn would send a positive tier.
    force_off: bool,
}

impl ResolvedStepSettings {
    /// Derives request values from selected settings and pinned metadata.
    pub(super) fn new(
        selected: Arc<StepSettings>,
        model_info: Arc<CatalogModel>,
        features: &Features,
    ) -> Self {
        Self::with_force_off(selected, model_info, features, false)
    }

    /// Whether the deployment's lock is applied to these settings.
    pub(crate) fn force_off(&self) -> bool {
        self.force_off
    }

    /// Fork (2026-12-06): `force_off` is the deployment's lock on the off intent
    /// (`NUWAX_THINKING_CONFIG.force_off`). Every step's request values derive
    /// here, so applying it once — whatever the session's collaboration mode
    /// says, however it was changed — is what makes the lock hold at runtime
    /// rather than only at startup.
    pub(super) fn with_force_off(
        selected: Arc<StepSettings>,
        model_info: Arc<CatalogModel>,
        features: &Features,
        force_off: bool,
    ) -> Self {
        let selected = if force_off {
            let mut pinned = (*selected).clone();
            pinned.collaboration_mode.settings.reasoning_effort = Some(ReasoningEffort::None);
            Arc::new(pinned)
        } else {
            selected
        };
        let reasoning_summary = selected
            .reasoning_summary
            .unwrap_or(model_info.default_reasoning_summary);
        let service_tier =
            super::get_service_tier(selected.service_tier.clone(), features, &model_info);
        Self {
            selected,
            model_info,
            reasoning_summary,
            service_tier,
            mcp_approvals_reviewer_override: None,
            force_off,
        }
    }

    /// The selected settings after any deployment pin was applied (the
    /// re-derivation in `run_turn` must start from these, not the raw
    /// selection, or a locked deployment would lose its pin).
    pub(crate) fn pinned_selected(&self) -> &StepSettings {
        &self.selected
    }

    pub(crate) fn reasoning_effort(&self) -> Option<&ReasoningEffort> {
        self.selected
            .collaboration_mode
            .settings
            .reasoning_effort
            .as_ref()
    }

    pub(crate) fn effective_reasoning_effort(&self) -> Option<ReasoningEffort> {
        self.reasoning_effort()
            .or(self.model_info.default_reasoning_level.as_ref())
            .cloned()
    }

    pub(crate) fn effective_collaboration_mode(&self) -> CollaborationMode {
        let mut collaboration_mode = self.selected.collaboration_mode.clone();
        collaboration_mode.settings.model = self.model_info.slug.clone();
        collaboration_mode
    }

    pub(crate) fn approval_policy(&self) -> AskForApproval {
        self.selected.approval_policy.value()
    }

    pub(crate) fn approvals_reviewer(&self) -> ApprovalsReviewer {
        self.selected.approvals_reviewer
    }

    /// Retained inputs for constructing a snapshot against different model metadata.
    pub(super) fn selected(&self) -> &StepSettings {
        &self.selected
    }

    pub(super) fn selected_collaboration_mode(&self) -> &CollaborationMode {
        &self.selected.collaboration_mode
    }

    /// Test-only: switches the collaboration mode without rebuilding the pinned
    /// model metadata. Tool planning reads the mode, so tests need to set it
    /// without going through a live `session/set_mode`.
    #[cfg(test)]
    pub(crate) fn set_collaboration_mode_for_test(
        &mut self,
        mode: codex_protocol::config_types::ModeKind,
    ) {
        Arc::make_mut(&mut self.selected).collaboration_mode.mode = mode;
    }

    pub(crate) fn personality(&self) -> Option<Personality> {
        self.selected.personality
    }

    pub(super) fn constrained_approval_policy(&self) -> &Constrained<AskForApproval> {
        &self.selected.approval_policy
    }

    /// Applies sparse edits to the retained selection, preserving pinned metadata
    /// unless the model changes, then resolves request values.
    pub(super) async fn apply_update(
        &self,
        update: &StepSettingsUpdate,
        constraints: &StepSettingsConstraints<'_>,
        models_manager: &dyn ModelsManager,
        overrides: &ModelInfoOverrides,
        features: &Features,
    ) -> ConstraintResult<Self> {
        let selected = self.selected.apply(update, constraints)?;
        let model_info =
            if selected.collaboration_mode.model() == self.selected.collaboration_mode.model() {
                Arc::clone(&self.model_info)
            } else {
                Arc::new(selected.resolve_model_info(models_manager, overrides).await)
            };
        // Fork (2026-12-06): the lock is this instance's; the rebuilt settings
        // keep it, so an in-turn `turn/settings/update` that names a positive
        // tier cannot turn thinking back on for the rest of the turn.
        let mut next =
            Self::with_force_off(Arc::new(selected), model_info, features, self.force_off);
        next.mcp_approvals_reviewer_override = update
            .approvals_reviewer
            .or(self.mcp_approvals_reviewer_override);
        Ok(next)
    }

    /// Rechecks the retained selection against current managed constraints.
    pub(super) fn revalidate(
        &self,
        constraints: &StepSettingsConstraints<'_>,
    ) -> ConstraintResult<()> {
        // TODO: Revisit the split with StepSettings::validate, which does not
        // check inherited approval values against the supplied managed allow-lists.
        // Sharing these checks would also make ordinary settings updates stricter
        // after a requirements refresh.
        self.selected.validate(constraints)?;
        constraints
            .requirements
            .approval_policy
            .can_set(&self.approval_policy())?;
        constraints
            .requirements
            .approvals_reviewer
            .can_set(&self.approvals_reviewer())
    }

    pub(super) fn telemetry(&self, base: &SessionTelemetry) -> SessionTelemetry {
        base.clone().with_model(
            self.selected.collaboration_mode.model(),
            &self.model_info.slug,
        )
    }
}

/// Explicit startup overrides applied to catalog-derived model metadata.
/// Construct from `Config::to_models_manager_config()` so model-derived base
/// instructions are not mistaken for explicit overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ModelInfoOverrides {
    pub(crate) context_window: Option<i64>,
    pub(crate) auto_compact_token_limit: Option<i64>,
    /// Fork (nuwax-codex): ratio-based compaction threshold, derived against
    /// the effective model window by the models manager. Must survive this
    /// round-trip or the first turn (and every resume/model switch through
    /// `models_manager_config`) silently loses the configuration.
    pub(crate) auto_compact_ratio: Option<f64>,
    pub(crate) tool_output_token_limit: Option<usize>,
    /// Fork (nuwax-codex): explicit `[tools] tool_search = false` reaches the
    /// models manager as `Some(false)`; must survive the round-trip below or
    /// resume/model switches silently restore catalog-driven deferral.
    pub(crate) tool_search_enabled: Option<bool>,
    /// 单次输出上限。往返中丢失会让「小上限模型」拿不到分块提示，行为随
    /// 首次 turn / resume / 模型切换而漂移。
    pub(crate) max_output_tokens: Option<u64>,
    pub(crate) base_instructions: Option<String>,
    /// Fork (2026-12-01): carried through the round-trip so `models.d` stays
    /// effective on the step path. Dropping it here silently disabled the
    /// overlay for every request that rebuilt its manager config per step.
    pub(crate) user_overlay: Option<codex_models_manager::vendor_catalog::Overlay>,
    /// The session's provider id, needed to match `[provider.<id>]`.
    pub(crate) model_provider_id: Option<String>,
    /// Fork (2026-12-06): the active provider's declared tier list, so a
    /// gateway model keeps advertising it when a step rebuilds the config.
    pub(crate) model_provider_effort_levels: Option<Vec<String>>,
}

impl From<ModelsManagerConfig> for ModelInfoOverrides {
    fn from(config: ModelsManagerConfig) -> Self {
        Self {
            context_window: config.model_context_window,
            auto_compact_token_limit: config.model_auto_compact_token_limit,
            auto_compact_ratio: config.model_auto_compact_ratio,
            tool_output_token_limit: config.tool_output_token_limit,
            tool_search_enabled: config.tool_search_enabled,
            max_output_tokens: config.max_output_tokens,
            base_instructions: config.base_instructions,
            user_overlay: config.user_overlay,
            model_provider_id: config.model_provider_id,
            model_provider_effort_levels: config.model_provider_effort_levels,
        }
    }
}

impl ModelInfoOverrides {
    pub(crate) fn models_manager_config(
        &self,
        personality: Option<Personality>,
    ) -> ModelsManagerConfig {
        ModelsManagerConfig {
            model_context_window: self.context_window,
            model_auto_compact_token_limit: self.auto_compact_token_limit,
            model_auto_compact_ratio: self.auto_compact_ratio,
            tool_output_token_limit: self.tool_output_token_limit,
            tool_search_enabled: self.tool_search_enabled,
            max_output_tokens: self.max_output_tokens,
            base_instructions: self.base_instructions.clone(),
            personality,
            // The models manager already owns its catalog; the overlay and the
            // provider id still ride along so model-level `models.d` overrides
            // keep applying when a step rebuilds this config.
            model_catalog: None,
            user_overlay: self.user_overlay.clone(),
            model_provider_id: self.model_provider_id.clone(),
            model_provider_effort_levels: self.model_provider_effort_levels.clone(),
        }
    }
}

/// Sparse edits applied independently to each settings owner.
///
/// Do not materialize a partial update against one settings owner and reuse
/// that full value for another. Merge the requested edits with each target.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StepSettingsUpdate {
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<Option<ReasoningEffort>>,
    /// A complete collaboration mode takes precedence over model and effort edits.
    pub(crate) collaboration_mode: Option<CollaborationMode>,
    pub(crate) reasoning_summary: Option<ReasoningSummary>,
    pub(crate) service_tier: Option<Option<String>>,
    pub(crate) personality: Option<Personality>,
    pub(crate) approval_policy: Option<AskForApproval>,
    pub(crate) approvals_reviewer: Option<ApprovalsReviewer>,
}

/// Constraints used when applying and validating a candidate settings version.
/// Each caller supplies the permissions of the target environment selection.
pub(crate) struct StepSettingsConstraints<'a> {
    pub(crate) requirements: &'a ConfigRequirements,
    pub(crate) guardian_approval_enabled: bool,
    pub(crate) trusted_guardian_reviewer: bool,
    pub(crate) has_full_disk_write_access: bool,
}

impl StepSettings {
    /// Resolves the selected model using the session's explicit startup overrides.
    pub(super) async fn resolve_model_info(
        &self,
        models_manager: &dyn ModelsManager,
        overrides: &ModelInfoOverrides,
    ) -> CatalogModel {
        let config = overrides.models_manager_config(self.personality);
        models_manager
            .get_model_info(self.collaboration_mode.model(), &config)
            .await
    }

    /// Applies edits and validates the result against the supplied constraints.
    /// Callers must supply the constraints of the proposed target environment.
    pub(crate) fn apply(
        &self,
        update: &StepSettingsUpdate,
        constraints: &StepSettingsConstraints<'_>,
    ) -> ConstraintResult<Self> {
        let mut next = self.clone();
        next.collaboration_mode = update.collaboration_mode.clone().unwrap_or_else(|| {
            self.collaboration_mode.with_updates(
                update.model.clone(),
                update.effort.clone(),
                /*developer_instructions*/ None,
            )
        });
        if let Some(summary) = update.reasoning_summary {
            next.reasoning_summary = Some(summary);
        }
        if let Some(service_tier) = update.service_tier.clone() {
            // TODO(aibrahim): Remove once v2 clients no longer send the legacy
            // "fast" service tier value.
            next.service_tier = Some(match service_tier {
                Some(service_tier) => ServiceTier::from_request_value(&service_tier)
                    .map_or(service_tier, |service_tier| {
                        service_tier.request_value().to_string()
                    }),
                None => SERVICE_TIER_DEFAULT_REQUEST_VALUE.to_string(),
            });
        }
        if let Some(personality) = update.personality {
            next.personality = Some(personality);
        }
        if let Some(approval_policy) = update.approval_policy {
            next.approval_policy.set(approval_policy)?;
        }
        if let Some(approvals_reviewer) = update.approvals_reviewer {
            constraints
                .requirements
                .approvals_reviewer
                .can_set(&approvals_reviewer)?;
            next.approvals_reviewer = approvals_reviewer;
        }
        if !constraints.trusted_guardian_reviewer
            && self.collaboration_mode.model() != next.collaboration_mode.model()
            && constraints
                .requirements
                .auto_review_required_for_model(next.collaboration_mode.model())
            && update.approvals_reviewer.is_none()
        {
            constraints
                .requirements
                .approvals_reviewer
                .can_set(&ApprovalsReviewer::AutoReview)?;
            next.approvals_reviewer = ApprovalsReviewer::AutoReview;
        }
        next.validate(constraints)?;
        Ok(next)
    }

    /// Checks directly constructed settings or rechecks changed constraints.
    pub(super) fn validate(
        &self,
        constraints: &StepSettingsConstraints<'_>,
    ) -> ConstraintResult<()> {
        if constraints.trusted_guardian_reviewer {
            return Ok(());
        }

        let model = self.collaboration_mode.model();
        if !constraints
            .requirements
            .auto_review_required_for_model(model)
        {
            return Ok(());
        }

        if self.approvals_reviewer == ApprovalsReviewer::AutoReview
            && !constraints.has_full_disk_write_access
            && constraints.guardian_approval_enabled
        {
            return Ok(());
        }

        Err(ConstraintError::AutoReviewRequired {
            model: model.to_string(),
        })
    }
}

#[cfg(test)]
#[path = "step_settings_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
mod force_off_tests {
    use super::*;
    use codex_models_manager::model_info::model_info_from_slug;
    use codex_protocol::config_types::ModeKind;
    use codex_protocol::config_types::Settings;
    use codex_protocol::openai_models::ModelOrigin;
    use codex_protocol::openai_models::ReasoningEffort;

    fn selected(effort: ReasoningEffort) -> Arc<StepSettings> {
        Arc::new(StepSettings {
            collaboration_mode: CollaborationMode {
                mode: ModeKind::Default,
                settings: Settings {
                    model: "m".to_owned(),
                    reasoning_effort: Some(effort),
                    developer_instructions: None,
                },
            },
            reasoning_summary: None,
            service_tier: None,
            personality: None,
            approval_policy: Constrained::allow_only(AskForApproval::Never),
            approvals_reviewer: ApprovalsReviewer::default(),
        })
    }

    fn model_info() -> Arc<CatalogModel> {
        Arc::new(CatalogModel {
            model: model_info_from_slug("m").into(),
            origin: ModelOrigin::Provider,
        })
    }

    /// Fork (2026-12-06): a locked deployment resolves every step to off,
    /// whatever the session's collaboration mode says — the lock holds at
    /// runtime, not only at startup.
    #[test]
    fn a_locked_deployment_resolves_every_step_to_off_whatever_the_session_says() {
        let features = Features::default();
        let locked = ResolvedStepSettings::with_force_off(
            selected(ReasoningEffort::High),
            model_info(),
            &features,
            true,
        );
        assert_eq!(locked.reasoning_effort(), Some(&ReasoningEffort::None));
        assert_eq!(
            locked.effective_reasoning_effort(),
            Some(ReasoningEffort::None)
        );
        let free = ResolvedStepSettings::with_force_off(
            selected(ReasoningEffort::High),
            model_info(),
            &features,
            false,
        );
        assert_eq!(free.reasoning_effort(), Some(&ReasoningEffort::High));
    }
}

#[cfg(test)]
mod force_off_rebuild_tests {
    use super::*;
    use codex_models_manager::model_info::model_info_from_slug;
    use codex_protocol::config_types::{CollaborationMode, ModeKind, Settings};
    use codex_protocol::openai_models::{CatalogModel, ModelOrigin, ReasoningEffort};
    use codex_protocol::protocol::AskForApproval;

    fn selected(effort: ReasoningEffort) -> Arc<StepSettings> {
        Arc::new(StepSettings {
            collaboration_mode: CollaborationMode {
                mode: ModeKind::Default,
                settings: Settings {
                    model: "m".to_owned(),
                    reasoning_effort: Some(effort),
                    developer_instructions: None,
                },
            },
            reasoning_summary: None,
            service_tier: None,
            personality: None,
            approval_policy: Constrained::allow_only(AskForApproval::Never),
            approvals_reviewer: ApprovalsReviewer::default(),
        })
    }

    fn model_info() -> Arc<CatalogModel> {
        Arc::new(CatalogModel {
            model: model_info_from_slug("m").into(),
            origin: ModelOrigin::Provider,
        })
    }

    fn constraints() -> StepSettingsConstraints<'static> {
        StepSettingsConstraints {
            requirements: Box::leak(Box::new(ConfigRequirements::default())),
            guardian_approval_enabled: false,
            trusted_guardian_reviewer: false,
            has_full_disk_write_access: false,
        }
    }

    /// Fork (2026-12-06 review round 3): an in-turn `turn/settings/update`
    /// that names a positive tier rebuilds the settings through `apply_update`.
    /// On a locked deployment the rebuild must keep the lock, so the second
    /// request of the same turn is off like the first.
    #[tokio::test]
    async fn an_in_turn_update_cannot_drop_the_lock() {
        let features = Features::default();
        let locked = ResolvedStepSettings::with_force_off(
            selected(ReasoningEffort::High),
            model_info(),
            &features,
            true,
        );
        assert_eq!(locked.reasoning_effort(), Some(&ReasoningEffort::None));
        let update = StepSettingsUpdate {
            effort: Some(Some(ReasoningEffort::High)),
            ..StepSettingsUpdate::default()
        };
        let manager = codex_models_manager::manager::StaticModelsManager::new(
            None,
            codex_models_manager::bundled_models_response().unwrap_or_default(),
            ModelOrigin::Bundled,
        );
        let next = locked
            .apply_update(
                &update,
                &constraints(),
                &manager,
                &ModelInfoOverrides::default(),
                &features,
            )
            .await
            .expect("the update applies");
        assert_eq!(
            next.reasoning_effort(),
            Some(&ReasoningEffort::None),
            "the lock survives the in-turn rebuild"
        );
        assert!(next.force_off());
        // Unlocked: the update is honoured as before.
        let free = ResolvedStepSettings::with_force_off(
            selected(ReasoningEffort::None),
            model_info(),
            &features,
            false,
        );
        let next = free
            .apply_update(
                &update,
                &constraints(),
                &manager,
                &ModelInfoOverrides::default(),
                &features,
            )
            .await
            .expect("the update applies");
        assert_eq!(next.reasoning_effort(), Some(&ReasoningEffort::High));
        assert!(!next.force_off());
    }
}

#[cfg(test)]
mod force_off_carry_tests {
    use super::*;
    use codex_models_manager::model_info::model_info_from_slug;
    use codex_protocol::openai_models::{CatalogModel, ModelOrigin, ReasoningEffort};

    /// Fork (2026-12-07 review): the lock flag itself must travel with the
    /// instance — `force_off()` is what the sub-agent re-derivation passes on,
    /// and an instance that pinned the effort but lost the flag would let a
    /// later in-turn update drop the lock.
    #[test]
    fn the_flag_travels_with_the_instance() {
        let features = Features::default();
        let model_info: Arc<CatalogModel> = Arc::new(CatalogModel {
            model: codex_models_manager::model_info::model_info_from_slug("m").into(),
            origin: ModelOrigin::Provider,
        });
        let selected = Arc::new(StepSettings {
            collaboration_mode: codex_protocol::config_types::CollaborationMode {
                mode: codex_protocol::config_types::ModeKind::Default,
                settings: codex_protocol::config_types::Settings {
                    model: "m".to_owned(),
                    reasoning_effort: Some(ReasoningEffort::High),
                    developer_instructions: None,
                },
            },
            reasoning_summary: None,
            service_tier: None,
            personality: None,
            approval_policy: Constrained::allow_only(
                codex_protocol::protocol::AskForApproval::Never,
            ),
            approvals_reviewer: ApprovalsReviewer::default(),
        });
        let locked = ResolvedStepSettings::with_force_off(
            Arc::clone(&selected),
            Arc::clone(&model_info),
            &features,
            true,
        );
        assert!(locked.force_off());
        assert_eq!(locked.reasoning_effort(), Some(&ReasoningEffort::None));
        // Re-deriving from the pinned selection with the flag keeps the lock;
        // `new` (the old way) would have produced an unlocked instance.
        let rederived = ResolvedStepSettings::with_force_off(
            Arc::new(locked.pinned_selected().clone()),
            model_info,
            &features,
            locked.force_off(),
        );
        assert!(rederived.force_off());
        assert_eq!(rederived.reasoning_effort(), Some(&ReasoningEffort::None));
        let via_new = ResolvedStepSettings::new(selected, rederived.model_info.clone(), &features);
        assert!(
            !via_new.force_off(),
            "`new` never carries a lock — callers must pass the flag"
        );
    }
}
