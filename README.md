# PromptPetrol

### The instrument cluster for your AI coding cockpit

PromptPetrol is a fast, local-first Rust terminal dashboard for seeing Claude and Codex usage at a glance. It turns opaque subscription limits and context-window pressure into a readable cockpit: illuminated gauges, headroom meters, context rings, diagnostics, and a little bit of theatre.

<p align="center">
  <img src="docs/dashboard-carbon.png" alt="PromptPetrol Carbon dashboard showing Claude and Codex usage" width="900">
</p>

<p align="center"><em>Carbon theme at 120×40, rendered by PromptPetrol with illustrative sample data.</em></p>

<p align="center">
  <a href="https://github.com/shauntasin/PromptPetrol/actions"><img src="https://img.shields.io/github/actions/workflow/status/shauntasin/PromptPetrol/ci.yml?branch=main&style=flat-square&label=CI" alt="CI status"></a>
  <a href="https://crates.io/crates/promptpetrol"><img src="https://img.shields.io/crates/v/promptpetrol?style=flat-square" alt="Crates.io version"></a>
  <a href="https://crates.io/crates/promptpetrol"><img src="https://img.shields.io/crates/d/promptpetrol?style=flat-square" alt="Crates.io downloads"></a>
</p>

> **Know your runway before the next prompt takes off.**

PromptPetrol is designed for developers who live in the terminal and use AI coding tools all day. It is deliberately local-first: Codex usage comes from local session logs, Claude utilization comes from the official usage endpoint, and the dashboard does not pretend to be a billing ledger.

## Why PromptPetrol?

AI limits are easy to ignore until the moment they matter. PromptPetrol gives you a persistent visual readout while you work:

```text
 ┌────────────────────────────────────────────────────────────────────────────┐
 │ PROMPTPETROL                         CLAUDE        CODEX       CONTEXT      │
 │                                                                            │
 │       ╭───────╮              ╭───────╮             ╭───────╮               │
 │      ╱  42%    ╲            ╱  68%    ╲           ╱  31%    ╲              │
 │     │  5-HOUR   │          │  WEEKLY   │         │  WINDOW   │              │
 │      ╲         ╱            ╲         ╱           ╲         ╱               │
 │       ╰───────╯              ╰───────╯             ╰───────╯               │
 │   RESET 01:42:18          HEADROOM 32%          INPUT ▰▰▰  OUTPUT ▰▰       │
 │                                                                            │
 │   ● LIVE   CODEX SESSIONS: FRESH   CLAUDE: FRESH   REFRESH: 10s             │
 └────────────────────────────────────────────────────────────────────────────┘
```

The result is glanceable enough for a second monitor, informative enough for debugging stale data, and lightweight enough to leave running all day.

## Features

### A cockpit built for real terminal work

- Illuminated arc gauges for Claude five-hour and weekly utilization.
- Live Codex five-hour and weekly rate limits through the Codex CLI, with session logs as a fallback.
- Active Codex context-window usage with input, output, and available-capacity views.
- Responsive layouts from full 120×40 dashboards to compact 120×20 and odometer-style views.
- Ten palettes: Carbon, Murphy, Dracula, Nord, Gruvbox, Tokyo Night, Paper, Arctic, Solarized Light, and Transparent terminal-background mode.
- Animated dial lights and activity accents at 10 Hz without forcing data refreshes.

### Fast, careful ingestion

- Immediate first paint while data collection continues in the background.
- Incremental in-memory caching for unchanged Codex files.
- Append-aware JSONL parsing that waits safely for partial trailing records.
- Replacement and truncation detection with safe rebuilds.
- Symlink-safe session discovery with idle backoff from 10 to 20 seconds.
- Source freshness, attempt duration, and degraded-state diagnostics in the footer.

### Honest boundaries

PromptPetrol shows subscription utilization and context usage. It does not calculate API spend, import billing records, or persist a historical usage database. That keeps the display focused, understandable, and local-first.

## Install

### From crates.io

```bash
cargo install promptpetrol
promptpetrol
```

### From source

```bash
git clone https://github.com/shauntasin/PromptPetrol.git
cd PromptPetrol
cargo run --release
```

PromptPetrol needs a color-capable terminal with Unicode support. True color is recommended. No Nerd Font or image protocol is required. Use at least 120×32 for the full graphical layout.

## Run and control

```bash
promptpetrol
promptpetrol --refresh-interval-seconds 5
promptpetrol --config-file ~/dotfiles/promptpetrol.json
```

