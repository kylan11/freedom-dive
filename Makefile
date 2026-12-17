CACHE ?= $(HOME)/.cache/freedom-dive
export CARGO_TARGET_DIR := $(CACHE)/cargo
LLAMA_LOCAL := $(HOME)/.local/share/freedom-dive/llama.cpp
LLAMA_ROOT ?= $(firstword $(wildcard $(LLAMA_LOCAL) $(HOME)/.unsloth/llama.cpp) $(LLAMA_LOCAL))
PREFIX ?= $(HOME)/.local
BIN := $(DESTDIR)$(PREFIX)/bin
SHARE := $(DESTDIR)$(PREFIX)/share
PANEL := $(SHARE)/freedom-dive/panel
QT_BIN ?= /usr/lib/qt6/bin

.PHONY: build build-engine build-daemon test lint install uninstall

build: build-engine build-daemon

build-engine:
	cmake -S engine -B "$(CACHE)/build-omni" -DCMAKE_BUILD_TYPE=Release \
		-DLLAMA_ROOT="$(LLAMA_ROOT)" -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$(CACHE)/bin" -DCMAKE_INSTALL_PREFIX="$(PREFIX)"
	cmake --build "$(CACHE)/build-omni" --parallel

build-daemon:
	RUSTFLAGS="--remap-path-prefix=$(HOME)=/build $${RUSTFLAGS:-}" cargo build --locked --release --workspace

test: build-engine
	cargo test --locked --workspace
	cargo test --locked --release -p freedom-dive-gate --test backtracking
	QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software timeout 6s qml6 -a core tests/panel.qml
	QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software timeout 6s qml6 -a gui tests/icons.qml
	"$(CACHE)/bin/freedom-dive-omni" --self-test

lint:
	cargo fmt --all -- --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	"$(QT_BIN)/qmllint" --uncreatable-type error panel/LiveStatus.qml panel/VectorIcon.qml panel/shell.qml

install: build
	install -Dm755 "$(CARGO_TARGET_DIR)/release/freedom-dive" "$(BIN)/freedom-dive"
	cmake --install "$(CACHE)/build-omni"
	install -Dm644 -t "$(PANEL)" panel/shell.qml panel/LiveStatus.qml panel/VectorIcon.qml
	install -Dm644 desktop/freedom-dive.desktop "$(SHARE)/applications/freedom-dive.desktop"
	install -Dm644 assets/icon-512.png "$(SHARE)/icons/hicolor/512x512/apps/freedom-dive.png"
	install -Dm644 assets/icon-128.png "$(SHARE)/icons/hicolor/128x128/apps/freedom-dive.png"
	gtk-update-icon-cache -q -t "$(SHARE)/icons/hicolor" 2>/dev/null || true

uninstall:
	rm -f "$(BIN)/freedom-dive" "$(BIN)/freedom-dive-omni"
	rm -f "$(PANEL)/shell.qml" "$(PANEL)/LiveStatus.qml" "$(PANEL)/VectorIcon.qml" "$(SHARE)/applications/freedom-dive.desktop"
	rm -f "$(SHARE)/icons/hicolor/512x512/apps/freedom-dive.png" "$(SHARE)/icons/hicolor/128x128/apps/freedom-dive.png"
	gtk-update-icon-cache -q -t "$(SHARE)/icons/hicolor" 2>/dev/null || true
	rmdir --ignore-fail-on-non-empty "$(PANEL)" "$(SHARE)/freedom-dive" 2>/dev/null || true

