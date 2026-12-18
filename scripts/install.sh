#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

PREFIX="${PREFIX:-$HOME/.local}"
MODELS_DIR="$HOME/.local/share/freedom-dive/models"
LEGACY_MODELS_DIR="$HOME/.cache/freefall-phase2-models"
CACHE_DIR="${CACHE:-$HOME/.cache/freedom-dive}"
LLAMA_DEFAULT_DIR="$HOME/.local/share/freedom-dive/llama.cpp"

CHECK_ONLY=0
SKIP_MODELS=0
BUILD_LLAMA=0
USE_Q4=0
ASSUME_YES=0
GPU_BACKEND=""
LLAMA_ROOT="${LLAMA_ROOT:-}"

# Pinned Hugging Face sources and SHA-256 digests.
VAD_FILE="ggml-silero-v5.1.2.bin"
VAD_URL="https://huggingface.co/ggml-org/whisper-vad/resolve/main/$VAD_FILE"
VAD_SHA="29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf"

OWL_MODEL_FILE="GUI-Owl-1.5-2B-Instruct.Q4_K_M.gguf"
OWL_MODEL_URL="https://huggingface.co/mradermacher/GUI-Owl-1.5-2B-Instruct-GGUF/resolve/a0592aa615540e507a918bc6281fdbfc1b441361/GUI-Owl-1.5-2B-Instruct.Q4_K_M.gguf"
OWL_MODEL_SHA="5fd2c77781a14a91128928b5bd313252aab076b44682396af4bb2c99667f5ef5"

OWL_MMPROJ_FILE="GUI-Owl-1.5-2B-Instruct.mmproj-Q8_0.gguf"
OWL_MMPROJ_URL="https://huggingface.co/mradermacher/GUI-Owl-1.5-2B-Instruct-GGUF/resolve/a0592aa615540e507a918bc6281fdbfc1b441361/GUI-Owl-1.5-2B-Instruct.mmproj-Q8_0.gguf"
OWL_MMPROJ_SHA="16748786911f630d0c14869ac28999f77715053a62b2a00d2327021bd6d2afb7"

OMNI_MMPROJ_FILE="mmproj-Qwen3-Omni-30B-A3B-Instruct-Q8_0.gguf"
OMNI_MMPROJ_URL="https://huggingface.co/ggml-org/Qwen3-Omni-30B-A3B-Instruct-GGUF/resolve/6e35a28f4a19b18730f8949b0c579c6429649ab8/mmproj-Qwen3-Omni-30B-A3B-Instruct-Q8_0.gguf"
OMNI_MMPROJ_SHA="1104376db833f1e89c84834144ac3863340c2cd1ddaeddb39cb0247fb5c20c8d"

OMNI_Q4_FILE="Qwen3-Omni-30B-A3B-Instruct-Q4_K_M.gguf"
OMNI_Q4_URL="https://huggingface.co/ggml-org/Qwen3-Omni-30B-A3B-Instruct-GGUF/resolve/6e35a28f4a19b18730f8949b0c579c6429649ab8/Qwen3-Omni-30B-A3B-Instruct-Q4_K_M.gguf"
OMNI_Q4_SHA="d9e2876556e7873e02c0359f832432ee2d67ab7dd0cee3efe0f77fd7a1f4dd85"

OMNI_IQ4XS_FILE="Qwen3-Omni-30B-A3B-Instruct-IQ4_XS.gguf"
OMNI_IQ4XS_URL="https://huggingface.co/grapeV-ai/Qwen3-Omni-30B-A3B-Instruct-GGUF/resolve/b5803f97996ce479c5c9bc26a8edcf6d6f325230/Qwen3-Omni-30B-A3B-Instruct-IQ4_XS.gguf"
OMNI_IQ4XS_SHA="8c4efedce1ecf661eb57b856a1b420ff6efdadbdda290b5f781e0cf1b00e47f2"

OMNI_IMATRIX_FILE="Qwen3-Omni-30B-A3B-Instruct-imatrix.gguf"
OMNI_IMATRIX_URL="https://huggingface.co/grapeV-ai/Qwen3-Omni-30B-A3B-Instruct-GGUF/resolve/b5803f97996ce479c5c9bc26a8edcf6d6f325230/Qwen3-Omni-30B-A3B-Instruct-imatrix.gguf"
OMNI_IMATRIX_SHA="a881b28ca84d0ece0fb156d18a466aa30fe46890393b4aad40feed920baa5982"

