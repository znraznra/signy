// Signy front end. Plain ES modules, no build step. The Rust backend does all PDF work.
import * as pdfjs from "./vendor/pdf.mjs";

pdfjs.GlobalWorkerOptions.workerSrc = new URL("./vendor/pdf.worker.mjs", import.meta.url).href;

const T = window.__TAURI__;
if (!T) {
  document.body.insertAdjacentHTML(
    "afterbegin",
    '<p style="padding:12px;background:#fdf3f2">Open Signy as the desktop app. The browser preview cannot reach the Rust backend.</p>'
  );
}
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const openDialog = (options) => invoke("plugin:dialog|open", { options });
const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

const KIND_LABEL = { signature: "Signature", initials: "Initials", date: "Date", text: "Text", checkbox: "Checkbox" };
const DEFAULT_SIZE = { signature: [0.24, 0.06], initials: [0.1, 0.05], date: [0.16, 0.035], text: [0.24, 0.035], checkbox: [0.025, 0] };
const PALETTE = ["#2f6fb3", "#b35c00", "#1f7a4d", "#7a3fb3", "#b3261e"];
// Typed signatures use the same font as the PDFs, so every character is drawn as typed.

const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
let seq = 0;
const newId = () => "f" + Date.now().toString(36) + (seq++).toString(36);
const todayText = () => new Date().toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric", numberingSystem: "latn" });
const baseName = (p) => p.split(/[\\/]/).pop();
const stem = (p) => baseName(p).replace(/\.[^.]+$/, "");

// A date field with no fixed default is stamped with the day it is signed, so
// saved templates never carry a stale date.
const textDefault = (f) => f.defaultValue ?? (f.kind === "date" ? todayText() : "");

// Anything that slips past a handler is shown rather than failing silently.
window.addEventListener("unhandledrejection", (e) => setStatus(String(e.reason?.message ?? e.reason), true));
window.addEventListener("error", (e) => setStatus(`Something went wrong: ${e.message}`, true));

function setStatus(text, isError = false) {
  const el = $("#status");
  el.textContent = text;
  el.style.color = isError ? "#ffd2cf" : "";
}

// ---------------------------------------------------------------- state
const S = {
  mode: "sign",
  docs: [],
  active: 0,
  signers: ["Signer 1"],
  signer: "Signer 1",
  captured: {}, // signer -> { signature?: {dataUrl,id}, initials?: {dataUrl,id} }
  selSign: null,
  outDir: null,
  library: [],
};
const B = {
  doc: null, // the document on screen: { path, name, pdf, pages, fields, values }
  layout: { fields: [], values: {} }, // kept while no document is on screen
  ticket: 0,
  inputs: [], // document paths
  rows: [],
  headers: [],
  captured: {}, // kind -> {dataUrl,id}
  outDir: null,
  selBatch: null,
};

const signerColor = (name) => PALETTE[Math.max(0, S.signers.indexOf(name)) % PALETTE.length];

// The value a field will be signed with. Signature and initials come from the
// capture for that signer; text, date and checkbox come from the document.
function valueFor(doc, f, cap) {
  if (f.kind === "signature" || f.kind === "initials") {
    const c = cap?.[f.kind];
    return c ? { type: "image", data: c.dataUrl } : null;
  }
  const v = doc.values[f.id];
  // An emptied text box, or an unticked required box, counts as not filled.
  if (v?.type === "text") return v.value ? v : null;
  if (v?.type === "checkbox") return v.checked || !f.required ? v : null;
  if (f.kind === "checkbox") return f.defaultValue === "checked" ? { type: "checkbox", checked: true } : null;
  const text = textDefault(f);
  return text ? { type: "text", value: text } : null;
}

// ---------------------------------------------------------------- viewer
class Viewer {
  constructor(el, opts) {
    this.el = el;
    this.o = opts;
    this.doc = null;
    this.zoom = 1;
    this.tool = null;
    this.sel = null;
    this.pages = [];
    this.cur = 0;
    this.drag = null;
    this.token = 0;
    this.empty = el.querySelector(".empty");
    this.io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) if (e.isIntersecting) this.renderPage(this.pages[+e.target.dataset.idx]);
      },
      { root: el, rootMargin: "700px 0px" }
    );
    el.addEventListener("pointerdown", (e) => this.down(e));
    el.addEventListener("pointermove", (e) => this.move(e));
    el.addEventListener("pointerup", (e) => this.up(e));
    el.addEventListener("pointercancel", (e) => this.up(e));
    el.addEventListener("scroll", () => this.updatePageInfo());
  }

  async load(doc) {
    const token = ++this.token;
    this.io.disconnect();
    this.doc = doc;
    this.sel = null;
    this.pages = [];
    this.el.innerHTML = "";
    if (!doc) {
      if (this.tool) {
        this.setTool(null);
        this.o.onToolDone?.();
      }
      if (this.empty) this.el.append(this.empty);
      this.o.onPage?.(0, 0);
      return;
    }
    for (let i = 0; i < doc.pdf.numPages; i++) {
      const page = await doc.pdf.getPage(i + 1);
      if (token !== this.token) return;
      const vp = page.getViewport({ scale: 1 });
      const wrap = document.createElement("div");
      wrap.className = this.tool ? "page placing" : "page";
      wrap.dataset.idx = String(i);
      const canvas = document.createElement("canvas");
      const overlay = document.createElement("div");
      overlay.className = "overlay";
      wrap.append(canvas, overlay);
      this.el.append(wrap);
      const p = { idx: i, page, w1: vp.width, h1: vp.height, wrap, canvas, overlay, rendered: false, task: null };
      this.pages.push(p);
      this.sizePage(p);
      this.io.observe(wrap);
    }
    this.renderOverlays();
    this.updatePageInfo();
  }

  sizePage(p) {
    p.wrap.style.width = p.w1 * this.zoom + "px";
    p.wrap.style.height = p.h1 * this.zoom + "px";
  }

  async renderPage(p) {
    if (!p || p.rendered) return;
    p.rendered = true;
    const dpr = window.devicePixelRatio || 1;
    const vp = p.page.getViewport({ scale: this.zoom * dpr });
    p.canvas.width = Math.floor(vp.width);
    p.canvas.height = Math.floor(vp.height);
    p.canvas.style.width = vp.width / dpr + "px";
    p.canvas.style.height = vp.height / dpr + "px";
    p.task = p.page.render({ canvasContext: p.canvas.getContext("2d"), viewport: vp });
    try {
      await p.task.promise;
    } catch (_) {
      p.rendered = false; // cancelled by a zoom change
    }
  }

  setZoom(z) {
    this.zoom = clamp(z, 0.4, 3);
    for (const p of this.pages) {
      p.task?.cancel();
      p.rendered = false;
      this.sizePage(p);
      this.io.unobserve(p.wrap);
      this.io.observe(p.wrap);
    }
    this.o.onZoom?.(this.zoom);
    this.renderOverlays();
  }

  // Scrolls only the viewer. scrollIntoView would also shift the window itself.
  goto(i) {
    const idx = clamp(i, 0, this.pages.length - 1);
    const p = this.pages[idx];
    if (!p) return;
    const top = p.wrap.getBoundingClientRect().top - this.el.getBoundingClientRect().top + this.el.scrollTop - 18;
    this.el.scrollTo({ top });
    this.cur = idx;
    this.o.onPage?.(idx + 1, this.pages.length);
  }

  updatePageInfo() {
    if (!this.pages.length) return this.o.onPage?.(0, 0);
    const top = this.el.getBoundingClientRect().top;
    let idx = 0;
    this.pages.forEach((p, i) => {
      if (p.wrap.getBoundingClientRect().top - top <= 60) idx = i;
    });
    // A short last page can never reach the top, so the bottom of the scroll counts as the last page.
    const atEnd = this.el.scrollTop > 0 && this.el.scrollTop + this.el.clientHeight >= this.el.scrollHeight - 2;
    if (atEnd) idx = this.pages.length - 1;
    this.cur = idx;
    this.o.onPage?.(idx + 1, this.pages.length);
  }

  setTool(kind) {
    this.tool = kind;
    for (const p of this.pages) p.wrap.classList.toggle("placing", !!kind);
  }

  field(id) {
    return this.doc?.fields.find((f) => f.id === id);
  }

  select(id) {
    this.sel = id;
    this.renderOverlays();
    this.o.onSelect?.(id);
  }

  removeSelected() {
    if (!this.doc || !this.sel) return;
    this.doc.fields = this.doc.fields.filter((f) => f.id !== this.sel);
    this.sel = null;
    this.renderOverlays();
    this.o.onChange?.();
  }

  renderOverlays() {
    for (const p of this.pages) this.renderOverlay(p);
  }

  renderOverlay(p) {
    p.overlay.innerHTML = "";
    if (!this.doc) return;
    for (const f of this.doc.fields.filter((x) => x.page === p.idx)) {
      const el = document.createElement("div");
      const filled = this.o.isFilled?.(this.doc, f);
      el.className = `field ${f.kind}${f.id === this.sel ? " selected" : ""}${filled ? " filled" : ""}`;
      el.dataset.id = f.id;
      el.style.left = f.x * 100 + "%";
      el.style.top = f.y * 100 + "%";
      el.style.width = f.w * 100 + "%";
      el.style.height = f.h * 100 + "%";
      el.style.setProperty("--c", this.o.colorFor(f.signer));
      const extra = this.o.fieldLabel?.(f) ?? f.signer;
      el.innerHTML = `<span class="tag">${esc(KIND_LABEL[f.kind])}${extra ? " · " + esc(extra) : ""}</span><span class="handle"></span>
        <button type="button" class="remove" tabindex="-1" title="Remove this field" aria-label="Remove ${KIND_LABEL[f.kind]} field">×</button>`;
      p.overlay.append(el);
      const value = this.o.preview?.(this.doc, f);
      if (value) this.drawPreview(p, f, el, value);
    }
  }

  // Shows the value inside the box the way render.rs will stamp it on the PDF.
  drawPreview(p, f, el, value) {
    el.classList.add("previewing");
    el.style.setProperty("--z", this.zoom);
    const stamp = document.createElement(value.type === "image" ? "img" : "span");
    stamp.className = `stamp stamp-${value.type}`;
    if (value.type === "image") {
      stamp.src = value.data;
      stamp.alt = "";
      stamp.draggable = false;
    } else if (value.type === "text") {
      stamp.textContent = value.value;
    } else if (value.checked) {
      stamp.classList.add("on");
    }
    el.prepend(stamp);
    if (value.type !== "text") return;
    // Same sizing rule as the PDF: 60% of the box height, at most 14pt, shrunk to fit the width.
    let size = Math.max(4, Math.min(f.h * p.h1 * 0.6, 14));
    stamp.style.fontSize = size * this.zoom + "px";
    const room = (f.w * p.w1 - 4) * this.zoom;
    if (room > 0 && stamp.offsetWidth > room) stamp.style.fontSize = Math.max(4, (size * room) / stamp.offsetWidth) * this.zoom + "px";
  }

  // Selects a field and brings that field, not just its page, to the middle of the viewer.
  reveal(id) {
    this.select(id);
    const el = this.el.querySelector(`.field[data-id="${id}"]`);
    if (!el) return;
    const box = el.getBoundingClientRect();
    const view = this.el.getBoundingClientRect();
    this.el.scrollTo({
      top: this.el.scrollTop + box.top - view.top - (view.height - box.height) / 2,
      left: this.el.scrollLeft + box.left - view.left - (view.width - box.width) / 2,
    });
    el.classList.add("flash");
  }

  norm(p, e) {
    const r = p.wrap.getBoundingClientRect();
    return { u: clamp((e.clientX - r.left) / r.width, 0, 1), v: clamp((e.clientY - r.top) / r.height, 0, 1) };
  }

  pageFor(e) {
    const wrap = e.target.closest?.(".page");
    return wrap ? this.pages[+wrap.dataset.idx] : null;
  }

  down(e) {
    if (e.button !== 0 || !this.doc) return;
    const p = this.pageFor(e);
    if (!p) return;
    const handle = e.target.closest(".handle");
    const el = e.target.closest(".field");
    if (el && e.target.closest(".remove")) {
      this.sel = el.dataset.id;
      this.removeSelected();
      this.o.onSelect?.(null);
      e.preventDefault();
      return;
    }
    if (handle && el) {
      const f = this.field(el.dataset.id);
      this.select(f.id);
      this.drag = { mode: "resize", f, p };
    } else if (el) {
      const f = this.field(el.dataset.id);
      this.select(f.id);
      const n = this.norm(p, e);
      this.drag = { mode: "move", f, p, ox: n.u - f.x, oy: n.v - f.y };
    } else if (this.tool) {
      const n = this.norm(p, e);
      this.drag = { mode: "create", p, u0: n.u, v0: n.v, u1: n.u, v1: n.v };
    } else {
      this.select(null);
      return;
    }
    p.wrap.setPointerCapture(e.pointerId);
    e.preventDefault();
  }

  move(e) {
    const d = this.drag;
    if (!d) return;
    const n = this.norm(d.p, e);
    if (d.mode === "create") {
      d.u1 = n.u;
      d.v1 = n.v;
      this.showPreview(d);
    } else if (d.mode === "move") {
      d.f.x = clamp(n.u - d.ox, 0, 1 - d.f.w);
      d.f.y = clamp(n.v - d.oy, 0, 1 - d.f.h);
      this.renderOverlay(d.p);
    } else if (d.mode === "resize") {
      const box = d.f.kind === "checkbox";
      const maxW = box ? Math.min(1 - d.f.x, ((1 - d.f.y) * d.p.h1) / d.p.w1) : 1 - d.f.x;
      d.f.w = clamp(n.u - d.f.x, 0.02, maxW);
      d.f.h = box ? (d.f.w * d.p.w1) / d.p.h1 : clamp(n.v - d.f.y, 0.01, 1 - d.f.y);
      this.renderOverlay(d.p);
    }
  }

  showPreview(d) {
    let box = d.p.overlay.querySelector(".preview");
    if (!box) {
      box = document.createElement("div");
      box.className = "field preview";
      box.style.borderStyle = "solid";
      d.p.overlay.append(box);
    }
    box.style.left = Math.min(d.u0, d.u1) * 100 + "%";
    box.style.top = Math.min(d.v0, d.v1) * 100 + "%";
    box.style.width = Math.abs(d.u1 - d.u0) * 100 + "%";
    box.style.height = Math.abs(d.v1 - d.v0) * 100 + "%";
    box.style.setProperty("--c", this.o.colorFor(this.o.signer()));
  }

  up() {
    const d = this.drag;
    if (!d) return;
    this.drag = null;
    if (d.mode !== "create") {
      this.o.onChange?.();
      return;
    }
    d.p.overlay.querySelector(".preview")?.remove();
    let w = Math.abs(d.u1 - d.u0);
    let h = Math.abs(d.v1 - d.v0);
    let x = Math.min(d.u0, d.u1);
    let y = Math.min(d.v0, d.v1);
    const kind = this.tool;
    if (w < 0.01 || h < 0.008) {
      // A plain click places a field at the default size.
      const [dw, dh] = DEFAULT_SIZE[kind];
      w = dw;
      h = dh || (dw * d.p.w1) / d.p.h1;
      x = clamp(d.u0, 0, 1 - w);
      y = clamp(d.v0, 0, 1 - h);
    } else if (kind === "checkbox") {
      const side = Math.min(w * d.p.w1, h * d.p.h1);
      w = side / d.p.w1;
      h = side / d.p.h1;
    }
    const f = {
      id: newId(),
      kind,
      page: d.p.idx,
      x,
      y,
      w,
      h,
      signer: this.o.signer(),
      required: kind === "signature" || kind === "initials",
      dataKey: null,
      defaultValue: null,
    };
    this.doc.fields.push(f);
    this.sel = f.id;
    this.o.onSelect?.(f.id);
    this.o.onChange?.();
  }
}

