.DEFAULT_GOAL := help
.PHONY: help build build-linux-arm64 build-windows install test clean

LINUX_AMD64 := aitc-tower-linux-amd64
LINUX_ARM64 := aitc-tower-linux-arm64
WINDOWS := aitc-tower-win.exe
INSTALL_DIR := $(HOME)/.aitc-tower/bin

help: ## Show this help
	@grep -E '^[a-z0-9-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/'

build: ## Build $(LINUX_AMD64) (bin/build-linux.sh)
	bin/build-linux.sh -o $(LINUX_AMD64)

build-linux-arm64: ## Build $(LINUX_ARM64) (needs the Rust target and a linker)
	bin/build-linux.sh -t aarch64-unknown-linux-gnu -o $(LINUX_ARM64)

build-windows: ## Build $(WINDOWS) with the embedded server (bin/build-windows.sh)
	bin/build-windows.sh -o $(WINDOWS)

install: build ## Install the linux server into $(INSTALL_DIR) (as the Windows launcher does)
	mkdir -p $(INSTALL_DIR)
	cp $(LINUX_AMD64) $(INSTALL_DIR)/aitc-tower.new
	mv -f $(INSTALL_DIR)/aitc-tower.new $(INSTALL_DIR)/aitc-tower
	sha256sum $(LINUX_AMD64) | cut -d' ' -f1 > $(INSTALL_DIR)/aitc-tower.sha256

test: ## Run the Rust and frontend tests
	cargo test
	node --test web/test/*.test.mjs

clean: ## Remove build outputs
	cargo clean
	rm -f $(LINUX_AMD64) $(LINUX_ARM64) $(WINDOWS)