OMNI_IQ3M_FILE="Qwen3-Omni-30B-A3B-Instruct-IQ3_M.gguf"

usage() {
    cat <<'EOF'
Usage: ./scripts/install.sh [OPTIONS]

Install Freedom Dive (Rust daemon, C++ libmtmd engine, Quickshell panel,
desktop launcher + icons, Silero VAD and optionally vanilla llama.cpp + GGUF models).

Options:
  --check              Preflight check only (no downloads, builds, or writes)
  --build-llama        Clone and build vanilla ggml-org/llama.cpp if missing
  --gpu BACKEND        Force llama.cpp GPU backend: rocm, cuda, or vulkan
  --llama-root DIR     Path to an existing llama.cpp source+build tree
  --q4                 Download stock Q4_K_M directly (for 32 GB+ VRAM GPUs)
  --skip-models        Build and install binaries only; skip model downloads
  --prefix DIR         Install prefix (default: ~/.local)
  -y, --yes            Accept prompts automatically (non-interactive)
  -h, --help           Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --check) CHECK_ONLY=1 ;;
        --build-llama) BUILD_LLAMA=1 ;;
        --gpu)
            [[ $# -ge 2 ]] || { echo "Missing value for --gpu" >&2; exit 2; }
            case "$2" in
                rocm|cuda|vulkan) GPU_BACKEND="$2" ;;
                *) echo "Unsupported --gpu backend '$2' (expected: rocm, cuda, or vulkan)" >&2; exit 2 ;;
            esac
            shift
            ;;
        --llama-root)
            [[ $# -ge 2 ]] || { echo "Missing value for --llama-root" >&2; exit 2; }
            LLAMA_ROOT="$2"
            shift
            ;;
        --q4) USE_Q4=1 ;;
        --skip-models) SKIP_MODELS=1 ;;
        --prefix)
            [[ $# -ge 2 ]] || { echo "Missing value for --prefix" >&2; exit 2; }
            PREFIX="$2"
            shift
            ;;
        -y|--yes) ASSUME_YES=1 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

info()  { printf '\033[1;36m[info]\033[0m %s\n' "$*"; }
ok()    { printf '\033[1;32m[ ok ]\033[0m %s\n' "$*"; }
warn()  { printf '\033[1;33m[warn]\033[0m %s\n' "$*"; }
fail()  { printf '\033[1;31m[fail]\033[0m %s\n' "$*" >&2; }

confirm() {
    local prompt="$1"
    if [[ "$ASSUME_YES" -eq 1 ]]; then
        return 0
    fi
    if [[ ! -t 0 ]]; then
        return 1
    fi
    local reply
    read -r -p "$prompt [Y/n] " reply
    [[ -z "$reply" || "$reply" =~ ^[Yy]$ ]]
}

detect_distro() {
    if [[ -r /etc/os-release ]]; then
        # shellcheck disable=SC1091
        . /etc/os-release
        printf '%s' "${ID:-unknown}"
    else
        printf 'unknown'
    fi
}

print_pkg_hint() {
    local distro
    distro="$(detect_distro)"
    echo
    info "Install missing system packages for your distribution:"
    case "$distro" in
        arch|cachyos|endeavouros|omarchy|manjaro)
            echo "  sudo pacman -S --needed rust cmake base-devel pkgconf libjpeg-turbo glib2 pipewire curl git"
            echo "  # Optional floating pill UI:"
            echo "  yay -S quickshell   # or pacman/AUR equivalent"
            ;;
        fedora)
            echo "  sudo dnf install rust cargo cmake gcc-c++ pkgconf-pkg-config turbojpeg-devel glib2-devel pipewire-utils curl git"
            ;;
        ubuntu|debian|pop|linuxmint)
            echo "  sudo apt install cargo cmake g++ pkg-config libturbojpeg0-dev libglib2.0-dev pipewire-audio-client-libraries curl git"
            ;;
        *)
            echo "  Required: rust >= 1.90, cargo, cmake >= 3.24, c++17 compiler, pkg-config, libturbojpeg, gio-2.0 (glib2), pw-record (pipewire), curl, git"
            echo "  Optional: quickshell (qs) for the floating Wayland overlay pill"
            ;;
    esac
}