// ---------------------------------------------------------------- documents
async function openPdf(path) {
  const buf = await invoke("read_pdf", { path });
  const pdf = await pdfjs.getDocument({ data: new Uint8Array(buf) }).promise;
  return { path, name: baseName(path), pdf, pages: pdf.numPages, fields: [], values: {} };
}

async function openAll(paths) {
  const opened = [];
  for (const p of paths) {
    try {
      opened.push(await openPdf(p));
    } catch (err) {
      setStatus(`Could not open ${baseName(p)}: ${err}`, true);
    }
  }
  return opened;
}

// ---------------------------------------------------------------- sign workspace
const signViewer = new Viewer($("#viewer"), {
  signer: () => S.signer,
  colorFor: (signer) => signerColor(signer),
  isFilled: (doc, f) => !!valueFor(doc, f, S.captured[f.signer]),
  preview: (doc, f) => valueFor(doc, f, S.captured[f.signer]),
  fieldLabel: (f) => f.signer,
  onSelect: (id) => {
    S.selSign = id;
    renderInspector();
  },
  onChange: () => renderSign(),
  onToolDone: () => renderToolButtons(),
  onPage: (n, t) => ($("#pageInfo").textContent = t ? `Page ${n} of ${t}` : "No document"),
  onZoom: (z) => ($("#zoomInfo").textContent = Math.round(z * 100) + "%"),
});

const curDoc = () => S.docs[S.active];

function renderSign() {
  renderDocList();
  renderSigners();
  renderInspector();
  renderFillList();
  renderQuick();
  renderFinishMsg();
  signViewer.renderOverlays();
}

function renderDocList() {
  $("#docList").innerHTML = S.docs
    .map(
      (d, i) => `<li class="${i === S.active ? "active" : ""}" data-i="${i}">
        <span class="name" title="${esc(d.path)}">${esc(d.name)}</span>
        <span class="muted">${d.pages}p · ${d.fields.length}f</span>
        <button class="x" data-rm="${i}" aria-label="Remove ${esc(d.name)}">×</button></li>`
    )
    .join("");
  $("#docHint").textContent = S.docs.length
    ? `${S.docs.length} document${S.docs.length > 1 ? "s" : ""}. Use the tools above the page to place fields.`
    : "No documents yet.";
  $("#btnTplSave").disabled = !curDoc()?.fields.length;
}

function renderToolButtons() {
  $$("#view-sign .tool").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.tool === signViewer.tool)));
  $$("#view-batch .tool").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.tool === batchViewer.tool)));
  $("#view-sign .tool-done").classList.toggle("hidden", !signViewer.tool);
  $("#view-batch .tool-done").classList.toggle("hidden", !batchViewer.tool);
}

// A field tool stays on, so several fields can be placed in a row, until the user stops it.
function stopPlacing() {
  signViewer.setTool(null);
  batchViewer.setTool(null);
  renderToolButtons();
}

function renderSigners() {
  $("#signerSelect").innerHTML = S.signers.map((s) => `<option ${s === S.signer ? "selected" : ""}>${esc(s)}</option>`).join("");
  $("#signerName").value = S.signer;
  $("#activeSignerName").textContent = S.signer;
}

// Takes a chosen signature or initials off the page again. One choice fills every
// field of that kind for the signer, so removing it empties all of them.
function unsign(signer, kind) {
  delete S.captured[signer]?.[kind];
  renderSign();
  setStatus(`${KIND_LABEL[kind]} removed from ${signer}'s fields. The fields stay where they are.`);
}

function unsignBatch(kind) {
  delete B.captured[kind];
  renderBatch();
  setStatus(`${KIND_LABEL[kind]} removed. The fields stay where they are.`);
}

