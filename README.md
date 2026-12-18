# overhead

**A small, complete example of turning a noisy live data stream into answers that people and AI agents can act on.**

Aircraft broadcast their position every second or so (ADS-B). That firehose is hard to use as it is: reports are sparse, loosely typed, duplicated across polls, and they say nothing about *visits*. Overhead takes the stream from end to end:

1. **Ingest:** it polls open ADS-B feeds politely, with rate limits and exponential backoff.
2. **Structure:** it groups raw position reports into *passes*, meaning one aircraft's continuous visit.
3. **Store:** it keeps every pass and position in a typed database.
4. **Use:** the data reaches people through a dashboard and reaches AI agents through a standard tool interface (MCP).

As of mid-December 2026 it has run for six weeks. In that time it has recorded about 1.8 million positions, about 29,500 passes and about 8,800 distinct airframes. You can then ask in plain English, through Claude or the built-in agent: *"anything unusual in the last month?"*, *"how often does this tail number come by?"*, *"any military traffic today?"*

```mermaid
flowchart LR
  F[Open ADS-B feeds<br/>adsb.fi / adsb.lol] -->|poll, back off| I[ingest<br/>Rust]
  I -->|dedupe, group into passes| DB[(SurrealDB)]
  DB --> D[Dashboard<br/>run charts, heat map]
  DB --> M[overhead-mcp<br/>MCP server, read-only tools]
  M --> C[Claude Code /<br/>any MCP host]
  M --> A[overhead ask<br/>built-in agent harness]
```

### How lean practice shows up in the build

- **Visible process, not a black box.** The dashboard uses lean's own tools:
  - an hourly **run chart with a median centre line**, so a shift in traffic stands out from ordinary variation;
  - a **day × hour heat map**, to see patterns at a glance;
  - a **visit-frequency** view, to tell regulars from one-off visitors.
- **Missing data is not zero.** When ingest was offline, the gap is drawn as a hatched "no signal" span, not as a quiet period. Treating a measurement outage as real data is how teams talk themselves into wrong conclusions.
- **Quality at the source.** The feed is parsed strictly once, at the edge, so nothing downstream handles malformed data. Privacy is also enforced when data is written, not when it is read: aircraft whose owners opted out of tracking (FAA LADD/PIA) are never stored.
- **AI with guardrails.** Agents get read-only tools only. Any tool that could change something needs a person's approval, and every agent session is saved as a transcript.
- **Learning from failure.** In December 2026, ingest stopped for about six days and nothing flagged it. It was found by looking at the dashboard. The next step is the fix that lean calls an *andon*: a health check that raises the alarm when the data stops flowing. That way a person no longer has to happen to notice.