detect_vram_gib() {
    local max_bytes=0
    local f val
    for f in /sys/class/drm/card*/device/mem_info_vram_total; do
        [[ -r "$f" ]] || continue
        val="$(cat "$f" 2>/dev/null || echo 0)"
        if [[ "$val" =~ ^[0-9]+$ ]] && (( val > max_bytes )); then
            max_bytes="$val"
        fi
    done
    if (( max_bytes == 0 )) && command -v nvidia-smi >/dev/null 2>&1; then
        local mib
        mib="$(nvidia-smi --query-gpu=memory.total --format=csv,noheader,nounits 2>/dev/null | sort -nr | head -n1 || true)"
        if [[ "$mib" =~ ^[0-9]+$ ]]; then
            max_bytes=$(( mib * 1024 * 1024 ))
        fi
    fi
    if (( max_bytes > 0 )); then
        awk -v b="$max_bytes" 'BEGIN { printf "%.1f", b / (1024 * 1024 * 1024) }'
    else
        printf '0'
    fi
}

detect_gpu_backend() {
    if [[ -n "$GPU_BACKEND" ]]; then
        printf '%s' "$GPU_BACKEND"
        return
    fi
    if [[ -d /opt/rocm ]] || command -v hipconfig >/dev/null 2>&1; then
        printf 'rocm'
    elif command -v nvcc >/dev/null 2>&1 || command -v nvidia-smi >/dev/null 2>&1; then
        printf 'cuda'
    elif command -v glslc >/dev/null 2>&1 || command -v vulkaninfo >/dev/null 2>&1; then
        printf 'vulkan'
    else
        printf 'unknown'
    fi
}

resolve_llama_root() {
    if [[ -n "$LLAMA_ROOT" ]]; then
        return
    fi
    local candidate
    for candidate in "$LLAMA_DEFAULT_DIR" "$HOME/.unsloth/llama.cpp"; do
        if [[ -d "$candidate" ]]; then
            LLAMA_ROOT="$candidate"
            return
        fi
    done
    LLAMA_ROOT="$LLAMA_DEFAULT_DIR"
}

llama_tree_ready() {
    local root="$1"
    [[ -f "$root/include/llama.h" ]] \
        && [[ -f "$root/tools/mtmd/mtmd.h" ]] \
        && [[ -x "$root/build/bin/llama-server" ]] \
        && [[ -n "$(find "$root/build" -maxdepth 3 \( -name 'libmtmd.*' \) 2>/dev/null | head -n1)" ]]
}

check_rustc_version() {
    local ver major minor
    ver="$(rustc --version 2>/dev/null | awk '{print $2}' || true)"
    major="${ver%%.*}"
    minor="${ver#*.}"
    minor="${minor%%.*}"
    [[ "$major" =~ ^[0-9]+$ && "$minor" =~ ^[0-9]+$ ]] && (( major > 1 || (major == 1 && minor >= 90) ))
}

version_ge_cmake() {
    local ver major minor
    ver="$(cmake --version 2>/dev/null | head -n1 | awk '{print $3}' || true)"
    major="${ver%%.*}"
    minor="${ver#*.}"
    minor="${minor%%.*}"
    [[ "$major" =~ ^[0-9]+$ && "$minor" =~ ^[0-9]+$ ]] && (( major > 3 || (major == 3 && minor >= 24) ))
}

find_existing_model() {
    local sub="$1"
    local file="$2"
    if [[ -s "$MODELS_DIR/$sub/$file" ]]; then
        printf '%s' "$MODELS_DIR/$sub/$file"
    elif [[ -s "$LEGACY_MODELS_DIR/$sub/$file" ]]; then
        printf '%s' "$LEGACY_MODELS_DIR/$sub/$file"
    fi
}