function renderInspector() {
  const box = $("#inspector");
  const f = curDoc()?.fields.find((x) => x.id === S.selSign);
  if (!f) {
    box.className = "inspector muted";
    box.textContent = "Click a field on the page to edit it.";
    return;
  }
  box.className = "inspector";
  const signerOpts = S.signers.map((s) => `<option ${s === f.signer ? "selected" : ""}>${esc(s)}</option>`).join("");
  box.innerHTML = `
    <div><strong>${KIND_LABEL[f.kind]}</strong> · page ${f.page + 1}</div>
    <label class="field-label">Signer <select id="insSigner" class="input">${signerOpts}</select></label>
    <label class="check"><input type="checkbox" id="insReq" ${f.required ? "checked" : ""}> Required</label>
    ${f.kind === "text" || f.kind === "date"
      ? `<label class="field-label">Default value <input id="insDef" class="input" value="${esc(f.defaultValue || "")}" placeholder="${f.kind === "date" ? "Date of signing" : ""}"></label>`
      : ""}
    ${f.kind === "checkbox"
      ? `<label class="check"><input type="checkbox" id="insDefChk" ${f.defaultValue === "checked" ? "checked" : ""}> Checked by default</label>`
      : ""}
    ${S.captured[f.signer]?.[f.kind] ? `<button id="insUnsign" class="btn ghost">Remove ${f.kind}</button>` : ""}
    <button id="insDelete" class="btn ghost">Delete field</button>`;
  $("#insSigner").onchange = (e) => {
    f.signer = e.target.value;
    renderSign();
  };
  $("#insReq").onchange = (e) => {
    f.required = e.target.checked;
    renderSign();
  };
  $("#insDef")?.addEventListener("change", (e) => {
    f.defaultValue = e.target.value || null;
    renderSign();
  });
  $("#insDefChk")?.addEventListener("change", (e) => {
    f.defaultValue = e.target.checked ? "checked" : null;
    renderSign();
  });
  $("#insUnsign")?.addEventListener("click", () => unsign(f.signer, f.kind));
  $("#insDelete").onclick = () => signViewer.removeSelected();
}

// Signature library items that have been used, most used first. Feeds the quick-access chips.
const frequentSignatures = () => S.library.filter((s) => s.useCount > 0).slice(0, 3);

function renderQuick() {
  const wrap = $("#quickSigs");
  if (!S.library.length) {
    wrap.innerHTML = `<span class="hint">No saved signatures yet. Use Choose… to draw, type or upload one.</span>`;
    return;
  }
  const chips = frequentSignatures();
  wrap.innerHTML = chips.length
    ? chips
        .map(
          (s, i) => `<button class="chip" data-quick="${i}" title="Used ${s.useCount} times">
            <img src="${s.dataUrl}" alt=""> ${esc(s.name)} <span class="muted">(${KIND_LABEL[s.kind]})</span></button>`
        )
        .join("")
    : `<span class="hint">Your most-used signatures will appear here.</span>`;
  $$("[data-quick]", wrap).forEach((b) => {
    b.onclick = () => {
      const s = chips[+b.dataset.quick];
      S.captured[S.signer] ??= {};
      S.captured[S.signer][s.kind] = { dataUrl: s.dataUrl, id: s.id };
      setStatus(`Applied ${s.name} for ${S.signer}.`);
      renderSign();
    };
  });
}

function renderFillList() {
  const box = $("#fillList");
  const items = [];
  S.docs.forEach((doc, di) => {
    for (const f of doc.fields.filter((x) => x.signer === S.signer)) items.push({ doc, di, f });
  });
  if (!items.length) {
    box.innerHTML = `<p class="hint">No fields for ${esc(S.signer)} yet. Place a field and set its signer in the inspector.</p>`;
    return;
  }
  const cap = S.captured[S.signer] || {};
  box.innerHTML = items
    .map(({ doc, f }) => {
      let control;
      if (f.kind === "signature" || f.kind === "initials") {
        const c = cap[f.kind];
        control = c
          ? `<div class="row gap"><img src="${c.dataUrl}" alt="" style="height:28px;max-width:120px;object-fit:contain"><span class="badge def">Signed</span>
               <button class="chip" data-choose="${f.kind}">Change</button>
               <button class="chip" data-unsign="${f.kind}">Remove</button></div>`
          : `<div class="row gap"><span class="badge">Not signed</span><button class="chip" data-choose="${f.kind}">Choose…</button></div>`;
      } else if (f.kind === "checkbox") {
        control = `<label class="check"><input type="checkbox" data-fill="${f.id}" ${valueFor(doc, f, null)?.checked ? "checked" : ""}> Checked</label>`;
      } else {
        const cur = doc.values[f.id]?.value ?? textDefault(f);
        control = `<input class="input" data-fill="${f.id}" value="${esc(cur)}" aria-label="${esc(KIND_LABEL[f.kind])} value">`;
      }
      return `<div class="fill-item">
        <div class="doc">${esc(doc.name)} · ${KIND_LABEL[f.kind]} · page ${f.page + 1}${f.required ? " · required" : ""}</div>
        ${control}
        <button class="chip" data-locate="${S.docs.indexOf(doc)}:${f.id}" style="margin-top:4px">Show on page</button>
      </div>`;
    })
    .join("");

  $$("[data-choose]", box).forEach((b) => {
    b.onclick = () =>
      openPicker(b.dataset.choose, S.signer, (sel) => {
        S.captured[S.signer] ??= {};
        S.captured[S.signer][b.dataset.choose] = sel;
        renderSign();
      });
  });
  $$("[data-unsign]", box).forEach((b) => (b.onclick = () => unsign(S.signer, b.dataset.unsign)));
  $$("[data-fill]", box).forEach((el) => {
    const id = el.dataset.fill;
    const doc = S.docs.find((d) => d.fields.some((f) => f.id === id));
    if (el.type === "checkbox") {
      el.onchange = () => {
        doc.values[id] = { type: "checkbox", checked: el.checked };
        signViewer.renderOverlays();
        renderFinishMsg();
      };
    } else {
      el.oninput = () => {
        doc.values[id] = { type: "text", value: el.value };
        signViewer.renderOverlays();
        renderFinishMsg();
      };
    }
  });
  $$("[data-locate]", box).forEach((b) => {
    b.onclick = async () => {
      const [di, id] = b.dataset.locate.split(":");
      if (+di !== S.active) await setActiveDoc(+di);
      signViewer.reveal(id);
    };
  });
}

function renderFinishMsg() {
  const missing = [];
  let filled = 0;
  for (const doc of S.docs) {
    for (const f of doc.fields) {
      if (valueFor(doc, f, S.captured[f.signer])) filled++;
      else if (f.required) missing.push(`${doc.name} p${f.page + 1} ${KIND_LABEL[f.kind]} (${f.signer})`);
    }
  }
  const msg = $("#finishMsg");
  msg.textContent = missing.length
    ? `Still needed: ${missing.slice(0, 3).join("; ")}${missing.length > 3 ? ` and ${missing.length - 3} more` : ""}.`
    : S.docs.length
      ? `${filled} field${filled === 1 ? "" : "s"} ready across ${S.docs.length} document${S.docs.length > 1 ? "s" : ""}.`
      : "Add a PDF to begin.";
  msg.style.color = missing.length ? "var(--warn)" : "";
}

async function setActiveDoc(i) {
  S.active = i;
  S.selSign = null;
  await signViewer.load(S.docs[i] || null);
  renderSign();
}

async function addDocs(paths) {
  const isNew = (p) => !S.docs.some((d) => d.path === p);
  const fresh = [...new Set(paths)].filter(isNew);
  if (!fresh.length) return setStatus("Those documents are already open.");
  const opened = await openAll(fresh);
  const added = opened.filter((d) => isNew(d.path));
  if (!added.length) return;
  const first = S.docs.length;
  S.docs.push(...added);
  await setActiveDoc(first);
  const failed = fresh.length - opened.length;
  setStatus(`${added.length} document${added.length > 1 ? "s" : ""} added.${failed ? ` ${failed} could not be opened.` : ""}`, failed > 0);
}

// ---------------------------------------------------------------- digital signature (PAdES)
const LEVELS = [
  ["B-B", "B-B: signature only, works offline"],
  ["B-T", "B-T: adds a trusted timestamp"],
  ["B-LT", "B-LT: adds proof for checking later"],
  ["B-LTA", "B-LTA: adds an archive timestamp"],
];
const TSA_KEY = "signy.timestampServer"; // an address only, never a password

// Asks every time. Resolves to null when cancelled.
function askPassword(fileName) {
  const dialog = $("#passDialog");
  const input = $("#passInput");
  $("#passFile").textContent = fileName;
  input.value = "";
  dialog.returnValue = "";
  dialog.showModal();
  input.focus();
  return new Promise((resolve) => {
    dialog.addEventListener(
      "close",
      () => {
        const value = dialog.returnValue === "ok" ? input.value : null;
        input.value = "";
        resolve(value);
      },
      { once: true }
    );
  });
}

