<div align="center">

# Freedom Dive

**A local, full-duplex copilot for Linux desktops running Hyprland.**

[Get started](#get-started) / [Controls](#controls) / [Safety](#safety) / [Replay](#replay)

<sub>Four Dimensions at 222.22 BPM. A little nod to xi's <i>FREEDOM DiVE</i>.</sub>

</div>

> “Pause the video up top. Scroll down in the browser on the left.”

Freedom Dive listens while the desktop changes. It can pick a window, find a control, click, drag, scroll, type or answer in the panel. You can interrupt it while it works.

Try **Preview** first. It shows the actions the model would take. **Drive** gives it a real Wayland pointer and keyboard.

## How it works

```text
   Quickshell              Rust                         C++ inference
                                                  ┌─────────────────────┐
                      ┌─────────────────┐  NDJSON │ freedom-dive-omni   │
┌───────────────┐     │                 │◄───────►│ Qwen3-Omni          │
│ Panel or CLI  │◄───►│  freedom-dive   │         └─────────────────────┘
└───────────────┘     │                 │         ┌─────────────────────┐
                      │  State + safety │◄───────►│ llama-server        │
                      └────────┬────────┘  Unix   │ GUI-Owl 2B          │
                               │           socket └─────────────────────┘
                     Hyprland + PipeWire
```

Qwen3-Omni takes audio and pixels directly. You can ask about a changing screen without waiting for a separate speech recognizer or OCR pass. Rust sends the visible window list whenever it changes. A shortcut aimed at the video player can go straight to its window, even while the video is playing.

For visual targets, GUI-Owl looks at the requested display or a crop of the named window. On a wide view it gets a second, closer look. Both models share the same source pixels in the daemon. The daemon compares raw pixels and only encodes a new JPEG when the display changes.

Freefall spans more than 100,000 lines of code and tests across several platforms. Freedom Dive takes just the Hyprland backend, local models, command parser and safety rules. There is no Python runtime, WebSocket bridge, cloud API or network listener. The optional microphone runs through `pw-record`. The two inference programs run as separate children of the daemon.

## Get started

Use a Hyprland session with one or two unrotated displays at scale 1. The combined desktop must fit within 16 megapixels. Outputs above or to the left of the origin work.

You need a GPU build of [llama.cpp](https://github.com/ggml-org/llama.cpp) with multimodal audio and image support. Keep the sources and shared libraries together, since the engine uses internal headers. The default tree is `~/.unsloth/llama.cpp` with the server and libraries under `build/bin`. Pass `LLAMA_ROOT=/path/to/llama.cpp` to make for another build.

| Component | Requirements |
| --- | --- |
| Daemon | Rust 1.90 or newer, Cargo, pkg-config, GIO, libturbojpeg |
| Engine | CMake 3.24 or newer, C++17, llama.cpp with mtmd and llama-common |
| Desktop | Hyprland, wlr-screencopy, virtual pointer and keyboard, PipeWire tools for voice |
| Panel | Quickshell (`qs`), Qt 6, Material Symbols Rounded |
| Checks | Clippy, rustfmt, qml6, qmllint |

Place the following files under `~/.local/share/freedom-dive/models/`. The installer leaves model files alone.

```text
qwen3-omni/
    Qwen3-Omni-30B-A3B-Instruct-IQ3_M.gguf
    mmproj-Qwen3-Omni-30B-A3B-Instruct-Q8_0.gguf
gui-owl-2b/
    GUI-Owl-1.5-2B-Instruct.Q4_K_M.gguf
    GUI-Owl-1.5-2B-Instruct.mmproj-Q8_0.gguf
```

```sh
make build
make test lint
make install
freedom-dive --panel --mic
```

The build goes to `~/.cache/freedom-dive/`. Installation uses `~/.local` by default. Put its `bin` directory on your session's PATH. Run `make uninstall` to remove the binaries, launcher and panel.

**The desktop launcher starts Drive with the mic on.** Right-click it for *Freedom Dive (Preview Only)*. Starting from a terminal defaults to Preview with the mic off.

## Controls

Click the panel to type, use the microphone button to mute and the stop button to interrupt. Approve or deny a close in the panel. The CLI accepts the same requests, one per line.

```sh
freedom-dive --cli --json                # Preview with timing events
freedom-dive --panel --drive --mic       # Live input
freedom-dive --cli --mic-source "$NODE"  # Specific PipeWire source
```

| Input | Effect |
| --- | --- |
| Plain text | Send a request to Omni |
| `/mic on`, `/mic off` | Switch capture and discard buffered audio |
| `/stop` | Cancel pending work, release held input and clear any prompt |
| `/approve ID`, `/deny ID` | Answer the current confirmation using its `confirm_id` |
| `/quit` | End the session and stop child processes |

The CLI emits NDJSON. Add `--json` for monotonic timestamps and media, inference and dispatch events. Treat saved output as private. It can contain words you said, window titles and text you asked the agent to type.

## Safety

A bare keystroke needs exactly one focused, visible window. A display-qualified shortcut can activate a unique target on that display. For “type in the browser”, the click has to land in exactly one visible window and match the named target. The daemon checks live focus again before typing. A page titled “kitty” cannot stand in for the terminal.

The gate checks text and key combinations before input. It blocks commands that directly start another Drive session. A targeted close requires confirmation within 60 seconds. The daemon checks the handle again and asks Hyprland to close the window gracefully. A save dialog can keep it open.

Move the pointer to take over a drag. The upper-left corner of either display ends Drive. **Use the stop button or `/stop` when an interruption matters.** A spoken “stop” can be misheard, and a precise click can still land on the wrong control. Avoid running Drive unattended or around sensitive fields.

## What fits on a Radeon RX 7900 XTX

These are measurements from [Freefall Live at b48a0d4](https://github.com/kylan11/freefall/commit/b48a0d4e284ddf8a8f2c2dda9ca091cc35109cf6), the source of the inference engine. The run used two active displays and a 24 GB card. Freedom Dive's Rust daemon still needs a matching live benchmark.

| Reference run | Observed |
| --- | ---: |
| Cold start | 2.3 s |
| Peak VRAM across the entire card | 20.89 GiB |
| Idle desktop after shutdown | ~2.86 GiB |
| English and Italian replies with a moving desktop | 4 of 4 in 1.30 to 1.92 s |
| Screen-change ordering replay | 9 of 9 |
| Panel termination to all children gone | 0.28 s |

One quiet Italian “stop” in ten trials was heard as “top” and triggered a click on the upper screen. Background speech can prompt a reply. On dense toolbars the locator has confused the address bar with the Home button.

## Replay

The [replay harness](crates/daemon/examples/replay_harness.rs) runs both real models with a simulated desktop. It never connects to Wayland or the microphone. It needs the same model files and GPU as a live session.

```sh
export CARGO_TARGET_DIR="$HOME/.cache/freedom-dive/cargo"
cargo build --release --workspace --examples
"$CARGO_TARGET_DIR/release/examples/replay_harness"
```

Wait for `live`, keep stdin open and send one JSON object per line. The default composite places the upper display at (760, 0) and the lower at (0, 1080). Supply a different layout with `--displays` and the JSON display array from a live event.

```jsonl
{"op":"windows","windows":[{"app":"kitty","display":2,"handle":"0xff0102","bounds":[0,1080,3440,1440],"focused":true}]}
{"op":"frame_jpeg","display":"lower","path":"lower.jpg"}
{"op":"text","text":"Which app is focused?"}
{"op":"audio_pcm","path":"speech.s16le","rate":24000}
{"op":"simulate_focus_fail","enabled":true}
{"op":"stop"}
```

Omit `display` for a composite JPEG. Inline media uses `jpeg_b64` or `pcm_b64`. Send mono PCM16LE at 16 or 24 kHz. Pace audio at the capture rate when measuring interruptions. The harness records simulated input as `drive` and focus checks as `keyboard_target`. Send `{"op":"approve","id":"omni-1"}` or change the operation to `deny`. Copy the actual ID from `request.confirm_id`. End the session with `{"op":"quit"}`.

For CPU-only checks, `make test` exercises the coordinator with fake engines and tests the panel offscreen. The engine self-test reads the Omni GGUF header without loading weights.

<details>
<summary>Path and pacing overrides</summary>

| Environment variable | Override |
| --- | --- |
| `FREEDOM_DIVE_OMNI_MODEL`, `FREEDOM_DIVE_OMNI_MMPROJ` | Omni model and projector |
| `FREEDOM_DIVE_GROUNDER_MODEL`, `FREEDOM_DIVE_GROUNDER_MMPROJ` | GUI-Owl model and projector |
| `FREEDOM_DIVE_LLAMA_SERVER` | Server executable, otherwise the default llama.cpp build or PATH |
| `FREEDOM_DIVE_OMNI_BIN` | Engine executable, otherwise next to the daemon, in the local bin directory or the build cache |
| `FREEDOM_DIVE_PANEL_DIR` | Directory containing shell.qml |
| `FREEDOM_DIVE_FRAME_GAP_S` | Minimum gap between ordinary updates per display, default 0.35 s |
| `FREEDOM_DIVE_OMNI_CHUNK_MS` | Audio chunk duration, default 350 ms |

The daemon also accepts the corresponding `FREEFALL_` model and server variables. If a model file is missing it checks the same relative path under `~/.cache/freefall-phase2-models/`.

</details>

## License

[MIT](LICENSE). Copyright 2026 Francesco Lauritano. Includes code from Freefall, copyright 2026 Freefall contributors, under the MIT license.