download_verified() {
    local url="$1"
    local dest="$2"
    local expected_sha="$3"
    local label="$4"

    mkdir -p "$(dirname "$dest")"
    local part="${dest}.part"
    info "Downloading ${label}..."
    curl -fL --retry 3 --retry-delay 2 -C - -o "$part" "$url"
    info "Verifying SHA-256 for ${label}..."
    local got_sha
    got_sha="$(sha256sum "$part" | awk '{print $1}')"
    if [[ "$got_sha" != "$expected_sha" ]]; then
        fail "Checksum mismatch for ${label}: expected ${expected_sha}, got ${got_sha}"
        rm -f "$part"
        exit 1
    fi
    mv -f "$part" "$dest"
    ok "${label} verified."
}

ensure_model_file() {
    local sub="$1"
    local file="$2"
    local url="$3"
    local sha="$4"
    local target="$MODELS_DIR/$sub/$file"

    if [[ -s "$target" ]]; then
        ok "Model ready: $target"
        return 0
    fi
    if [[ -s "$LEGACY_MODELS_DIR/$sub/$file" ]]; then
        mkdir -p "$(dirname "$target")"
        ln -sf "$LEGACY_MODELS_DIR/$sub/$file" "$target"
        ok "Linked existing cached model: $target"
        return 0
    fi
    download_verified "$url" "$target" "$sha" "$file"
}

build_vanilla_llama() {
    local backend
    backend="$(detect_gpu_backend)"
    if [[ "$backend" == "unknown" ]]; then
        fail "Could not detect ROCm, CUDA, or Vulkan toolchain. Pass --gpu rocm|cuda|vulkan or build llama.cpp manually and pass --llama-root."
        exit 1
    fi

    if [[ ! -d "$LLAMA_ROOT/.git" ]]; then
        info "Cloning vanilla ggml-org/llama.cpp into $LLAMA_ROOT..."
        mkdir -p "$(dirname "$LLAMA_ROOT")"
        git clone --depth 1 https://github.com/ggml-org/llama.cpp.git "$LLAMA_ROOT"
    else
        info "Using existing llama.cpp checkout at $LLAMA_ROOT"
    fi

    local cmake_args=(
        -S "$LLAMA_ROOT"
        -B "$LLAMA_ROOT/build"
        -DCMAKE_BUILD_TYPE=Release
        -DBUILD_SHARED_LIBS=ON
        -DLLAMA_BUILD_SERVER=ON
        -DLLAMA_BUILD_TOOLS=ON
        -DLLAMA_BUILD_TESTS=OFF
        -DLLAMA_BUILD_EXAMPLES=OFF
    )
    case "$backend" in
        rocm)
            local hip_cc=""
            if [[ -x /opt/rocm/llvm/bin/clang++ ]]; then
                hip_cc="/opt/rocm/llvm/bin/clang++"
            elif command -v hipcc >/dev/null 2>&1; then
                hip_cc="$(command -v hipcc)"
            fi
            cmake_args+=(-DGGML_HIP=ON)
            [[ -n "$hip_cc" ]] && cmake_args+=(-DCMAKE_CXX_COMPILER="$hip_cc")
            ;;
        cuda)
            cmake_args+=(-DGGML_CUDA=ON)
            ;;
        vulkan)
            cmake_args+=(-DGGML_VULKAN=ON)
            ;;
        *)
            fail "Unsupported --gpu backend '$backend' (expected: rocm, cuda, or vulkan)."
            exit 1
            ;;
    esac

    info "Configuring and building llama.cpp ($backend)..."
    cmake "${cmake_args[@]}"
    cmake --build "$LLAMA_ROOT/build" --parallel --target llama-server llama-quantize mtmd llama-common llama ggml ggml-base
    ok "Built vanilla llama.cpp at $LLAMA_ROOT"
}

echo "Freedom Dive — Local Full-Duplex Wayland Copilot Installer"
echo "----------------------------------------------------------"

if [[ "$(uname -s)" != "Linux" ]]; then
    fail "Freedom Dive targets Linux (Wayland + Hyprland + PipeWire)."
    exit 1
fi

MISSING_DEPS=0

# Environment & GPU check
VRAM_GIB="$(detect_vram_gib)"
if [[ "$VRAM_GIB" == "0" ]]; then
    warn "Could not read GPU VRAM automatically. Freedom Dive requires a 24 GB+ VRAM GPU (~18.2 GiB models + live desktop)."
