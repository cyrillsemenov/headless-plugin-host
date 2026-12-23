# Headless Plugin Host (`hph`)

> [!IMPORTANT]
> **Your plugins suck - and you probably do not know it yet.**

Maybe your filter or compressor sounds fine on a `-12 dBFS` test loop in your DAW, right up until:
- Moving a knob triggers a hidden `malloc` or `std::vector` reallocation on the real-time audio thread.
- A reverb tail decays into IEEE-754 subnormals (`1e-40`) and spikes your user's CPU load by **40x**.
- Someone feeds it a hot `+24 dBFS` transient before a limiter and your DSP silently auto-mutes, latches onto a constant DC rail, or blows up into `NaN`/`Inf`.
- Your saturator aliases harsh enharmonic spurs across the passband, or your lookahead limiter lies to the host about its PDC latency by 12 samples.

**`headless-plugin-host` (`hph`)** is a zero-DAW command-line tool, regression test runner, datasheet generator, and MCP server for **CLAP (`.clap`)**, **VST3 (`.vst3`)**, **Audio Unit v2 (`.component`)**, and **LV2 (`.lv2`)** plugins.

---

## How `hph` Compares

### Format Validators (`clap-validator`, `pluginval`, `auval`)
`clap-validator`, `pluginval`, and `auval` are solid tools for checking format-specific ABI and host-contract compliance, and you should still run them if you want deep format-native certification. Each only covers its own format and focuses on host/ABI behavior rather than DSP measurement:

| Tool | CLAP | VST3 | AUv2 | LV2 |
| :--- | :---: | :---: | :---: | :---: |
| `clap-validator` | Yes | - | - | - |
| `pluginval` | - | Yes | Yes (macOS) | - |
| `auval` | - | - | Yes (macOS) | - |
| **`hph`** | **Yes** | **Yes** | **Yes (macOS)** | **Yes** |

### DSP Analyzers (`DDMF PluginDoctor`)
The closest real comparison for what `hph` measures is **PluginDoctor**. Both analyze linear frequency/phase response, harmonic distortion, dynamics curves, attack/release ballistics, and impulse responses. They are just built for different workflows:

| | **PluginDoctor** | **`hph`** |
| :--- | :--- | :--- |
| **Workflow** | Interactive desktop GUI (tweak knobs live and watch plots move) | Headless CLI, CI pipelines, and MCP server for AI agents |
| **License / Cost** | Commercial, closed-source | Open-source (MIT), free |
| **Plugin Formats** | VST2, VST3, AU (macOS/Windows) | CLAP, VST3, LV2, AUv2 (macOS) |
| **Plugin Chains** | Yes (load and measure multiple plugins in series) | Not yet (single plugin, or A/B `compare` between two plugins) |
| **Real-Time Listening / Live UI** | Yes | Offline rendering to WAV + offscreen GUI screenshot capture |
| **Validation & Fuzzing** | - | 9-point ABI/lifecycle suite, RT heap-alloc hook, denormal CPU ratio, seeded chaos fuzzing |
| **Automation & Reports** | Manual / interactive | `--json` output, `.toml` regression suites, parameter grid sweeps, printable HTML/SVG datasheets |

If you want to sit in front of a plugin, chain two EQs together, and turn knobs while watching a live spectrum, PluginDoctor is still the better interactive bench tool. If you want scriptable measurements in CI, CLAP/LV2 support, RT-allocation/fuzz testing, or an MCP backend your coding agent can call after every build, that is what `hph` is built for.

---

## Installation

### 1. Prebuilt Binaries (macOS, Linux, Windows)
Download the latest archive for your platform from [**GitHub Releases**](../../releases):
- **macOS (Universal Apple Silicon + Intel):** `hph-universal-apple-darwin.tar.gz`
- **Linux (`x86_64`):** `hph-x86_64-unknown-linux-gnu.tar.gz`
- **Windows (`x86_64`):** `hph-x86_64-pc-windows-msvc.zip`

```bash
# Example (macOS / Linux):
curl -fsSL https://github.com/cyrillsemenov/headless-plugin-host/releases/latest/download/hph-universal-apple-darwin.tar.gz | tar -xz
sudo mv hph /usr/local/bin/
```

### 2. Build from Source (Rust / Cargo)
Requires Rust 1.80+ (`rustup`):
```bash
git clone --recurse-submodules https://github.com/cyrillsemenov/headless-plugin-host.git
cd headless-plugin-host
cargo install --path crates/hph-cli
```
LV2 support is built in by default via statically compiled vendored `lilv`/`sratom`/`sord`/`serd`/`zix` submodules, so no system `lilv` installation is required.

---

## How to Use

Every subcommand accepts `.clap`, `.vst3`, `.component` (macOS AUv2), or `.lv2` bundles and supports `--json` for machine-readable output.