// One set of certificate controls, used by both signing screens.
function digitalControls(host) {
  host.innerHTML = `
    <h2>Digital signature</h2>
    <select class="input" data-d="source" aria-label="Digital signature certificate">
      <option value="">None, seal only</option>
      <option value="file">Certificate file (.p12, .pfx)</option>
      <option value="store">Windows certificate or USB token</option>
    </select>
    <div class="row gap hidden" data-show="file">
      <input class="input" data-d="path" readonly placeholder="No certificate file">
      <button type="button" class="btn ghost" data-d="browse">Browse</button>
    </div>
    <div class="row gap hidden" data-show="store">
      <select class="input" data-d="thumbprint" aria-label="Windows certificate"></select>
      <button type="button" class="btn ghost" data-d="refresh">Refresh</button>
    </div>
    <p class="hint hidden" data-show="store" data-d="note"></p>
    <div class="hidden" data-show="any">
      <label>PAdES level
        <select class="input" data-d="level">${LEVELS.map(([v, t]) => `<option value="${v}">${t}</option>`).join("")}</select>
      </label>
      <div class="hidden" data-d="server">
        <label>Timestamp server
          <input class="input" data-d="url" type="url" placeholder="Address from your provider" autocomplete="off">
        </label>
        <p class="hint">Uses the internet. A fingerprint of the signature goes to this server, never the document.
          B-LT and B-LTA also download revocation lists from the certificate issuer.</p>
      </div>
    </div>`;
  const q = (name) => $(`[data-d="${name}"]`, host);
  const source = q("source");
  let path = "";

  const sync = () => {
    const chosen = source.value;
    $$("[data-show]", host).forEach((el) => {
      el.classList.toggle("hidden", el.dataset.show === "any" ? !chosen : el.dataset.show !== chosen);
    });
    q("server").classList.toggle("hidden", q("level").value === "B-B");
  };
  const loadStore = async () => {
    const list = q("thumbprint");
    const previous = list.value;
    const certs = await invoke("cert_list");
    list.innerHTML = certs
      .map((c) => `<option value="${esc(c.thumbprint)}">${esc(c.subject)} (${esc(c.issuer)})</option>`)
      .join("");
    if (certs.some((c) => c.thumbprint === previous)) list.value = previous;
    q("note").textContent = certs.length
      ? "Windows asks for your PIN if the certificate needs one."
      : "No signing certificate found. Plug in your token, check that its driver is installed, then Refresh.";
  };

  source.onchange = () => {
    sync();
    if (source.value === "store") loadStore();
  };
  q("level").onchange = sync;
  q("refresh").onclick = loadStore;
  q("browse").onclick = async () => {
    const picked = await openDialog({ multiple: false, filters: [{ name: "Certificate", extensions: ["p12", "pfx"] }] });
    if (picked) q("path").value = path = picked;
  };
  q("url").value = localStorage.getItem(TSA_KEY) ?? "";
  q("url").onchange = () => {
    const url = q("url").value.trim();
    localStorage.setItem(TSA_KEY, url);
    $$('.digital [data-d="url"]').forEach((input) => (input.value = url)); // both signing screens
  };

  return {
    chosen: () => source.value !== "",
    // What is still missing, or "" when ready.
    problem() {
      if (!source.value) return "";
      if (source.value === "file" && !path) return "Choose your certificate file.";
      if (source.value === "store" && !q("thumbprint").value) return "Choose a certificate.";
      const level = q("level").value;
      return level !== "B-B" && !q("url").value.trim() ? `Level ${level} needs a timestamp server address.` : "";
    },
    // What to send: null for no digital signature, undefined when the user cancelled.
    async request() {
      if (!source.value) return null;
      const req = { source: source.value, level: q("level").value, tsaUrl: q("url").value.trim() || null };
      if (req.source === "store") return { ...req, thumbprint: q("thumbprint").value };
      const password = await askPassword(baseName(path));
      return password === null ? undefined : { ...req, path, password };
    },
  };
}

const signDigital = digitalControls($("#digitalSign"));
const batchDigital = digitalControls($("#digitalBatch"));

// ---------------------------------------------------------------- finishing a session
function buildDocuments(docs, capOf) {
  const missing = [];
  const payload = docs.map((doc) => {
    const values = {};
    for (const f of doc.fields) {
      const v = valueFor(doc, f, capOf(f));
      if (v) values[f.id] = v;
      else if (f.required) missing.push(`${doc.name}: ${KIND_LABEL[f.kind]} on page ${f.page + 1}`);
    }
    // Only the signatures this document really uses are counted.
    const used = doc.fields.filter((f) => values[f.id]?.type === "image").map((f) => capOf(f)?.[f.kind]?.id);
    return { input: doc.path, fields: doc.fields, values, signatureIds: [...new Set(used.filter(Boolean))] };
  });
  return { payload, missing };
}

function signatureIdsFrom(capMaps) {
  const ids = new Set();
  for (const cap of capMaps) for (const kind of ["signature", "initials"]) if (cap?.[kind]?.id) ids.add(cap[kind].id);
  return [...ids];
}

function renderResults(box, results) {
  const rows = results
    .map((r) =>
      r.error
        ? `<div class="res err">${esc(baseName(r.input))}<div class="path">${esc(r.error)}</div></div>`
        : `<div class="res ok">${esc(baseName(r.output))}<div class="path">${esc(r.output)}</div>
             ${r.note ? `<div class="note">${esc(r.note)}</div>` : ""}
             <button class="chip" data-open="${esc(r.output)}">Show in folder</button></div>`
    )
    .join("");
  box.innerHTML = rows;
  $$("[data-open]", box).forEach((b) => (b.onclick = () => invoke("reveal_path", { path: b.dataset.open })));
}

async function pickFolder() {
  return (await openDialog({ directory: true, multiple: false, title: "Choose an output folder" })) || null;
}

async function finishSign() {
  if (!S.docs.length) return setStatus("Add a PDF first.", true);
  const { payload, missing } = buildDocuments(S.docs, (f) => S.captured[f.signer]);
  if (missing.length) {
    renderFinishMsg();
    return setStatus(`Fill the required fields first: ${missing[0]}`, true);
  }
  if (signDigital.problem()) return setStatus(signDigital.problem(), true);
  // A certificate signature needs no fields.
  if (!signDigital.chosen() && !payload.some((d) => Object.keys(d.values).length)) return setStatus("Nothing to sign yet.", true);
  S.outDir ??= await pickFolder();
  if (!S.outDir) return;
  $("#outDir").value = S.outDir;
  const signers = S.signers.filter((s) => payload.some((d) => d.fields.some((f) => f.signer === s && d.values[f.id])));
  const digital = await signDigital.request();
  if (digital === undefined) return;
  $("#btnFinish").disabled = true;
  setStatus("Signing…");
  try {
    const results = await invoke("sign_documents", {
      req: {
        documents: payload,
        signers,
        outputDir: S.outDir,
        appendCertificate: $("#appendCert").checked,
        digital,
      },
    });
    renderResults($("#results"), results);
    const ok = results.filter((r) => r.output).length;
    setStatus(`Signed ${ok} of ${results.length} document${results.length > 1 ? "s" : ""}.`);
    await loadLibrary();
  } catch (err) {
    setStatus(String(err), true);
  } finally {
    $("#btnFinish").disabled = false;
  }
}

// ---------------------------------------------------------------- batch workspace
const batchViewer = new Viewer($("#bViewer"), {
  signer: () => B.signer,
  colorFor: () => PALETTE[0],
  isFilled: (doc, f) => !!valueFor(doc, f, B.captured),
  // A CSV-mapped field previews the first row.
  preview: (doc, f) => {
    const cell = f.dataKey && B.rows[0]?.[f.dataKey];
    return cell ? { type: "text", value: cell } : valueFor(doc, f, B.captured);
  },
  fieldLabel: (f) => (f.dataKey ? `⇢ ${f.dataKey}` : ""),
  onSelect: (id) => {
    B.selBatch = id;
    renderBatchInspector();
  },
  onChange: () => renderBatch(),
  onToolDone: () => renderToolButtons(),
  onPage: (n, t) => ($("#bPageInfo").textContent = t ? `Page ${n} of ${t}` : "No document"),
  onZoom: (z) => ($("#bZoomInfo").textContent = Math.round(z * 100) + "%"),
});
B.signer = "Signer 1";

function renderBatch() {
  B.signer = $("#batchSigner").value.trim() || "Signer 1";
  renderBatchInputs();
  renderBatchInspector();
  renderBatchSig();
  const n = B.inputs.length;
  const sigFields = B.doc ? B.doc.fields.filter((f) => f.kind === "signature" || f.kind === "initials").length : 0;
  $("#btnBatchTplSave").disabled = !B.doc?.fields.length;
  $("#batchMsg").textContent =
    `${n} document${n === 1 ? "" : "s"}` +
    (B.rows.length ? ` · ${B.rows.length} CSV rows` : "") +
    (sigFields ? ` · ${sigFields} signature field${sigFields > 1 ? "s" : ""}` : "");
  batchViewer.renderOverlays();
}

function renderBatchInputs() {
  $("#batchInputs").innerHTML = B.inputs
    .map(
      (p, i) => `<li class="${p === B.doc?.path ? "active" : ""}" data-i="${i}"><span class="name" title="${esc(p)}">${esc(baseName(p))}</span>
        <button class="x" data-rm="${i}" aria-label="Remove ${esc(baseName(p))}">×</button></li>`
    )
    .join("");
  $("#batchDocHint").textContent = !B.inputs.length
    ? "No documents yet."
    : B.inputs.length > 1
      ? `${B.inputs.length} documents. Click one to see it with the fields on it.`
      : "";
  $("#csvInfo").textContent = B.headers.length ? `${B.rows.length} rows · columns: ${B.headers.join(", ")}` : "";
  $("#btnCsvClear").classList.toggle("hidden", !B.headers.length);
}

function renderBatchSig() {
  const quick = $("#batchQuick");
  const chips = frequentSignatures();
  quick.innerHTML =
    chips.map((s, i) => `<button class="chip" data-bq="${i}"><img src="${s.dataUrl}" alt=""> ${esc(s.name)}</button>`).join("") ||
    `<span class="hint">No frequently used signatures yet.</span>`;
  $$("[data-bq]", quick).forEach((b) => (b.onclick = () => {
    const s = chips[+b.dataset.bq];
    B.captured[s.kind] = { dataUrl: s.dataUrl, id: s.id };
    renderBatch();
  }));
  const needs = (kind) => !!B.doc?.fields.some((f) => f.kind === kind);
  $("#btnBatchPickInitials").classList.toggle("hidden", !needs("initials"));
  const ready = ["signature", "initials"].filter((k) => B.captured[k]);
  const info = $("#batchSigInfo");
  info.innerHTML = ready.length
    ? ready
        .map(
          (k) => `<span class="row gap"><img src="${B.captured[k].dataUrl}" alt="" style="height:28px;max-width:120px;object-fit:contain">
            <span class="badge def">${KIND_LABEL[k]} ready</span><button type="button" class="chip" data-bunsign="${k}">Remove</button></span>`
        )
        .join("")
    : "Choose a signature for the signature fields.";
  $$("[data-bunsign]", info).forEach((b) => (b.onclick = () => unsignBatch(b.dataset.bunsign)));
}