elif awk -v v="$VRAM_GIB" 'BEGIN { exit !(v >= 22.0) }'; then
    ok "GPU VRAM detected: ${VRAM_GIB} GiB (meets 24 GB class requirement)"
    if [[ "$USE_Q4" -eq 0 ]] && awk -v v="$VRAM_GIB" 'BEGIN { exit !(v >= 31.0) }'; then
        info "Tip: you have ${VRAM_GIB} GiB VRAM — pass --q4 to use stock Q4_K_M directly without requantizing."
    fi
else
    warn "GPU VRAM detected: ${VRAM_GIB} GiB — below the 24 GB recommendation (~18.2 GiB models + desktop)."
fi

if [[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]]; then
    ok "Hyprland session detected"
else
    warn "No active Hyprland session in this shell (HYPRLAND_INSTANCE_SIGNATURE unset). Build works fine; run Freedom Dive inside Hyprland."
fi

# Required build + runtime tools
for cmd in cargo rustc cmake make g++ pkg-config curl sha256sum git; do
    if command -v "$cmd" >/dev/null 2>&1; then
        ok "Found $cmd ($(command -v "$cmd"))"
    else
        fail "Missing required tool: $cmd"
        MISSING_DEPS=1
    fi
done

if command -v rustc >/dev/null 2>&1 && ! check_rustc_version; then
    fail "Rust 1.90+ required (found: $(rustc --version))"
    MISSING_DEPS=1
fi
if command -v cmake >/dev/null 2>&1 && ! version_ge_cmake; then
    fail "CMake 3.24+ required (found: $(cmake --version | head -n1))"
    MISSING_DEPS=1
fi

for pc in libturbojpeg gio-2.0; do
    if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists "$pc"; then
        ok "Found pkg-config library: $pc"
    else
        fail "Missing pkg-config development package: $pc"
        MISSING_DEPS=1
    fi
done

if command -v pw-record >/dev/null 2>&1; then
    ok "Found pw-record (PipeWire voice input ready)"
else
    warn "pw-record not found (required for live microphone input; CLI text still works)"
fi

if command -v qs >/dev/null 2>&1; then
    ok "Found Quickshell (qs) — floating overlay pill ready (built-in vector icons work even without Material Symbols Rounded)"
else
    warn "Quickshell (qs) not found — CLI mode works without it; install Quickshell for the floating pill UI"
fi

# llama.cpp check
resolve_llama_root
LLAMA_READY=0
if llama_tree_ready "$LLAMA_ROOT"; then
    ok "Found llama.cpp with libmtmd + llama-server: $LLAMA_ROOT"
    LLAMA_READY=1
    if [[ "$USE_Q4" -eq 0 && "$SKIP_MODELS" -eq 0 ]] \
        && [[ -z "$(find_existing_model qwen3-omni "$OMNI_IQ3M_FILE" || true)" ]] \
        && [[ ! -x "$LLAMA_ROOT/build/bin/llama-quantize" ]] \
        && ! command -v llama-quantize >/dev/null 2>&1; then
        warn "llama-quantize not found in $LLAMA_ROOT/build/bin or PATH (needed to build IQ3_M for 24 GB GPUs; pass --q4 on 32 GB+ GPUs)"
    fi
else
    warn "llama.cpp with libmtmd not found at $LLAMA_ROOT (detected GPU backend: $(detect_gpu_backend))"
fi

# Model status
VAD_PATH="$MODELS_DIR/vad/$VAD_FILE"
VAD_CACHE="$HOME/.cache/freedom-dive/models/vad/$VAD_FILE"
VAD_READY=0
if [[ -f "$VAD_PATH" ]] && echo "$VAD_SHA  $VAD_PATH" | sha256sum --check --status; then
    VAD_READY=1
    ok "Silero VAD verified: $VAD_PATH"
elif [[ ! -e "$VAD_PATH" && -f "$VAD_CACHE" ]] && echo "$VAD_SHA  $VAD_CACHE" | sha256sum --check --status; then
    ok "Silero VAD verified in the runtime cache: $VAD_CACHE"
else
    info "Silero VAD missing or invalid: $VAD_PATH"
fi
OMNI_TARGET_FILE="$OMNI_IQ3M_FILE"
[[ "$USE_Q4" -eq 1 ]] && OMNI_TARGET_FILE="$OMNI_Q4_FILE"

