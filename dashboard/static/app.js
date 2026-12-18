// overhead dashboard. Charts are hand-built SVG; the radar is three.js.
// Every label that comes from the data is inserted with textContent.

const C = {
  red: "#ff4a3d", redDim: "#8f2219", bone: "#e9e4d6", amber: "#ffb02e", crit: "#ff2d55",
  ink: "#ece9e1", ink2: "#a3a7ae", ink3: "#6c7178", grid: "rgba(233,230,223,0.08)", panel: "#0b0c0e",
};
const SVGNS = "http://www.w3.org/2000/svg";
const EMERG = new Set(["7500", "7600", "7700"]);

// ------------------------------------------------------------------ helpers
function el(tag, attrs = {}, ...kids) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v == null) continue;
    if (k === "class") n.className = v; else if (k === "text") n.textContent = v; else n.setAttribute(k, v);
  }
  for (const k of kids) if (k != null) n.append(k);
  return n;
}
function s(tag, attrs = {}, parent) {
  const n = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v == null) continue;
    if (k === "text") n.textContent = v; else n.setAttribute(k, v);
  }
  if (parent) parent.append(n);
  return n;
}
const nf = new Intl.NumberFormat();
const fmt = (n) => (n == null ? "—" : nf.format(Math.round(n)));
const fmt1 = (n) => (n == null ? "—" : n.toFixed(1));
const tzName = Intl.DateTimeFormat().resolvedOptions().timeZone;
const dHour = new Intl.DateTimeFormat(undefined, { weekday: "short", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
const dDay = new Intl.DateTimeFormat(undefined, { weekday: "short", month: "short", day: "numeric" });
const dTick = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
const dTime = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const up = (x) => String(x).toUpperCase();
function ago(iso) {
  const s = (Date.now() - new Date(iso).getTime()) / 1000;
  if (s < 90) return "NOW";
  if (s < 3600) return `${Math.round(s / 60)}M AGO`;
  if (s < 86400 * 2) return `${Math.round(s / 3600)}H AGO`;
  return `${Math.round(s / 86400)}D AGO`;
}
function localDateKey(ms) {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}
function niceMax(v) {
  if (v <= 0) return 1;
  const p = Math.pow(10, Math.floor(Math.log10(v)));
  for (const m of [1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10]) if (m * p >= v) return m * p;
  return 10 * p;
}
function ticks(max, n = 4) { const st = max / n; return Array.from({ length: n + 1 }, (_, i) => i * st); }
function hatch(svg, id) {
  const defs = s("defs", {}, svg);
  const p = s("pattern", { id, width: 6, height: 6, patternUnits: "userSpaceOnUse", patternTransform: "rotate(135)" }, defs);
  s("rect", { width: 6, height: 6, fill: "rgba(233,230,223,0.03)" }, p);
  s("line", { x1: 0, y1: 0, x2: 0, y2: 6, stroke: "rgba(233,230,223,0.2)", "stroke-width": 2 }, p);
  return defs;
}

// ------------------------------------------------------------------ tooltip
const tip = document.getElementById("tip");
function showTip(ev, head, rows) {
  tip.replaceChildren(el("div", { class: "th", text: head }));
  for (const r of rows) {
    const row = el("div", { class: "tr" });
    if (r.color) { const i = el("i"); i.style.background = r.color; row.append(i); }
    row.append(el("b", { text: r.value }), el("span", { text: r.label }));
    tip.append(row);
  }
  tip.hidden = false;
  const pad = 14, w = tip.offsetWidth, h = tip.offsetHeight;
  let x = ev.clientX + pad, y = ev.clientY + pad;
  if (x + w > innerWidth - 8) x = ev.clientX - w - pad;
  if (y + h > innerHeight - 8) y = ev.clientY - h - pad;
  tip.style.left = `${x}px`; tip.style.top = `${y}px`;
}
function hideTip() { tip.hidden = true; }

// ------------------------------------------------------------------ chart frame
function frame(container, m = { t: 14, r: 16, b: 26, l: 44 }) {
  container.replaceChildren();
  const W = container.clientWidth, H = container.clientHeight;
  const svg = s("svg", { viewBox: `0 0 ${W} ${H}`, role: "img" }, container);
  return { svg, W, H, m, iw: W - m.l - m.r, ih: H - m.t - m.b };
}
function yAxis(f, max, fmtv = fmt) {
  const g = s("g", { class: "axis" }, f.svg);
  for (const v of ticks(max)) {
    const y = f.m.t + f.ih - (v / max) * f.ih;
    s("line", { class: v === 0 ? "base" : "gridl", x1: f.m.l, x2: f.m.l + f.iw, y1: y, y2: y }, g);
    s("text", { x: f.m.l - 8, y: y + 4, "text-anchor": "end", text: fmtv(v) }, g);
  }
}
function timeTicks(f, t0, t1, x) {
  const g = s("g", { class: "axis" }, f.svg);
  const spanH = (t1 - t0) / 3.6e6;
  const out = [];
  if (spanH <= 80) {
    const step = spanH <= 30 ? 6 : 12;
    const d = new Date(t0); d.setMinutes(0, 0, 0);
    while (d.getHours() % step) d.setHours(d.getHours() + 1);
    for (; d.getTime() <= t1; d.setHours(d.getHours() + step)) {
      out.push([d.getTime(), d.getHours() === 0 ? up(dTick.format(d)) : dTime.format(d)]);
    }
  } else {
    const days = spanH / 24, step = days <= 10 ? 1 : days <= 21 ? 2 : days <= 45 ? 4 : 7;
    const d = new Date(t0); d.setHours(0, 0, 0, 0); d.setDate(d.getDate() + 1);
    let i = 0;
    for (; d.getTime() <= t1; d.setDate(d.getDate() + 1), i++) if (i % step === 0) out.push([d.getTime(), up(dTick.format(d))]);
  }
  for (const [t, label] of out) {
    const xx = x(t);
    s("line", { class: "gridl", x1: xx, x2: xx, y1: f.m.t, y2: f.m.t + f.ih }, g);
    s("text", { x: xx, y: f.m.t + f.ih + 17, "text-anchor": "middle", text: label }, g);
  }
}

// ------------------------------------------------------------------ run chart
let gran = "hour";
function runSeries(hours) {
  if (gran === "hour") {
    return hours.map((h) => ({ t: h.t, v: h.covered ? h.passes : null, n: h.passes, cov: h.covered ? 1 : 0, w: 3.6e6 }));
  }
  const byDay = new Map();
  for (const h of hours) {
    const k = localDateKey(h.t);
    if (!byDay.has(k)) byDay.set(k, { t: new Date(k + "T00:00:00").getTime(), passes: 0, cov: 0 });
    const d = byDay.get(k); d.passes += h.passes; if (h.covered) d.cov += 1;
  }
  return [...byDay.values()].map((d) => ({
    t: d.t, v: d.cov >= 3 ? d.passes / d.cov : null, n: d.passes, cov: d.cov, w: 864e5, partial: d.cov < 18,
  }));
}
function drawRun(data) {
  const box = document.getElementById("run");
  const pts = runSeries(data.hours);
  const f = frame(box);
  hatch(f.svg, "hatch-run");
  if (!pts.length) return;
  const t0 = pts[0].t, t1 = pts[pts.length - 1].t + pts[pts.length - 1].w;
  const vals = pts.filter((p) => p.v != null).map((p) => p.v).sort((a, b) => a - b);
  const median = vals.length ? (vals.length % 2 ? vals[(vals.length - 1) / 2] : (vals[vals.length / 2 - 1] + vals[vals.length / 2]) / 2) : 0;
  const max = niceMax((vals[vals.length - 1] || 1) * 1.08);
  const x = (t) => f.m.l + ((t - t0) / (t1 - t0)) * f.iw;
  const y = (v) => f.m.t + f.ih - (v / max) * f.ih;
  const fmtv = gran === "hour" ? fmt : (v) => (v === 0 ? "0" : v.toFixed(0));

  // no-signal spans
  let i = 0;
  while (i < pts.length) {
    if (pts[i].v == null) {
      let j = i; while (j + 1 < pts.length && pts[j + 1].v == null) j++;
      const xa = x(pts[i].t), xb = x(pts[j].t + pts[j].w);
      s("rect", { x: xa, y: f.m.t, width: Math.max(1, xb - xa), height: f.ih, fill: "url(#hatch-run)" }, f.svg);
      if (xb - xa > 70) s("text", { class: "lbl", x: (xa + xb) / 2, y: f.m.t + 14, "text-anchor": "middle", text: "NO SIGNAL" }, f.svg);
      i = j + 1;
    } else i++;
  }
  yAxis(f, max, fmtv);
  timeTicks(f, t0, t1, x);

  // area + line, broken at gaps
  const mid = (p) => x(p.t + p.w / 2);
  let segs = [], cur = [];
  for (const p of pts) { if (p.v == null) { if (cur.length) segs.push(cur); cur = []; } else cur.push(p); }
  if (cur.length) segs.push(cur);
  const defs = s("defs", {}, f.svg);
  const lg = s("linearGradient", { id: "run-fill", x1: 0, x2: 0, y1: 0, y2: 1 }, defs);
  s("stop", { offset: "0", "stop-color": C.red, "stop-opacity": 0.28 }, lg);
  s("stop", { offset: "1", "stop-color": C.red, "stop-opacity": 0 }, lg);
  for (const sg of segs) {
    const d = sg.map((p, k) => `${k ? "L" : "M"}${mid(p).toFixed(1)},${y(p.v).toFixed(1)}`).join("");
    if (sg.length > 1) {
      s("path", { d: `${d}L${mid(sg[sg.length - 1]).toFixed(1)},${y(0)}L${mid(sg[0]).toFixed(1)},${y(0)}Z`, fill: "url(#run-fill)" }, f.svg);
      s("path", { d, fill: "none", stroke: C.red, "stroke-width": 2, "stroke-linejoin": "round", "stroke-linecap": "round" }, f.svg);
    } else {
      s("circle", { cx: mid(sg[0]), cy: y(sg[0].v), r: 3, fill: C.red }, f.svg);
    }
  }
  if (gran === "day") {
    for (const p of pts) if (p.v != null) {
      s("circle", { cx: mid(p), cy: y(p.v), r: 4.5, fill: p.partial ? C.panel : C.red, stroke: C.red, "stroke-width": 2 }, f.svg);
    }
  }
  // median centre line
  const ym = y(median);
  s("line", { x1: f.m.l, x2: f.m.l + f.iw, y1: ym, y2: ym, stroke: C.bone, "stroke-width": 1.5, "stroke-dasharray": "6 5", opacity: 0.8 }, f.svg);
  s("text", { class: "lbl strong", x: f.m.l + f.iw - 2, y: ym - 6, "text-anchor": "end", text: `MEDIAN ${fmtv(median)}` }, f.svg);
  // peak marker
  const peak = pts.reduce((a, p) => (p.v != null && (!a || p.v > a.v) ? p : a), null);
  if (peak) {
    s("circle", { cx: mid(peak), cy: y(peak.v), r: 5, fill: "none", stroke: C.ink, "stroke-width": 1.5 }, f.svg);
    const lx = mid(peak), anchor = lx > f.m.l + f.iw - 90 ? "end" : lx < f.m.l + 90 ? "start" : "middle";
    s("text", { class: "lbl strong", x: lx, y: y(peak.v) - 10, "text-anchor": anchor, text: `PEAK ${fmtv(peak.v)}` }, f.svg);
  }

  // crosshair
  const hair = s("line", { y1: f.m.t, y2: f.m.t + f.ih, stroke: C.ink2, "stroke-width": 1, opacity: 0 }, f.svg);
  const dot = s("circle", { r: 4.5, fill: C.red, stroke: C.panel, "stroke-width": 2, opacity: 0 }, f.svg);
  const hit = s("rect", { class: "hit", x: f.m.l, y: f.m.t, width: f.iw, height: f.ih, tabindex: 0 }, f.svg);
  const at = (px) => {
    const t = t0 + ((px - f.m.l) / f.iw) * (t1 - t0);
    let best = pts[0];
    for (const p of pts) if (Math.abs(p.t + p.w / 2 - t) < Math.abs(best.t + best.w / 2 - t)) best = p;
    return best;
  };
  const show = (ev, p) => {
    hair.setAttribute("x1", mid(p)); hair.setAttribute("x2", mid(p)); hair.setAttribute("opacity", 0.6);
    if (p.v != null) { dot.setAttribute("cx", mid(p)); dot.setAttribute("cy", y(p.v)); dot.setAttribute("opacity", 1); } else dot.setAttribute("opacity", 0);
    const head = up(gran === "hour" ? dHour.format(p.t) : dDay.format(p.t));
    const rows = p.v == null
      ? [{ value: "NO SIGNAL", label: p.cov ? `only ${p.cov}h of coverage` : "ingest offline" }]
      : gran === "hour"
        ? [{ color: C.red, value: fmt(p.v), label: "passes started" }, { color: C.bone, value: fmt(median), label: "median" }]
        : [{ color: C.red, value: p.v.toFixed(1), label: "passes / signal hour" }, { value: fmt(p.n), label: "passes in day" }, { value: `${p.cov}/24`, label: "hours with signal" }];
    showTip(ev, head, rows);
  };
  hit.addEventListener("pointermove", (ev) => {
    const r = f.svg.getBoundingClientRect();
    show(ev, at(((ev.clientX - r.left) / r.width) * f.W));
  });
  hit.addEventListener("pointerleave", () => { hideTip(); hair.setAttribute("opacity", 0); dot.setAttribute("opacity", 0); });

  // caption + table
  document.getElementById("run-series").textContent = gran === "hour" ? "PASSES STARTED PER HOUR" : "PASSES PER HOUR OF SIGNAL, BY DAY";
  document.getElementById("run-cap").textContent = gran === "hour"
    ? "Each point is the number of aircraft passes that began in that hour. Breaks are ingest downtime, not empty sky."
    : "Daily rate, normalised by the hours the ingester was up, so part-covered days compare fairly. Hollow points had under 18h of signal.";
  tableView("run-table", gran === "hour" ? ["HOUR", "PASSES", "SIGNAL"] : ["DAY", "PASSES/H", "PASSES", "SIGNAL H"],
    pts.slice().reverse().map((p) => gran === "hour"
      ? [up(dHour.format(p.t)), p.v == null ? "—" : fmt(p.v), p.cov ? "YES" : "NO"]
      : [up(dDay.format(p.t)), p.v == null ? "—" : p.v.toFixed(1), fmt(p.n), String(p.cov)]));
}

// ------------------------------------------------------------------ repeat visitors (stacked)
function drawRepeat(data) {
  const box = document.getElementById("rep");
  const f = frame(box);
  hatch(f.svg, "hatch-rep");
  const days = data.daily;
  if (!days.length) return;
  const max = niceMax(Math.max(...days.map((d) => d.new + d.returning), 1) * 1.05);
  yAxis(f, max);
  const bw = f.iw / days.length, gap = Math.min(6, bw * 0.25), w = Math.max(2, bw - gap);
  const y = (v) => f.m.t + f.ih - (v / max) * f.ih;
  const g = s("g", { class: "axis" }, f.svg);
  const step = Math.ceil(days.length / Math.max(1, Math.floor(f.iw / 64)));
  days.forEach((d, i) => {
    const x0 = f.m.l + i * bw + gap / 2;
    const date = new Date(d.date + "T00:00:00");
    if (i % step === 0) s("text", { x: x0 + w / 2, y: f.m.t + f.ih + 17, "text-anchor": "middle", text: up(dTick.format(date)) }, g);
    const grp = s("g", { class: "mark" }, f.svg);
    if (d.covered_hours === 0) {
      s("rect", { x: x0, y: f.m.t, width: w, height: f.ih, fill: "url(#hatch-rep)" }, grp);
    } else {
      const yr = y(d.returning), yt = y(d.returning + d.new);
      const r = Math.min(4, w / 2);
      // returning sits on the baseline (square bottom), first sightings on top with rounded data-end
      if (d.returning > 0) s("rect", { x: x0, y: yr, width: w, height: Math.max(0, y(0) - yr), fill: C.red }, grp);
      if (d.new > 0) {
        const h = Math.max(0, yr - yt - 2);
        s("path", { d: roundTop(x0, yt, w, h, r), fill: C.bone }, grp);
      }
      if (d.covered_hours < 18) s("text", { class: "lbl", x: x0 + w / 2, y: yt - 5, "text-anchor": "middle", text: "PART" }, grp);
    }
    const hit = s("rect", { class: "hit", x: f.m.l + i * bw, y: f.m.t, width: bw, height: f.ih, tabindex: 0 }, grp);
    const on = (ev) => {
      grp.classList.add("hover");
      const tot = d.new + d.returning;
      showTip(ev, up(dDay.format(date)), d.covered_hours === 0 ? [{ value: "NO SIGNAL", label: "ingest offline" }] : [
        { color: C.red, value: fmt(d.returning), label: `returning${tot ? ` · ${Math.round((d.returning / tot) * 100)}%` : ""}` },
        { color: C.bone, value: fmt(d.new), label: "first sighting" },
        { value: fmt(tot), label: "distinct airframes" },
        { value: `${d.covered_hours}/24`, label: "hours with signal" },
      ]);
    };
    hit.addEventListener("pointermove", on);
    hit.addEventListener("focus", (ev) => on({ clientX: hit.getBoundingClientRect().right, clientY: hit.getBoundingClientRect().top }));
    hit.addEventListener("pointerleave", () => { grp.classList.remove("hover"); hideTip(); });
    hit.addEventListener("blur", () => { grp.classList.remove("hover"); hideTip(); });
  });
  tableView("rep-table", ["DAY", "RETURNING", "FIRST SIGHTING", "TOTAL", "SIGNAL H"],
    days.slice().reverse().map((d) => [up(dDay.format(new Date(d.date + "T00:00:00"))), fmt(d.returning), fmt(d.new), fmt(d.new + d.returning), String(d.covered_hours)]));
}
function roundTop(x, y, w, h, r) {
  r = Math.min(r, h, w / 2);
  return `M${x},${y + h}V${y + r}Q${x},${y} ${x + r},${y}H${x + w - r}Q${x + w},${y} ${x + w},${y + r}V${y + h}Z`;
}

// ------------------------------------------------------------------ visit frequency (vertical bars)
function drawFreq(data) {
  const box = document.getElementById("freq");
  const f = frame(box, { t: 22, r: 8, b: 40, l: 44 });
  const rows = data.frequency;
  const max = niceMax(Math.max(...rows.map((r) => r.airframes), 1) * 1.05);
  yAxis(f, max);
  const bw = f.iw / rows.length, w = Math.min(46, bw * 0.62);
  const y = (v) => f.m.t + f.ih - (v / max) * f.ih;
  const total = rows.reduce((a, r) => a + r.airframes, 0) || 1;
  rows.forEach((r, i) => {
    const cx = f.m.l + i * bw + bw / 2, h = y(0) - y(r.airframes);
    const grp = s("g", { class: "mark" }, f.svg);
    if (r.airframes > 0) s("path", { d: roundTop(cx - w / 2, y(r.airframes), w, h, 4), fill: C.red }, grp);
    s("text", { class: "lbl v", x: cx, y: y(r.airframes) - 6, "text-anchor": "middle", text: fmt(r.airframes) }, f.svg);
    s("text", { class: "lbl", x: cx, y: f.m.t + f.ih + 16, "text-anchor": "middle", text: r.label }, f.svg);
    const hit = s("rect", { class: "hit", x: cx - bw / 2, y: f.m.t, width: bw, height: f.ih + 20 }, grp);
    hit.addEventListener("pointermove", (ev) => { grp.classList.add("hover"); showTip(ev, `${r.label} PASS${r.label === "1" ? "" : "ES"}`, [{ color: C.red, value: fmt(r.airframes), label: `airframes · ${Math.round((r.airframes / total) * 100)}%` }]); });
    hit.addEventListener("pointerleave", () => { grp.classList.remove("hover"); hideTip(); });
  });
  s("text", { class: "lbl", x: f.m.l + f.iw / 2, y: f.H - 4, "text-anchor": "middle", text: "PASSES PER AIRFRAME" }, f.svg);
}

// ------------------------------------------------------------------ horizontal bars
function drawHBars(id, rows, labelOf, valueOf, tipOf, labelW = 92) {
  const box = document.getElementById(id);
  const f = frame(box, { t: 4, r: 48, b: 4, l: labelW });
  const max = Math.max(...rows.map(valueOf), 1);
  const rh = f.ih / rows.length, bh = Math.min(16, rh * 0.62);
  rows.forEach((r, i) => {
    const cy = f.m.t + i * rh + rh / 2, v = valueOf(r), w = (v / max) * f.iw;
    const grp = s("g", { class: "mark" }, f.svg);
    s("text", { class: "lbl v", x: f.m.l - 8, y: cy + 4, "text-anchor": "end", text: labelOf(r) }, f.svg);
    if (w > 0) s("path", { d: `M${f.m.l},${cy - bh / 2}H${f.m.l + w - Math.min(4, w)}Q${f.m.l + w},${cy - bh / 2} ${f.m.l + w},${cy - bh / 2 + Math.min(4, w)}V${cy + bh / 2 - Math.min(4, w)}Q${f.m.l + w},${cy + bh / 2} ${f.m.l + w - Math.min(4, w)},${cy + bh / 2}H${f.m.l}Z`, fill: C.red }, grp);
    s("text", { class: "lbl strong", x: f.m.l + w + 6, y: cy + 4, text: fmt(v) }, f.svg);
    const hit = s("rect", { class: "hit", x: 0, y: f.m.t + i * rh, width: f.W, height: rh }, grp);
    hit.addEventListener("pointermove", (ev) => { grp.classList.add("hover"); const t = tipOf(r); showTip(ev, t.head, t.rows); });
    hit.addEventListener("pointerleave", () => { grp.classList.remove("hover"); hideTip(); });
  });
  s("line", { class: "base", x1: f.m.l, x2: f.m.l, y1: f.m.t, y2: f.m.t + f.ih }, f.svg);
}

// ------------------------------------------------------------------ heatmap
const RAMP = ["#1c0a09", "#4a1410", "#8f2219", "#d23526", "#ff4a3d", "#ff8a76", "#ffd3c8"];
function ramp(t) {
  t = Math.max(0, Math.min(1, t));
  const p = t * (RAMP.length - 1), i = Math.min(RAMP.length - 2, Math.floor(p)), k = p - i;
  const a = hex(RAMP[i]), b = hex(RAMP[i + 1]);
  return `rgb(${a.map((v, j) => Math.round(v + (b[j] - v) * k)).join(",")})`;
}
function hex(h) { return [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16)); }
function drawHeat(data) {
  const box = document.getElementById("heat");
  const f = frame(box, { t: 4, r: 6, b: 22, l: 40 });
  hatch(f.svg, "hatch-heat");
  // Monday-first rows, local hour columns
  const sum = Array.from({ length: 7 }, () => new Array(24).fill(0));
  const cov = Array.from({ length: 7 }, () => new Array(24).fill(0));
  for (const h of data.hours) {
    if (!h.covered) continue;
    const d = new Date(h.t), r = (d.getDay() + 6) % 7, c = d.getHours();
    sum[r][c] += h.passes; cov[r][c] += 1;
  }
  let max = 0;
  for (let r = 0; r < 7; r++) for (let c = 0; c < 24; c++) if (cov[r][c]) max = Math.max(max, sum[r][c] / cov[r][c]);
  const cw = f.iw / 24, ch = f.ih / 7;
  const DAYS = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];
  for (let r = 0; r < 7; r++) {
    s("text", { class: "lbl", x: f.m.l - 8, y: f.m.t + r * ch + ch / 2 + 4, "text-anchor": "end", text: DAYS[r] }, f.svg);
    for (let c = 0; c < 24; c++) {
      const x = f.m.l + c * cw, y = f.m.t + r * ch;
      const avg = cov[r][c] ? sum[r][c] / cov[r][c] : null;
      const cell = s("rect", { class: "mark", x: x + 1, y: y + 1, width: cw - 2, height: ch - 2, rx: 2, fill: avg == null ? "url(#hatch-heat)" : ramp(avg / (max || 1)), tabindex: 0 }, f.svg);
      cell.addEventListener("pointermove", (ev) => {
        cell.setAttribute("stroke", C.ink); cell.setAttribute("stroke-width", 1.5);
        const hh = String(c).padStart(2, "0");
        showTip(ev, `${DAYS[r]} ${hh}:00–${hh}:59`, avg == null ? [{ value: "NO SIGNAL", label: "never covered" }] : [
          { color: ramp(avg / (max || 1)), value: avg.toFixed(1), label: "passes / hour (avg)" },
          { value: String(cov[r][c]), label: `hour${cov[r][c] === 1 ? "" : "s"} sampled` },
        ]);
      });
      cell.addEventListener("pointerleave", () => { cell.removeAttribute("stroke"); hideTip(); });
    }
  }
  for (let c = 0; c < 24; c += 3) s("text", { class: "lbl", x: f.m.l + c * cw + cw / 2, y: f.H - 6, "text-anchor": "middle", text: String(c).padStart(2, "0") }, f.svg);
  // legend gradient
  const lg = document.getElementById("heat-legend");
  lg.replaceChildren();
  const bar = el("span", { class: "k" });
  bar.style.cssText = `width:140px;height:8px;background:linear-gradient(90deg,${RAMP.join(",")})`;
  lg.append(el("span", {}, el("span", { text: "0" }), bar, el("span", { text: `${max.toFixed(0)} PASSES/H` })),
    el("span", {}, el("i", { class: "k k-gap" }), el("span", { text: "NO COVERAGE" })));
  document.getElementById("heat-tz").textContent = `LOCAL · ${up(tzName)}`;
}