function renderBatchInspector() {
  const box = $("#bInspector");
  const f = B.doc?.fields.find((x) => x.id === B.selBatch);
  if (!f) {
    box.className = "inspector muted";
    box.textContent = "Click a field on the page to edit it.";
    return;
  }
  box.className = "inspector";
  const cols = B.headers.map((h) => `<option ${f.dataKey === h ? "selected" : ""}>${esc(h)}</option>`).join("");
  box.innerHTML = `
    <div><strong>${KIND_LABEL[f.kind]}</strong> · page ${f.page + 1}</div>
    <label class="check"><input type="checkbox" id="bReq" ${f.required ? "checked" : ""}> Required</label>
    ${f.kind === "text" || f.kind === "date"
      ? `<label class="field-label">Default value <input id="bDef" class="input" value="${esc(f.defaultValue || "")}" placeholder="${f.kind === "date" ? "Date of signing" : ""}"></label>
         <label class="field-label">CSV column
           <select id="bCsv" class="input"><option value="">None</option>${cols}</select></label>`
      : ""}
    ${f.kind === "checkbox"
      ? `<label class="check"><input type="checkbox" id="bDefChk" ${f.defaultValue === "checked" ? "checked" : ""}> Checked by default</label>`
      : ""}
    ${B.captured[f.kind] ? `<button id="bUnsign" class="btn ghost">Remove ${f.kind}</button>` : ""}
    <button id="bDelete" class="btn ghost">Delete field</button>`;
  const update = (change) => {
    change();
    renderBatch();
  };
  $("#bReq").onchange = (e) => update(() => (f.required = e.target.checked));
  $("#bDef")?.addEventListener("change", (e) => update(() => (f.defaultValue = e.target.value || null)));
  $("#bCsv")?.addEventListener("change", (e) => update(() => (f.dataKey = e.target.value || null)));
  $("#bDefChk")?.addEventListener("change", (e) => update(() => (f.defaultValue = e.target.checked ? "checked" : null)));
  $("#bUnsign")?.addEventListener("click", () => unsignBatch(f.kind));
  $("#bDelete").onclick = () => batchViewer.removeSelected();
}

// The fields belong to the whole batch, not to the document on screen, so they
// carry over when another document is shown.
async function showBatchDoc(path) {
  const ticket = ++B.ticket;
  let doc = null;
  if (path) {
    try {
      doc = await openPdf(path);
    } catch (err) {
      setStatus(`Could not open ${baseName(path)}: ${err}`, true);
    }
  }
  if (ticket !== B.ticket) return;
  // A file that will not open leaves the current one on screen.
  if (path && !doc && B.inputs.includes(B.doc?.path)) return;
  if (B.doc) B.layout = { fields: B.doc.fields, values: B.doc.values };
  B.doc = doc && Object.assign(doc, B.layout);
  B.selBatch = null;
  await batchViewer.load(B.doc);
  renderBatch();
}

async function addBatchInputs(paths) {
  B.inputs = [...new Set([...B.inputs, ...paths])];
  renderBatch();
  // Show the first one that opens, so there is a page to place fields on.
  for (let i = 0; i < B.inputs.length && !B.doc; i++) await showBatchDoc(B.inputs[i]);
}

async function removeBatchInput(i) {
  const [gone] = B.inputs.splice(i, 1);
  renderBatch();
  if (B.doc?.path === gone) await showBatchDoc(B.inputs[Math.min(i, B.inputs.length - 1)]);
}

async function runBatch() {
  if (!B.inputs.length) return setStatus("Add documents to sign.", true);
  if (!B.doc) return setStatus("None of these documents could be opened.", true);
  const fields = B.doc.fields;
  const sigFields = fields.filter((f) => f.kind === "signature" || f.kind === "initials");
  if (sigFields.some((f) => !B.captured[f.kind])) return setStatus("Choose a signature first.", true);
  if (!fields.length && !batchDigital.chosen()) return setStatus("Place at least one field on the page.", true);
  if (batchDigital.problem()) return setStatus(batchDigital.problem(), true);
  B.signer = $("#batchSigner").value.trim() || "Signer 1";
  for (const f of fields) {
    const where = `${KIND_LABEL[f.kind]} on page ${f.page + 1}`;
    if (f.dataKey && B.rows.length && !B.headers.includes(f.dataKey)) {
      return setStatus(`${where} uses the column “${f.dataKey}”, which this CSV does not have.`, true);
    }
    if (f.required && f.kind === "text" && !f.defaultValue && !(f.dataKey && B.rows.length)) {
      return setStatus(`${where} is required: give it a default value or a CSV column.`, true);
    }
    if (f.required && f.kind === "checkbox" && f.defaultValue !== "checked") {
      return setStatus(`${where} is required: tick “Checked by default”.`, true);
    }
  }
  B.outDir ??= await pickFolder();
  if (!B.outDir) return;
  $("#batchOut").value = B.outDir;

  // Base values: signature images and checkbox states, shared by every job.
  const base = {};
  for (const f of fields) {
    if ((f.kind === "signature" || f.kind === "initials") && B.captured[f.kind]) {
      base[f.id] = { type: "image", data: B.captured[f.kind].dataUrl };
    } else if (f.kind === "checkbox") {
      base[f.id] = { type: "checkbox", checked: f.defaultValue === "checked" };
    }
  }
  const template = fields.map((f) => ({
    ...f,
    signer: B.signer,
    defaultValue: f.kind === "date" ? textDefault(f) : f.defaultValue,
  }));
  const digital = await batchDigital.request();
  if (digital === undefined) return;
  $("#batchResults").innerHTML = "";
  const progress = $("#batchProgress");
  const bar = $("#batchBar");
  progress.classList.remove("hidden");
  bar.style.width = "0%";
  const unlisten = await T.event.listen("sign-progress", (e) => {
    const { done, total } = e.payload;
    bar.style.width = total ? `${Math.round((done / total) * 100)}%` : "0%";
  });
  $("#btnBatchRun").disabled = true;
  try {
    const results = await invoke("batch_sign", {
      req: {
        inputs: B.inputs,
        template,
        base,
        rows: B.rows,
        signers: [B.signer],
        outputDir: B.outDir,
        appendCertificate: $("#batchCert").checked,
        digital,
        signatureIds: signatureIdsFrom([Object.fromEntries(Object.entries(B.captured).filter(([kind]) => template.some((f) => f.kind === kind)))]),
      },
    });
    renderResults($("#batchResults"), results);
    const ok = results.filter((r) => r.output).length;
    setStatus(`Signed ${ok} of ${results.length} documents.`);
    await loadLibrary();
  } catch (err) {
    setStatus(String(err), true);
  } finally {
    unlisten();
    $("#btnBatchRun").disabled = false;
    setTimeout(() => progress.classList.add("hidden"), 1500);
  }
}

// ---------------------------------------------------------------- signature picker
let pick = { kind: "signature", tab: "frequent", sel: null, onPick: null, pad: null };
const dlg = $("#pickDialog");

function openPicker(kind, who, onPick) {
  const mine = S.library.filter((s) => s.kind === kind);
  const tab = mine.some((s) => s.useCount > 0) ? "frequent" : mine.length ? "library" : "draw";
  pick = { kind, tab, sel: null, onPick, pad: null };
  $("#pickTitle").textContent = kind === "initials" ? `Choose initials for ${who}` : `Choose a signature for ${who}`;
  renderPickTab();
  dlg.showModal();
}

const setPickUse = (enabled) => ($("#pickUse").disabled = !enabled);

function cardHtml(s) {
  return `<div class="card" data-id="${s.id}" role="button" tabindex="0">
    <div class="thumb"><img src="${s.dataUrl}" alt="${esc(s.name)}"></div>
    <div class="name">${esc(s.name)}</div>
    <div class="meta">${KIND_LABEL[s.kind]} · used ${s.useCount}×${s.isDefault ? ' · <span class="badge def">Default</span>' : ""}</div>
  </div>`;
}