EXISTING_OMNI="$(find_existing_model qwen3-omni "$OMNI_TARGET_FILE" || true)"
if [[ -z "$EXISTING_OMNI" && "$USE_Q4" -eq 0 ]]; then
    EXISTING_OMNI="$(find_existing_model qwen3-omni "$OMNI_Q4_FILE" || true)"
fi
EXISTING_OMNI_MMPROJ="$(find_existing_model qwen3-omni "$OMNI_MMPROJ_FILE" || true)"
EXISTING_OWL="$(find_existing_model gui-owl-2b "$OWL_MODEL_FILE" || true)"
EXISTING_OWL_MMPROJ="$(find_existing_model gui-owl-2b "$OWL_MMPROJ_FILE" || true)"

for pair in \
    "Omni model:${EXISTING_OMNI:-missing ($OMNI_TARGET_FILE)}" \
    "Omni projector:${EXISTING_OMNI_MMPROJ:-missing ($OMNI_MMPROJ_FILE)}" \
    "GUI-Owl 2B model:${EXISTING_OWL:-missing ($OWL_MODEL_FILE)}" \
    "GUI-Owl 2B projector:${EXISTING_OWL_MMPROJ:-missing ($OWL_MMPROJ_FILE)}"; do
    name="${pair%%:*}"
    val="${pair#*:}"
    if [[ "$val" == missing* ]]; then
        info "$name: $val"
    else
        ok "$name: $val"
    fi
done

if [[ "$MISSING_DEPS" -ne 0 ]]; then
    print_pkg_hint
    exit 1
fi

if [[ "$CHECK_ONLY" -eq 1 ]]; then
    echo
    if [[ "$LLAMA_READY" -eq 1 ]]; then
        ok "Preflight check passed. Run ./scripts/install.sh to build and install."
    else
        info "Preflight check passed for system deps. Run ./scripts/install.sh --build-llama (or set LLAMA_ROOT=/path/to/llama.cpp)."
    fi
    exit 0
fi

# Build vanilla llama.cpp if needed
if [[ "$LLAMA_READY" -eq 0 ]]; then
    if [[ "$BUILD_LLAMA" -eq 1 ]] || confirm "Clone and build vanilla ggml-org/llama.cpp into $LLAMA_ROOT?"; then
        build_vanilla_llama
        llama_tree_ready "$LLAMA_ROOT" || { fail "llama.cpp build finished but expected libraries/llama-server were not found under $LLAMA_ROOT/build"; exit 1; }
    else
        fail "llama.cpp is required. Pass --build-llama or --llama-root /path/to/llama.cpp."
        exit 1
    fi
fi

