// Contract tests against a small inert DOM model. This does not launch a browser,
// render images, inspect pixels, or assert visual output.
const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");

class Element {
  constructor(tag, doc) {
    this.tagName = tag.toUpperCase();
    this.doc = doc;
    this.children = [];
    this.parentNode = null;
    this.dataset = {};
    this.attributes = {};
    this.listeners = {};
    this.style = {
      setProperty(k, v) {
        this[k] = v;
      },
      removeProperty(k) {
        delete this[k];
      }
    };
    this.className = "";
    this.value = "";
    this.disabled = false;
    this.checked = false;
    this.textContent = "";
    this.classList = {
      contains: cls => this.className.split(" ").includes(cls)
    };
  }
  get firstChild() {
    return this.children[0] || null;
  }
  get lastChild() {
    return this.children.at(-1) || null;
  }
  get childNodes() {
    return this.children;
  }
  get nextSibling() {
    const siblings = this.parentNode?.children || [];
    return siblings[siblings.indexOf(this) + 1] || null;
  }
  get isConnected() {
    return this === this.doc.documentElement || !!this.parentNode?.isConnected;
  }
  append(...nodes) {
    for (const n of nodes) {
      n.remove();
      n.parentNode = this;
      this.children.push(n);
    }
  }
  prepend(n) {
    this.insertBefore(n, this.firstChild);
  }
  insertBefore(n, before) {
    if (before === n) return;
    n.remove();
    const index = before ? this.children.indexOf(before) : -1;
    n.parentNode = this;
    if (index < 0) this.children.push(n);
    else this.children.splice(index, 0, n);
  }
  replaceChildren(...nodes) {
    for (const n of this.children) n.parentNode = null;
    this.children = [];
    this.append(...nodes);
  }
  replaceWith(n) {
    const parent = this.parentNode;
    if (parent) {
      parent.insertBefore(n, this);
      this.remove();
    }
  }
  remove() {
    if (this.parentNode) {
      const index = this.parentNode.children.indexOf(this);
      this.parentNode.children.splice(index, 1);
      this.parentNode = null;
    }
  }
  setAttribute(k, v) {
    this.attributes[k] = String(v);
  }
  getAttribute(k) {
    return this.attributes[k];
  }
  removeAttribute(k) {
    delete this.attributes[k];
  }
  addEventListener(name, fn) {
    (this.listeners[name] ||= []).push(fn);
  }
  dispatch(name, extra = {}) {
    const e = {
      target: this,
      key: "",
      preventDefault() {
        this.prevented = true;
      },
      ...extra
    };
    for (const fn of this.listeners[name] || []) fn(e);
    return e;
  }
  click() {
    if (!this.disabled) this.dispatch("click");
  }
  focus() {
    this.doc.activeElement = this;
  }
  contains(n) {
    return n === this || this.children.some(c => c.contains(n));
  }
  closest(selector) {
    return selector[0] === "." && this.classList.contains(selector.slice(1)) ? this : this.parentNode?.closest(selector) || null;
  }
  querySelectorAll(selector) {
    const all = this.children.flatMap(n => [n, ...n.querySelectorAll("*")]);
    return all.filter(n => selector === "*" || (selector[0] === "." ? n.classList.contains(selector.slice(1)) : selector === "[data-control]" ? n.dataset.control !== undefined : selector === "dialog[open]" ? n.tagName === "DIALOG" && n.open : n.tagName.toLowerCase() === selector));
  }
  showModal() {
    this.open = true;
  }
  close() {
    this.open = false;
    this.dispatch("close");
  }
}
const flush = () => new Promise(resolve => setImmediate(resolve));

test("shared chart models render bounded semantic content and retain the plot while scrolling", async () => {
  const c = node("plot", "chart", "Prices", { points: [999], chart_type: "line" });
  c.chart = {
    chart_type: "line", sampled_points: 2, series: ["Price"],
    summary: "line: 2 samples; low 1; high 2; last 2",
    primitives: [{ kind: "path", points: [[.04, .96], [.96, .04]], color: 0, fill: false }]
  };
  const initial = frame({ plot: c });
  const h = await harness(initial);
  const plot = h.surface.querySelectorAll("svg")[0];
  assert.equal(plot.getAttribute("aria-hidden"), "true");
  assert.equal(plot.children.length, 1);
  assert.equal(h.surface.querySelectorAll(".chart-summary")[0].textContent, c.chart.summary);
  const moved = structuredClone(initial);
  moved.revision = 1;
  moved.layout.items.find(i => i.id === "plot").rect.y -= 15;
  moved.nodes.root.style.scroll_y = 15;
  await h.update(moved);
  assert.equal(h.surface.querySelectorAll("svg")[0], plot);
  const changed = structuredClone(moved);
  changed.revision = 2;
  changed.nodes.plot.chart.summary = "line: 2 samples; low 1; high 3; last 3";
  changed.nodes.plot.chart.primitives[0].points[1][1] = .2;
  await h.update(changed);
  assert.notEqual(h.surface.querySelectorAll("svg")[0], plot);
  assert.equal(h.surface.querySelectorAll(".chart-summary")[0].textContent, changed.nodes.plot.chart.summary);
});

