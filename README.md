# overhead

Overhead logs every aircraft that flies near a location, groups the raw position reports into *passes* (one aircraft's continuous visit), and stores them for analysis. It is written in Rust.

Live data comes from [adsb.fi](https://adsb.fi) open data, used under its personal, non-commercial terms, or from [adsb.lol](https://adsb.lol) (ODbL).

## Status

| Phase | What | State |
|---|---|---|
| 1 | Ingest from free APIs, pass tracking, storage | **done** |
| 2a | MCP server exposing the data as tools (`overhead-mcp`) | **done** |
| 2b | Agent harness as MCP client (`overhead ask`) | **done** |
| 3 | Pattern learning, anomaly flags, weekly briefing with map | planned |
| 4 | Rust vs Python benchmarks (tracking, decoding) | planned |
| 5 | Local RTL-SDR receiver as a second `Source` | optional |

## Run

```sh
surreal start --bind 127.0.0.1:8001 --user root --pass root rocksdb://$HOME/overhead-db

# fish: set -x OVERHEAD_LAT ...   Keep your real location out of shell history and commits.
export OVERHEAD_LAT=47.4502 OVERHEAD_LON=-122.3088   # example only: SeaTac
cargo run --release -- ingest --radius-nm 25      # runs until Ctrl-C
cargo run --release -- stats
cargo run --release -- passes --hours 2
```

## Ask Claude about it (MCP)

`overhead-mcp` serves the data to Claude Code or any other MCP host over stdio. The host runs the model, so a Claude Pro or Max login is enough and no API key is needed.

```sh
cargo build --release -p overhead-mcp
claude mcp add -s user overhead -- "$PWD/target/release/overhead-mcp"
claude   # "what flew over in the last 6 hours?", "how often does N294AK come by?"
```

| Tool | What it returns |
|---|---|
| `stats` | Counts of aircraft, passes and positions, and the time range covered |
| `recent_passes` | Passes in the last N hours, optionally military only |
| `aircraft` | One airframe by tail number or ICAO hex, with its recent passes |
| `pass_track` | The time-ordered flight path of one pass, thinned to a point budget |
| `frequent_visitors` | The aircraft with the most passes in the last N days |

All tools are read-only (`readOnlyHint`) and return structured content with an output schema generated from the `store` types. Bad arguments come back as tool errors the model can read. The server instructions tell the model never to state the receiver's location.

### Or use the built-in agent

`overhead ask` runs the harness from `crates/harness` as an MCP client. It spawns `overhead-mcp`, discovers the tools over MCP and runs the Claude loop on them. The agent therefore sees exactly what Claude Code sees, and the harness never links the store. This calls the Anthropic API directly, so it needs an API key.

```sh
cargo build --release --workspace
./target/release/overhead tools                     # what the agent discovers; no key needed
export ANTHROPIC_API_KEY=...
./target/release/overhead ask "any military traffic today?"
./target/release/overhead ask                       # interactive
```

- **Risk is fail-safe.** Only tools annotated `readOnlyHint: true` run without asking. Any other MCP tool counts as a write and needs approval at the terminal. Without a terminal, it is refused.
- **Structured results.** The model receives a tool's `structuredContent` when there is one. A tool error comes back as an error result carrying the server's message.
- **Transcripts.** Each session is saved as JSONL in `agent-runs/`.

## Dashboard

`dashboard/server.py` is a read-only web dashboard (Python standard library, no build step) over the same SurrealDB data. It has these panels:

- a live three.js radar
- an hourly run chart with a median centre line
- daily new vs returning airframes
- visit frequency
- a day × hour activity matrix
- altitude bands and type mix
- the most frequent visitors
- a military and emergency log

Gaps where ingest was offline are drawn as hatched "no signal" spans, not as zero traffic.

```sh
python3 dashboard/server.py     # http://127.0.0.1:8787  (DASHBOARD_PORT / DASHBOARD_HOST to change)
```

It reads `OVERHEAD_LAT`/`OVERHEAD_LON` from the environment or `~/.config/overhead/env`, and uses them only on the server to turn positions into bearing and range. Coordinates never reach the browser.

## Layout

| Crate | Role |
|---|---|
| `adsb` | Typed model of the readsb JSON feed, plus the `Source` trait and HTTP providers |
| `track` | Pure logic that turns snapshots into deduplicated positions and passes |
| `store` | SurrealDB schema, writes and queries |
| `harness` | Domain-agnostic Claude agent loop and MCP client (`harness::mcp`) |
| `mcp` | `overhead-mcp`, the MCP server, built on the official `rmcp` SDK |
| root | `overhead` CLI |

## Design notes

- **The feed is loosely typed and gets parsed strictly.** `alt_baro` is either a number or `"ground"`, and most fields come and go per aircraft. Serde turns that into an `Altitude` enum and `Option`s once, so nothing downstream handles raw JSON.
- **Privacy is enforced at write time.** Owners of aircraft in the FAA LADD or PIA programmes (`dbFlags` 8 and 4) are never stored. They are not merely hidden on read.
- **Times are real datetimes.** Every timestamp is a SurrealDB `datetime`, so time-window queries are indexed comparisons.
- **The schema owns the merge rules.** `first_seen` keeps its first value (`$before ?? $value`), and metadata keeps the latest non-empty value (`$value ?? $before`). A sparse report can never erase what was known.
- **Polling is polite.** The minimum interval follows each provider's limit, and repeated failures back off exponentially.

## Tests

```sh
cargo test --workspace
# store tests against a real SurrealDB:
surreal start memory --bind 127.0.0.1:8124 --user root --pass root
OVERHEAD_TEST_SURREAL=127.0.0.1:8124 cargo test -p store --test live
OVERHEAD_TEST_SURREAL=127.0.0.1:8124 cargo test -p overhead-mcp --test live
```