# Provision models unless --skip-models
if [[ "$SKIP_MODELS" -eq 0 ]]; then
    if [[ "$VAD_READY" -eq 0 ]]; then
        download_verified "$VAD_URL" "$VAD_PATH" "$VAD_SHA" "$VAD_FILE"
    fi
    ensure_model_file gui-owl-2b "$OWL_MODEL_FILE" "$OWL_MODEL_URL" "$OWL_MODEL_SHA"
    ensure_model_file gui-owl-2b "$OWL_MMPROJ_FILE" "$OWL_MMPROJ_URL" "$OWL_MMPROJ_SHA"
    ensure_model_file qwen3-omni "$OMNI_MMPROJ_FILE" "$OMNI_MMPROJ_URL" "$OMNI_MMPROJ_SHA"

    if [[ "$USE_Q4" -eq 1 ]]; then
        ensure_model_file qwen3-omni "$OMNI_Q4_FILE" "$OMNI_Q4_URL" "$OMNI_Q4_SHA"
        if [[ -s "$MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE" ]]; then
            warn "Local $OMNI_IQ3M_FILE also exists and takes precedence by default. Remove it or set FREEDOM_DIVE_OMNI_MODEL=$MODELS_DIR/qwen3-omni/$OMNI_Q4_FILE to force Q4_K_M."
        fi
    elif [[ -s "$MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE" ]]; then
        ok "Model ready: $MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE"
    elif [[ -s "$LEGACY_MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE" ]]; then
        mkdir -p "$MODELS_DIR/qwen3-omni"
        ln -sf "$LEGACY_MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE" "$MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE"
        ok "Linked existing cached model: $MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE"
    elif [[ -s "$MODELS_DIR/qwen3-omni/$OMNI_Q4_FILE" ]]; then
        ok "Model ready (Q4_K_M): $MODELS_DIR/qwen3-omni/$OMNI_Q4_FILE"
    else
        QUANT_BIN="$LLAMA_ROOT/build/bin/llama-quantize"
        if [[ ! -x "$QUANT_BIN" ]]; then
            QUANT_BIN="$(command -v llama-quantize || true)"
        fi
        if [[ -z "$QUANT_BIN" || ! -x "$QUANT_BIN" ]]; then
            fail "llama-quantize not found (needed to build IQ3_M for 24 GB GPUs). Build llama-quantize in $LLAMA_ROOT or pass --q4 on 32 GB+ GPUs."
            exit 1
        fi
        info "Building 24 GB-friendly IQ3_M quant from stock IQ4_XS + imatrix (~32 GB temporary disk space)..."
        REQUANT_DIR="$CACHE_DIR/requant"
        mkdir -p "$REQUANT_DIR" "$MODELS_DIR/qwen3-omni"
        IQ4XS_PATH="$REQUANT_DIR/$OMNI_IQ4XS_FILE"
        IMATRIX_PATH="$REQUANT_DIR/$OMNI_IMATRIX_FILE"
        if [[ -s "$LEGACY_MODELS_DIR/qwen3-omni/$OMNI_IQ4XS_FILE" ]]; then
            IQ4XS_PATH="$LEGACY_MODELS_DIR/qwen3-omni/$OMNI_IQ4XS_FILE"
        else
            download_verified "$OMNI_IQ4XS_URL" "$IQ4XS_PATH" "$OMNI_IQ4XS_SHA" "$OMNI_IQ4XS_FILE"
        fi
        if [[ -s "$LEGACY_MODELS_DIR/qwen3-omni/$OMNI_IMATRIX_FILE" ]]; then
            IMATRIX_PATH="$LEGACY_MODELS_DIR/qwen3-omni/$OMNI_IMATRIX_FILE"
        else
            download_verified "$OMNI_IMATRIX_URL" "$IMATRIX_PATH" "$OMNI_IMATRIX_SHA" "$OMNI_IMATRIX_FILE"
        fi
        OUT_IQ3M="$MODELS_DIR/qwen3-omni/$OMNI_IQ3M_FILE"
        info "Running llama-quantize (IQ4_XS -> IQ3_M with imatrix)..."
        if ! "$QUANT_BIN" --allow-requantize --imatrix "$IMATRIX_PATH" "$IQ4XS_PATH" "${OUT_IQ3M}.part" IQ3_M; then
            rm -f "${OUT_IQ3M}.part"
            fail "llama-quantize failed"
            exit 1
        fi
        [[ -s "${OUT_IQ3M}.part" ]] || { rm -f "${OUT_IQ3M}.part"; fail "llama-quantize produced empty output"; exit 1; }
        mv -f "${OUT_IQ3M}.part" "$OUT_IQ3M"
        if [[ "$IQ4XS_PATH" == "$REQUANT_DIR/"* ]]; then
            rm -f "$IQ4XS_PATH"
        fi
        ok "Created $OUT_IQ3M"
    fi
else
    info "Skipping model downloads (--skip-models)."
fi

info "Building and installing Freedom Dive into $PREFIX..."
make -C "$REPO_ROOT" LLAMA_ROOT="$LLAMA_ROOT" PREFIX="$PREFIX" install

if [[ "$SKIP_MODELS" -eq 0 ]]; then
    info "Running CPU-only engine self-test..."
    "$PREFIX/bin/freedom-dive-omni" --self-test
fi

echo
ok "Freedom Dive installed to $PREFIX/bin/freedom-dive"
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) warn "$PREFIX/bin is not on your PATH. Add: export PATH=\"$PREFIX/bin:\$PATH\"" ;;
esac
echo
echo "Next steps:"
echo "  1. Try Preview first (zero desktop input):  freedom-dive --panel --mic"
echo "  2. Go live in Drive mode:                   freedom-dive --panel --drive --mic"
echo "     (or launch 'Freedom Dive' from your Hyprland app launcher)"