test("chart kind projections expose safe summaries and a bounded multi-series legend", async () => {
  for (const kind of ["line", "candlestick", "ohlc", "bar", "volume", "area", "scatter", "heatmap", "multi_line"]) {
    const c = node("plot", "chart", "<script>label</script>", { chart_type: kind });
    c.chart = {
      chart_type: kind, sampled_points: 1,
      series: Array.from({ length: 10 }, (_, i) => `Series ${i}`),
      summary: `${kind}: <script>summary</script>`,
      primitives: [
        { kind: "path", points: [[0, 0], [1, 1]], color: 1, fill: false },
        { kind: "triangle", points: [[0, 0], [1, 1], [1, 0]], color: 0, opacity: .25 },
        { kind: "rect", x: .1, y: .1, width: .1, height: .2, color: 2, opacity: 1 },
        { kind: "dot", x: .5, y: .5, radius: .01, color: 0 }
      ]
    };
    const h = await harness(frame({ plot: c }));
    assert.equal(h.surface.querySelectorAll("script").length, 0);
    assert.equal(h.surface.querySelectorAll(".chart-summary")[0].textContent, c.chart.summary);
    assert.equal(h.surface.querySelectorAll("svg")[0].children.length, 4);
    const legends = h.surface.querySelectorAll(".chart-legend");
    assert.equal(legends.length, kind === "multi_line" ? 1 : 0);
    if (legends.length) assert.equal(legends[0].children.length, 8);
  }
  const empty = node("plot", "chart", "Empty");
  empty.chart = { chart_type: "line", summary: "No chart data", primitives: [] };
  const h = await harness(frame({ plot: empty }));
  assert.equal(h.surface.querySelectorAll(".chart-summary")[0].textContent, "No chart data");
  assert.equal(h.surface.querySelectorAll("svg")[0].children.length, 0);
});

function node(id, kind, text, props = {}, events = {}) {
  return {
    id,
    kind,
    text,
    props,
    events,
    style: {
      scroll_y: 0,
      scroll_row: "0"
    },
    children: []
  };
}

function frame(nodes) {
  nodes.root = node("root", "page", "");
  nodes.root.children = Object.keys(nodes).filter(id => id !== "root");
  return {
    revision: 0,
    root: "root",
    nodes,
    rows: {},
    config: {
      title: "Test",
      theme: {}
    },
    layout: {
      items: Object.keys(nodes).map((id, i) => ({
        id,
        rect: {
          x: 0,
          y: i * 50,
          width: 400,
          height: 40
        },
        clip: {
          x: 0,
          y: 0,
          width: 400,
          height: 600
        },
        depth: id === "root" ? 0 : 1
      })),
      virtual_ranges: [],
      scroll_regions: []
    }
  };
}
async function harness(initial) {
  const doc = {
    listeners: {},
    hidden: false,
    activeElement: null,
    addEventListener(name, fn) {
      (this.listeners[name] ||= []).push(fn);
    }
  };
  doc.documentElement = new Element("html", doc);
  doc.body = new Element("body", doc);
  doc.documentElement.append(doc.body);
  doc.createElement = tag => new Element(tag, doc);
  doc.createElementNS = (_, tag) => new Element(tag, doc);
  const surface = doc.createElement("main"),
    connection = doc.createElement("output");
  surface.id = "surface";
  connection.id = "connection";
  doc.body.append(surface, connection);
  doc.getElementById = id => id === "surface" ? surface : id === "connection" ? connection : null;
  doc.querySelectorAll = s => doc.documentElement.querySelectorAll(s);
  let snapshot = initial,
    notify;
  const posts = [],
    requests = [];
  const fetch = async (url, options = {}) => {
    requests.push(url);
    if (url.startsWith("/changes")) return new Promise(resolve => {
      notify = revision => resolve({
        ok: true,
        json: async () => ({
          revision
        })
      });
    });
    if (url.startsWith("/state")) return {
      ok: true,
      json: async () => structuredClone(snapshot)
    };
    if (url === "/event") {
      const event = JSON.parse(options.body);
      posts.push(event);
      snapshot.revision++;
      return {
        ok: true,
        json: async () => ({
          revision: snapshot.revision
        })
      };
    }
    throw new Error(`unexpected URL ${url}`);
  };
  const timer = (fn, ms) => {
    const t = setTimeout(fn, ms);
    t.unref();
    return t;
  };
  const context = {
    document: doc,
    window: {
      addEventListener() {}
    },
    innerWidth: 800,
    innerHeight: 600,
    fetch,
    AbortController,
    AbortSignal,
    setTimeout: timer,
    clearTimeout,
    queueMicrotask,
    requestAnimationFrame: fn => fn(),
    console
  };
  vm.runInNewContext(fs.readFileSync(require("node:path").join(__dirname, "../../src/ui/assets/client.js"), "utf8"), context);
  await flush();
  await flush();
  return {
    doc,
    surface,
    connection,
    posts,
    requests,
    control: id => surface.querySelectorAll("[data-control]").find(n => n.dataset.control === id),
    async update(next) {
      snapshot = next;
      notify(next.revision);
      await flush();
      await flush();
    }
  };
}

