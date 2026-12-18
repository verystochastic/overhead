#!/usr/bin/env python3
"""overhead dashboard: a small read-only web server over the SurrealDB store.

Standard library only. It queries SurrealDB over HTTP, aggregates in Python and
serves JSON to the page in ./static. The receiver's coordinates are read from the
environment (or ~/.config/overhead/env) and used only here, to turn positions into
bearing and range. They are never sent to the browser.

    python3 dashboard/server.py            # http://127.0.0.1:8787
"""

from __future__ import annotations

import base64
import json
import math
import os
import statistics
import sys
import threading
import time
import urllib.parse
import urllib.request
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

STATIC = Path(__file__).resolve().parent / "static"


def load_env_file() -> None:
    """Fill missing settings from the ingest service's env file."""
    path = Path.home() / ".config" / "overhead" / "env"
    if not path.exists():
        return
    for line in path.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, val = line.split("=", 1)
        os.environ.setdefault(key.strip(), val.strip().strip('"').strip("'"))


load_env_file()

SURREAL_URL = os.environ.get("SURREAL_URL", "127.0.0.1:8001")
SURREAL_USER = os.environ.get("SURREAL_USER", "root")
SURREAL_PASS = os.environ.get("SURREAL_PASS", "root")
SURREAL_NS = os.environ.get("SURREAL_NS", "overhead")
SURREAL_DB = os.environ.get("SURREAL_DB", "home")
RX_LAT = float(os.environ["OVERHEAD_LAT"]) if "OVERHEAD_LAT" in os.environ else None
RX_LON = float(os.environ["OVERHEAD_LON"]) if "OVERHEAD_LON" in os.environ else None
RADIUS_NM = float(os.environ.get("OVERHEAD_RADIUS_NM", "25"))
HOST = os.environ.get("DASHBOARD_HOST", "127.0.0.1")
PORT = int(os.environ.get("DASHBOARD_PORT", "8787"))
CACHE_SECS = 120


# ---------------------------------------------------------------- SurrealDB