function renderPickTab() {
  $$("[data-ptab]").forEach((b) => b.classList.toggle("active", b.dataset.ptab === pick.tab));
  const body = $("#pickBody");
  const ofKind = S.library.filter((s) => s.kind === pick.kind);
  setPickUse(false);
  pick.pad = null;
  pick.sel = null;

  if (pick.tab === "frequent" || pick.tab === "library") {
    const list = pick.tab === "frequent" ? ofKind.filter((s) => s.useCount > 0).slice(0, 8) : ofKind;
    if (!list.length) {
      body.innerHTML = `<p class="hint">${pick.tab === "frequent"
        ? "Nothing used yet. Pick from Library, or draw, type or upload one."
        : "Your library is empty. Draw, type or upload a signature."}</p>`;
      return;
    }
    body.innerHTML = `<div class="cards small">${list.map(cardHtml).join("")}</div>`;
    $$(".card", body).forEach((c) => {
      c.onclick = () => {
        const s = list.find((x) => x.id === c.dataset.id);
        pick.sel = { dataUrl: s.dataUrl, id: s.id };
        $$(".card", body).forEach((x) => x.classList.toggle("selected", x === c));
        setPickUse(true);
      };
      c.onkeydown = (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          c.click();
        }
      };
      c.ondblclick = () => confirmPick();
    });
    // The default for this kind comes pre-selected.
    const preferred = list.find((s) => s.isDefault);
    if (preferred) $(`.card[data-id="${preferred.id}"]`, body).click();
  } else if (pick.tab === "draw") {
    body.innerHTML = `
      <canvas id="pickPad" class="pad" width="520" height="180"></canvas>
      <div class="row gap"><button type="button" class="btn ghost" id="pickClear">Clear</button></div>
      <label class="check"><input type="checkbox" id="pickSave" checked> Save to library</label>
      <input id="pickName" class="input" placeholder="Name, e.g. My signature" maxlength="80">`;
    pick.pad = makePad($("#pickPad"));
    pick.pad.onChange = (has) => setPickUse(has);
    $("#pickClear").onclick = () => pick.pad.clear();
  } else if (pick.tab === "type") {
    body.innerHTML = `
      <input id="pickType" class="input" placeholder="Type your name" maxlength="60">
      <p id="pickWarn" class="warn-text"></p>
      <canvas id="pickPad" class="pad" width="520" height="180"></canvas>
      <label class="check"><input type="checkbox" id="pickSave" checked> Save to library</label>
      <input id="pickName" class="input" placeholder="Name, e.g. Typed signature" maxlength="80">`;
    const input = $("#pickType");
    const draw = async () => {
      const text = input.value;
      setPickUse(false);
      const bad = await missingIn(text);
      if (!input.isConnected || input.value !== text) return;
      $("#pickWarn").textContent = bad.length ? `The PDF font cannot draw ${bad.join(", ")}. Remove or replace them.` : "";
      await renderTyped($("#pickPad"), bad.length ? "" : text);
      if (input.isConnected && input.value === text) setPickUse(!!text.trim() && !bad.length);
    };
    $("#pickType").oninput = draw;
    pick.pad = { dataUrl: () => trimmedDataUrl($("#pickPad")) };
  } else if (pick.tab === "upload") {
    body.innerHTML = `
      <p class="hint">PNG or JPEG. Tick the box to make a white background transparent.</p>
      <label class="check"><input type="checkbox" id="pickWhite" checked> Make white background transparent</label>
      <button type="button" class="btn" id="pickChoose">Choose image…</button>
      <p id="pickUploadMsg" class="hint"></p>`;
    $("#pickChoose").onclick = async () => {
      const path = await openDialog({ multiple: false, filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg"] }] });
      if (!path) return;
      try {
        const view = await invoke("sig_upload", { path, name: stem(path), kind: pick.kind, removeWhite: $("#pickWhite").checked });
        await loadLibrary();
        pick.sel = { dataUrl: view.dataUrl, id: view.id };
        $("#pickUploadMsg").textContent = `Saved “${view.name}” to your library and selected it.`;
        setPickUse(true);
      } catch (err) {
        $("#pickUploadMsg").textContent = String(err);
      }
    };
  }
}

async function confirmPick() {
  let sel = pick.sel;
  if (pick.tab === "draw" || pick.tab === "type") {
    const dataUrl = pick.pad?.dataUrl();
    if (!dataUrl) return;
    setPickUse(false);
    sel = { dataUrl, id: null };
    if ($("#pickSave")?.checked) {
      const name = $("#pickName").value.trim() || `${KIND_LABEL[pick.kind]} ${new Date().toLocaleDateString()}`;
      try {
        const source = pick.tab === "draw" ? "drawn" : "typed";
        const view = await invoke("sig_create", { name, kind: pick.kind, source, dataUrl });
        sel = { dataUrl: view.dataUrl, id: view.id };
        await loadLibrary();
      } catch (err) {
        setPickUse(true);
        return setStatus(String(err), true);
      }
    }
  }
  if (!sel) return;
  dlg.close();
  pick.onPick?.(sel);
}

// Signature pad: draws on a transparent canvas and returns a trimmed PNG.
function makePad(canvas) {
  const ctx = canvas.getContext("2d");
  ctx.lineWidth = 3;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.strokeStyle = "#111";
  ctx.fillStyle = "#111";
  let drawing = false;
  let has = false;
  let last = null;
  const pos = (e) => {
    const r = canvas.getBoundingClientRect();
    return { x: ((e.clientX - r.left) * canvas.width) / r.width, y: ((e.clientY - r.top) * canvas.height) / r.height };
  };
  const pad = {
    onChange: null,
    clear() {
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      has = false;
      pad.onChange?.(false);
    },
    dataUrl: () => (has ? trimmedDataUrl(canvas) : null),
  };
  canvas.addEventListener("pointerdown", (e) => {
    drawing = true;
    canvas.setPointerCapture(e.pointerId);
    last = pos(e);
    ctx.beginPath();
    ctx.arc(last.x, last.y, 1.5, 0, Math.PI * 2);
    ctx.fill();
    has = true;
    pad.onChange?.(true);
  });
  canvas.addEventListener("pointermove", (e) => {
    if (!drawing) return;
    const p = pos(e);
    ctx.beginPath();
    ctx.moveTo(last.x, last.y);
    ctx.lineTo(p.x, p.y);
    ctx.stroke();
    last = p;
  });
  const end = () => (drawing = false);
  canvas.addEventListener("pointerup", end);
  canvas.addEventListener("pointercancel", end);
  return pad;
}

// Characters the embedded font cannot draw. Checked in Rust, against the same font the PDFs use.
async function missingIn(text) {
  if (!text.trim() || !T) return [];
  return invoke("text_check", { text });
}

// Typed signatures are drawn by the Rust side with the same bundled fonts the PDF uses,
// so the preview always matches the signed document. A newer call supersedes an older one.
let typedSeq = 0;
async function renderTyped(canvas, text) {
  const seq = ++typedSeq;
  const ctx = canvas.getContext("2d");
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  if (!text.trim()) return;
  const url = await invoke("text_signature", { text });
  const img = new Image();
  img.src = url;
  await img.decode();
  if (seq !== typedSeq) return;
  const scale = Math.min((canvas.width - 16) / img.width, (canvas.height - 16) / img.height);
  const w = img.width * scale;
  const h = img.height * scale;
  ctx.drawImage(img, (canvas.width - w) / 2, (canvas.height - h) / 2, w, h);
}

// Crops transparent margins so the signature fills its box.
function trimmedDataUrl(canvas) {
  const ctx = canvas.getContext("2d");
  const { data, width, height } = ctx.getImageData(0, 0, canvas.width, canvas.height);
  let x0 = width, y0 = height, x1 = -1, y1 = -1;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      if (data[(y * width + x) * 4 + 3] > 8) {
        if (x < x0) x0 = x;
        if (x > x1) x1 = x;
        if (y < y0) y0 = y;
        if (y > y1) y1 = y;
      }
    }
  }
  if (x1 < 0) return null;
  const pad = 6;
  x0 = Math.max(0, x0 - pad);
  y0 = Math.max(0, y0 - pad);
  x1 = Math.min(width - 1, x1 + pad);
  y1 = Math.min(height - 1, y1 + pad);
  const out = document.createElement("canvas");
  out.width = x1 - x0 + 1;
  out.height = y1 - y0 + 1;
  out.getContext("2d").drawImage(canvas, x0, y0, out.width, out.height, 0, 0, out.width, out.height);
  return out.toDataURL("image/png");
}

// ---------------------------------------------------------------- signature library view
async function loadLibrary() {
  S.library = await invoke("sig_list");
  renderQuick();
  renderBatchSig();
  renderSignatures();
}

function renderSignatures() {
  const freq = frequentSignatures();
  $("#sigFrequent").innerHTML = freq.length
    ? freq.map(cardHtml).join("")
    : `<p class="hint">Signatures you use will appear here, most used first.</p>`;
  const lib = $("#sigLibrary");
  if (!S.library.length) {
    lib.innerHTML = `<p class="hint">No saved signatures yet.</p>`;
    return;
  }
  lib.innerHTML = S.library
    .map(
      (s) => `<div class="card" data-id="${s.id}">
        <div class="thumb"><img src="${s.dataUrl}" alt="${esc(s.name)}"></div>
        <div class="name" data-name>${esc(s.name)}</div>
        <div class="meta">${KIND_LABEL[s.kind]} · used ${s.useCount}×${s.lastUsedAt ? " · last " + new Date(s.lastUsedAt).toLocaleDateString() : ""}
          ${s.isDefault ? ' · <span class="badge def">Default</span>' : ""}</div>
        <div class="acts">
          ${s.isDefault ? "" : `<button class="chip" data-act="default">Make default</button>`}
          <button class="chip" data-act="rename">Rename</button>
          <button class="chip" data-act="delete">Delete</button>
        </div>
      </div>`
    )
    .join("");
  $$("#sigLibrary [data-act]").forEach((b) => {
    const card = b.closest(".card");
    const id = card.dataset.id;
    b.onclick = async () => {
      try {
        if (b.dataset.act === "default") {
          await invoke("sig_set_default", { id });
          await loadLibrary();
        } else if (b.dataset.act === "delete") {
          // Tauri replaces window.confirm with an async version, so it must be awaited.
          if (!(await confirm("Delete this signature from your library?"))) return;
          await invoke("sig_delete", { id });
          await loadLibrary();
        } else if (b.dataset.act === "rename") {
          const nameEl = card.querySelector("[data-name]");
          const current = S.library.find((s) => s.id === id).name;
          nameEl.outerHTML = `<div class="row gap" data-name><input class="input" value="${esc(current)}" maxlength="80"><button class="chip">Save</button></div>`;
          const row = card.querySelector("[data-name]");
          const input = row.querySelector("input");
          const save = async () => {
            try {
              await invoke("sig_rename", { id, name: input.value.trim() || current });
              await loadLibrary();
            } catch (err) {
              setStatus(String(err), true);
            }
          };
          row.querySelector("button").onclick = save;
          input.onkeydown = (e) => {
            if (e.key === "Enter") save();
            if (e.key === "Escape") renderSignatures();
          };
          input.select();
        }
      } catch (err) {
        setStatus(String(err), true);
      }
    };
  });
}

const createPad = makePad($("#padCanvas"));
async function refreshTypePreview() {
  const text = $("#typeText").value;
  const bad = await missingIn(text);
  $("#typeWarn").textContent = bad.length ? `The PDF font cannot draw ${bad.join(", ")}. Remove or replace them.` : "";
  await renderTyped($("#typePreview"), bad.length ? "" : text);
}
$("#typeText").addEventListener("input", refreshTypePreview);
$("#padClear").onclick = () => createPad.clear();
$$("[data-pad]").forEach((b) => (b.onclick = () => {
  $$("[data-pad]").forEach((x) => x.classList.toggle("active", x === b));
  $("#padDraw").classList.toggle("hidden", b.dataset.pad !== "draw");
  $("#padType").classList.toggle("hidden", b.dataset.pad !== "type");
}));

