# overhead

Overhead logs every aircraft that flies near a location, groups the raw position reports into *passes* (one aircraft's continuous visit), and stores them for analysis. It is written in Rust.

Live data comes from [adsb.fi](https://adsb.fi) open data, used under its personal, non-commercial terms, or from [adsb.lol](https://adsb.lol) (ODbL).

## Status

| Phase | What | State |
|---|---|---|
| 1 | Ingest from free APIs, pass tracking, storage | **done** |
| 2 | MCP server exposing the data as tools; agent harness as MCP client | next |
| 3 | Pattern learning, anomaly flags, weekly briefing with map | planned |
| 4 | Rust vs Python benchmarks (tracking, decoding) | planned |
| 5 | Local RTL-SDR receiver as a second `Source` | optional |

## Run

```sh
surreal start --bind 127.0.0.1:8001 --user root --pass root rocksdb://$HOME/overhead-db

# fish: set -x OVERHEAD_LAT ...   Keep your real location out of shell history and commits.
export SURREAL_URL=127.0.0.1:8001 OVERHEAD_LAT=47.4502 OVERHEAD_LON=-122.3088
cargo run --release -- ingest --radius-nm 25      # runs until Ctrl-C
cargo run --release -- stats
cargo run --release -- passes --hours 2
```

## Layout

| Crate | Role |
|---|---|
| `adsb` | Typed model of the readsb JSON feed, plus the `Source` trait and HTTP providers |
| `track` | Pure logic that turns snapshots into deduplicated positions and passes |
| `store` | SurrealDB schema, writes and queries |
| `harness` | Domain-agnostic Claude agent loop, carried over from hk-pipeline |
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
```