// ------------------------------------------------------------------ table view helper
function tableView(id, head, rows) {
  const host = document.getElementById(id);
  const t = el("table", { class: "tbl" });
  t.append(el("thead", {}, el("tr", {}, ...head.map((h, i) => el("th", { class: i ? "n" : null, text: h })))));
  const tb = el("tbody");
  for (const r of rows) tb.append(el("tr", {}, ...r.map((v, i) => el("td", { class: i ? "n" : null, text: v }))));
  t.append(tb);
  host.replaceChildren(t);
}
document.querySelectorAll(".tview").forEach((b) => b.addEventListener("click", () => {
  const t = document.getElementById(`${b.dataset.for}-table`);
  t.hidden = !t.hidden; b.classList.toggle("on", !t.hidden);
}));

// ------------------------------------------------------------------ KPIs, tables, log
function drawKpis(d) {
  const k = d.kpi, box = document.getElementById("kpis");
  const covPct = k.total_hours ? k.covered_hours / k.total_hours : 0;
  const peak = k.busiest_hour;
  const tiles = [
    ["PASSES LOGGED", fmt(k.passes), `MEDIAN ${fmt(k.median_per_hour)} / SIGNAL HOUR`],
    ["DISTINCT AIRFRAMES", fmt(k.airframes), `${fmt(k.db_aircraft)} IN REGISTRY`],
    ["REPEAT VISITORS", fmt(k.repeat_airframes), `${Math.round(k.repeat_share * 100)}% OF PASSES ARE REPEATS`],
    ["PEAK HOUR", peak ? fmt(peak.passes) : "—", peak ? up(dHour.format(peak.t)) : "—"],
    ["MILITARY PASSES", fmt(k.military_passes), `${fmt(k.emergency_passes)} EMERGENCY · ${fmt(k.close_low)} LOW & CLOSE`],
    ["SIGNAL COVERAGE", `${Math.round(covPct * 100)}%`, `${fmt(k.covered_hours)} OF ${fmt(k.total_hours)} HOURS`, covPct],
  ];
  box.replaceChildren(...tiles.map(([l, v, sub, bar]) => {
    const t = el("div", { class: "kpi" }, el("div", { class: "kl", text: l }), el("div", { class: "kv", text: v }), el("div", { class: "ks", text: sub }));
    if (bar != null) { const i = el("i"); i.style.width = `${bar * 100}%`; t.append(el("div", { class: "bar" }, i)); }
    return t;
  }));
  document.getElementById("cov-note").textContent =
    `SIGNAL ${fmt(k.covered_hours)} OF ${fmt(k.total_hours)} HOURS · HATCHED = INGEST OFFLINE · ${fmt(k.db_positions)} POSITION REPORTS ON FILE`;
}
function drawTop(d) {
  const tb = document.querySelector("#top tbody");
  const max = Math.max(...d.top_visitors.map((v) => v.passes), 1);
  tb.replaceChildren(...d.top_visitors.map((v, i) => {
    const reg = el("td", { text: v.reg || up(v.hex) });
    if (v.military) reg.append(el("span", { class: "tag mil", text: "MIL" }));
    const op = el("td", { class: "dim" });
    if (v.operator) op.textContent = up(v.operator).slice(0, 28); else op.append(el("span", { class: "withheld", text: "NOT PUBLIC" }));
    const bar = el("span", { class: "barcell" }); bar.style.width = `${(v.passes / max) * 60}px`;
    const pc = el("td", { class: "n" }, bar, document.createTextNode(fmt(v.passes)));
    const typ = el("td", { text: v.type || "—" }); if (v.desc) typ.title = v.desc;
    return el("tr", {}, el("td", { class: "dim", text: String(i + 1).padStart(2, "0") }), reg, typ, op,
      el("td", { class: "dim", text: v.callsigns.join(" ") || "—" }), pc, el("td", { class: "n", text: fmt(v.days) }), el("td", { class: "n dim", text: ago(v.last_seen) }));
  }));
}
function drawLog(d) {
  const ol = document.getElementById("log");
  if (!d.notable.length) { ol.replaceChildren(el("li", {}, el("span", { class: "empty", text: "NO PRIORITY TRAFFIC IN THIS WINDOW" }))); return; }
  ol.replaceChildren(...d.notable.map((n) => {
    const emg = n.tag.startsWith("EMERGENCY");
    const who = el("div", { class: "lw", text: `${n.callsigns[0] || n.reg || "UNKNOWN"}${n.reg && n.callsigns[0] ? " · " + n.reg : ""}` });
    who.append(el("small", { text: `${n.desc || n.type || "type unknown"} · closest ${fmt1(n.closest_nm)} nm · low ${fmt(n.min_alt_ft)} ft` }));
    return el("li", {}, el("span", { class: "lt", text: up(dHour.format(new Date(n.first_seen))) }), who, el("span", { class: `lg ${emg ? "emg" : "mil"}`, text: n.tag }));
  }));
}