### 1. Discover Installed Plugins (`hph list` / `hph scan`)
```bash
# Fast, crash-safe scan of standard OS plugin directories (CLAP, VST3, AUv2, LV2):
hph list

# Filter by format, scan a custom folder, or load bundles to list individual plugin IDs:
hph scan --format lv2 --path ./build --probe
```

### 2. Inspect Topology & Parameters (`hph inspect`)
```bash
hph inspect path/to/MyPlugin.clap
# Include non-automatable VST3/JUCE MIDI CC proxy parameters:
hph inspect path/to/MyPlugin.vst3 --include-midi-cc
# Select a specific plugin in a multi-plugin LV2 bundle:
hph inspect path/to/MyPlugin.lv2 --id http://example.org/myplugin
```
Lists descriptors, audio/note ports, active parameter IDs/names/ranges/defaults (skipping dead `MIDI CC` proxy slots by default), PDC latency, tail length, and supported extensions.

### 3. Validate Host Contracts & RT Safety (`hph validate`)
```bash
hph validate path/to/MyPlugin.vst3 --sample-rate 48000
```
Runs 9 checks: descriptor/port validity, activation & sample-rate lifecycle, buffer-size invariance (`1`, `63`, `256`, `1024`), parameter bounds & text formatting, state round-trip determinism, subnormal (`~-800 dBFS`) & `+24 dBFS` overload/DC-latch recovery, zero real-time audio-thread heap allocations (`malloc`/`free`/`realloc` hook), bypass/zipper-noise behavior, and extension probing.

### 4. Measure DSP (`hph analyze` & `hph sweep`)
```bash
# Run all DSP analyzers at once:
hph analyze path/to/MyPlugin.clap all -p 101=2500.0 -p Drive=0.5

# Or run a specific mode:
# all | spectrum | bode | thdn | thd_sweep | freq_sweep | slew_sweep |
# imd | multitone | rt60 | delay | dynamics | pda | pot_taper | hysteresis | stereo
hph analyze path/to/MyPlugin.clap bode --amp-dbfs -40   # Small-signal linear Bode
hph analyze path/to/MyPlugin.clap bode --amp-dbfs -6    # Steady-state compressed tilt
hph analyze path/to/MyPlugin.clap thd_sweep --step-db 3.0
hph analyze path/to/MyPlugin.clap dynamics --step-db 2.0 --tail-sec 1.65
hph analyze path/to/MyPlugin.clap pda

# Sweep a parameter grid in-process (keeps the plugin warm across points):
hph sweep analyze path/to/MyPlugin.clap bode --sweep "Cutoff=200:8000:5"
```

### 5. Perceptual A/B Comparison (`hph compare`)
```bash
# Compare two plugins across formats with sub-sample GCC-PHAT alignment & gain-matching:
hph compare path/to/MyPlugin.clap "/Library/Audio/Plug-Ins/VST3/OtherPlugin.vst3" \
  -p "Input=0.5" -q "Input=0.5" --amp-dbfs -6 --step-db 2.0
```
Reports Log-Envelope RMSE, Log-Spectral Distance (LSD), Static-Curve RMSE, Crest-Factor delta, and harmonic deltas (H2/H3).

### 6. Printable Engineering Datasheet (`hph datasheet`)
```bash
# Single-plugin datasheet:
hph datasheet path/to/MyPlugin.clap -o datasheet.html

# Sweep a parameter across 5 steps and overlay a reference plugin:
hph datasheet path/to/MyPlugin.clap -o datasheet.html --sweep-param 101 \
  --reference path/to/Reference.vst3 --ref-id <REF_ID> --ref-param "Input=0.5"
```
Writes a self-contained HTML file (ready for Print to PDF) with inline SVG plots for Bode response, dynamics transfer curve, harmonics/IMD, 9-band RT60, CPU load, validation results, optional A/B comparison table, and an offscreen GUI screenshot.

### 7. Declarative TOML Regression Suites (`hph suite`)
You rarely need to edit `suite.toml` by hand. `hph suite` updates manifests in-place while preserving comments, resolves parameter names to IDs, and captures live baseline thresholds with `--capture`:

```bash
# 1. Scaffold a new suite.toml and capture live baseline thresholds:
hph suite init path/to/MyPlugin.clap -o suite.toml --capture --datasheet docs/datasheet.html

# 2. Add a test step by parameter name:
hph suite add -f suite.toml --name "Driven Midrange" -p "Cutoff=3500" -p "Drive=0.75" --signal sine --freq 1000 --amp 0.7 --capture

# 3. Tweak a parameter or assertion threshold in-place:
hph suite set -f suite.toml --step "Driven Midrange" param.Cutoff=4200 max_thd_percent=18.0

# 4. Inspect or remove steps:
hph suite show suite.toml
hph suite remove -f suite.toml --name "Driven Midrange"

# 5. Run the suite (exits non-zero on assertion or RT-alloc failure):
hph suite run suite.toml

# 6. Re-record baselines after an intentional DSP change:
hph suite run suite.toml --update-baselines
```

