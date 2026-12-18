<div align="center">

<img src="assets/banner.png" alt="Freedom Dive — Local Full-Duplex Wayland Copilot" width="100%">

<br><br>

[![License: MIT](https://img.shields.io/badge/License-MIT-68e4ca?style=flat-square)](LICENSE)
[![Platform: Linux · Hyprland](https://img.shields.io/badge/Linux-Wayland%20%C2%B7%20Hyprland-89b4fa?style=flat-square)](#requirements)
[![Stack: Rust + C++17](https://img.shields.io/badge/Stack-Rust%20%2B%20C%2B%2B17-f5a97f?style=flat-square)](#how-it-works)
[![100% Local](https://img.shields.io/badge/Inference-100%25%20Local%20%C2%B7%20Zero%20Cloud-a6e3a1?style=flat-square)](#requirements)
[![VRAM: 24 GB+](https://img.shields.io/badge/GPU-24%20GB%2B%20VRAM-c6a0f6?style=flat-square)](#requirements)

**A 100% local, native audio-and-screen desktop copilot for Linux & Hyprland.**<br>
No cloud APIs. No separate Whisper/STT stage. No Python runtime. No WebSocket bridge.

[Quick start](#quick-start) · [Paste to your AI agent](#paste-this-to-your-ai-agent) · [Requirements](#requirements) · [Controls](#controls) · [Safety](#safety) · [Benchmarks](#measured-on-a-radeon-rx-7900-xtx) · [Replay](#replay)

<sub><i>Four Dimensions at 222.22 BPM — a nod to xi's FREEDOM DiVE, built to stream your desktop at full speed.</i></sub>

</div>

---

> “Pause the video up top. Scroll down in the browser on the left.”

Freedom Dive streams your live Wayland displays and PipeWire microphone straight into a local multimodal omni model (`Qwen3-Omni-30B-A3B-Instruct`) paired with a fast local GUI grounder (`GUI-Owl 1.5 2B`). It watches the desktop change in real time, picks windows, finds small unlabeled controls, clicks, drags, scrolls, types, or replies silently in a floating overlay pill — and you can interrupt it mid-action.

Start in **Preview** first to watch what the models plan without touching your pointer or keyboard. Switch to **Drive** when you want live Wayland input.

## Requirements

Read these up front so there are zero surprises:

| Requirement | Details |
| --- | --- |
| **GPU VRAM** | **24 GB+ VRAM** (AMD ROCm, NVIDIA CUDA, or Vulkan). Both loaded models + projectors + KV cache use **~18.2 GiB** above your idle desktop (~21–22 GiB whole-card peak). On **32 GB+ GPUs**, pass `--q4` to the installer to use stock `Q4_K_M` directly with no requantization step. |
| **OS & Compositor** | **Linux + Wayland + Hyprland** (`wlr-screencopy`, `virtual-pointer`, `virtual-keyboard`, Hyprland IPC). Works on Arch, Omarchy, Fedora, Debian/Ubuntu, etc. *(Sway/Niri are not wired yet, though the Rust backend trait keeps the compositor seam isolated.)* |
| **Displays** | **1 or 2 unrotated monitors** — single display (`primary`), stacked (`upper` / `lower`), or side-by-side (`left` / `right`), including HiDPI and fractional scaling (`0.5×`–`4×`). |
| **Audio** | **PipeWire** (`pw-record`) for live voice input. Text-only CLI works without a mic. |
| **Inference Runtime** | **Vanilla [`ggml-org/llama.cpp`](https://github.com/ggml-org/llama.cpp)** built with `libmtmd` + `llama-server` (ROCm, CUDA, or Vulkan). No Unsloth required — the installer can clone and build vanilla `llama.cpp` for you automatically. |
| **Floating Pill UI** | Optional **Quickshell** (`qs`) + Qt 6. Uses `Material Symbols Rounded` if installed and falls back cleanly to built-in crisp vector icons when it is not. |
| **Build Toolchain** | Rust `>= 1.90`, Cargo, CMake `>= 3.24`, C++17 compiler, `pkg-config`, `libturbojpeg`, `gio-2.0` (GLib), `curl`, `git`. |

> **Why vanilla `llama.cpp` (`libmtmd`) instead of Ollama, LM Studio, or vLLM?**
>
> Freedom Dive's C++ engine (`freedom-dive-omni`) links directly against `libllama` and `libmtmd` to keep one persistent rolling audio+video KV cache, fork dual KV sequences (`llama_memory_seq_cp`), evict stale frames/audio in place, and score grammar-constrained action margins per chunk. Plain OpenAI-compatible HTTP servers do not expose those KV primitives. *(The `GUI-Owl 2B` grounder runs over standard local HTTP via `llama-server` over a private Unix socket.)*

## Quick start

### Option A — One-command installer

Clone the repository and run the preflight check. It checks GPU memory, desktop services and build dependencies. The installer can build vanilla `llama.cpp` for ROCm, CUDA or Vulkan. It verifies model downloads with SHA-256, installs the binaries and desktop launcher, then runs the CPU self-test.

```sh
git clone https://github.com/kylan11/freedom-dive.git
cd freedom-dive

# 1. Dry-run preflight check (zero writes or downloads)
./scripts/install.sh --check

# 2. Full install (builds vanilla llama.cpp if missing, downloads models, builds & installs)
./scripts/install.sh --build-llama

# 3. Try Preview first (zero desktop input):
freedom-dive --panel --mic

# 4. Go live in Drive mode (or open "Freedom Dive" from your app launcher):
freedom-dive --panel --drive --mic
```

Useful installer flags:
- `./scripts/install.sh --q4` — use stock `Qwen3-Omni-30B-A3B-Instruct-Q4_K_M.gguf` directly (best for **32 GB+ VRAM** GPUs; skips `IQ3_M` requantization).
- `./scripts/install.sh --llama-root /path/to/llama.cpp` — point to an existing `llama.cpp` source + build tree.
- `./scripts/install.sh --gpu rocm|cuda|vulkan` — override automatic GPU backend detection when building `llama.cpp`.
- `./scripts/install.sh --skip-models` — build and install binaries/panel/icons without downloading models.

> **24 GB VRAM model note:** On 24 GB cards, the installer downloads pinned stock `IQ4_XS` + `imatrix` weights from Hugging Face, runs `llama-quantize --allow-requantize --imatrix` to produce `Qwen3-Omni-30B-A3B-Instruct-IQ3_M.gguf` (~13.2 GB) so both models + desktop fit comfortably under 22 GiB peak VRAM, and deletes the temporary `IQ4_XS` file automatically. Expect ~32 GB of temporary free disk space during install (~16 GB final).

### Option B — Paste this to your AI agent

Using Claude Code, Codex, OpenCode, Cursor, or Antigravity? Paste this directly into your agent:

````text
Install and verify Freedom Dive (https://github.com/kylan11/freedom-dive) on this Linux Hyprland machine:
1. Clone https://github.com/kylan11/freedom-dive into ~/freedom-dive (or reuse an existing clone) and run `./scripts/install.sh --check`.
2. Verify this machine has a 24 GB+ VRAM GPU and Hyprland. If any required system packages (Rust >= 1.90, CMake >= 3.24, C++17, pkg-config, libturbojpeg, glib2/gio-2.0, pipewire/pw-record, curl, git, optional quickshell) are missing, install them using the distro package manager shown by `--check` (ask before sudo if needed).
3. Run `./scripts/install.sh --build-llama` (add `--q4` if the GPU has >= 32 GB VRAM, or `--llama-root <dir>` if a llama.cpp checkout with libmtmd already exists).
4. Run `make test lint` in the repo to verify the Rust suite, QML panel/icon tests, and `freedom-dive-omni --self-test`.
5. Make sure `~/.local/bin` is on PATH, then stop and tell me how to launch Preview (`freedom-dive --panel --mic`) and Drive (`freedom-dive --panel --drive --mic`). Do NOT enable Drive input unattended.
````

<details>
<summary>Manual build & uninstall commands</summary>

If you already have `llama.cpp` (default search order: `$LLAMA_ROOT`, `~/.local/share/freedom-dive/llama.cpp`, `~/.unsloth/llama.cpp`) and your models in `~/.local/share/freedom-dive/models/`:

```sh
make build
make test lint
make install
```

Build artifacts stay in `~/.cache/freedom-dive/`. Installation uses `~/.local` by default (`PREFIX=~/.local`). Run `make uninstall` to remove binaries, panel files, desktop entry, and icons (leaving downloaded models untouched).

Expected model layout under `~/.local/share/freedom-dive/models/`:

```text
vad/
    ggml-silero-v5.1.2.bin
qwen3-omni/
    Qwen3-Omni-30B-A3B-Instruct-IQ3_M.gguf   # or Q4_K_M.gguf on 32 GB+ GPUs
    mmproj-Qwen3-Omni-30B-A3B-Instruct-Q8_0.gguf
gui-owl-2b/
    GUI-Owl-1.5-2B-Instruct.Q4_K_M.gguf
    GUI-Owl-1.5-2B-Instruct.mmproj-Q8_0.gguf
```

</details>

## How it works

```text
   Quickshell              Rust                         C++ inference
                                                  ┌─────────────────────┐
                      ┌─────────────────┐  NDJSON │ freedom-dive-omni   │
┌───────────────┐     │                 │◄───────►│ Qwen3-Omni (libmtmd)│
│ Panel or CLI  │◄───►│  freedom-dive   │         └─────────────────────┘
└───────────────┘     │                 │         ┌─────────────────────┐
                      │  State + safety │◄───────►│ llama-server        │
                      └────────┬────────┘  Unix   │ GUI-Owl 1.5 2B      │
                               │           socket └─────────────────────┘
                     Hyprland + PipeWire
```

Silero runs on the CPU and checks for speech every 32 ms. After four consecutive voiced frames, Omni gets the buffered audio, including the start of the utterance. Spoken desktop actions require matching proposals and a pause. For typed commands, the engine uses exactly what you entered as the transcript.

Rust masks the panel before sharing a capture with either model. If you leave out the window name, Freedom Dive searches the focused window on the selected display when there is one. GUI-Owl locates the control and refines the point on wide screens. It then reads the text inside a magenta circle on a separate close-up, without seeing your request. If the label doesn't match, Freedom Dive masks that spot on a copy and tries once more. Scrolling goes directly to the center of the target window.

If a tab and a bookmark have the same name, specify which one you want. Freedom Dive looks above the address bar for browser tabs and below it for bookmarks. If it can't locate the address bar reliably, it skips the click. Asking for a “tab” also lets it search the page below the bookmarks bar if the tab strip has no match. Say “browser tab” to skip that second search.

The daemon starts both inference processes and stops them when it exits. They communicate locally without a listening TCP port. Replies appear silently on screen. No Python runtime, Electron, WebSocket server or cloud keys are required.

## Controls

**The desktop launcher starts Drive with the mic on.** Right-click it for *Freedom Dive (Preview Only)*. Launching from a terminal defaults to Preview with the mic off.

Click the pill to type. This stops pending work and pauses the microphone until you submit, press Escape or leave the field. Use the microphone button to change the mic setting.

Drive performs ordinary actions hands-free. If a supported browser has focus, “Close this tab” or “Chiudi questa scheda” sends Ctrl+W without a prompt. Asking for Ctrl+W directly, closing a window or quitting an app still requires approval. Set `FREEDOM_DIVE_CONFIRM_ALL=1` to review every desktop action. Prompts expire after 60 seconds. While the mic is paused, use **Stop** or `/stop` to cancel.

```sh
freedom-dive --cli --json                # Preview with monotonic timing telemetry
freedom-dive --panel --mic               # Floating pill in safe Preview mode
freedom-dive --panel --drive --mic       # Floating pill with live Wayland input
freedom-dive --cli --mic-source "$NODE"  # Pin a specific PipeWire source node
```

| Input | Effect |
| --- | --- |
| Plain text | Send a request directly to Omni |
| `/mic on`, `/mic off` | Toggle microphone capture and discard buffered audio |
| `/stop` | Cancel pending work, release held buttons/keys, and clear prompts |
| `/approve ID`, `/deny ID` | Answer the active confirmation using its `confirm_id` |
| `/quit` | Shut down cleanly and reap child processes |

The CLI emits NDJSON. Add `--json` to include monotonic timestamps and grounding diagnostics.

### Local logs

Panel and CLI sessions save events and model diagnostics by default. These can contain transcripts, typed text and labels read from the screen. Set `FREEDOM_DIVE_LOG=0` before launching to disable file logging.

The files use mode `0600` under `${XDG_STATE_HOME:-$HOME/.local/state}/freedom-dive/`. Only your account can read them. Each file stops recording at 8 MiB.

| Contents | Current session | Previous session |
| --- | --- | --- |
| Events and grounding results | `session.jsonl` | `session.prev.jsonl` |
| Omni diagnostics | `omni.log` | `omni.prev.log` |

## Safety

Bare typing, shortcuts and scrolling use the window that had focus when the request began. To work in another window, name it explicitly. Drive blocks dangerous shell commands and attempts to launch another copy of itself. Window closes go through Hyprland so applications can still ask you to save changes.

Freedom Dive reserves a fixed 480 by 380 area in logical pixels at the bottom center of the panel display. Both models see that area blacked out even when the pill is small. You can still click through the transparent part yourself. It checks the recipient again before posting input and blocks drags that cross the panel. Text insertion requires an active, nonsensitive field reported through the Wayland input method. If you see "Input sent", check the result in the application before repeating the request.

Move the pointer to the upper-left corner of either display to end Drive. Use **Stop** or `/stop` to interrupt a command. Speech can be misheard and a click can miss its target. Keep Drive attended and avoid sensitive screens.

## Earlier GPU measurements

The following runs predate Silero and the separate visual check. A later replay exposed wrong clicks on similarly placed controls and missed spoken commands. The updated behavior still needs GPU replay.

Both models ran concurrently on a 24 GB RX 7900 XTX (`ROCm`, warm OS page cache, `Qwen3-Omni-30B-A3B-Instruct IQ3_M` + `GUI-Owl 1.5 2B Q4_K_M`) across independent adversarial Preview and replay audits (`1920×1080` stacked above `3440×1440`, plus single-monitor, side-by-side, and `1.5×` HiDPI replay layouts):

| Measurement | Freedom Dive |
| --- | ---: |
| Warm-cache startup to ready (both models loaded) | `2.21–2.44 s` |
| Whole-card VRAM before launch / peak / after exit | `3.31 / 21.85 / 3.20 GiB` |
| Peak VRAM delta over live desktop | `~18.2 GiB` |
| English & Italian hearing checks | `8/8` (`0.81–1.18 s` median `0.97 s` after clip end) |
| Spoken desktop commands (scroll + hotkeys) | `6/6` |
| Genuine human idle stops (no unintended action) | `10/10` |
| Window-swap, drag & scroll race refusals | `16/16` |
| Unfocused bare typing & hotkey refusals | `15/15` |
| Missing-side & title-impostor refusals | `14/14` |
| Screen-change causal ordering & title-only replays | `9/9` ordering · `6/6` title-only |
| Single-monitor & `1.5×` HiDPI tab grounding | `2/2` primary · `2/2` HiDPI |
| Microphone toggle acknowledgement | `0.2–0.3 ms` |
| Clean `/quit` / abrupt parent death (`0` orphans) | `0.23 s` / `0.12 s` |

Preview mode lets you verify what both models plan on your own displays and microphone before ever enabling Drive. Note that pixel-only grounding can still miss unlabeled or dense controls on unfamiliar pages; test Drive on non-destructive windows first.

## Replay

The [replay harness](crates/daemon/examples/replay_harness.rs) drives both real local models against a simulated desktop with zero Wayland or microphone side effects:

```sh
export CARGO_TARGET_DIR="$HOME/.cache/freedom-dive/cargo"
cargo build --release --workspace --examples
"$CARGO_TARGET_DIR/release/examples/replay_harness"
```

Wait for `live`, keep stdin open, and stream one JSON command per line (`windows`, `frame_jpeg`, `text`, `audio_pcm`, `simulate_focus_fail`, `approve`, `deny`, `stop`, `quit`). Use `--displays` with a JSON display array to test single-monitor, side-by-side, stacked, or HiDPI-scaled layouts:

```jsonl
{"op":"windows","windows":[{"app":"kitty","display":2,"handle":"0xff0102","bounds":[0,1080,3440,1440],"focused":true}]}
{"op":"frame_jpeg","display":"lower","path":"lower.jpg"}
{"op":"text","text":"Which app is focused?"}
{"op":"audio_pcm","path":"speech.s16le","rate":24000}
{"op":"stop"}
```

The engine self-test requires the Silero model and reads the Omni GGUF header. Run `scripts/install.sh` to provision the models. If you manage them yourself, the engine also looks for `ggml-silero-v5.1.2.bin` under `~/.cache/freedom-dive/models/vad/`.

For fast CPU-only CI checks, `make test lint` runs the full Rust test suite (with simulated models), offscreen QML panel + vector icon checks, `freedom-dive-omni --self-test` across all three monitor layouts, `cargo fmt`, `clippy -D warnings`, and `qmllint`.

<details>
<summary>Environment variable overrides</summary>

| Environment variable | Override |
| --- | --- |
| `FREEDOM_DIVE_VAD_MODEL` | Override the path to the required Silero v5.1.2 model |
| `FREEDOM_DIVE_CONFIRM_ALL` | Set to `1` for approval before every Drive action |
| `FREEDOM_DIVE_OMNI_MODEL`, `FREEDOM_DIVE_OMNI_MMPROJ` | Omni model (`IQ3_M` or `Q4_K_M`) and multimodal projector |
| `FREEDOM_DIVE_GROUNDER_MODEL`, `FREEDOM_DIVE_GROUNDER_MMPROJ` | GUI-Owl 1.5 2B model and multimodal projector |
| `FREEDOM_DIVE_LLAMA_SERVER` | `llama-server` executable (otherwise `$LLAMA_ROOT/build/bin`, `PATH`, or legacy fallback) |
| `FREEDOM_DIVE_OMNI_BIN` | `freedom-dive-omni` executable |
| `FREEDOM_DIVE_PANEL_DIR` | Directory containing `shell.qml` |
| `FREEDOM_DIVE_FRAME_GAP_S` | Minimum interval between ordinary display updates (default `0.35 s`) |
| `FREEDOM_DIVE_OMNI_CHUNK_MS` | Target interval between speech decoding attempts (default `350 ms`) |

For Omni and GUI-Owl the daemon also honors equivalent `FREEFALL_` environment variables and checks `~/.cache/freefall-phase2-models/` as a fallback if models are not yet in `~/.local/share/freedom-dive/models/`.

</details>

## License

[MIT](LICENSE).
Includes code from Freefall, copyright 2026 Freefall contributors, under the MIT license.