// ------------------------------------------------------------------ data loading
let days = "all", summary = null;
const main = document.getElementById("main");
async function loadSummary() {
  main.classList.add("loading");
  try {
    const r = await fetch(`/api/summary?days=${days}`);
    const d = await r.json();
    if (!r.ok) throw new Error(d.error || r.statusText);
    summary = d; renderAll(); setLink(true);
    document.getElementById("gen").textContent = `COMPILED ${up(dHour.format(new Date(d.generated)))}`;
    document.getElementById("window-label").textContent = days === "all"
      ? `ALL RECORDS SINCE ${up(dDay.format(new Date(d.window.start)))}` : `LAST ${days === "1" ? "24 HOURS" : days + " DAYS"}`;
  } catch (e) { setLink(false, e.message); console.error(e); }
  main.classList.remove("loading");
}
function renderAll() {
  if (!summary) return;
  drawKpis(summary); drawRun(summary); drawRepeat(summary); drawFreq(summary); drawHeat(summary);
  drawHBars("alt", summary.altitude.slice().reverse(), (r) => r.label, (r) => r.passes,
    (r) => ({ head: `LOWEST ALT ${r.label} FT`, rows: [{ color: C.red, value: fmt(r.passes), label: `passes · ${Math.round((r.passes / (summary.kpi.passes || 1)) * 100)}%` }] }), 84);
  drawHBars("types", summary.types, (r) => r.type, (r) => r.passes,
    (r) => ({ head: up(r.desc || r.type), rows: [{ color: C.red, value: fmt(r.passes), label: "passes" }] }), 64);
  drawTop(summary); drawLog(summary);
}
function setLink(ok, msg) {
  const p = document.getElementById("link");
  p.classList.toggle("ok", ok); p.classList.toggle("bad", !ok);
  document.getElementById("link-text").textContent = ok ? "UPLINK NOMINAL" : `UPLINK LOST${msg ? " · " + up(msg).slice(0, 40) : ""}`;
}
document.querySelectorAll("#range button").forEach((b) => b.addEventListener("click", () => {
  document.querySelectorAll("#range button").forEach((o) => { o.classList.toggle("on", o === b); o.setAttribute("aria-checked", String(o === b)); });
  days = b.dataset.days; loadSummary();
}));
document.querySelectorAll("#gran button").forEach((b) => b.addEventListener("click", () => {
  document.querySelectorAll("#gran button").forEach((o) => o.classList.toggle("on", o === b));
  gran = b.dataset.g; if (summary) drawRun(summary);
}));
let rt; new ResizeObserver(() => { clearTimeout(rt); rt = setTimeout(renderAll, 120); }).observe(main);

