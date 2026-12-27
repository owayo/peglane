.DEFAULT_GOAL := help
CARGO_FLAGS ?= --locked

# Use the pinned toolchain even when make runs outside an activated shell.
NO_MISE_TARGETS := help uninstall
ifneq ($(SYSTEM_TOOLS),1)
ifndef MISE
ifeq ($(OS),Windows_NT)
MISE := $(if $(shell where.exe mise.exe 2>NUL),mise)
else
MISE_CANDIDATES ?= $(HOME)/.local/bin/mise /opt/homebrew/bin/mise /usr/local/bin/mise
MISE := $(firstword $(shell command -v mise 2>/dev/null) $(wildcard $(MISE_CANDIDATES)))
endif
endif
ifeq ($(strip $(MISE)),)
ifneq ($(filter-out $(NO_MISE_TARGETS),$(MAKECMDGOALS)),)
$(error mise was not found. Set MISE=/path/to/mise or SYSTEM_TOOLS=1 to use the tools on PATH)
endif
else
RUN := "$(MISE)" exec --
endif
endif

ifeq ($(OS),Windows_NT)
WINDOWS_INSTALL_DIR := $(subst \,/,$(LOCALAPPDATA))/Programs/Peglane
INSTALL_DIR ?= $(WINDOWS_INSTALL_DIR)
INSTALL_BUILD := bundle
PACKAGE := powershell.exe -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File packaging/package-windows.ps1
# The Windows login task is registered by the per-user installer.
ifneq ($(filter install uninstall run,$(MAKECMDGOALS)),)
ifneq ($(subst \,/,$(INSTALL_DIR)),$(WINDOWS_INSTALL_DIR))
$(error The Windows installer requires $(WINDOWS_INSTALL_DIR). Unset INSTALL_DIR or use the archive from make bundle)
endif
endif
else
INSTALL_DIR ?= /Applications
export INSTALL_DIR
INSTALL_BUILD := release
PACKAGE := bash packaging/package-macos.sh
endif

.PHONY: help setup build release dev fmt fmt-check lint check test ci bundle test-install verify-ci install uninstall run clean store store-check test-store-submit

help: ## Show this help
	@echo Peglane development commands
ifeq ($(OS),Windows_NT)
	@powershell.exe -NoProfile -NonInteractive -Command "(Get-Content -LiteralPath Makefile -Encoding UTF8) -match '^[a-zA-Z0-9_-]+:.*?## ' -replace ':.*?## ', '  '"
else
	@awk -F ':.*## ' '/^[a-zA-Z0-9_-]+:.*## / {printf "  %-15s%s\n", $$1, $$2}' Makefile
	@echo 'On macOS, set INSTALL_DIR to choose a writable app folder (default /Applications).'
endif
	@echo Run make setup for the versions in mise.toml or set SYSTEM_TOOLS=1 to use tools on PATH.
	@echo Run peglane daemon separately when developing. Packages go to target/dist.
	@echo To publish, open GitHub Actions, select Release and choose Run workflow.

setup: ## Install the toolchain (mise) and dependencies
ifneq ($(RUN),)
	"$(MISE)" install
endif
	$(RUN) cargo fetch $(CARGO_FLAGS)

build: ## Build a debug binary
	$(RUN) cargo build $(CARGO_FLAGS) --workspace

release: ## Build a release binary
	$(RUN) cargo build --release $(CARGO_FLAGS) --workspace --target-dir target

dev: build ## Launch the debug app
	$(RUN) cargo run $(CARGO_FLAGS) --bin peglane-desktop

fmt: ## Format the code (rewrites files)
	$(RUN) cargo fmt --all

fmt-check: ## Check the formatting (no changes)
	$(RUN) cargo fmt --all -- --check

lint: ## Run clippy with warnings as errors
	$(RUN) cargo clippy $(CARGO_FLAGS) --workspace --all-targets -- -D warnings

check: fmt-check lint ## Run fmt-check and lint (no changes)

test: ## Run the tests
	$(RUN) cargo test $(CARGO_FLAGS) --workspace --no-fail-fast

ci: check test test-store-submit ## Run the same checks as CI (no changes)
	$(RUN) actionlint

test-store-submit: ## Exercise Store updates against a local test server
	$(RUN) python -B -m unittest discover -s packaging/store

ifeq ($(OS),Windows_NT)
store: release ## Build the unsigned MSIX for Partner Center (Windows x64)
	$(RUN) $(PACKAGE) store

store-check: release ## Pack and verify a disposable MSIX (Windows x64)
	$(RUN) $(PACKAGE) store-check
endif

bundle: release ## Package the release build as an app
	$(RUN) $(PACKAGE) bundle

test-install: bundle ## Test packaging and installation in a temporary folder
	$(RUN) $(PACKAGE) test-install

verify-ci: test-install ## Install, upgrade and remove the packages on a GitHub-hosted runner
	$(RUN) $(PACKAGE) verify-ci

install: $(INSTALL_BUILD) ## Install the release app, CLI and login service
	$(info Installing Peglane in $(INSTALL_DIR))
	$(PACKAGE) install

uninstall: ## Remove the app from INSTALL_DIR
	$(info Removing Peglane from $(INSTALL_DIR))
	$(PACKAGE) uninstall

run: install ## Install the release app and launch it
	$(PACKAGE) run

clean: ## Remove build artifacts
	$(RUN) cargo clean
