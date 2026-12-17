CACHE ?= $(HOME)/.cache/freedom-dive
export CARGO_TARGET_DIR := $(CACHE)/cargo
LLAMA_ROOT ?= $(HOME)/.unsloth/llama.cpp
PREFIX ?= $(HOME)/.local
BIN := $(DESTDIR)$(PREFIX)/bin
SHARE := $(DESTDIR)$(PREFIX)/share
PANEL := $(SHARE)/freedom-dive/panel
QT_BIN ?= /usr/lib/qt6/bin

.PHONY: build build-engine build-daemon test lint install uninstall

build: build-engine build-daemon

build-engine:
	cmake -S engine -B "$(CACHE)/build-omni" -DCMAKE_BUILD_TYPE=Release \
		-DLLAMA_ROOT="$(LLAMA_ROOT)" -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$(CACHE)/bin"
	cmake --build "$(CACHE)/build-omni" --parallel

build-daemon:
	cargo build --locked --release --workspace

test: build-engine
	cargo test --locked --workspace
	cargo test --locked --release -p freedom-dive-gate --test backtracking
	QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software timeout 6s qml6 -a core tests/panel.qml
	"$(CACHE)/bin/freedom-dive-omni" --self-test

lint:
	cargo fmt --all -- --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	"$(QT_BIN)/qmllint" panel/LiveStatus.qml panel/shell.qml

install: build
	install -Dm755 "$(CARGO_TARGET_DIR)/release/freedom-dive" "$(BIN)/freedom-dive"
	install -Dm755 "$(CACHE)/bin/freedom-dive-omni" "$(BIN)/freedom-dive-omni"
	install -Dm644 -t "$(PANEL)" panel/shell.qml panel/LiveStatus.qml
	install -Dm644 desktop/freedom-dive.desktop "$(SHARE)/applications/freedom-dive.desktop"

uninstall:
	rm -f "$(BIN)/freedom-dive" "$(BIN)/freedom-dive-omni"
	rm -f "$(PANEL)/shell.qml" "$(PANEL)/LiveStatus.qml" "$(SHARE)/applications/freedom-dive.desktop"
	rmdir --ignore-fail-on-non-empty "$(PANEL)" "$(SHARE)/freedom-dive" 2>/dev/null || true