| Key | Action |
| --- | --- |
| `q` | Quit |
| `r` | Reload configuration and refresh data |
| `?` | Toggle keyboard help |
| `t` | Cycle theme for the current run |

The render loop is separate from data refresh. The UI can stay lively at 10 Hz while network and filesystem refreshes remain on the configured cadence (10 seconds by default).

## Configuration

The default configuration is `~/.config/promptpetrol/config.json`. PromptPetrol creates missing directories, uses private permissions and requires a regular config file on Unix, and preserves the last valid configuration if a reload fails.

```json
{
  "theme": "carbon",
  "codex_import": {
    "enabled": true
  },
  "claude_import": {
    "enabled": true
  }
}
```

Available themes: `carbon`, `murphy`, `dracula`, `nord`, `gruvbox`, `tokyo-night`, `paper`, `arctic`, `solarized-light`, and `transparent`.

### Claude

PromptPetrol resolves the Claude OAuth token from:

1. `claude_oauth_token` in the selected config file.
2. Claude Code’s private `~/.claude/.credentials.json` file, or `$CLAUDE_CONFIG_DIR/.credentials.json` when set.
3. The macOS Keychain item named `Claude Code-credentials`.

The token is sent as a Bearer credential only to `https://api.anthropic.com/api/oauth/usage`.

### Codex

PromptPetrol recursively reads `.jsonl` files from `~/.codex/sessions` by default. It honors `CODEX_HOME` and gives `codex_import.sessions_dir` precedence. It uses the latest request in the newest usage-bearing session for context-window data, reparsing only files whose length or modification time changed.

Rate limits come live from the installed Codex CLI: PromptPetrol runs `codex app-server` in the background and asks it for the account's current limits, at most every 10 seconds (or when you press `r`). The CLI handles sign-in and contacts OpenAI; PromptPetrol never reads your Codex credentials. Set `codex_import.live_limits` to `false` to use only local logs.

When live data is unavailable, gauges fall back to the newest known snapshot, marked `not live`. A snapshot whose window has already reset is shown as unknown, because Codex may have been used on another device since. Percentages are always the share of the limit **used**.

## Release-minded Rust project

PromptPetrol is built with Rust 1.88+ and uses Ratatui, Crossterm, Serde, Reqwest, Chrono, and Color-Eyre. The project includes unit tests for imports, configuration, layouts, data freshness, and theme rendering.

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
cargo package --locked
```

Visual previews can be regenerated from the actual renderer without accessing provider APIs:

```bash
PROMPTPETROL_PREVIEW_DIR=/tmp/promptpetrol-previews \
  cargo test export_dashboard_previews -- --ignored --nocapture
```

## Troubleshooting

- **No Codex gauges:** verify the sessions directory contains readable `.jsonl` files with `token_count` events.
- **Codex gauges say `not live` or `last reading expired`:** check the footer for the reason. Make sure `codex` is on your `PATH` and signed in (`codex login`), then press `r`.
- **No Claude gauges:** sign in to Claude Code. If you configured `claude_oauth_token` manually, confirm it is current.
- **`CONFIG FAULT`:** validate the selected JSON file, then press `r`.
- **`DEGRADED`:** read the source diagnostics in the footer and fix the reported path, credential, or network issue.
- **Broken layout:** enlarge the terminal. Very small terminals show an enlargement prompt.

## Roadmap and contributing

Ideas and bug reports are welcome in [GitHub Issues](https://github.com/shauntasin/PromptPetrol/issues). Contributions are welcome: keep changes local-first, preserve the separation between rendering and refresh, add tests for parser or layout behavior, and run the locked CI commands before opening a pull request.

## License

PromptPetrol is **source-available** under the
[PolyForm Noncommercial License 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0)
(`PolyForm-Noncommercial-1.0.0`). See [`LICENSE`](LICENSE) for the full terms.

- **Free for noncommercial use:** personal use, hobby projects, study, research,
  and use by charities, schools, and public institutions.
- **Commercial use requires permission:** using PromptPetrol at or for a
  business, or in anything with a commercial purpose, needs a separate
  license from the author. Open a
  [GitHub issue](https://github.com/shauntasin/PromptPetrol/issues) or contact
  [@shauntasin](https://github.com/shauntasin) to ask.

Versions released before this change were published under AGPL-3.0-only and
remain available under those terms.