test("icon-only controls retain their accessible name, hint and activation", async () => {
  const h = await harness(frame({ bay: node("bay", "button", "Equipment", {
    icon_lines: [[2, 2, 18, 18]]
  }, {click: "open"}) }));
  const control = h.control("bay");
  assert.equal(control.getAttribute("aria-label"), "Equipment");
  assert.equal(control.title, "Equipment");
  assert.equal(control.textContent, "");
  control.click();
  await flush();
  await flush();
  assert.equal(h.posts[0].id, "bay");
});

test("native labelled button and checkbox activation carry retained revision, ID, event and value", async () => {
  const h = await harness(frame({
    save: node("save", "button", "Save", {}, {
      click: "save"
    }),
    enabled: node("enabled", "switch", "Notifications", {
      checked: false
    }, {
      change: "toggle"
    })
  }));
  const save = h.control("save");
  assert.equal(save.tagName, "BUTTON");
  assert.equal(save.getAttribute("aria-label"), "Save");
  save.click();
  await flush();
  await flush();
  assert.deepEqual(h.posts[0], {
    expected_revision: 0,
    id: "save",
    event: "click",
    value: null
  });
  const toggle = h.control("enabled");
  assert.equal(toggle.type, "checkbox");
  assert.equal(toggle.getAttribute("role"), "switch");
  toggle.checked = true;
  toggle.dispatch("change");
  await flush();
  await flush();
  assert.deepEqual(h.posts[1], {
    expected_revision: 1,
    id: "enabled",
    event: "change",
    value: true
  });
  assert.ok(h.requests.some(url => url.startsWith("/changes?since=")));
  assert.ok(!h.requests.includes("/revision"));
});

test("feed updates preserve keyed inputs, focus, selection and in-progress editing", async () => {
  const initial = frame({
    name: node("name", "input", "Name", {
      value: "Alice"
    }, {
      change: "name"
    }),
    price: node("price", "stat", "Price", {
      value: 100
    })
  });
  const h = await harness(initial),
    input = h.control("name");
  input.focus();
  input.value = "Alice in progress";
  input.selectionStart = 8;
  const next = structuredClone(initial);
  next.revision = 1;
  next.nodes.price.props.value = 101;
  next.nodes.name.props.value = "server value";
  await h.update(next);
  assert.equal(h.control("name"), input);
  assert.equal(h.doc.activeElement, input);
  assert.equal(input.value, "Alice in progress");
  assert.equal(input.selectionStart, 8);
});

test("tab keyboard activation uses semantic roles and the change hook", async () => {
  const h = await harness(frame({
    tabs: node("tabs", "tabs", "Views", {
      options: [{
        label: "Overview",
        value: "overview"
      }, {
        label: "Details",
        value: "details"
      }],
      value: "overview"
    }, {
      change: "view"
    })
  }));
  const first = h.control("tabs:0"),
    second = h.control("tabs:1");
  assert.equal(first.getAttribute("role"), "tab");
  assert.equal(first.getAttribute("aria-selected"), "true");
  assert.equal(second.tabIndex, -1);
  const key = first.dispatch("keydown", {
    key: "ArrowRight"
  });
  await flush();
  await flush();
  assert.equal(key.prevented, true);
  assert.equal(h.doc.activeElement, second);
  assert.equal(h.posts[0].value, "details");
});

