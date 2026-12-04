# Local development and self-hosted Gitea CI entry points.
#
#   make help                     # list targets
#   make update-model-catalog     # refresh the bundled vendor model catalog
#   make gitea-check              # instance health, runners, latest runs
#   make gitea-smoke              # push HEAD to the mirror, wait for smoke
#   make gitea-release TAG=v0.18.30
#   make gitea-runs N=10
#   make gitea-logs RUN=12
#
# Configuration comes from the environment or scripts/gitea-ci/.env
# (see scripts/gitea-ci/.env.example).

CI := scripts/gitea-ci/ci.sh
MODEL_CATALOG_REFRESH := codex-rs/models-manager/scripts/refresh_vendor_catalog.py
MODELS_DEV_JSON ?=
export MODELS_DEV_JSON

N ?= 5
TAG ?=
RUN ?=

.PHONY: help update-model-catalog gitea-check gitea-runs gitea-smoke gitea-release gitea-logs \
        gitea-artifacts gitea-inventory gitea-up gitea-down

help:
	@printf 'Model catalog targets:\n'
	@printf '  make update-model-catalog [MODELS_DEV_JSON=api.json]  refresh bundled vendor data\n\n'
	@printf 'Gitea CI targets:\n'
	@printf '  make gitea-check                 instance health + runners + latest runs\n'
	@printf '  make gitea-runs [N=%s]           recent runs\n' '$(N)'
	@printf '  make gitea-smoke                 push HEAD to the Gitea mirror, wait for smoke\n'
	@printf '  make gitea-release TAG=vX.Y.Z    push a tag to trigger the release pipeline\n'
	@printf '  make gitea-logs RUN=<number>     tail one run'"'"'s job log\n'
	@printf '  make gitea-artifacts             list built archives on the host\n'
	@printf '  make gitea-inventory             read-only host inventory over ssh\n'
	@printf '  make gitea-up | gitea-down       start/stop the stack on the host\n'

update-model-catalog:
	@if [ -n "$$MODELS_DEV_JSON" ]; then \
		python3 $(MODEL_CATALOG_REFRESH) --input "$$MODELS_DEV_JSON"; \
	else \
		python3 $(MODEL_CATALOG_REFRESH); \
	fi

gitea-check:
	@$(CI) check

gitea-runs:
	@$(CI) runs $(N)

gitea-smoke:
	@$(CI) smoke

gitea-release:
	@$(CI) release $(TAG)

gitea-logs:
	@$(CI) logs $(RUN)

gitea-artifacts:
	@$(CI) artifacts

gitea-inventory:
	@$(CI) inventory

gitea-up:
	@$(CI) up

gitea-down:
	@$(CI) down