// clock
const clock = document.getElementById("clock");
document.getElementById("tz").textContent = `LOCAL · ${up(tzName)}`;
setInterval(() => { clock.textContent = new Date().toLocaleTimeString(undefined, { hour12: false }); }, 1000);

loadSummary();
setInterval(loadSummary, 120000);

// ------------------------------------------------------------------ radar + manifest
let radar = null;
async function loadLive() {
  try {
    const r = await fetch("/api/live");
    const d = await r.json();
    if (!r.ok) throw new Error(d.error || r.statusText);
    drawManifest(d);
    radar?.update(d);
    setLink(true);
  } catch (e) { setLink(false, e.message); }
}
function drawManifest(d) {
  const tb = document.querySelector("#contacts tbody");
  document.getElementById("contacts-count").textContent = `${d.contacts.length} IN RANGE`;
  tb.replaceChildren(...d.contacts.map((c) => {
    const id = el("td", { text: c.callsign || c.reg || up(c.hex) });
    if (c.squawk && EMERG.has(c.squawk)) id.append(el("span", { class: "tag emg", text: `SQ ${c.squawk}` }));
    else if (c.military) id.append(el("span", { class: "tag mil", text: "MIL" }));
    const tr = el("tr", {}, id, el("td", { class: "dim", text: c.type || "—" }),
      el("td", { class: "n", text: `${String(Math.round(c.bearing)).padStart(3, "0")}°` }),
      el("td", { class: "n", text: fmt1(c.range_nm) }),
      el("td", { class: "n", text: c.on_ground ? "GND" : fmt(c.alt_ft) }),
      el("td", { class: "n dim", text: fmt(c.gs_kt) }));
    tr.addEventListener("pointerenter", () => radar?.highlight(c.hex));
    tr.addEventListener("pointerleave", () => radar?.highlight(null));
    tr.dataset.hex = c.hex;
    return tr;
  }));
}

import("./radar.js").then((m) => {
  radar = m.createRadar(document.getElementById("radar"), { showTip, hideTip, C, EMERG, fmt, fmt1, up });
  loadLive();
}).catch((e) => {
  document.getElementById("radar").append(el("div", { class: "radar-empty", text: "RADAR OFFLINE · three.js failed to load" }));
  console.error(e);
  loadLive();
});
setInterval(loadLive, 10000);