async function saveFromCreator() {
  const kind = $("#newSigKind").value;
  const name = $("#newSigName").value.trim();
  if (!name) return setStatus("Give the signature a name.", true);
  const typing = !$("#padType").classList.contains("hidden");
  if (typing && (await missingIn($("#typeText").value)).length) return setStatus("The PDF font cannot draw some characters in that name.", true);
  if (typing) await refreshTypePreview();
  const dataUrl = typing ? trimmedDataUrl($("#typePreview")) : createPad.dataUrl();
  if (!dataUrl) return setStatus(typing ? "Type your name first." : "Draw a signature first.", true);
  try {
    await invoke("sig_create", { name, kind, source: typing ? "typed" : "drawn", dataUrl });
    createPad.clear();
    $("#typeText").value = "";
    refreshTypePreview();
    $("#newSigName").value = "";
    await loadLibrary();
    setStatus(`Saved “${name}” to your library.`);
  } catch (err) {
    setStatus(String(err), true);
  }
}

// ---------------------------------------------------------------- templates
async function loadTemplateNames() {
  const names = await invoke("tpl_list");
  const rows = names.length
    ? names
        .map(
          (n) => `<li class="tpl"><button type="button" class="apply" data-apply="${esc(n)}" title="Put these fields on the document">${esc(n)}</button>
            <button type="button" class="x" data-del="${esc(n)}" aria-label="Delete template ${esc(n)}">×</button></li>`
        )
        .join("")
    : `<li class="none muted">No saved templates yet.</li>`;
  $("#tplList").innerHTML = rows;
  $("#batchTplList").innerHTML = rows;
}

// Resolves to the typed name, or to "" when the dialog is cancelled.
function askTemplateName(suggested) {
  const box = $("#tplDialog");
  const input = $("#tplName");
  input.value = suggested;
  box.returnValue = "";
  box.showModal();
  input.select();
  return new Promise((resolve) => box.addEventListener("close", () => resolve(box.returnValue === "ok" ? input.value.trim() : ""), { once: true }));
}

async function saveTemplate(doc) {
  if (!doc?.fields.length) return setStatus("Place fields on a document first.", true);
  const clean = await askTemplateName(stem(doc.name));
  if (!clean) return;
  try {
    const existing = await invoke("tpl_list");
    if (existing.includes(clean) && !(await confirm(`Replace the template “${clean}”?`))) return;
    await invoke("tpl_save", { name: clean, json: JSON.stringify({ name: clean, fields: doc.fields }) });
    await loadTemplateNames();
    setStatus(`Template “${clean}” saved.`);
  } catch (err) {
    setStatus(String(err), true);
  }
}

async function deleteTemplate(name) {
  if (!(await confirm(`Delete the template “${name}”?`))) return;
  await invoke("tpl_delete", { name });
  await loadTemplateNames();
  setStatus(`Template “${name}” deleted.`);
}

// Applies a saved layout to a document. Field ids are regenerated so they stay unique.
// Returns null when nothing was applied.
async function applyTemplate(name, doc) {
  if (!doc) return setStatus("Add a document first, then pick the template.", true), null;
  if (doc.fields.length && !(await confirm(`Replace the fields you have placed with the template “${name}”?`))) return null;
  const json = JSON.parse(await invoke("tpl_load", { name }));
  const fields = json.fields.filter((f) => f.page < doc.pages).map((f) => ({ ...f, id: newId() }));
  doc.fields = fields;
  doc.values = {};
  const skipped = json.fields.length - fields.length;
  return skipped ? `Template applied. ${skipped} field${skipped > 1 ? "s" : ""} skipped: this document has fewer pages.` : "Template applied.";
}

// ---------------------------------------------------------------- verify
const MARKS = { yes: "✓", no: "✗", warn: "!" };
const verdict = (mark, text) => `<div class="line"><span class="${mark}">${MARKS[mark]}</span> <span>${text}</span></div>`;
const localTime = (t) => esc(new Date(t).toLocaleString());

// One digital signature or document timestamp. Says only what was really checked.
function signatureCard(s) {
  const what = s.kind === "timestamp" ? "Timestamp" : "Signature";
  const title = `<h3>${what}${s.signer ? ` by ${esc(s.signer)}` : ""}</h3>`;
  if (!s.intact) return `<div class="sigcheck">${title}${verdict("no", esc(s.error || "It could not be checked."))}</div>`;
  const issuer = esc(s.issuer);
  const revocation =
    s.revocation === "revoked"
      ? verdict("no", "The certificate has been revoked.")
      : s.revocation === "not revoked"
        ? verdict("yes", "Not revoked, according to the lists saved in the file.")
        : verdict("warn", "Revocation not checked: the file carries no revocation list, and Signy does not go online to look.");
  return `<div class="sigcheck">${title}
    ${verdict("yes", "The signed content is intact.")}
    ${s.coversDocument
      ? verdict("yes", "Nothing in the document was changed or added after it.")
      : verdict("warn", `The file was added to after this ${what.toLowerCase()}. It does not cover those additions.`)}
    ${s.trusted
      ? verdict("yes", `Windows on this computer trusts the issuer, ${issuer}.`)
      : verdict("warn", `Identity not confirmed (issued by ${issuer}): ${esc(s.trustProblems.join("; "))}.`)}
    ${revocation}
    <div class="muted">${s.timestamped ? "Timestamped" : "Time according to the signer’s computer"}: ${s.time ? localTime(s.time) : "not stated"}${s.level ? ` · PAdES ${esc(s.level)}` : ""}</div>
  </div>`;
}

function sealCard(r) {
  if (r.sealError) return `<div class="sigcheck"><h3>Signy seal</h3>${verdict("no", esc(r.sealError))}</div>`;
  const seal = r.seal;
  if (!seal) return `<div class="muted">This PDF has no Signy seal.</div>`;
  return `<div class="sigcheck"><h3>Signy seal</h3>
    ${verdict(
      seal.hashMatches ? "yes" : "no",
      !seal.hashMatches
        ? "The file does not match its seal. It was changed after signing."
        : seal.certificateAdded
          ? "The file matches its seal. Only a certificate signature was added after sealing."
          : "The file matches its seal. It has not changed since it was signed."
    )}
    ${verdict(seal.signatureValid ? "yes" : "no", seal.signatureValid ? "The seal signature is valid." : "The seal signature is invalid.")}
    ${seal.trusted ? verdict("yes", "Sealed by this Signy installation.") : verdict("warn", "Sealed with a different key. Check who issued the seal.")}
    <div class="muted">Signed ${localTime(seal.signedAt)} by ${esc(seal.signers.join(", ") || "unknown")}</div>
    <div class="muted key">Key ${esc(seal.publicKey)}</div>
  </div>`;
}

async function verifyPick() {
  const path = await openDialog({ multiple: false, filters: [{ name: "PDF", extensions: ["pdf"] }] });
  if (path) await verifyFile(path);
}

async function verifyFile(path) {
  const box = $("#verifyResult");
  try {
    const r = await invoke("verify_pdf", { pdfPath: path });
    const nothing = !r.signatures.length && !r.seal && !r.sealError && !r.signatureError;
    box.innerHTML = `
      <div><strong>${esc(baseName(path))}</strong></div>
      ${nothing ? verdict("warn", "This PDF has no digital signature and no Signy seal, so there is nothing to check.") : ""}
      ${r.signatureError ? verdict("no", `Could not look for digital signatures: ${esc(r.signatureError)}`) : ""}
      ${r.signatures.map(signatureCard).join("")}
      ${nothing ? "" : sealCard(r)}`;
  } catch (err) {
    box.innerHTML = verdict("no", esc(String(err)));
  }
}

// ---------------------------------------------------------------- wiring
function setMode(mode) {
  const previous = S.mode;
  S.mode = mode;
  $$(".tab[data-mode]").forEach((t) => {
    const on = t.dataset.mode === mode;
    t.classList.toggle("active", on);
    t.setAttribute("aria-selected", String(on));
  });
  $("#view-sign").classList.toggle("hidden", mode !== "sign");
  $("#view-batch").classList.toggle("hidden", mode !== "batch");
  $("#view-signatures").classList.toggle("hidden", mode !== "signatures");
  $("#view-verify").classList.toggle("hidden", mode !== "verify");
  if (mode === "signatures") renderSignatures();
  if (previous !== mode && mode === "batch") renderBatch();
}

$$(".tab[data-mode]").forEach((t) => (t.onclick = () => setMode(t.dataset.mode)));
$$("[data-goto]").forEach((b) => (b.onclick = () => setMode(b.dataset.goto)));

// About window. Licence texts are built into the app and loaded when opened.
const about = $("#aboutDialog");
$("#btnAbout").onclick = async () => {
  about.showModal();
  $(".about-body", about).scrollTop = 0;
  if (T) $("#aboutVersion").textContent = await T.app.getVersion();
};
$("#aboutClose").onclick = () => about.close();
// Opened in the default browser, so the app window never leaves Signy.
$$("[data-page]", about).forEach((b) => (b.onclick = () => invoke("open_project_page", { page: b.dataset.page })));
about.onclick = (e) => {
  if (e.target === about) about.close(); // a click on the dimmed backdrop
};
$$("[data-license]", about).forEach((d) => {
  d.addEventListener("toggle", async () => {
    const pre = $("pre", d);
    if (d.open && !pre.textContent) pre.textContent = await invoke("license_text", { which: d.dataset.license });
  });
});