Live data comes from [adsb.fi](https://adsb.fi) open data, used under its personal, non-commercial terms, or from [adsb.lol](https://adsb.lol) (ODbL). The core is written in Rust and the dashboard in plain Python and JavaScript.

## Quick start: use it from your own Claude

You need [Rust](https://rustup.rs) and [Claude Code](https://claude.com/claude-code). No database, no API key, no receiver:

```sh
git clone https://github.com/verystochastic/overhead && cd overhead
cargo build --release -p overhead-mcp
claude mcp add -s user overhead -- "$PWD/target/release/overhead-mcp"
claude   # "what's flying over ZIP 10001 right now?", "anything military near 38.9,-77.0?"
```

Claude then has the **live tools**. They show aircraft in the air right now anywhere, from public ADS-B data. Claude uses your own Claude login, so nothing is billed to anyone else. The **history tools** (passes, frequent visitors, tracks) also become available once you record your own data; see [Record history](#record-history-optional).

## Status

| Phase | What | State |
|---|---|---|
| 1 | Ingest from free APIs, pass tracking, storage | **done** |
| 2a | MCP server exposing the data as tools (`overhead-mcp`) | **done** |
| 2b | Agent harness as MCP client (`overhead ask`) | **done** |
| 3 | Pattern learning, anomaly flags, weekly briefing with map | planned |
| 4 | Rust vs Python benchmarks (tracking, decoding) | planned |
| 5 | Local RTL-SDR receiver as a second `Source` | optional |

## Record history (optional)

To keep a log of everything that flies near *your* location, run SurrealDB and the ingester. The MCP server's history tools then read from it.

```sh
surreal start --bind 127.0.0.1:8001 --user root --pass root rocksdb://$HOME/overhead-db

# fish: set -x OVERHEAD_LAT ...   Keep your real location out of shell history and commits.
export OVERHEAD_LAT=47.4502 OVERHEAD_LON=-122.3088   # example only: SeaTac
cargo run --release -- ingest --radius-nm 25      # runs until Ctrl-C
cargo run --release -- stats
cargo run --release -- passes --hours 2
```

## Ask Claude about it (MCP)

`overhead-mcp` serves the data to Claude Code or any other MCP host over stdio. The host runs the model, so a Claude Pro or Max login is enough and no API key is needed. If no database is reachable, the server still starts with the live tools, and the history tools say what is missing.

```sh
cargo build --release -p overhead-mcp
claude mcp add -s user overhead -- "$PWD/target/release/overhead-mcp"
claude   # "what flew over in the last 6 hours?", "how often does N294AK come by?"
```

| Tool | What it returns |
|---|---|
| `live_flights` | Aircraft in the air right now around a lat/lon or US ZIP, nearest first. No database needed |
| `live_flight` | One aircraft right now by ICAO hex. No database needed |
| `stats` | Counts of aircraft, passes and positions, and the time range covered |
| `recent_passes` | Passes in the last N hours, optionally military only |
| `aircraft` | One airframe by tail number or ICAO hex, with its recent passes |
| `pass_track` | The time-ordered flight path of one pass, thinned to a point budget |
| `frequent_visitors` | The aircraft with the most passes in the last N days |

The live tools use adsb.lol (ODbL) by default; set `OVERHEAD_LIVE_PROVIDER=adsb.fi` to use adsb.fi for personal use. All tools are read-only (`readOnlyHint`) and return structured content with an output schema generated from the `store` types. Bad arguments come back as tool errors the model can read. The server instructions tell the model never to state the receiver's location.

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

## JSON API

`overhead serve` runs an HTTP API over the **live** feed, not the stored data. That way it can answer for any area, and it never reveals where the receiver is.

```sh
export ANTHROPIC_API_KEY=...            # optional; without it summary is null
cargo run --release -- serve            # http://127.0.0.1:8080  (--bind to change)

curl 'http://127.0.0.1:8080/v1/flights?lat=40.64&lon=-73.78&radius_nm=10'
curl 'http://127.0.0.1:8080/v1/flights?zip=10001'
curl 'http://127.0.0.1:8080/v1/flights/a1373d'
```

| Route | Returns |
|---|---|
| `GET /v1/flights/{icao_hex}` | One aircraft: identity, `category`, live `position`, a Claude `summary`, `classified_at`, `last_seen`. Returns 404 `not_tracked` if the feed doesn't currently see it. |
| `GET /v1/flights?lat=&lon=[&radius_nm=]` or `?zip=` | Aircraft in the area, nearest first, with the same fields except `summary`. `radius_nm` defaults to 25 and is capped at 100. If both are given, lat/lon wins over zip. The response echoes the area searched in `search`. |
| `GET /health` | Liveness and the feed in use. |

- **Errors** are always JSON: `{"error": {"code": "...", "message": "..."}}`.
- **`category`** comes from fixed rules: the military flag, cargo-airline callsigns and operators, airline callsigns, and the emitter class. The single-aircraft route refines it with Claude, and the list then reuses that refined value when it has one cached.
- **Claude** is called at most once per aircraft. Its answer is cached for 6 hours or until the callsign changes, and concurrent requests share one call. Positions are always live.
- **ZIP codes** resolve offline from the bundled US Census 2024 ZCTA Gazetteer (`crates/api/data/zcta.csv`, public domain). A few PO-box-only ZIPs have no entry and return 404 `unknown_zip`.
- **Privacy:** aircraft in the FAA LADD/PIA programmes are never served.
- **Data licence:** the API uses adsb.lol by default (ODbL), and every response carries an `x-data-attribution` header. adsb.fi data is non-commercial only, so `serve` refuses to use it without `--non-commercial`.
- **Payments later:** `api::router_with(svc, |v1| v1.layer(...))` applies middleware to the `/v1` routes only, so a payment layer can wrap them later.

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
| `api` | `overhead serve`: axum JSON API, area and ZIP lookup, cached Claude classification |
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
