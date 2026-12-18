// Live 3D tactical display. Positions are bearing/range from the receiver
// (computed server-side), so no coordinates ever reach the browser.
import * as THREE from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { CSS2DRenderer, CSS2DObject } from "three/addons/renderers/CSS2DRenderer.js";

const R = 10;               // scene units for the outer ring
const ALT_SCALE = 1 / 9000; // scene units per foot (vertical exaggeration)
const SWEEP_RPS = 0.1;      // revolutions per second (6 rpm)

export function createRadar(host, ui) {
  const { C, EMERG } = ui;
  let radiusNm = 25;
  const nmToU = () => R / radiusNm;
  const pos = (brg, rng, alt) => {
    const b = (brg * Math.PI) / 180, r = rng * nmToU();
    return new THREE.Vector3(Math.sin(b) * r, Math.max(0, alt || 0) * ALT_SCALE, -Math.cos(b) * r);
  };

  // ---- renderers
  const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
  host.append(renderer.domElement);
  const labels = new CSS2DRenderer();
  labels.domElement.className = "c2d";
  Object.assign(labels.domElement.style, { position: "absolute", inset: "0" });
  host.append(labels.domElement);
  const hud = document.createElement("div");
  hud.className = "radar-hud";
  host.append(hud);

  const scene = new THREE.Scene();
  scene.fog = new THREE.Fog(0x040405, 22, 46);
  const camera = new THREE.PerspectiveCamera(42, 1, 0.1, 200);
  camera.position.set(0, 9.5, 15.5);
  const controls = new OrbitControls(camera, renderer.domElement);
  controls.target.set(0, 1.2, 0);
  controls.enableDamping = true;
  controls.dampingFactor = 0.08;
  controls.minDistance = 6;
  controls.maxDistance = 34;
  controls.maxPolarAngle = Math.PI * 0.49;
  controls.autoRotate = !matchMedia("(prefers-reduced-motion: reduce)").matches;
  controls.autoRotateSpeed = 0.35;
  controls.enablePan = false;

  const red = new THREE.Color(C.red);
  const lineMat = (opacity, color = red) => new THREE.LineBasicMaterial({ color, transparent: true, opacity, depthWrite: false });

  // ---- static grid
  const grid = new THREE.Group();
  scene.add(grid);
  const ringLabels = [];
  function buildGrid() {
    grid.clear();
    ringLabels.forEach((l) => l.removeFromParent());
    ringLabels.length = 0;
    // floor disc
    const disc = new THREE.Mesh(new THREE.CircleGeometry(R, 96), new THREE.MeshBasicMaterial({ color: 0x1a0605, transparent: true, opacity: 0.55, depthWrite: false }));
    disc.rotation.x = -Math.PI / 2;
    grid.add(disc);
    const step = radiusNm <= 15 ? 5 : radiusNm <= 40 ? 5 : 10;
    for (let nm = step; nm <= radiusNm + 0.01; nm += step) {
      const r = nm * nmToU();
      const pts = [];
      for (let i = 0; i <= 128; i++) { const a = (i / 128) * Math.PI * 2; pts.push(new THREE.Vector3(Math.sin(a) * r, 0, -Math.cos(a) * r)); }
      const outer = Math.abs(nm - radiusNm) < 0.01;
      grid.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints(pts), lineMat(outer ? 0.75 : 0.28)));
      const lbl = tag("ring-lbl", `${nm} NM`);
      lbl.position.copy(pos(135, nm, 0));
      grid.add(lbl); ringLabels.push(lbl);
    }
    // spokes + bearing ticks
    for (let b = 0; b < 360; b += 10) {
      const major = b % 30 === 0;
      const a = pos(b, major ? 0 : radiusNm * 0.96, 0), z = pos(b, radiusNm, 0);
      grid.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints([a, z]), lineMat(major ? 0.14 : 0.5)));
    }
    for (const [b, t] of [[0, "N"], [90, "E"], [180, "S"], [270, "W"]]) {
      const l = tag("card-lbl", t); l.position.copy(pos(b, radiusNm * 1.08, 0)); grid.add(l); ringLabels.push(l);
    }
    // altitude mast at the receiver
    const mastTop = 45000 * ALT_SCALE;
    grid.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(0, 0, 0), new THREE.Vector3(0, mastTop, 0)]), lineMat(0.35)));
    for (let ft = 10000; ft <= 40000; ft += 10000) {
      const y = ft * ALT_SCALE;
      grid.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(-0.18, y, 0), new THREE.Vector3(0.18, y, 0)]), lineMat(0.6)));
      const l = tag("ring-lbl", `FL${ft / 100}`); l.position.set(0.25, y, 0); grid.add(l); ringLabels.push(l);
    }
    // receiver marker
    const rx = new THREE.Mesh(new THREE.OctahedronGeometry(0.16), new THREE.MeshBasicMaterial({ color: C.bone, wireframe: true }));
    rx.position.y = 0.16;
    grid.add(rx);
  }
  function tag(cls, text) {
    const d = document.createElement("div");
    d.className = cls; d.textContent = text;
    return new CSS2DObject(d);
  }

  // ---- sweep: a fan of wedges fading behind the leading edge
  const sweep = new THREE.Group();
  scene.add(sweep);
  {
    const N = 36, span = Math.PI * 0.42;
    for (let i = 0; i < N; i++) {
      const a0 = -span * ((i + 1) / N), a1 = -span * (i / N);
      const g = new THREE.BufferGeometry();
      const v = [0, 0.01, 0];
      const segs = 4;
      for (let k = 0; k <= segs; k++) { const a = a0 + ((a1 - a0) * k) / segs; v.push(Math.sin(a) * R, 0.01, -Math.cos(a) * R); }
      const idx = [];
      for (let k = 1; k <= segs; k++) idx.push(0, k, k + 1);
      g.setAttribute("position", new THREE.Float32BufferAttribute(v, 3));
      g.setIndex(idx);
      const m = new THREE.MeshBasicMaterial({ color: red, transparent: true, opacity: 0.32 * Math.pow(1 - i / N, 2.2), side: THREE.DoubleSide, depthWrite: false, blending: THREE.AdditiveBlending });
      sweep.add(new THREE.Mesh(g, m));
    }
    const edge = new THREE.Line(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(0, 0.02, 0), new THREE.Vector3(0, 0.02, -R)]), lineMat(0.95));
    sweep.add(edge);
  }

  // ---- contacts
  const contacts = new THREE.Group();
  scene.add(contacts);
  let blips = [];          // { c, mesh, halo, hit, label, parts }
  let hovered = null, pinned = null;

  function colorFor(c) {
    if (c.squawk && EMERG.has(c.squawk)) return new THREE.Color(C.crit);
    if (c.military) return new THREE.Color(C.amber);
    return new THREE.Color(C.bone);
  }
  function disposeGroup(g) {
    g.traverse((o) => { o.geometry?.dispose(); if (o.material) [].concat(o.material).forEach((m) => m.dispose()); });
    g.children.slice().forEach((ch) => { ch.traverse((o) => o.isCSS2DObject && o.element.remove()); ch.removeFromParent(); });
  }

  function update(d) {
    if (d.radius_nm && d.radius_nm !== radiusNm) { radiusNm = d.radius_nm; buildGrid(); }
    disposeGroup(contacts);
    blips = [];
    for (const c of d.contacts) {
      const col = colorFor(c);
      const emg = c.squawk && EMERG.has(c.squawk);
      const p = pos(c.bearing, c.range_nm, c.on_ground ? 0 : c.alt_ft);
      const g = new THREE.Group();
      contacts.add(g);
      // trail
      if (c.trail && c.trail.length > 1) {
        const tp = c.trail.map(([b, r, a]) => pos(b, r, c.on_ground ? 0 : a));
        const geo = new THREE.BufferGeometry().setFromPoints(tp);
        const cols = [];
        tp.forEach((_, i) => { const k = 0.08 + 0.75 * (i / (tp.length - 1)); cols.push(col.r * k, col.g * k, col.b * k); });
        geo.setAttribute("color", new THREE.Float32BufferAttribute(cols, 3));
        g.add(new THREE.Line(geo, new THREE.LineBasicMaterial({ vertexColors: true, transparent: true, opacity: 0.9, blending: THREE.AdditiveBlending, depthWrite: false })));
      }
      // stalk + ground shadow
      const ground = new THREE.Vector3(p.x, 0.005, p.z);
      g.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints([ground, p]), lineMat(0.22, col)));
      const shadow = new THREE.Mesh(new THREE.RingGeometry(0.07, 0.11, 20), new THREE.MeshBasicMaterial({ color: col, transparent: true, opacity: 0.45, side: THREE.DoubleSide, depthWrite: false }));
      shadow.rotation.x = -Math.PI / 2; shadow.position.copy(ground);
      g.add(shadow);
      // heading vector: 30 seconds ahead at current ground speed
      if (c.track_deg != null && c.gs_kt) {
        const nm = c.gs_kt / 120, t = (c.track_deg * Math.PI) / 180, u = nm * nmToU();
        const tip = p.clone().add(new THREE.Vector3(Math.sin(t) * u, 0, -Math.cos(t) * u));
        g.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints([p, tip]), lineMat(0.85, col)));
      }
      // blip
      const mesh = new THREE.Mesh(new THREE.SphereGeometry(0.085, 14, 10), new THREE.MeshBasicMaterial({ color: col, transparent: true }));
      mesh.position.copy(p);
      const halo = new THREE.Mesh(new THREE.SphereGeometry(0.2, 14, 10), new THREE.MeshBasicMaterial({ color: col, transparent: true, opacity: 0.18, blending: THREE.AdditiveBlending, depthWrite: false }));
      halo.position.copy(p);
      const hit = new THREE.Mesh(new THREE.SphereGeometry(0.42, 8, 6), new THREE.MeshBasicMaterial({ visible: false }));
      hit.position.copy(p);
      g.add(mesh, halo, hit);
      // label
      const div = document.createElement("div");
      div.className = `blip-lbl${emg ? " emg" : c.military ? " mil" : ""}`;
      div.textContent = c.callsign || c.reg || ui.up(c.hex);
      const sm = document.createElement("small");
      sm.textContent = c.on_ground ? "GND" : c.alt_ft != null ? `FL${String(Math.round(c.alt_ft / 100)).padStart(3, "0")}` : "ALT —";
      div.append(sm);
      const label = new CSS2DObject(div);
      label.position.copy(p);
      g.add(label);
      hit.userData.idx = blips.length;
      blips.push({ c, mesh, halo, hit, label, emg });
    }
    hud.replaceChildren();
    const line = (k, v) => { const d = document.createElement("div"); d.append(document.createTextNode(k + " ")); const b = document.createElement("b"); b.textContent = v; d.append(b); hud.append(d); };
    line("RANGE", `${radiusNm} NM`);
    line("CONTACTS", String(d.contacts.length));
    line("SWEEP", `${Math.round(SWEEP_RPS * 60)} RPM`);
    line("UPDATED", new Date(d.generated).toLocaleTimeString(undefined, { hour12: false }));
    document.getElementById("radar-meta").textContent = d.located ? `${d.contacts.length} CONTACTS · REFRESH 10S` : "RECEIVER POSITION NOT CONFIGURED";
  }

  function highlight(hex) { pinned = hex; }

  // ---- hover
  const ray = new THREE.Raycaster(), mouse = new THREE.Vector2();
  renderer.domElement.addEventListener("pointermove", (ev) => {
    const r = renderer.domElement.getBoundingClientRect();
    mouse.set(((ev.clientX - r.left) / r.width) * 2 - 1, -((ev.clientY - r.top) / r.height) * 2 + 1);
    ray.setFromCamera(mouse, camera);
    const hit = ray.intersectObjects(blips.map((b) => b.hit))[0];
    const b = hit ? blips[hit.object.userData.idx] : null;
    hovered = b ? b.c.hex : null;
    renderer.domElement.style.cursor = b ? "pointer" : "grab";
    if (!b) return ui.hideTip();
    const c = b.c;
    const rows = [
      { value: c.on_ground ? "GROUND" : `${ui.fmt(c.alt_ft)} ft`, label: "altitude" },
      { value: `${ui.fmt1(c.range_nm)} nm`, label: `bearing ${String(Math.round(c.bearing)).padStart(3, "0")}°` },
      { value: c.gs_kt != null ? `${ui.fmt(c.gs_kt)} kt` : "—", label: c.track_deg != null ? `track ${String(Math.round(c.track_deg)).padStart(3, "0")}°` : "ground speed" },
    ];
    if (c.squawk) rows.push({ value: c.squawk, label: b.emg ? "EMERGENCY SQUAWK" : "squawk" });
    if (c.desc) rows.push({ value: "", label: c.desc });
    if (c.operator) rows.push({ value: "", label: c.operator });
    ui.showTip(ev, `${c.callsign || c.reg || ui.up(c.hex)} · ${c.reg || ""} ${c.type || ""}`.trim(), rows);
  });
  renderer.domElement.addEventListener("pointerleave", () => { hovered = null; ui.hideTip(); });

  // ---- loop
  function resize() {
    const w = host.clientWidth, h = host.clientHeight;
    renderer.setSize(w, h, false);
    renderer.domElement.style.width = `${w}px`; renderer.domElement.style.height = `${h}px`;
    labels.setSize(w, h);
    camera.aspect = w / h; camera.updateProjectionMatrix();
  }
  new ResizeObserver(resize).observe(host);
  resize();
  buildGrid();

  const clock = new THREE.Clock();
  function frame() {
    const t = clock.getElapsedTime();
    const theta = (t * SWEEP_RPS * 360) % 360;
    sweep.rotation.y = (-theta * Math.PI) / 180;
    for (const b of blips) {
      // brighten as the beam passes, then decay over most of a revolution
      const behind = (theta - b.c.bearing + 360) % 360;
      let k = 0.4 + 0.6 * Math.exp(-behind / 110);
      const focus = hovered === b.c.hex || pinned === b.c.hex;
      if (b.emg) k = Math.max(k, 0.6 + 0.4 * Math.abs(Math.sin(t * 5)));
      if (focus) k = 1;
      b.mesh.material.opacity = k;
      b.halo.material.opacity = 0.1 + 0.3 * k;
      const sc = focus ? 2.2 : 1 + 0.5 * Math.exp(-behind / 25);
      b.halo.scale.setScalar(sc);
      b.label.element.style.opacity = String(focus ? 1 : 0.35 + 0.65 * k);
    }
    controls.update();
    renderer.render(scene, camera);
    labels.render(scene, camera);
    requestAnimationFrame(frame);
  }
  frame();

  return { update, highlight };
}