// Sign workspace
$("#btnAddFiles").onclick = async () => {
  const picked = await openDialog({ multiple: true, filters: [{ name: "PDF", extensions: ["pdf"] }] });
  if (picked) await addDocs(Array.isArray(picked) ? picked : [picked]);
};
$("#btnAddFolder").onclick = async () => {
  const folder = await openDialog({ directory: true, multiple: false });
  if (!folder) return;
  setStatus("Reading folder…");
  const paths = await invoke("list_pdfs", { folder });
  if (!paths.length) return setStatus("No PDFs in that folder.", true);
  await addDocs(paths);
};
$("#docList").onclick = (e) => {
  const rm = e.target.closest("[data-rm]");
  if (rm) {
    S.docs.splice(+rm.dataset.rm, 1);
    setActiveDoc(Math.max(0, Math.min(S.active, S.docs.length - 1)));
    return;
  }
  const li = e.target.closest("li[data-i]");
  if (li) setActiveDoc(+li.dataset.i);
};
$$("#view-sign .tool").forEach((b) => (b.onclick = () => {
  if (!curDoc()) return setStatus("Add a PDF first.", true);
  signViewer.setTool(signViewer.tool === b.dataset.tool ? null : b.dataset.tool);
  renderToolButtons();
}));
$$("#view-batch .tool").forEach((b) => (b.onclick = () => {
  if (!B.doc) return setStatus("Add a document first.", true);
  batchViewer.setTool(batchViewer.tool === b.dataset.tool ? null : b.dataset.tool);
  renderToolButtons();
}));
$("#btnPrev").onclick = () => signViewer.goto(signViewer.cur - 1);
$("#btnNext").onclick = () => signViewer.goto(signViewer.cur + 1);
$("#btnZoomIn").onclick = () => signViewer.setZoom(signViewer.zoom + 0.2);
$("#btnZoomOut").onclick = () => signViewer.setZoom(signViewer.zoom - 0.2);
$("#bPrev").onclick = () => batchViewer.goto(batchViewer.cur - 1);
$("#bNext").onclick = () => batchViewer.goto(batchViewer.cur + 1);
$("#bZoomIn").onclick = () => batchViewer.setZoom(batchViewer.zoom + 0.2);
$("#bZoomOut").onclick = () => batchViewer.setZoom(batchViewer.zoom - 0.2);

$("#btnOutDir").onclick = async () => {
  S.outDir = (await pickFolder()) || S.outDir;
  $("#outDir").value = S.outDir || "";
};
$("#btnAddSigner").onclick = () => {
  const name = `Signer ${S.signers.length + 1}`;
  S.signers.push(name);
  S.signer = name;
  renderSign();
};
$("#signerSelect").onchange = (e) => {
  S.signer = e.target.value;
  renderSign();
};
$("#signerName").onchange = (e) => {
  const next = e.target.value.trim();
  const prev = S.signer;
  if (!next || (next !== prev && S.signers.includes(next))) return renderSigners();
  S.signers = S.signers.map((s) => (s === prev ? next : s));
  for (const doc of S.docs) for (const f of doc.fields) if (f.signer === prev) f.signer = next;
  if (S.captured[prev]) {
    S.captured[next] = S.captured[prev];
    delete S.captured[prev];
  }
  S.signer = next;
  renderSign();
};
$("#btnFinish").onclick = finishSign;
$("#btnTplSave").onclick = () => saveTemplate(curDoc());

// A click on a template name applies it; the cross deletes it.
function wireTemplates(list, apply) {
  list.onclick = async (e) => {
    const del = e.target.closest("[data-del]");
    const use = e.target.closest("[data-apply]");
    try {
      if (del) await deleteTemplate(del.dataset.del);
      else if (use) await apply(use.dataset.apply);
    } catch (err) {
      setStatus(String(err), true);
    }
  };
}
wireTemplates($("#tplList"), async (name) => {
  const doc = curDoc();
  const message = await applyTemplate(name, doc);
  if (!message) return;
  // A template can name signers this session does not have yet.
  for (const f of doc.fields) if (!S.signers.includes(f.signer)) S.signers.push(f.signer);
  if (doc.fields.length && !doc.fields.some((f) => f.signer === S.signer)) S.signer = doc.fields[0].signer;
  S.selSign = null;
  await signViewer.load(doc);
  renderSign();
  setStatus(message);
});

// Batch workspace
$("#batchInputs").onclick = (e) => {
  const rm = e.target.closest("[data-rm]");
  if (rm) return removeBatchInput(+rm.dataset.rm);
  const li = e.target.closest("li[data-i]");
  if (li) showBatchDoc(B.inputs[+li.dataset.i]);
};
$("#btnCsvClear").onclick = () => {
  B.rows = [];
  B.headers = [];
  $("#csvPath").value = "";
  renderBatch();
};
$("#batchSigner").onchange = () => renderBatch();
$("#btnBatchFiles").onclick = async () => {
  const picked = await openDialog({ multiple: true, filters: [{ name: "PDF", extensions: ["pdf"] }] });
  if (picked) addBatchInputs(Array.isArray(picked) ? picked : [picked]);
};
$("#btnBatchFolder").onclick = async () => {
  const folder = await openDialog({ directory: true, multiple: false });
  if (!folder) return;
  const paths = await invoke("list_pdfs", { folder });
  if (!paths.length) return setStatus("No PDFs in that folder.", true);
  addBatchInputs(paths);
};
$("#btnCsv").onclick = async () => {
  const path = await openDialog({ multiple: false, filters: [{ name: "CSV", extensions: ["csv"] }] });
  if (path) await loadCsv(path);
};
async function loadCsv(path) {
  try {
    const data = await invoke("read_csv", { path });
    B.headers = data.headers;
    B.rows = data.rows;
    $("#csvPath").value = path;
    renderBatch();
  } catch (err) {
    setStatus(String(err), true);
  }
}
$("#btnBatchOut").onclick = async () => {
  B.outDir = (await pickFolder()) || B.outDir;
  $("#batchOut").value = B.outDir || "";
};
const pickForBatch = (kind) =>
  openPicker(kind, B.signer, (sel) => {
    B.captured[kind] = sel;
    renderBatch();
  });
$("#btnBatchPick").onclick = () => pickForBatch("signature");
$("#btnBatchPickInitials").onclick = () => pickForBatch("initials");
$("#btnBatchRun").onclick = runBatch;
$("#btnBatchTplSave").onclick = () => saveTemplate(B.doc);
wireTemplates($("#batchTplList"), async (name) => {
  const message = await applyTemplate(name, B.doc);
  if (!message) return;
  B.selBatch = null;
  await batchViewer.load(B.doc);
  renderBatch();
  setStatus(message);
});

// Picker dialog
$$("[data-ptab]").forEach((b) => (b.onclick = (e) => {
  e.preventDefault();
  pick.tab = b.dataset.ptab;
  renderPickTab();
}));
$("#pickCancel").onclick = () => dlg.close();
// Enter in a name box must use the signature, not silently close the dialog.
$("#pickDialog form").onsubmit = (e) => {
  e.preventDefault();
  if (!$("#pickUse").disabled) confirmPick();
};
$("#pickUse").onclick = (e) => {
  e.preventDefault();
  confirmPick();
};

// Library tab
$("#btnSaveDrawn").onclick = saveFromCreator;
$("#btnUpload").onclick = async () => {
  const path = await openDialog({ multiple: false, filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg"] }] });
  if (path) await uploadSignature(path);
};
async function uploadSignature(path) {
  try {
    await invoke("sig_upload", { path, name: stem(path), kind: $("#newSigKind").value, removeWhite: $("#uploadWhite").checked });
    await loadLibrary();
    setStatus(`Uploaded ${baseName(path)} to your library.`);
  } catch (err) {
    setStatus(String(err), true);
  }
}
$("#btnVerifyPick").onclick = verifyPick;

$$(".tool-done").forEach((b) => (b.onclick = stopPlacing));

// Keyboard: Delete removes the selected field, Escape leaves the placement tool.
document.addEventListener("keydown", (e) => {
  if ($("dialog[open]")) return;
  if (e.key === "Escape") return stopPlacing();
  if (e.target.closest("input, textarea, select")) return;
  if (e.key === "Delete" || e.key === "Backspace") {
    if (S.mode === "batch") batchViewer.removeSelected();
    else if (S.mode === "sign") signViewer.removeSelected();
  }
});

// ---------------------------------------------------------------- drag and drop
// What a drop does depends on the screen it lands on.
const DROP_HINT = {
  sign: "Drop PDFs or a folder to sign them",
  batch: "Drop PDFs, a folder or a CSV spreadsheet",
  signatures: "Drop a PNG or JPEG image to save it as a signature",
  verify: "Drop a signed PDF to check it",
};
const hasExt = (path, ...exts) => exts.includes(path.split(".").pop().toLowerCase());

async function handleDrop(dropped) {
  const mode = S.mode;
  const paths = await invoke("expand_dropped", { paths: dropped });
  const pdfs = paths.filter((p) => hasExt(p, "pdf"));
  const csvs = paths.filter((p) => hasExt(p, "csv"));
  const images = paths.filter((p) => hasExt(p, "png", "jpg", "jpeg"));
  if (mode === "sign") {
    if (pdfs.length) return addDocs(pdfs);
    return setStatus(csvs.length ? "Spreadsheets are used on the Bulk sign screen." : "Drop PDF files or a folder of PDFs here.", true);
  }
  if (mode === "batch") {
    if (!pdfs.length && !csvs.length) return setStatus("Drop PDF files, a folder of PDFs or a CSV spreadsheet here.", true);
    if (pdfs.length) await addBatchInputs(pdfs);
    if (csvs.length) await loadCsv(csvs[0]);
    return;
  }
  if (mode === "signatures") {
    if (!images.length) return setStatus("Drop a PNG or JPEG image here.", true);
    for (const p of images) await uploadSignature(p);
    return;
  }
  if (!pdfs.length) return setStatus("Drop a signed PDF here.", true);
  await verifyFile(pdfs[0]);
}

T?.webview.getCurrentWebview().onDragDropEvent(({ payload }) => {
  if (payload.type === "over") return;
  const overlay = $("#dropOverlay");
  const busy = !!$("dialog[open]"); // a dialog is waiting for an answer
  if (payload.type === "enter") {
    // Dragged text or page content carries no paths.
    if (busy || !payload.paths.length) return;
    $("#dropText").textContent = DROP_HINT[S.mode];
    overlay.classList.remove("hidden");
    return;
  }
  overlay.classList.add("hidden");
  if (payload.type === "drop" && !busy && payload.paths.length) {
    handleDrop(payload.paths).catch((err) => setStatus(String(err), true));
  }
});

// Startup
(async function init() {
  renderSign();
  renderBatch();
  if (!T) return;
  try {
    await loadLibrary();
    await loadTemplateNames();
    setStatus("Ready. Your files stay on this computer.");
  } catch (err) {
    setStatus(`Startup problem: ${err}`, true);
  }
})();
