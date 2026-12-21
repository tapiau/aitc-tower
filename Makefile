.DEFAULT_GOAL := help
.PHONY: help build build-linux build-linux-amd64 build-linux-arm64 build-windows install test clean

LINUX_AMD64 := aitc-tower-linux-amd64
LINUX_ARM64 := aitc-tower-linux-arm64
WINDOWS := aitc-tower-win.exe
INSTALL_DIR := $(HOME)/.aitc-tower/bin
CARGO_JOBS := $(shell nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)
CARGO_FLAGS := -j $(CARGO_JOBS)

help: ## Show this help
	@grep -E '^[a-z0-9-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/'

build: build-linux-amd64 build-windows ## Build all binaries

build-linux: build-linux-amd64 ## Build $(LINUX_AMD64) (alias for the host default)

build-linux-amd64: ## Build $(LINUX_AMD64) for x86_64
	CARGO_FLAGS="$(CARGO_FLAGS)" bin/build-linux.sh -t x86_64-unknown-linux-gnu -o $(LINUX_AMD64)

build-linux-arm64: export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER ?= aarch64-linux-gnu-gcc
build-linux-arm64: ## Build $(LINUX_ARM64) (needs the Rust target and a linker)
	CARGO_FLAGS="$(CARGO_FLAGS)" bin/build-linux.sh -t aarch64-unknown-linux-gnu -o $(LINUX_ARM64)

build-windows: ## Build $(WINDOWS) with the embedded server (bin/build-windows.sh)
	CARGO_FLAGS="$(CARGO_FLAGS)" bin/build-windows.sh -o $(WINDOWS)

install: build ## Install the linux server into $(INSTALL_DIR) (as the Windows launcher does)
	mkdir -p $(INSTALL_DIR)
	cp $(LINUX_AMD64) $(INSTALL_DIR)/aitc-tower.new
	mv -f $(INSTALL_DIR)/aitc-tower.new $(INSTALL_DIR)/aitc-tower
	sha256sum $(LINUX_AMD64) | cut -d' ' -f1 > $(INSTALL_DIR)/aitc-tower.sha256

test: ## Run the Rust and frontend tests
	cargo test $(CARGO_FLAGS)
	node --test web/test/*.test.mjs

clean: ## Remove build outputs
	cargo clean
	rm -f $(LINUX_AMD64) $(LINUX_ARM64) $(WINDOWS)
