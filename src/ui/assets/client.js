"use strict";
// No HTML strings, dynamic scripts, remote assets, or application-supplied CSS.
(() => {
  const surface = document.getElementById("surface");
  const connection = document.getElementById("connection");
  let state = null,
    loading = null,
    refreshAgain = false,
    queue = Promise.resolve(),
    resizeTimer, composing = false,
    watching = false,
    watchController;
  let items = new Map(),
    ranges = new Map(),
    regions = new Map();
  const keyed = new Map(),
    local = new Map(),
    retainedOpen = new Map(),
    pendingInputs = new Map(),
    sortState = new Map();
  const continuous = new Map();
  const shortcuts = new Map();
  let queueDepth = 0;
  const el = (tag, text, cls) => {
    const n = document.createElement(tag);
    if (text !== undefined) n.textContent = String(text);
    if (cls) n.className = cls;
    return n;
  };
  const prop = (n, key, fallback) => ["value", "checked"].includes(key) && local.has(n.id) && !(n.events && n.events.change) && typeof local.get(n.id) !== "object" ? local.get(n.id) : n.props && n.props[key] !== undefined ? n.props[key] : fallback;
  const label = n => String(prop(n, "label", n.text || n.kind));
  const num = (v, fallback = 0) => Number.isFinite(Number(v)) ? Number(v) : fallback;
  const bounded = (v, min, max) => Math.min(max, Math.max(min, num(v)));
  // Choose the higher contrast text for arbitrary, validated legacy accents.
  const onAccent = hex => {
    let channels = hex.slice(1);
    if (channels.length === 3 || channels.length === 4) channels = [...channels].map(c => c + c).join("");
    const rgb = [0, 2, 4].map(i => parseInt(channels.slice(i, i + 2), 16) / 255)
      .map(v => v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4);
    const luminance = .2126 * rgb[0] + .7152 * rgb[1] + .0722 * rgb[2];
    return (luminance + .05) / .05 > 1.05 / (luminance + .05) ? "#000000" : "#ffffff";
  };
  const display = v => typeof v === "object" && v !== null ? JSON.stringify(v) : String(v ?? "");
  const options = n => (Array.isArray(prop(n, "options", [])) ? prop(n, "options", []) : []).map((v, i) => typeof v === "object" && v !== null ? {
    label: String(v.label ?? v.value ?? i),
    value: v.value ?? i,
    disabled: !!v.disabled
  } : {
    label: String(v),
    value: v,
    disabled: false
  });
  const status = text => {
    connection.textContent = text;
  };

  function appearance(wrap, value) {
    const a = value && typeof value === "object" && !Array.isArray(value) ? value : {};
    for (const token of ["--background", "--card", "--foreground", "--border", "--primary", "--primary-foreground", "--ring", "--chart-1", "--radius", "--font-size", "--font-weight", "--text-align"]) wrap.style.removeProperty(token);
    for (const key of ["backgroundColor", "fontFamily", "fontSize", "fontWeight", "textAlign", "opacity"]) wrap.style[key] = "";
    const color = key => typeof a[key] === "string" && /^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(a[key]) ? a[key] : null;
    if (color("surface")) {
      wrap.style.setProperty("--background", a.surface);
      wrap.style.setProperty("--card", a.surface);
      wrap.style.backgroundColor = a.surface;
    }
    for (const [key, token] of [
        ["foreground", "--foreground"],
        ["border", "--border"],
        ["accent", "--primary"]
      ])
      if (color(key)) wrap.style.setProperty(token, a[key]);
    if (color("accent")) {
      wrap.style.setProperty("--primary-foreground", onAccent(a.accent));
      wrap.style.setProperty("--ring", a.accent);
      wrap.style.setProperty("--chart-1", a.accent);
    }
    const numeric = (key, min, max) => typeof a[key] === "number" && Number.isFinite(a[key]) ? Math.min(max, Math.max(min, a[key])) : null;
    const radius = numeric("radius", 0, 32),
      size = numeric("font_size", 8, 72),
      weight = numeric("font_weight", 100, 900),
      opacity = numeric("opacity", 0, 1);
    if (radius !== null) wrap.style.setProperty("--radius", `${radius}px`);
    if (size !== null) {
      wrap.style.setProperty("--font-size", `${size}px`);
      wrap.style.fontSize = `${size}px`;
    }
    if (weight !== null) {
      wrap.style.setProperty("--font-weight", String(Math.round(weight)));
      wrap.style.fontWeight = String(Math.round(weight));
    }
    const families = {
      system: "ui-sans-serif,system-ui,sans-serif",
      serif: "ui-serif,Georgia,serif",
      mono: "ui-monospace,Consolas,monospace"
    };
    if (Object.hasOwn(families, a.font_family)) wrap.style.fontFamily = families[a.font_family];
    if (["left", "center", "right", "start", "end"].includes(a.text_align)) {
      wrap.style.textAlign = a.text_align;
      wrap.style.setProperty("--text-align", a.text_align);
    }
    if (opacity !== null) wrap.style.opacity = String(opacity);
  }

  function nodeHooks(wrap, id) {
    const owns = e => e.target?.closest(".node") === wrap;
    const modifiers = e => ({
      alt: !!e.altKey,
      ctrl: !!e.ctrlKey,
      meta: !!e.metaKey,
      shift: !!e.shiftKey
    });
    for (const [native, event] of [
        ["focusin", "focus"],
        ["focusout", "blur"]
      ]) wrap.addEventListener(native, e => {
      const n = state.nodes[id];
      if (n?.events?.[event] && owns(e)) emit(n, event, {
        control: e.target.dataset?.control || null,
        related_id: e.relatedTarget?.closest(".node")?.dataset.node || null
      });
    });
    wrap.addEventListener("focusout", e => {
      if (owns(e)) queueMicrotask(() => {
        if (!composing) render();
      });
    });
    // Raw hooks observe native events; they never synthesize activation or cancel
    // native text editing, keyboard navigation, form submission, or pointer input.
    wrap.addEventListener("keydown", e => {
      const n = state.nodes[id];
      if (n?.events?.key && owns(e) && !e.isComposing) emit(n, "key", {
        key: e.key,
        code: e.code,
        repeat: !!e.repeat,
        ...modifiers(e)
      });
    });
    for (const type of ["pointerdown", "pointermove", "pointerup", "pointercancel"]) wrap.addEventListener(type, e => {
      const n = state.nodes[id];
      if (!n?.events?.pointer || !owns(e)) return;
      const rect = items.get(id).rect;
      emit(n, "pointer", {
        phase: type.slice(7),
        pointer_id: e.pointerId,
        pointer_type: e.pointerType,
        button: e.button,
        buttons: e.buttons,
        x: num(e.clientX) - rect.x,
        y: num(e.clientY) - rect.y,
        ...modifiers(e)
      });
    }, {
      passive: true
    });
  }
  const emit = (n, event, value) => {
    if (prop(n, "disabled", false)) return;
    if (event !== "scroll" && !(n.events && n.events[event])) {
      if (["change", "select"].includes(event)) {
        local.set(n.id, value);
        render();
      }
      return;
    }
    const merge = ["input", "scroll"].includes(event) || event === "pointer" && value?.phase === "move",
      key = `${n.id}\0${event}`;
    if (merge && continuous.has(key)) {
      continuous.get(key).value = value;
      return;
    }
    if (queueDepth >= 64) {
      status("Input queue is busy; please wait before trying again.");
      return;
    }
    const action = {
      value
    };
    if (merge) continuous.set(key, action);
    queueDepth++;
    queue = queue.then(async () => {
      queueDepth--;
      if (merge) continuous.delete(key);
      try {
        const result = await fetch("/event", {
          method: "POST",
          headers: {
            "Content-Type": "application/json"
          },
          signal: AbortSignal.timeout(10000),
          body: JSON.stringify({
            expected_revision: state.revision,
            id: n.id,
            event,
            value: action.value
          })
        });
        if (!result.ok) {
          await refresh(true);
          throw new Error(result.status === 409 ? "State changed; action was not applied. Please try again." : "Action rejected by the local host.");
        }
        await refresh(true);
      } catch (error) {
        status(error.message || "Local host unavailable.");
      }
    });
  };

  function inputEvent(n, event, value) {
    clearTimeout(pendingInputs.get(n.id));
    if (event === "input" && composing) return;
    if (event === "input" && !composing) pendingInputs.set(n.id, setTimeout(() => {
      pendingInputs.delete(n.id);
      emit(n, event, value);
    }, 140));
    else {
      pendingInputs.delete(n.id);
      emit(n, event, value);
    }
  }

  function control(n, tag, type) {
    const c = el(tag);
    if (type) c.type = type;
    c.dataset.control = n.id;
    c.id = `control-${n.id}`;
    c.disabled = !!prop(n, "disabled", false);
    c.setAttribute("aria-label", label(n));
    if (prop(n, "required", false)) c.required = true;
    if (prop(n, "invalid", false)) c.setAttribute("aria-invalid", "true");
    return c;
  }

  function field(n, c) {
    const wrapper = el("label", undefined, "field");
    wrapper.htmlFor = c.id;
    wrapper.append(el("span", label(n)), c);
    const description = prop(n, "description", "");
    if (description) {
      const d = el("small", description, "description");
      d.id = `description-${n.id}`;
      c.setAttribute("aria-describedby", d.id);
      wrapper.append(d);
    }
    return wrapper;
  }

  function button(n, text, action, variant) {
    const b = control(n, "button", n.kind === "button" && prop(n, "type", "button") === "submit" ? "submit" : "button");
    const lines = prop(n, "icon_lines", null);
    if (n.kind === "button" && Array.isArray(lines)) {
      const ns = "http://www.w3.org/2000/svg";
      const icon = document.createElementNS(ns, "svg");
      icon.setAttribute("viewBox", "0 0 24 24");
      icon.setAttribute("width", "24");
      icon.setAttribute("height", "24");
      icon.setAttribute("aria-hidden", "true");
      for (const q of lines.slice(0, 32)) {
        if (!Array.isArray(q) || q.length !== 4 || !q.every(v => Number.isFinite(v) && v >= 0 && v <= 24)) continue;
        const line = document.createElementNS(ns, "line");
        ["x1", "y1", "x2", "y2"].forEach((key, i) => line.setAttribute(key, q[i]));
        line.setAttribute("stroke", "currentColor");
        line.setAttribute("stroke-width", "2");
        line.setAttribute("stroke-linecap", "round");
        icon.append(line);
      }
      b.append(icon);
      b.title = text;
    } else {
      b.textContent = text;
    }
    b.dataset.variant = variant || prop(n, "variant", "default");
    b.addEventListener("click", action);
    return b;
  }

  function tableColumns(n, rows) {
    let columns = prop(n, "columns", []);
    columns = Array.isArray(columns) ? columns.slice(0, 128).filter(c => typeof c === "string" || typeof c === "number" || c && typeof c === "object" && !Array.isArray(c)) : [];
    const sample = rows.find(row => row !== null && row !== undefined);
    if (!columns.length && sample && typeof sample === "object") columns = Array.isArray(sample) ? sample.map((_, key) => ({
      key,
      label: `Column ${key + 1}`
    })).slice(0, 128) : Object.keys(sample).slice(0, 128).map(key => ({
      key,
      label: key
    }));
    if (!columns.length) columns = [{
      key: 0,
      label: "Value"
    }];
    return columns.map((c, i) => typeof c !== "object" ? {
      key: c,
      label: String(c)
    } : {
      key: typeof c.key === "string" || typeof c.key === "number" ? c.key : i,
      label: display(c.label ?? c.key ?? `Column ${i + 1}`)
    });
  }

  function tableCell(row, column, index) {
    if (Array.isArray(row)) return row[typeof column.key === "number" || /^\d+$/.test(column.key) ? column.key : index];
    return row && typeof row === "object" ? row[column.key] : index === 0 ? row : null;
  }

  function sortButton(n, column, index, virtual) {
    const sort = sortState.get(n.id);
    const b = button(n, column.label, () => {
      const next = {
        key: column.key,
        direction: sort && sort.key === column.key && sort.direction === "ascending" ? "descending" : "ascending"
      };
      sortState.set(n.id, next);
      render();
      emit(n, "sort", next);
    }, "ghost");
    b.removeAttribute("id");
    b.dataset.control = `${n.id}:sort:${index}`;
    b.setAttribute("aria-label", `Sort by ${column.label}`);
    // A provider owns ordering across the whole virtual source. Sorting only the
    // current visible subset would display misleading, discontinuous results.
    if (virtual && !n.events?.sort) b.disabled = true;
    return b;
  }

  function table(n) {
    if (n.virtual_rows) return virtualList(n, true);
    const wrap = el("div", undefined, "table-wrap"),
      table = el("table");
    table.append(el("caption", label(n)));
    let rows = prop(n, "rows", []);
    rows = Array.isArray(rows) ? rows.slice() : [];
    const columns = tableColumns(n, rows);
    const sort = sortState.get(n.id);
    const columnIndex = sort ? Math.max(0, columns.findIndex(c => c.key === sort.key)) : 0;
    if (sort) rows.sort((a, b) => {
      const x = tableCell(a, columns[columnIndex], columnIndex),
        y = tableCell(b, columns[columnIndex], columnIndex);
      const cmp = typeof x === "number" && typeof y === "number" ? x - y : display(x).localeCompare(display(y));
      return sort.direction === "ascending" ? cmp : -cmp;
    });
    const head = el("thead"),
      header = el("tr");
    columns.forEach((c, index) => {
      const th = el("th");
      th.scope = "col";
      th.setAttribute("aria-sort", sort && sort.key === c.key ? sort.direction : "none");
      th.append(sortButton(n, c, index, false));
      header.append(th);
    });
    head.append(header);
    table.append(head);
    const body = el("tbody");
    rows.forEach((row, index) => {
      const tr = el("tr");
      if (n.events && n.events.select) {
        tr.tabIndex = 0;
        const select = () => emit(n, "select", {
          index,
          row
        });
        tr.addEventListener("click", select);
        tr.addEventListener("keydown", e => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            select();
          }
        });
      }
      columns.forEach((c, columnIndex) => {
        const value = tableCell(row, c, columnIndex);
        const td = el("td", display(value));
        if (/pnl|change|return/i.test(String(c.key))) td.className = num(value) < 0 ? "negative" : "positive";
        tr.append(td);
      });
      body.append(tr);
    });
    table.append(body);
    wrap.append(table);
    return wrap;
  }

  function virtualList(n, tableMode = false) {
    const range = ranges.get(n.id),
      region = regions.get(n.id),
      item = items.get(n.id);
    const scroll = el("div", undefined, "virtual-scroll"),
      view = el("div", undefined, "virtual-view");
    view.append(scroll);
    scroll.tabIndex = 0;
    scroll.setAttribute("role", tableMode ? "table" : "list");
    scroll.setAttribute("aria-label", label(n));
    if (!range) return view;
    const total = BigInt(range.total_rows),
      start = BigInt(range.start),
      maximum = BigInt(region?.max_scroll_row || "0");
    const visibleRows = state.rows[n.id] || [],
      columns = tableMode ? tableColumns(n, visibleRows.map(row => row.value)) : [],
      padding = num(n.style?.padding),
      bodyTop = tableMode ? padding + 32 : 0;
    if (tableMode) {
      scroll.setAttribute("aria-rowcount", String(total + 1n));
      scroll.setAttribute("aria-colcount", String(columns.length));
    }
    const cap = 8000000,
      chrome = Math.max(0, item.rect.height - (region?.viewport_height ?? item.rect.height)),
      fullHeight = Number(total) * range.row_height + chrome,
      capped = fullHeight > cap;
    const spacer = el("div", undefined, "virtual-spacer");
    spacer.style.height = `${Math.max(item.rect.height, Math.min(cap, fullHeight))}px`;
    const layer = el("div");
    layer.style.position = "sticky";
    layer.style.top = "0";
    layer.style.height = `${item.rect.height}px`;
    layer.style.overflow = "hidden";
    layer.style.clipPath = `inset(${num(n.style?.padding)}px)`;
    const rowHost = tableMode ? el("div", undefined, "virtual-table-body") : layer;
    if (tableMode) {
      rowHost.setAttribute("role", "rowgroup");
      rowHost.style.top = `${bodyTop}px`;
      rowHost.style.bottom = `${padding}px`;
      rowHost.style.left = `${padding}px`;
      rowHost.style.right = `${padding}px`;
      const headerGroup = el("div", undefined, "virtual-table-header"),
        header = el("div", undefined, "virtual-table-columns"),
        sort = sortState.get(n.id);
      headerGroup.setAttribute("role", "rowgroup");
      headerGroup.style.top = `${padding}px`;
      headerGroup.style.left = `${padding}px`;
      headerGroup.style.right = `${padding}px`;
      header.setAttribute("role", "row");
      header.setAttribute("aria-rowindex", "1");
      header.style.gridTemplateColumns = `repeat(${columns.length}, minmax(0, 1fr))`;
      columns.forEach((column, index) => {
        const cell = el("div", undefined, "virtual-table-cell");
        cell.setAttribute("role", "columnheader");
        cell.setAttribute("aria-colindex", String(index + 1));
        cell.setAttribute("aria-sort", sort && sort.key === column.key ? sort.direction : "none");
        cell.append(sortButton(n, column, index, true));
        header.append(cell);
      });
      headerGroup.append(header);
      layer.append(rowHost, headerGroup);
    }
    for (const row of visibleRows) {
      const r = el("div", undefined, "virtual-row");
      r.style.top = `${range.offset_y - item.rect.y + Number(BigInt(row.index) - start) * range.row_height - bodyTop}px`;
      r.style.height = `${range.row_height}px`;
      r.setAttribute("role", tableMode ? "row" : "listitem");
      if (tableMode) {
        r.className += " virtual-table-columns";
        r.style.gridTemplateColumns = `repeat(${columns.length}, minmax(0, 1fr))`;
        r.setAttribute("aria-rowindex", String(BigInt(row.index) + 2n));
      } else {
        r.setAttribute("aria-posinset", String(BigInt(row.index) + 1n));
        r.setAttribute("aria-setsize", String(range.total_rows));
      }
      if (!tableMode || n.events?.select) r.tabIndex = 0;
      const value = row.value;
      const values = tableMode ? columns.map((column, index) => tableCell(value, column, index)) : value && typeof value === "object" ? Object.values(value) : [value ?? `Row ${BigInt(row.index) + 1n}`];
      values.forEach((v, index) => {
        const cell = el("span", display(v), tableMode ? "virtual-table-cell" : undefined);
        if (tableMode) {
          cell.setAttribute("role", "cell");
          cell.setAttribute("aria-colindex", String(index + 1));
        }
        r.append(cell);
      });
      const choose = () => emit(n, "select", {
        index: row.index,
        row: value
      });
      r.addEventListener("click", choose);
      r.addEventListener("keydown", e => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          choose();
        }
      });
      rowHost.append(r);
    }
    spacer.append(layer);
    scroll.append(spacer);
    scroll.dataset.scroll = n.id;
    const effectiveRow = BigInt(region?.scroll_row || n.style?.scroll_row || "0"),
      effectiveOffset = num(region?.scroll_y ?? n.style?.scroll_y);
    const currentTop = capped ? (maximum > 0n ? Number(effectiveRow * 1000000000n / maximum) / 1000000000 * Math.max(0, cap - item.rect.height) : 0) : Number(effectiveRow) * range.row_height + effectiveOffset;
    let ready = false;
    requestAnimationFrame(() => {
      scroll.scrollTop = currentTop;
      requestAnimationFrame(() => {
        ready = true;
      });
    });
    let timer;
    scroll.addEventListener("scroll", () => {
      if (!ready) return;
      clearTimeout(timer);
      timer = setTimeout(() => {
        if (capped) {
          const fraction = Math.round(bounded(scroll.scrollTop / Math.max(1, cap - item.rect.height), 0, 1) * 1000000000);
          emit(n, "scroll", {
            row: String(maximum * BigInt(fraction) / 1000000000n),
            offset: fraction === 1000000000 ? num(region?.max_scroll_y) : 0
          });
        } else emit(n, "scroll", scroll.scrollTop);
      }, 60);
    }, {
      passive: true
    });
    if (capped) {
      const seek = el("div", undefined, "row-seek"),
        c = control(n, "input", "text");
      c.inputMode = "numeric";
      c.value = String(effectiveRow + 1n);
      c.setAttribute("aria-label", `Go to row, 1 to ${total}`);
      const go = () => {
        if (/^[0-9]{1,20}$/.test(c.value)) {
          const row = BigInt(c.value);
          emit(n, "scroll", {
            row: String(row > 0n ? (row - 1n > maximum ? maximum : row - 1n) : 0n),
            offset: 0
          });
        }
      };
      c.addEventListener("keydown", e => {
        if (e.key === "Enter") {
          e.preventDefault();
          go();
        }
      });
      seek.append(c, button(n, "Go", go, "outline"));
      view.append(seek);
    }
    return view;
  }

  function chart(n) {
    const fig = el("figure", undefined, "chart");
    fig.append(el("figcaption", label(n)));
    const model = n.chart || {},
      marks = Array.isArray(model.primitives) ? model.primitives.slice(0, 8192) : [];
    const ns = "http://www.w3.org/2000/svg",
      svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 1 1");
    svg.setAttribute("preserveAspectRatio", "none");
    svg.setAttribute("aria-hidden", "true");
    const dots = [];
    const colors = ["var(--chart-1)", "var(--chart-2)", "var(--chart-3)", "#b59bea", "#e5bf74", "#74c5dc", "#e89cc7", "#b4ce80"];
    for (const mark of marks) {
      const color = colors[Number.isInteger(mark.color) && mark.color >= 0 && mark.color < colors.length ? mark.color : 0];
      let shape;
      if (mark.kind === "path" || mark.kind === "triangle") {
        shape = document.createElementNS(ns, mark.kind === "triangle" || mark.fill ? "polygon" : "polyline");
        const points = Array.isArray(mark.points) ? mark.points.slice(0, 2048) : [];
        shape.setAttribute("points", points.map(p => bounded(p[0], 0, 1) + "," + bounded(p[1], 0, 1)).join(" "));
        shape.setAttribute("fill", mark.kind === "triangle" || mark.fill ? color : "none");
        if (mark.kind === "path" && !mark.fill) {
          shape.setAttribute("stroke", color);
          shape.setAttribute("stroke-width", "2");
          shape.setAttribute("vector-effect", "non-scaling-stroke");
        }
      } else if (mark.kind === "rect") {
        shape = document.createElementNS(ns, "rect");
        for (const key of ["x", "y", "width", "height"]) shape.setAttribute(key, bounded(mark[key], 0, 1));
        shape.setAttribute("fill", color);
      } else if (mark.kind === "dot") {
        shape = document.createElementNS(ns, "ellipse");
        shape.setAttribute("cx", bounded(mark.x, 0, 1));
        shape.setAttribute("cy", bounded(mark.y, 0, 1));
        dots.push([shape, bounded(mark.radius, 0, .1)]);
        shape.setAttribute("fill", color);
      }
      if (shape) {
        shape.setAttribute("opacity", bounded(mark.opacity ?? 1, 0, 1));
        svg.append(shape);
      }
    }
    fig.append(svg, el("span", String(model.summary || "No chart data"), "chart-summary"));
    // Measure the actual flex plot once mounted. Radius is relative to the
    // shorter plot side, matching native circles despite non-square viewBoxes.
    if (dots.length) requestAnimationFrame(() => {
      const rect = typeof svg.getBoundingClientRect === "function" ? svg.getBoundingClientRect() : items.get(n.id)?.rect;
      const w = Math.max(1, num(rect?.width, 1)), h = Math.max(1, num(rect?.height, 1)), shorter = Math.min(w, h);
      for (const [dot, radius] of dots) {
        dot.setAttribute("rx", radius * shorter / w);
        dot.setAttribute("ry", radius * shorter / h);
      }
    });
    if (model.chart_type === "multi_line" && Array.isArray(model.series)) {
      const legend = el("div", undefined, "chart-legend");
      model.series.slice(0, 8).forEach((name, i) => {
        const entry = el("span", String(name));
        entry.style.color = colors[i];
        legend.append(entry);
      });
      fig.append(legend);
    }
    return fig;
  }

  function overlay(n) {
    const wrap = el("div", undefined, "body");
    const modal = el("dialog");
    modal.dataset.kind = n.kind;
    modal.setAttribute("aria-labelledby", `title-${n.id}`);
    if (n.kind === "alert_dialog") modal.setAttribute("role", "alertdialog");
    const title = el("h2", label(n));
    title.id = `title-${n.id}`;
    modal.append(title);
    const description = el("p", prop(n, "description", ""), "description");
    description.id = `dialog-description-${n.id}`;
    modal.setAttribute("aria-describedby", description.id);
    modal.append(description);
    const childHost = el("div", undefined, "dialog-children");
    childHost.style.position = "relative";
    modal.append(childHost);
    modal.append(button(n, "Ã—", () => {
      local.set(n.id, false);
      modal.close();
    }, "ghost"));
    modal.lastChild.className = "dialog-close";
    modal.lastChild.setAttribute("aria-label", `Close ${label(n)}`);
    modal.addEventListener("close", () => {
      local.set(n.id, false);
      emit(n, "close", false);
    });
    wrap.append(button(n, prop(n, "trigger", label(n)), () => {
      local.set(n.id, true);
      modal.showModal();
      emit(n, "open", true);
    }), modal);
    const requested = !!prop(n, "open", false);
    if (retainedOpen.has(n.id) && retainedOpen.get(n.id) !== requested) local.delete(n.id);
    retainedOpen.set(n.id, requested);
    const open = local.has(n.id) ? local.get(n.id) : requested;
    if (open) requestAnimationFrame(() => {
      if (modal.isConnected && !modal.open) modal.showModal();
    });
    return wrap;
  }

  function content(n) {
    const kind = n.kind;
    if (kind === "button") return button(n, label(n), () => emit(n, "click", null));
    if (kind === "toggle") {
      const b = button(n, label(n), () => emit(n, "change", !prop(n, "value", false)), "outline");
      b.setAttribute("aria-pressed", String(!!prop(n, "value", false)));
      return b;
    }
    if (["input", "textarea", "combobox", "date_picker"].includes(kind)) {
      const allowedTypes = ["text", "email", "password", "number", "search", "tel", "url", "time", "date"];
      const type = kind === "date_picker" ? "date" : prop(n, "type", "text");
      const c = control(n, kind === "textarea" ? "textarea" : "input", allowedTypes.includes(type) ? type : "text");
      c.value = display(prop(n, "value", ""));
      c.placeholder = String(prop(n, "placeholder", ""));
      for (const key of ["min", "max", "step", "maxLength"])
        if (prop(n, key, null) !== null) c[key] = num(prop(n, key));
      c.addEventListener("input", () => inputEvent(n, "input", c.type === "number" ? num(c.value) : c.value));
      c.addEventListener("change", () => inputEvent(n, "change", c.type === "number" ? num(c.value) : c.value));
      c.addEventListener("keydown", e => {
        if (e.key === "Enter" && kind !== "textarea" && n.events && n.events.submit) {
          e.preventDefault();
          emit(n, "submit", c.value);
        }
      });
      const wrapper = field(n, c);
      if (kind === "combobox") {
        const list = el("datalist");
        list.id = `options-${n.id}`;
        options(n).forEach(o => {
          const option = el("option");
          option.value = display(o.value);
          option.label = o.label;
          list.append(option);
        });
        c.setAttribute("list", list.id);
        wrapper.append(list);
      }
      return wrapper;
    }
    if (["checkbox", "switch"].includes(kind)) {
      const c = control(n, "input", "checkbox");
      c.checked = !!prop(n, "checked", prop(n, "value", false));
      if (kind === "switch") c.setAttribute("role", "switch");
      c.addEventListener("change", () => emit(n, "change", c.checked));
      const l = el("label", undefined, "control");
      l.htmlFor = c.id;
      l.append(c, el("span", label(n)));
      return l;
    }
    if (kind === "select") {
      const c = control(n, "select");
      options(n).forEach(o => {
        const option = el("option", o.label);
        option.value = display(o.value);
        option.disabled = o.disabled;
        c.append(option);
      });
      c.value = display(prop(n, "value", options(n)[0]?.value ?? ""));
      c.addEventListener("change", () => emit(n, "change", c.value));
      return field(n, c);
    }
    if (kind === "radio_group") {
      const wrap = el("div", undefined, "toolbar"),
        opts = options(n);
      wrap.setAttribute("role", "radiogroup");
      wrap.setAttribute("aria-label", label(n));
      opts.forEach((o, index) => {
        const c = control(n, "input", "radio"),
          l = el("label", undefined, "control");
        c.id = `control-${n.id}-${index}`;
        c.dataset.control = `${n.id}:${index}`;
        c.name = `radio-${n.id}`;
        c.value = display(o.value);
        c.checked = display(prop(n, "value", opts[0]?.value)) === display(o.value);
        c.disabled = c.disabled || o.disabled;
        c.setAttribute("aria-label", o.label);
        l.htmlFor = c.id;
        l.append(c, el("span", o.label));
        c.addEventListener("change", () => {
          if (c.checked) emit(n, "change", o.value);
        });
        wrap.append(l);
      });
      return wrap;
    }
    if (kind === "slider") {
      const c = control(n, "input", "range");
      c.min = num(prop(n, "min", 0));
      c.max = num(prop(n, "max", 100));
      c.step = Math.max(0.000001, num(prop(n, "step", 1)));
      c.value = num(prop(n, "value", 0));
      const l = el("label", undefined, "field");
      l.htmlFor = c.id;
      const row = el("div", undefined, "control"),
        value = el("output", c.value, "range-value");
      row.append(c, value);
      l.append(el("span", label(n)), row);
      c.addEventListener("input", () => {
        value.value = c.value;
        inputEvent(n, "input", num(c.value));
      });
      c.addEventListener("change", () => inputEvent(n, "change", num(c.value)));
      return l;
    }
    if (["progress", "health_bar"].includes(kind)) {
      const b = el("div", undefined, "progress-body");
      const p = el(kind === "health_bar" ? "meter" : "progress");
      p.max = Math.max(1, num(prop(n, "max", 100)));
      p.value = bounded(prop(n, "value", 0), 0, p.max);
      p.setAttribute("aria-label", label(n));
      const text = el("div", undefined, "progress-label");
      text.append(el("span", label(n)), el("span", `${p.value} / ${p.max}`));
      b.append(text, p);
      return b;
    }
    if (["table", "data_table", "order_book", "position_table", "scoreboard"].includes(kind)) return table(n);
    if (kind === "virtual_list") return virtualList(n);
    if (kind === "chart") return chart(n);
    if (["dialog", "alert_dialog", "sheet", "drawer"].includes(kind)) return overlay(n);
    if (["tabs", "toggle_group", "hotbar", "inventory", "pagination", "radio_group", "calendar"].includes(kind)) {
      const wrap = el("div", undefined, kind === "tabs" ? "tabs" : kind === "inventory" ? "inventory" : "toolbar");
      wrap.setAttribute("aria-label", label(n));
      wrap.setAttribute("role", kind === "tabs" ? "tablist" : kind === "radio_group" ? "radiogroup" : "group");
      let opts = options(n);
      if (kind === "pagination" && !opts.length) opts = Array.from({
        length: Math.min(20, bounded(prop(n, "pages", 1), 1, 100000))
      }, (_, i) => ({
        label: String(i + 1),
        value: i + 1
      }));
      if (kind === "calendar") {
        const c = control(n, "input", "date");
        c.value = display(prop(n, "value", ""));
        c.addEventListener("change", () => emit(n, "change", c.value));
        return field(n, c);
      }
      opts.forEach((o, i) => {
        const selected = display(prop(n, "value", opts[0]?.value)) === display(o.value);
        const b = button(n, o.label, () => emit(n, ["hotbar", "inventory"].includes(kind) ? "select" : "change", o.value), "ghost");
        b.removeAttribute("id");
        b.dataset.control = `${n.id}:${i}`;
        b.disabled = b.disabled || o.disabled;
        if (kind === "tabs") {
          b.setAttribute("role", "tab");
          b.setAttribute("aria-selected", String(selected));
          b.tabIndex = selected ? 0 : -1;
          b.addEventListener("keydown", e => {
            if (["ArrowRight", "ArrowLeft", "Home", "End"].includes(e.key)) {
              e.preventDefault();
              const next = e.key === "Home" ? 0 : e.key === "End" ? opts.length - 1 : (i + (e.key === "ArrowRight" ? 1 : opts.length - 1)) % opts.length;
              wrap.children[next].focus();
              wrap.children[next].click();
            }
          });
        } else if (kind === "radio_group") {
          b.setAttribute("role", "radio");
          b.setAttribute("aria-checked", String(selected));
        } else b.setAttribute("aria-pressed", String(selected));
        wrap.append(b);
      });
      return wrap;
    }
    if (["accordion", "collapsible"].includes(kind)) {
      const wrap = el("div", undefined, "accordion");
      let items = prop(n, "items", [{
        title: label(n),
        content: prop(n, "description", "")
      }]);
      if (!Array.isArray(items)) items = [];
      items.forEach((item, index) => {
        const d = el("details");
        d.open = !!item.open;
        d.append(el("summary", item.title ?? item.label ?? index), el("p", item.content ?? item.description ?? ""));
        d.addEventListener("toggle", () => emit(n, "change", {
          index,
          open: d.open
        }));
        wrap.append(d);
      });
      return wrap;
    }
    if (["popover", "dropdown_menu", "context_menu"].includes(kind)) {
      const wrap = el("div", undefined, "popover"),
        details = el("details");
      details.append(el("summary", label(n)));
      const body = el("div", undefined, "menu-list");
      if (kind === "popover") body.append(el("p", prop(n, "description", "")));
      else options(n).forEach(o => {
        const b = button(n, o.label, () => {
          details.open = false;
          emit(n, "change", o.value);
        }, "ghost");
        b.removeAttribute("id");
        b.disabled = b.disabled || o.disabled;
        body.append(b);
      });
      details.append(body);
      details.addEventListener("toggle", () => emit(n, details.open ? "open" : "close", details.open));
      wrap.append(details);
      return wrap;
    }
    if (kind === "command") {
      const wrap = el("div", undefined, "field"),
        c = control(n, "input", "search"),
        list = el("div", undefined, "menu-list");
      c.placeholder = label(n);
      const update = () => {
        list.replaceChildren();
        options(n).filter(o => o.label.toLowerCase().includes(c.value.toLowerCase())).slice(0, 100).forEach(o => {
          const b = button(n, o.label, () => emit(n, "change", o.value), "ghost");
          b.removeAttribute("id");
          list.append(b);
        });
      };
      c.addEventListener("input", () => {
        update();
        inputEvent(n, "input", c.value);
      });
      wrap.append(c, list);
      update();
      return wrap;
    }
    if (kind === "tooltip") {
      const wrap = el("div", undefined, "tooltip-wrap"),
        trigger = button(n, label(n), () => {}, "ghost");
      let bubble;
      const hide = () => {
        bubble?.remove();
        bubble = null;
        trigger.removeAttribute("aria-describedby");
      };
      const show = () => {
        hide();
        bubble = el("div", prop(n, "description", ""), "tooltip-bubble");
        bubble.id = `tooltip-${n.id}`;
        bubble.setAttribute("role", "tooltip");
        document.body.append(bubble);
        const r = trigger.getBoundingClientRect();
        bubble.style.left = `${Math.max(4, Math.min(innerWidth - bubble.offsetWidth - 4, r.left))}px`;
        bubble.style.top = `${Math.min(innerHeight - bubble.offsetHeight - 4, r.bottom + 5)}px`;
        trigger.setAttribute("aria-describedby", bubble.id);
      };
      trigger.addEventListener("mouseenter", show);
      trigger.addEventListener("focus", show);
      trigger.addEventListener("mouseleave", hide);
      trigger.addEventListener("blur", hide);
      trigger.addEventListener("keydown", e => {
        if (e.key === "Escape") hide();
      });
      wrap.append(trigger);
      return wrap;
    }
    if (["stat", "price_ticker"].includes(kind)) {
      const wrap = el("div", undefined, "stat-body");
      wrap.append(el("span", label(n), "stat-label"), el("strong", display(prop(n, "value", "â€”")), "stat-value"), el("span", prop(n, "description", ""), "stat-description"));
      return wrap;
    }
    if (["alert", "toast", "empty"].includes(kind)) {
      const wrap = el("div", undefined, "alert");
      wrap.dataset.variant = prop(n, "variant", "default");
      wrap.setAttribute("role", kind === "alert" ? "alert" : "status");
      wrap.append(el("div", label(n), "alert-title"), el("div", prop(n, "description", ""), "description"));
      if (kind === "toast") wrap.append(button(n, "Dismiss", () => emit(n, "dismiss", null), "ghost"));
      return wrap;
    }
    if (kind === "avatar") {
      const a = el("div", label(n).split(/\s+/).slice(0, 2).map(s => s[0] || "").join(""), "avatar");
      a.setAttribute("role", "img");
      a.setAttribute("aria-label", label(n));
      return a;
    }
    if (["skeleton", "spinner"].includes(kind)) {
      const a = el("div", undefined, kind);
      a.setAttribute("role", "status");
      a.setAttribute("aria-label", label(n));
      return a;
    }
    if (kind === "crosshair") {
      const a = el("div", undefined, "crosshair");
      a.setAttribute("role", "img");
      a.setAttribute("aria-label", label(n));
      return a;
    }
    if (kind === "minimap") {
      const a = el("div", undefined, "minimap");
      a.setAttribute("role", "img");
      a.setAttribute("aria-label", label(n));
      const points = prop(n, "points", []);
      if (Array.isArray(points)) points.forEach(p => {
        const point = el("span", undefined, "map-point");
        point.style.left = `${bounded(p.x, 0, 100)}%`;
        point.style.top = `${bounded(p.y, 0, 100)}%`;
        a.append(point);
      });
      return a;
    }
    const tag = kind === "heading" ? `h${bounded(prop(n, "level", 2), 1, 6)}` : kind === "kbd" ? "kbd" : kind === "separator" ? "hr" : kind === "form" || kind === "trade_ticket" ? "form" : kind === "navigation" || kind === "sidebar" || kind === "breadcrumb" ? "nav" : "div";
    const body = el(tag, n.text || undefined, "body");
    if (kind === "heading") body.style.margin = "0";
    if (["navigation", "sidebar", "breadcrumb"].includes(kind)) body.setAttribute("aria-label", label(n));
    if (kind === "badge") {
      body.className = "badge";
      body.dataset.variant = prop(n, "variant", "default");
      body.setAttribute("role", "status");
    }
    if (["card", "hud", "page", "sidebar"].includes(kind) && n.text) body.className = "section-label";
    if (["form", "trade_ticket"].includes(kind)) {
      body.setAttribute("aria-label", label(n));
      body.addEventListener("submit", e => {
        e.preventDefault();
        const values = {};
        body.querySelectorAll("[data-control]").forEach(c => {
          if (c.name || c.dataset.control) values[c.name || c.dataset.control] = c.type === "checkbox" ? c.checked : c.value;
        });
        emit(n, "submit", values);
      });
    }
    return body;
  }

  function render() {
    if (!state) return;
    const config = state.config || {},
      theme = config.theme || {};
    document.title = config.title || "FluxR UI";
    const palette = config.palette || {}, rootStyle = document.documentElement.style;
    document.documentElement.dataset.theme = theme.preset === "paper" || !theme.preset && theme.mode === "light" ? "light" : "dark";
    document.documentElement.dataset.preset = theme.preset || "custom";
    for (const [key, tokens] of Object.entries({
      background: ["--background"], surface: ["--card"], raised: ["--muted"],
      text: ["--foreground"], muted: ["--muted-foreground"], border: ["--border"],
      accent: ["--primary", "--ring", "--chart-1"], on_accent: ["--primary-foreground"],
      positive: ["--positive", "--chart-2"], negative: ["--destructive", "--chart-3"]
    })) {
      for (const token of tokens) {
        rootStyle.removeProperty(token);
        if (/^#[0-9a-f]{6}$/i.test(palette[key] || "")) rootStyle.setProperty(token, palette[key]);
      }
    }
    rootStyle.removeProperty("--destructive-foreground");
    if (/^#[0-9a-f]{6}$/i.test(palette.negative || "")) rootStyle.setProperty("--destructive-foreground", onAccent(palette.negative));
    if (!theme.preset && /^#[0-9a-f]{6}$/i.test(theme.accent || "")) {
      document.documentElement.style.setProperty("--primary", theme.accent);
      document.documentElement.style.setProperty("--ring", theme.accent);
      document.documentElement.style.setProperty("--chart-1", theme.accent);
      document.documentElement.style.setProperty("--primary-foreground", onAccent(theme.accent));
    }
    document.documentElement.style.setProperty("--radius", `${bounded(theme.radius ?? 10, 0, 32)}px`);
    document.documentElement.style.setProperty("--density", String(bounded(theme.density ?? 1, .6, 1.8)));
    items = new Map(state.layout.items.map(item => [item.id, item]));
    ranges = new Map(state.layout.virtual_ranges.map(r => [r.id, r]));
    regions = new Map((state.layout.scroll_regions || []).map(r => [r.id, r]));
    const seen = new Set();
    shortcuts.clear();
    const build = (id, parentRect) => {
      const n = state.nodes[id],
        item = items.get(id);
      if (!n || !item) return null;
      seen.add(id);
      const shortcut = n.props?.shortcut;
      if (n.kind === "button" && n.events?.click && typeof shortcut === "string" && shortcut.length) {
        if (!shortcuts.has(shortcut)) shortcuts.set(shortcut, []);
        shortcuts.get(shortcut).push(id);
      }
      let entry = keyed.get(id);
      if (!entry || entry.kind !== n.kind) {
        if (entry) entry.wrap.remove();
        const wrap = el("div", undefined, "node");
        wrap.dataset.node = id;
        wrap.dataset.kind = n.kind;
        nodeHooks(wrap, id);
        entry = {
          wrap,
          kind: n.kind,
          signature: null,
          body: null,
          host: wrap
        };
        keyed.set(id, entry);
      }
      const wrap = entry.wrap;
      if (["card", "hud", "field", "container", "column", "row", "grid", "stack", "button_group", "menubar", "resizable"].includes(n.kind)) {
        wrap.setAttribute("role", ["card", "hud"].includes(n.kind) ? "region" : "group");
        wrap.setAttribute("aria-label", label(n));
      }
      const nativeFocus = ["button", "input", "textarea", "select", "slider", "switch", "checkbox", "combobox", "date_picker", "calendar", "toggle", "radio_group", "tabs", "hotbar", "inventory", "pagination", "command", "dialog", "alert_dialog", "sheet", "drawer", "popover", "dropdown_menu", "context_menu"].includes(n.kind);
      if (!nativeFocus && (n.events?.key || n.events?.focus || n.events?.blur)) wrap.tabIndex = 0;
      else wrap.removeAttribute("tabindex");
      const appearanceSignature = JSON.stringify(n.props?.appearance);
      if (entry.appearanceSignature !== appearanceSignature) {
        appearance(wrap, n.props?.appearance);
        entry.appearanceSignature = appearanceSignature;
      }
      const r = item.rect;
      wrap.style.left = `${r.x - parentRect.x}px`;
      wrap.style.top = `${r.y - parentRect.y}px`;
      wrap.style.width = `${r.width}px`;
      wrap.style.height = `${r.height}px`;
      wrap.style.zIndex = String(item.depth);
      const clip = item.clip;
      wrap.style.clipPath = clip && (clip.x > r.x || clip.y > r.y || clip.width < r.width || clip.height < r.height) ? `inset(${Math.max(0,clip.y-r.y)}px ${Math.max(0,r.x+r.width-clip.x-clip.width)}px ${Math.max(0,r.y+r.height-clip.y-clip.height)}px ${Math.max(0,clip.x-r.x)}px)` : "none";
      if (["popover", "dropdown_menu", "context_menu"].includes(n.kind)) wrap.style.overflow = "visible";
      const virtualRenderer = n.kind === "virtual_list" || !!n.virtual_rows && ["table", "data_table", "order_book", "position_table", "scoreboard"].includes(n.kind);
      const region = virtualRenderer ? null : regions.get(id);
      if (!!entry.scroller !== !!region) {
        if (entry.scroller) {
          while (entry.host.firstChild) wrap.append(entry.host.firstChild);
          entry.scroller.remove();
          entry.scroller = null;
          entry.host = wrap;
        }
        if (region) {
          const scroller = el("div", undefined, "region-scroll"),
            spacer = el("div", undefined, "region-spacer"),
            host = el("div", undefined, "region-viewport");
          scroller.tabIndex = 0;
          scroller.setAttribute("role", "region");
          scroller.setAttribute("aria-label", `${label(n)} scroll area`);
          spacer.append(host);
          scroller.append(spacer);
          while (wrap.firstChild) host.append(wrap.firstChild);
          wrap.append(scroller);
          entry.scroller = scroller;
          entry.spacer = spacer;
          entry.host = host;
          let timer;
          scroller.addEventListener("scroll", () => {
            if (entry.syncing) return;
            clearTimeout(timer);
            timer = setTimeout(() => {
              const current = regions.get(id),
                item = items.get(id);
              if (!current || !item || !state.nodes[id]) return;
              const extent = current.content_height + Math.max(0, item.rect.height - current.viewport_height),
                maxNative = Math.max(1, Math.min(8000000, extent) - item.rect.height);
              emit(state.nodes[id], "scroll", extent > 8000000 ? scroller.scrollTop / maxNative * current.max_scroll_y : scroller.scrollTop);
            }, 60);
          }, {
            passive: true
          });
        }
      }
      if (region) {
        const extent = region.content_height + Math.max(0, r.height - region.viewport_height);
        entry.spacer.style.height = `${Math.max(r.height, Math.min(8000000, extent))}px`;
        entry.host.style.height = `${r.height}px`;
        entry.syncing = true;
        const top = extent > 8000000 ? region.scroll_y / Math.max(1, region.max_scroll_y) * Math.max(0, 8000000 - r.height) : region.scroll_y;
        requestAnimationFrame(() => {
          if (Math.abs(entry.scroller.scrollTop - top) > 1) entry.scroller.scrollTop = top;
          requestAnimationFrame(() => {
            entry.syncing = false;
          });
        });
      }
      const virtualShape = virtualRenderer ? JSON.stringify([n.virtual_rows, ranges.get(id), regions.get(id), r.width, r.height]) : null;
      const signature = JSON.stringify([n.kind, n.text, n.props, n.chart, n.kind === "chart" ? [r.width, r.height] : null, n.events, local.get(id), ranges.get(id), state.rows[id], virtualShape, sortState.get(id)]);
      const active = document.activeElement,
        modalKind = ["dialog", "alert_dialog", "sheet", "drawer"].includes(n.kind),
        openChanged = modalKind && entry.openValue !== prop(n, "open", false);
      const editing = entry.body && entry.body.contains(active) && !openChanged && entry.virtualShape === virtualShape && (["INPUT", "TEXTAREA", "SELECT"].includes(active.tagName) || composing || Array.from(entry.body.querySelectorAll("dialog[open]")).some(d => d.contains(active)));
      if (entry.signature !== signature && !editing) {
        let body;
        try {
          body = content(n);
        } catch (_) {
          body = el("div", `Invalid component data for ${n.kind}.`, "description");
          body.setAttribute("role", "status");
        }
        if (entry.body) entry.body.replaceWith(body);
        else entry.host.prepend(body);
        entry.body = body;
        entry.signature = signature;
        entry.virtualShape = virtualShape;
      }
      entry.openValue = prop(n, "open", false);
      const target = modalKind ? entry.body.querySelectorAll(".dialog-children")[0] || entry.host : ["form", "trade_ticket"].includes(n.kind) ? entry.body : entry.host;
      const children = [];
      for (const child of n.children || []) {
        const childNode = state.nodes[child];
        if (childNode && prop(childNode, "tab", null) !== null && display(prop(childNode, "tab")) !== display(prop(n, "value"))) continue;
        const childElement = build(child, r);
        if (childElement) children.push(childElement);
      }
      // Retain stable DOM nodes and focused controls when unrelated feeds update.
      let previous = target === entry.host ? entry.body : null;
      for (const child of children) {
        const next = previous ? previous.nextSibling : target.firstChild;
        if (next !== child) target.insertBefore(child, next);
        previous = child;
      }
      if (modalKind) {
        let height = 0;
        for (const child of children) height = Math.max(height, num(child.style.top?.replace("px", "")) + num(child.style.height?.replace("px", "")));
        target.style.height = `${height}px`;
      }
      const retainedChildren = new Set(children);
      for (const child of Array.from(target.children)) {
        if (child.classList.contains("node") && !retainedChildren.has(child)) child.remove();
      }
      return wrap;
    };
    const root = build(state.root, {
      x: 0,
      y: 0
    });
    if (root && surface.firstChild !== root) surface.replaceChildren(root);
    surface.setAttribute("aria-label", config.title || "FluxR application");
    for (const [id, entry] of keyed)
      if (!seen.has(id)) {
        entry.wrap.remove();
        document.getElementById(`tooltip-${id}`)?.remove();
        keyed.delete(id);
      }
    if (local.size > 65536) local.delete(local.keys().next().value);
  }

  function refresh(force = false) {
    if (loading) {
      refreshAgain = refreshAgain || force;
      return loading;
    }
    loading = (async () => {
      try {
        do {
          refreshAgain = false;
          const response = await fetch(`/state?width=${Math.max(1, innerWidth)}&height=${Math.max(1, innerHeight)}`, {
            cache: "no-store",
            signal: AbortSignal.timeout(10000)
          });
          if (!response.ok) throw new Error("Local host unavailable.");
          state = await response.json();
          render();
          status("");
        } while (refreshAgain);
      } catch (error) {
        status(error.message || "Local host unavailable.");
      } finally {
        loading = null;
      }
    })();
    return loading;
  }
  async function watch() {
    if (watching || document.hidden) return;
    watching = true;
    let delay = 250;
    try {
      while (!document.hidden) {
        watchController = new AbortController();
        const timeout = setTimeout(() => watchController.abort(), 30000);
        try {
          const response = await fetch(`/changes?since=${state?.revision ?? 0}`, {
            cache: "no-store",
            signal: watchController.signal
          });
          if (!response.ok) throw new Error("Local host unavailable.");
          const change = await response.json();
          if (!state || change.revision !== state.revision) await refresh(true);
          delay = 250;
        } catch (error) {
          if (document.hidden) break;
          status("Reconnecting to local hostâ€¦");
          await new Promise(resolve => setTimeout(resolve, delay));
          delay = Math.min(5000, delay * 2);
        } finally {
          clearTimeout(timeout);
        }
      }
    } finally {
      watching = false;
    }
  }
  window.addEventListener("resize", () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => refresh(true), 80);
  });
  document.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.repeat || composing || event.altKey || event.ctrlKey || event.metaKey ||
        event.target?.isContentEditable || ["INPUT","TEXTAREA","SELECT"].includes(event.target?.tagName)) return;
    if (!state || typeof event.key !== "string") return;
    const key = event.key.toLowerCase();
    for (const id of shortcuts.get(key) || []) {
      const button = document.getElementById("control-" + id);
      if (button && !button.disabled) {
        event.preventDefault();
        button.click();
        return;
      }
    }
  });
  document.addEventListener("compositionstart", () => {
    composing = true;
  });
  document.addEventListener("compositionend", () => {
    composing = false;
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) watchController?.abort();
    else refresh(true).then(watch);
  });
  refresh(true).then(watch);
})();