### 8. Fuzzing, Benchmarking, Rendering & GUI Screenshots
```bash
# Seeded chaos fuzzing (prime block sizes, zipper storms, +24 dBFS rails, corrupted state):
hph fuzz path/to/MyPlugin.clap --iterations 500 --corrupt-state

# Multi-rate & multi-block CPU + denormal benchmark:
hph bench path/to/MyPlugin.clap --blocks 200 --gui

# Render a test signal or input WAV through the plugin (with 4x True-Peak & LUFS metering):
hph render path/to/MyPlugin.clap --signal sine --freq 1000 --amp 0.5 -o out.wav

# Capture an offscreen GUI screenshot to PNG:
hph screenshot path/to/MyPlugin.clap -o gui.png --warmup-ms 250
```

---

## MCP Server

`hph` ships with a stdio MCP server (`hph mcp`) that works with any MCP-compatible client (Claude Code, Cursor, Windsurf, Zed, Gemini / Antigravity, etc.).

Every tool call runs in an isolated child process, so if a C/C++ plugin segfaults (`SIGSEGV` / `SIGABRT`), the server stays alive and returns the crash output to the client.

### Client Configuration
Add `hph` to your MCP config (e.g. `.mcp.json`, `claude_desktop_config.json`, or `.cursor/mcp.json`):

```json
{
  "mcpServers": {
    "headless-plugin-host": {
      "command": "hph",
      "args": ["mcp"]
    }
  }
}
```

### Exposed MCP Capabilities
- **13 Tools:** `hph_usage_guide`, `hph_list`, `hph_inspect`, `hph_validate`, `hph_analyze`, `hph_compare`, `hph_sweep`, `hph_fuzz`, `hph_bench`, `hph_render`, `hph_screenshot`, `hph_datasheet`, `hph_suite`
- **Resources:** `hph://docs/guide` and `hph://docs/toml-suite-schema`
- **Prompts:** `audit-plugin` and `debug-dsp`

---

## Continuous Integration (GitHub Actions)

`headless-plugin-host` can be used directly as a composite GitHub Action on `macos-latest`, `windows-latest`, and `ubuntu-latest` (automatically configuring `xvfb-run` on Linux for headless GUI screenshots and posting full Markdown reports to the GitHub Job Summary):

```yaml
- name: Validate, Fuzz, Analyze & Screenshot Plugin
  uses: cyrillsemenov/headless-plugin-host@v0.2.0
  with:
    plugin: build/MyPlugin_artefacts/Release/CLAP/MyPlugin.clap
    validate: "true"
    fuzz-iterations: "300"
    corrupt-state: "true"
    analyze-mode: "all"
    screenshot: "true"
    screenshot-output: hph-artifacts/plugin-gui.png
    suite-file: tests/suite.toml
```

---

## Workspace Architecture & Contributing

The repository is organized as a modular Rust workspace:
- `crates/hph-core` - Format-agnostic traits (`PluginBundle`, `PluginInstance`, `PluginGui`, `PluginContractChecks`)
- `crates/hph-clap-sys` & `crates/hph-clap` - Pure-Rust CLAP C ABI bindings & host implementation
- `crates/hph-vst3-sys` & `crates/hph-vst3` - Pure-Rust Steinberg VST3 COM ABI bindings & host implementation
- `crates/hph-au-sys` & `crates/hph-au` - macOS AudioToolbox / Audio Unit v2 host implementation
- `crates/hph-lv2-sys` & `crates/hph-lv2` - Statically linked vendored `lilv` C stack & LV2 host implementation
- `crates/hph-lv2-test-plugin` - Live LV2 fixture plugin used by the integration tests
- `crates/hph-rt-check` - Global allocator wrapper detecting real-time audio thread heap allocations
- `crates/hph-dsp` - Signal generators, FFT, Farina Bode, THD/IMD/multitone, pedal metrics, RT60, GCC-PHAT delay, dynamics/PDA, perceptual A/B compare, and True-Peak/LUFS metering
- `crates/hph-gui` - Offscreen native window hosting & RGBA PNG capture (Cocoa / Win32 / X11)
- `crates/hph-validate` - 9-point validation suite, multi-block benchmarks, and seeded chaos fuzzer
- `crates/hph-datasheet` - Printable HTML + inline vector SVG engineering datasheet generator
- `crates/hph-manifest` - Zero-`serde` `toml_edit` suite manifest scaffolder, in-place editor & live auto-baseliner
- `crates/hph-mcp` - JSON-RPC 2.0 Model Context Protocol stdio server
- `crates/hph-cli` - Unified `hph` command-line interface
- `crates/hph-mock-plugin` - Self-contained reference CLAP plugin used by integration tests

### Running Tests
```bash
cargo test --workspace
```

Contributions, bug reports, and new DSP measurement modules are welcome. Please ensure `cargo test --workspace` passes before opening a pull request.

---

## License

Licensed under the [MIT License](./LICENSE).

---

## PS

If your plugins still suck, try to think out of the box. Stay creative.