def sql(query: str) -> list:
    """Run one or more statements; return the result of the last one."""
    url = SURREAL_URL if SURREAL_URL.startswith("http") else f"http://{SURREAL_URL}"
    auth = base64.b64encode(f"{SURREAL_USER}:{SURREAL_PASS}".encode()).decode()
    req = urllib.request.Request(
        f"{url}/sql",
        data=query.encode(),
        headers={
            "Authorization": f"Basic {auth}",
            "surreal-ns": SURREAL_NS,
            "surreal-db": SURREAL_DB,
            "Accept": "application/json",
        },
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        out = json.load(resp)
    last = out[-1]
    if last.get("status") != "OK":
        raise RuntimeError(f"SurrealDB error: {last.get('result')}")
    return last["result"]


def parse_ts(s: str) -> datetime:
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def dlit(t: datetime) -> str:
    return 'd"' + t.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ") + '"'


# ---------------------------------------------------------------- cache of raw rows

_cache: dict = {"at": 0.0, "passes": [], "coverage": {}, "stats": {}}
_lock = threading.Lock()


def raw() -> dict:
    with _lock:
        if time.time() - _cache["at"] < CACHE_SECS:
            return _cache
        passes = sql(
            "SELECT hex, first_seen, last_seen, closest_nm, min_alt_ft, max_alt_ft, emergency, "
            "seen_on_ground, callsigns, squawks, aircraft.type_code AS t, aircraft.military AS m, "
            "aircraft.registration AS r, aircraft.description AS d, aircraft.owner_operator AS o "
            "FROM pass;"
        )
        for p in passes:
            p["fs"] = parse_ts(p["first_seen"])
        passes.sort(key=lambda p: p["fs"])
        # Positions per UTC hour: an hour with any position means the ingester was up.
        cov = sql(
            'SELECT time::format(at, "%Y-%m-%dT%H") AS h, count() AS n FROM position GROUP BY h;'
        )
        coverage = {
            datetime.strptime(c["h"], "%Y-%m-%dT%H").replace(tzinfo=timezone.utc): c["n"] for c in cov
        }
        stats = {
            "aircraft": sql("SELECT count() AS n FROM aircraft GROUP ALL;")[0]["n"],
            "positions": sum(coverage.values()),
        }
        _cache.update(at=time.time(), passes=passes, coverage=coverage, stats=stats)
        return _cache


# ---------------------------------------------------------------- aggregation

ALT_BANDS = [
    ("SURFACE–1K", None, 1000),
    ("1K–5K", 1000, 5000),
    ("5K–10K", 5000, 10000),
    ("10K–20K", 10000, 20000),
    ("20K–30K", 20000, 30000),
    ("30K+", 30000, None),
]
FREQ_BUCKETS = [("1", 1, 1), ("2", 2, 2), ("3–5", 3, 5), ("6–10", 6, 10), ("11–25", 11, 25), ("26+", 26, 10**9)]


def floor_hour(t: datetime) -> datetime:
    return t.replace(minute=0, second=0, microsecond=0)


def summary(days: float | None) -> dict:
    c = raw()
    all_passes = c["passes"]
    coverage = c["coverage"]
    now = datetime.now(timezone.utc)
    start = now - timedelta(days=days) if days else (all_passes[0]["fs"] if all_passes else now)
    passes = [p for p in all_passes if p["fs"] >= start]

    # --- hourly run chart (UTC hours, the page formats them in local time)
    h0, h1 = floor_hour(start), floor_hour(now)
    per_hour = Counter(floor_hour(p["fs"]) for p in passes)
    hours = []
    t = h0
    while t <= h1:
        hours.append({
            "t": int(t.timestamp() * 1000),
            "passes": per_hour.get(t, 0),
            "covered": coverage.get(t, 0) > 0,
        })
        t += timedelta(hours=1)
    covered_counts = [h["passes"] for h in hours if h["covered"]]

    # --- repeat visitors: an airframe is "returning" on a day if it was seen on any earlier day
    local = lambda t: t.astimezone()  # server local time
    first_day: dict[str, object] = {}
    for p in all_passes:
        first_day.setdefault(p["hex"], local(p["fs"]).date())
    day_hexes: dict = defaultdict(set)
    for p in passes:
        day_hexes[local(p["fs"]).date()].add(p["hex"])
    cov_hours_by_day: Counter = Counter()
    for h, n in coverage.items():
        if n > 0 and h >= h0:
            cov_hours_by_day[local(h).date()] += 1
    daily = []
    d = local(start).date()
    while d <= local(now).date():
        hx = day_hexes.get(d, set())
        new = sum(1 for x in hx if first_day.get(x) == d)
        daily.append({
            "date": d.isoformat(),
            "new": new,
            "returning": len(hx) - new,
            "covered_hours": cov_hours_by_day.get(d, 0),
        })
        d += timedelta(days=1)

    # --- per-airframe visits
    by_hex: dict[str, list] = defaultdict(list)
    for p in passes:
        by_hex[p["hex"]].append(p)
    freq = []
    counts = [len(v) for v in by_hex.values()]
    for label, lo, hi in FREQ_BUCKETS:
        freq.append({"label": label, "airframes": sum(1 for n in counts if lo <= n <= hi)})
    top = sorted(by_hex.items(), key=lambda kv: -len(kv[1]))[:15]
    top_visitors = []
    for hx, ps in top:
        last = ps[-1]
        top_visitors.append({
            "hex": hx,
            "reg": last.get("r"),
            "type": last.get("t"),
            "desc": last.get("d"),
            "operator": last.get("o"),
            "military": bool(last.get("m")),
            "passes": len(ps),
            "days": len({local(p["fs"]).date() for p in ps}),
            "last_seen": last["last_seen"],
            "callsigns": sorted({cs for p in ps for cs in (p.get("callsigns") or []) if cs.strip("0 ")})[:4],
        })

    # --- altitude bands (lowest altitude reached during the pass)
    bands = []
    for label, lo, hi in ALT_BANDS:
        n = 0
        for p in passes:
            a = p.get("min_alt_ft")
            if p.get("seen_on_ground"):
                a = 0
            if a is None:
                continue
            if (lo is None or a >= lo) and (hi is None or a < hi):
                n += 1
        bands.append({"label": label, "passes": n})

    # --- type mix
    type_counts = Counter(p.get("t") or "UNKNOWN" for p in passes)
    type_desc = {}
    for p in passes:
        if p.get("t") and p.get("d"):
            type_desc[p["t"]] = p["d"]
    types = [{"type": t, "desc": type_desc.get(t), "passes": n} for t, n in type_counts.most_common(10)]

    # --- notable traffic: military and emergency squawks
    emerg_codes = {"7500", "7600", "7700"}
    notable = []
    for p in reversed(passes):
        sq = set(p.get("squawks") or [])
        tag = None
        if p.get("emergency") or sq & emerg_codes:
            tag = "EMERGENCY " + ",".join(sorted(sq & emerg_codes)) if sq & emerg_codes else "EMERGENCY"
        elif p.get("m"):
            tag = "MILITARY"
        if tag:
            notable.append({
                "tag": tag,
                "reg": p.get("r"),
                "type": p.get("t"),
                "desc": p.get("d"),
                "callsigns": p.get("callsigns") or [],
                "first_seen": p["first_seen"],
                "closest_nm": p.get("closest_nm"),
                "min_alt_ft": p.get("min_alt_ft"),
            })
        if len(notable) >= 14:
            break

    covered_hours = sum(1 for h in hours if h["covered"])
    busiest = max(hours, key=lambda h: h["passes"]) if hours else None
    close_low = sum(
        1 for p in passes
        if (p.get("closest_nm") or 99) < 1 and (p.get("min_alt_ft") or 99999) < 1500
    )
    return {
        "generated": now.isoformat(),
        "window": {"start": start.isoformat(), "end": now.isoformat(), "days": days},
        "kpi": {
            "passes": len(passes),
            "airframes": len(by_hex),
            "repeat_airframes": sum(1 for n in counts if n > 1),
            "repeat_share": (sum(n for n in counts if n > 1) / len(passes)) if passes else 0,
            "military_passes": sum(1 for p in passes if p.get("m")),
            "emergency_passes": sum(1 for p in passes if p.get("emergency")),
            "close_low": close_low,
            "covered_hours": covered_hours,
            "total_hours": len(hours),
            "median_per_hour": statistics.median(covered_counts) if covered_counts else 0,
            "busiest_hour": busiest,
            "db_aircraft": c["stats"]["aircraft"],
            "db_positions": c["stats"]["positions"],
            "db_passes": len(all_passes),
        },
        "hours": hours,
        "daily": daily,
        "frequency": freq,
        "top_visitors": top_visitors,
        "altitude": bands,
        "types": types,
        "notable": notable,
    }


# ---------------------------------------------------------------- live contacts

def bearing_range(lat: float, lon: float) -> tuple[float, float]:
    p1, p2 = math.radians(RX_LAT), math.radians(lat)
    dl = math.radians(lon - RX_LON)
    y = math.sin(dl) * math.cos(p2)
    x = math.cos(p1) * math.sin(p2) - math.sin(p1) * math.cos(p2) * math.cos(dl)
    brg = (math.degrees(math.atan2(y, x)) + 360) % 360
    a = math.sin((p2 - p1) / 2) ** 2 + math.cos(p1) * math.cos(p2) * math.sin(dl / 2) ** 2
    rng = 2 * 3440.065 * math.asin(math.sqrt(a))
    return brg, rng


def live() -> dict:
    now = datetime.now(timezone.utc)
    rows = sql(
        "SELECT hex, at, lat, lon, alt_ft, gs_kt, track_deg, callsign, squawk, on_ground "
        f"FROM position WHERE at > {dlit(now - timedelta(minutes=6))} ORDER BY at;"
    )
    trails: dict[str, list] = defaultdict(list)
    latest: dict[str, dict] = {}
    for r in rows:
        trails[r["hex"]].append(r)
        latest[r["hex"]] = r
    fresh = {h: r for h, r in latest.items() if parse_ts(r["at"]) > now - timedelta(seconds=60)}
    meta = {}
    if fresh:
        hexes = json.dumps(sorted(fresh))
        for a in sql(
            "SELECT hex, registration, type_code, description, military, owner_operator "
            f"FROM aircraft WHERE hex IN {hexes};"
        ):
            meta[a["hex"]] = a
    contacts = []
    if RX_LAT is not None and RX_LON is not None:
        for h, r in fresh.items():
            brg, rng = bearing_range(r["lat"], r["lon"])
            m = meta.get(h, {})
            trail = []
            for t in trails[h][-7:]:
                b, d = bearing_range(t["lat"], t["lon"])
                trail.append([round(b, 2), round(d, 3), t.get("alt_ft")])
            contacts.append({
                "hex": h,
                "callsign": (r.get("callsign") or "").strip() or None,
                "reg": m.get("registration"),
                "type": m.get("type_code"),
                "desc": m.get("description"),
                "operator": m.get("owner_operator"),
                "military": bool(m.get("military")),
                "bearing": round(brg, 2),
                "range_nm": round(rng, 2),
                "alt_ft": r.get("alt_ft"),
                "gs_kt": r.get("gs_kt"),
                "track_deg": r.get("track_deg"),
                "squawk": r.get("squawk"),
                "on_ground": r.get("on_ground"),
                "age_s": round((now - parse_ts(r["at"])).total_seconds(), 1),
                "trail": trail,
            })
    contacts.sort(key=lambda c: c["range_nm"])
    return {
        "generated": now.isoformat(),
        "radius_nm": RADIUS_NM,
        "located": RX_LAT is not None,
        "contacts": contacts,
    }


# ---------------------------------------------------------------- HTTP

class Handler(SimpleHTTPRequestHandler):
    def __init__(self, *a, **kw):
        super().__init__(*a, directory=str(STATIC), **kw)

    def log_message(self, fmt, *args):  # quieter
        if os.environ.get("DASHBOARD_VERBOSE"):
            super().log_message(fmt, *args)

    def send_json(self, obj, status=200):
        body = json.dumps(obj, default=str).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        u = urllib.parse.urlparse(self.path)
        try:
            if u.path == "/api/summary":
                q = urllib.parse.parse_qs(u.query)
                days = q.get("days", ["all"])[0]
                return self.send_json(summary(None if days == "all" else float(days)))
            if u.path == "/api/live":
                return self.send_json(live())
            if u.path == "/api/health":
                return self.send_json({"ok": True, "db": sql("RETURN true;")})
        except Exception as e:  # surface DB trouble to the page instead of a hang
            return self.send_json({"error": str(e)}, status=502)
        return super().do_GET()


def main():
    if RX_LAT is None:
        print("warning: OVERHEAD_LAT/LON not set; the radar will show no contacts", file=sys.stderr)
    srv = ThreadingHTTPServer((HOST, PORT), Handler)
    print(f"overhead dashboard on http://{HOST}:{PORT}", flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