test("unbound display controls stay local and application strings stay inert", async () => {
  const h = await harness(frame({
    toggle: node("toggle", "toggle", "<img onerror=bad>", {
      value: false
    })
  }));
  const toggle = h.control("toggle");
  assert.equal(toggle.textContent, "<img onerror=bad>");
  toggle.click();
  await flush();
  assert.equal(h.posts.length, 0);
  assert.equal(h.control("toggle").getAttribute("aria-pressed"), "true");
});

test("modal retained children belong to the native dialog and server open edits override local interaction", async () => {
  const initial = frame({
    dialog: node("dialog", "dialog", "Settings", {
      open: false
    }),
    name: node("name", "input", "Name", {
      value: "Alice"
    })
  });
  initial.nodes.root.children = ["dialog"];
  initial.nodes.dialog.children = ["name"];
  const h = await harness(initial),
    modal = h.surface.querySelectorAll("dialog")[0],
    name = h.control("name");
  assert.ok(modal.contains(name));
  h.control("dialog").click();
  assert.equal(modal.open, true);
  const next = structuredClone(initial);
  next.revision = 1;
  next.nodes.dialog.props.open = true;
  await h.update(next);
  const final = structuredClone(next);
  final.revision = 2;
  final.nodes.dialog.props.open = false;
  await h.update(final);
  assert.ok(!h.surface.querySelectorAll("dialog")[0].open);
});

test("appearance accepts bounded inherited tokens and rejects executable CSS expressions", async () => {
  const initial = frame({
    save: node("save", "button", "Save", {
      appearance: {
        surface: "#123456",
        foreground: "#fff",
        accent: "#6ee7b7",
        border: "#abc",
        radius: 999,
        font_family: "mono",
        font_size: 18,
        font_weight: 500,
        text_align: "center",
        opacity: .75
      }
    })
  });
  const h = await harness(initial),
    wrap = h.control("save").closest(".node");
  assert.equal(wrap.style["--primary"], "#6ee7b7");
  assert.equal(wrap.style["--radius"], "32px");
  assert.equal(wrap.style.fontSize, "18px");
  assert.equal(wrap.style.opacity, "0.75");
  const next = structuredClone(initial);
  next.revision = 1;
  next.nodes.save.props.appearance = {
    surface: "url(https://bad)",
    accent: "red;display:none",
    font_family: "bad;src:url(x)",
    opacity: "calc(2)",
    font_size: "999px"
  };
  await h.update(next);
  assert.equal(wrap.style["--background"], undefined);
  assert.equal(wrap.style["--primary"], undefined);
  assert.equal(wrap.style.fontFamily, "");
  assert.equal(wrap.style.fontSize, "");
});

test("semantic palette updates refresh every root token while retaining local appearance and controls", async () => {
  const initial = frame({save: node("save", "button", "Save", {appearance: {accent: "#123456"}})});
  initial.config.theme = {preset: "paper"};
  // Input configuration tokens, not rendered images, exercise the host contract.
  initial.config.palette = Object.fromEntries(["background", "surface", "raised", "text", "muted", "border", "accent", "on_accent", "positive", "negative"].map((name, i) => [name, `#${(i + 1).toString(16).repeat(6)}`]));
  const h = await harness(initial), control = h.control("save"), local = control.closest(".node");
  const mapping = {background: "--background", surface: "--card", raised: "--muted", text: "--foreground", muted: "--muted-foreground", border: "--border", accent: "--primary", on_accent: "--primary-foreground", positive: "--positive", negative: "--destructive"};
  const verify = palette => {
    for (const [key, token] of Object.entries(mapping)) assert.equal(h.doc.documentElement.style[token], palette[key]);
    for (const [key, token] of [["accent", "--chart-1"], ["positive", "--chart-2"], ["negative", "--chart-3"]]) assert.equal(h.doc.documentElement.style[token], palette[key]);
  };
  verify(initial.config.palette);
  assert.equal(h.doc.documentElement.dataset.theme, "light");
  const next = structuredClone(initial);
  next.revision++;
  next.config.theme = {preset: "nebula", accent: "#abcdef"};
  next.config.palette = Object.fromEntries(Object.keys(mapping).map((name, i) => [name, `#${(9 - i).toString(16).repeat(6)}`]));
  await h.update(next);
  verify(next.config.palette);
  assert.equal(h.doc.documentElement.dataset.theme, "dark");
  assert.equal(h.control("save"), control);
  assert.equal(local.style["--primary"], initial.nodes.save.props.appearance.accent);
  const custom = structuredClone(next);
  custom.revision++;
  custom.config.theme = {mode: "light", accent: "#abcdef"};
  await h.update(custom);
  assert.equal(h.doc.documentElement.style["--primary"], custom.config.theme.accent);
  assert.equal(h.doc.documentElement.style["--chart-1"], custom.config.theme.accent);
  assert.equal(h.doc.documentElement.dataset.theme, "light");
});

test("low-level hooks are opted in, scoped to their node, and preserve native defaults", async () => {
  const initial = frame({
    save: node("save", "button", "Save", {}, {
      focus: "focus",
      blur: "blur",
      key: "key",
      pointer: "pointer",
      click: "click"
    })
  });
  initial.nodes.root.events.key = "root_key";
  const h = await harness(initial),
    save = h.control("save"),
    wrap = save.closest(".node"),
    root = wrap.parentNode;
  const key = wrap.dispatch("keydown", {
    target: save,
    key: "ArrowLeft",
    code: "ArrowLeft",
    shiftKey: true
  });
  root.dispatch("keydown", {
    target: save,
    key: "ArrowLeft"
  });
  wrap.dispatch("focusin", {
    target: save
  });
  wrap.dispatch("pointerup", {
    target: save,
    clientX: 12,
    clientY: 9,
    pointerId: 3,
    pointerType: "mouse",
    button: 0,
    buttons: 0
  });
  save.click();
  await flush();
  await flush();
  await flush();
  assert.equal(key.prevented, undefined);
  assert.deepEqual(h.posts.map(p => p.event), ["key", "focus", "pointer", "click"]);
  assert.ok(h.posts.every(p => p.id === "save"));
  assert.equal(h.posts[0].value.shift, true);
  assert.equal(h.posts[2].value.phase, "up");
  assert.equal(h.posts.filter(p => p.event === "click").length, 1);
});

function virtualTableFrame(kind = "data_table") {
  const total = 18446744073709551615n,
    start = 9007199254740993n;
  const result = frame({
    grid: node("grid", kind, "Provider quotes", {
      columns: [{
        key: "symbol",
        label: "Symbol"
      }, {
        key: "price",
        label: "Price"
      }],
      rows: [{
        symbol: "Must not render retained props.rows",
        price: 999
      }]
    }, {
      select: "select",
      sort: "sort"
    })
  });
  result.nodes.grid.virtual_rows = {
    row_count: String(total),
    row_height: 24,
    overscan: 2
  };
  result.nodes.grid.style.scroll_row = String(start);
  result.layout.items.find(item => item.id === "grid").rect = {
    x: 0,
    y: 0,
    width: 400,
    height: 128
  };
  result.layout.virtual_ranges = [{
    id: "grid",
    start: String(start),
    end: String(start + 2n),
    total_rows: String(total),
    row_height: 24,
    offset_y: 32
  }];
  result.layout.scroll_regions = [{
    id: "grid",
    content_height: Number(total) * 24,
    viewport_height: 96,
    scroll_y: 0,
    max_scroll_y: 0,
    scroll_row: String(start),
    max_scroll_row: String(total - 4n)
  }];
  result.rows.grid = [{
    index: String(start),
    value: {
      price: 42,
      symbol: "ALPHA"
    }
  }, {
    index: String(start + 1n),
    value: ["BETA", 43]
  }];
  return result;
}

test("virtual table kinds consume sparse provider rows with exact indices, labelled columns and one scroller", async () => {
  for (const kind of ["table", "data_table", "order_book", "position_table", "scoreboard"]) {
    const h = await harness(virtualTableFrame(kind));
    const all = h.surface.querySelectorAll("*"),
      table = all.find(n => n.getAttribute("role") === "table");
    assert.ok(table, kind);
    assert.equal(table.getAttribute("aria-rowcount"), "18446744073709551616");
    assert.equal(table.getAttribute("aria-colcount"), "2");
    assert.equal(h.surface.querySelectorAll(".virtual-scroll").length, 1);
    assert.equal(h.surface.querySelectorAll(".region-scroll").length, 0);
    const headers = all.filter(n => n.getAttribute("role") === "columnheader");
    assert.deepEqual(headers.map(n => n.firstChild.textContent), ["Symbol", "Price"]);
    const cells = all.filter(n => n.getAttribute("role") === "cell");
    assert.deepEqual(cells.map(n => n.textContent), ["ALPHA", "42", "BETA", "43"]);
    const rows = h.surface.querySelectorAll(".virtual-row");
    assert.equal(rows[0].getAttribute("aria-rowindex"), "9007199254740995");
    assert.equal(rows[0].style.top, "0px");
    assert.equal(rows[1].style.top, "24px");
    rows[0].dispatch("keydown", {
      key: "Enter"
    });
    await flush();
    await flush();
    assert.equal(h.posts[0].event, "select");
    assert.equal(h.posts[0].value.index, "9007199254740993");
    assert.equal(h.posts[0].value.row.symbol, "ALPHA");
  }
});

test("virtual table exact seek and provider sort preserve source order and resize with the descriptor", async () => {
  const initial = virtualTableFrame(),
    h = await harness(initial);
  const seek = h.surface.querySelectorAll(".row-seek")[0].firstChild;
  seek.value = "9007199254741000";
  seek.dispatch("keydown", {
    key: "Enter"
  });
  await flush();
  await flush();
  assert.deepEqual(h.posts[0].value, {
    row: "9007199254740999",
    offset: 0
  });
  h.control("grid:sort:1").click();
  await flush();
  await flush();
  assert.equal(h.posts[1].event, "sort");
  assert.deepEqual(h.posts[1].value, {
    key: "price",
    direction: "ascending"
  });
  h.control("grid:sort:1").click();
  await flush();
  await flush();
  assert.deepEqual(h.posts[2].value, {
    key: "price",
    direction: "descending"
  });
  assert.deepEqual(h.surface.querySelectorAll(".virtual-row").map(row => row.firstChild.textContent), ["ALPHA", "BETA"]);
  const oldLayer = h.surface.querySelectorAll(".virtual-table-body")[0];
  const next = structuredClone(initial);
  next.revision++;
  next.nodes.grid.virtual_rows.row_height = 30;
  next.layout.items.find(item => item.id === "grid").rect.height = 172;
  next.layout.virtual_ranges[0].row_height = 30;
  next.layout.virtual_ranges[0].offset_y = 27;
  next.layout.scroll_regions[0].viewport_height = 140;
  next.layout.scroll_regions[0].scroll_y = 5;
  await h.update(next);
  const rows = h.surface.querySelectorAll(".virtual-row");
  assert.notEqual(h.surface.querySelectorAll(".virtual-table-body")[0], oldLayer);
  assert.equal(rows[0].style.top, "-5px");
  assert.equal(rows[0].style.height, "30px");
  assert.equal(rows[1].style.top, "25px");
  assert.equal(h.surface.querySelectorAll(".virtual-scroll").length, 1);
});

test("malformed table data normalizes safely and invalid component data cannot hide sibling controls", async () => {
  const initial = frame({
    grid: node("grid", "data_table", "Tolerant table", {
      columns: [null],
      rows: [null, {
        price: 2
      }, null]
    }),
    bad: node("bad", "accordion", "Invalid accordion", {
      items: [null]
    }),
    save: node("save", "button", "Still works", {}, {
      click: "save"
    })
  });
  const h = await harness(initial);
  h.control("grid:sort:0").click();
  await flush();
  assert.ok(h.surface.querySelectorAll("table").length);
  assert.ok(h.surface.querySelectorAll("*").some(n => n.textContent === "Invalid component data for accordion."));
  h.control("save").click();
  await flush();
  await flush();
  assert.equal(h.posts.at(-1).id, "save");
});

test("capped virtual scrollbar reaches the exact final row pair including residual pixels", async () => {
  const initial = virtualTableFrame();
  initial.layout.scroll_regions[0].max_scroll_y = 5;
  const h = await harness(initial),
    scroll = h.surface.querySelectorAll(".virtual-scroll")[0];
  scroll.scrollTop = 8000000 - 128;
  scroll.dispatch("scroll");
  await new Promise(resolve => setTimeout(resolve, 85));
  await flush();
  assert.equal(h.posts[0].event, "scroll");
  assert.deepEqual(h.posts[0].value, {
    row: "18446744073709551611",
    offset: 5
  });
});
