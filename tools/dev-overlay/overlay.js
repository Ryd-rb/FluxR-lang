import { DevelopmentOverlay } from '/pkg/fluxr.js';
import { BrowserPreviewSession } from './session-v2.js';

const endpoint = '/__fluxr/';
const attachments = new WeakMap();
// Rendering, drafts and async owner leases remain adapter-owned. These pure
// logical transitions also consume the shared cross-adapter conformance rows.
function interactionTransition(phase, event) {
    if (event === 'close' || event === 'dispose') return 'running';
    if (event === 'open' && phase === 'running') return 'selecting';
    if ((phase === 'selecting' || phase === 'editing') && event === 'start') return 'selecting';
    if ((phase === 'selecting' || phase === 'editing') && event === 'choose') return 'editing';
    if (phase === 'editing' && event === 'send') return 'sending';
    if (phase === 'sending' && event === 'failed') return 'editing';
    if (phase === 'sending' && event === 'sent') return 'running';
    return phase;
}
function interactionViewport(viewport, width, height) {
    const finite = (value, fallback) => Number.isFinite(value) ? value : fallback;
    return { width: Math.max(1, finite(viewport?.width, finite(width, 1))),
        height: Math.max(1, finite(viewport?.height, finite(height, 1))),
        left: Math.max(0, finite(viewport?.offsetLeft, 0)), top: Math.max(0, finite(viewport?.offsetTop, 0)) };
}
function disposedError() {
    const error = Error('Overlay attachment disposed');
    error.name = 'AbortError';
    return error;
}
function noteBudget(draft, limit) {
    // Rust str::trim uses Unicode White_Space (unlike JS trim, this includes
    // U+0085 and excludes U+FEFF). Count the exact canonical submission bytes.
    const canonical = draft.replace(/\r\n/g, '\n')
        .replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '');
    const bytes = new TextEncoder().encode(canonical).length;
    return { canonical, bytes, valid: bytes > 0 && bytes <= limit };
}

function diagnostic(cause, fallback) {
    try {
        const message = String(cause);
        if (message.trim()) return message;
    } catch {}
    return fallback;
}

function inspectionText(value, limit = 256) {
    if (typeof value !== 'string' || !value || value.length > limit || new TextEncoder().encode(value).length > limit) return false;
    for (const character of value) {
        const unit = character.charCodeAt(0);
        if (character.length === 1 && unit >= 0xd800 && unit <= 0xdfff) return false;
    }
    return true;
}

function componentSnapshot(input, capture, observation) {
    const source = Array.isArray(input) ? input : input?.components;
    if (!Array.isArray(source)) throw Error('components must be an array or a bounded component collection');
    let more = input?.more_components === true || capture.more_components === true;
    const rows = source.slice(0, 4096);
    if (rows.length < source.length) more = true;
    const counts = new Map();
    for (const row of rows) if (inspectionText(row?.id)) counts.set(row.id, (counts.get(row.id) ?? 0) + 1);
    const allocated = new Set(counts.keys());
    const frame = Number.isSafeInteger(capture.frame) && capture.frame >= 0 ? capture.frame : 'observation';
    const generation = Number.isSafeInteger(capture.code?.generation) ? capture.code.generation : 'legacy';
    const scope = `frame-${generation}-${frame}-${observation}`;
    const mapped = new Map(), retained = [];
    for (const [index, row] of rows.entries()) {
        const bounds = row?.bounds;
        if (!inspectionText(row?.kind) || !bounds || !['x', 'y', 'width', 'height'].every(key =>
            typeof bounds[key] === 'number' && Number.isFinite(Math.fround(bounds[key]))) ||
            Math.fround(bounds.width) <= 0 || Math.fround(bounds.height) <= 0 ||
            !Number.isFinite(Math.fround(Math.fround(bounds.x) + Math.fround(bounds.width))) ||
            !Number.isFinite(Math.fround(Math.fround(bounds.y) + Math.fround(bounds.height)))) {
            more = true; continue;
        }
        const stable = inspectionText(row.id) && counts.get(row.id) === 1 && source.length <= 4096 && !input.incomplete_id_set
            && (row.metadata?.stability === undefined || row.metadata.stability === 'stable');
        let id = row.id;
        if (!stable) {
            id = `${scope}:${index}`;
            let collision = 0;
            while (allocated.has(id)) id = `${scope}:${index}:${++collision}`;
        }
        allocated.add(id);
        const method = row.metadata?.bounds_method ?? 'client_rect';
        if (!['client_rect', 'projected_line', 'conservative_volume', 'mesh_estimate', 'scene_wide'].includes(method)) {
            more = true; continue;
        }
        let provenance = row.metadata?.source;
        if (!provenance || !/^[0-9a-f]{64}$/.test(provenance.source_sha256) || provenance.source_sha256 !== capture.code?.source_sha256 ||
            (capture.module != null && provenance.module !== capture.module) ||
            !inspectionText(provenance.module) || !inspectionText(provenance.declaration) ||
            !Number.isSafeInteger(provenance.start_byte) || !Number.isSafeInteger(provenance.end_byte) ||
            provenance.start_byte < 0 || provenance.start_byte >= provenance.end_byte || provenance.end_byte > 8388608) provenance = null;
        const component = { id, kind: row.kind,
            bounds: { x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height },
            metadata: { stability: stable ? 'stable' : 'frame_local', parent: null, bounds_method: method,
                source: provenance ? { module: provenance.module, source_sha256: provenance.source_sha256,
                    declaration: provenance.declaration, start_byte: provenance.start_byte, end_byte: provenance.end_byte } : null } };
        if (inspectionText(row.event, 2048)) component.event = row.event;
        if (inspectionText(row.metadata?.parent)) component.metadata.parent = row.metadata.parent;
        if (inspectionText(row.id) && counts.get(row.id) === 1) mapped.set(row.id, id);
        retained.push(component);
    }
    for (const component of retained) {
        const parent = component.metadata.parent;
        if (parent && counts.get(parent) > 1) component.metadata.parent = null;
        else if (parent && mapped.has(parent)) component.metadata.parent = mapped.get(parent);
    }
    const encoder = new TextEncoder();
    const keys = new Map(retained.map(row => [row.id, encoder.encode(row.id)]));
    retained.sort((a, b) => {
        const left = keys.get(a.id), right = keys.get(b.id);
        for (let index = 0; index < Math.min(left.length, right.length); index++)
            if (left[index] !== right[index]) return left[index] - right[index];
        return left.length - right.length;
    });
    let bytes = 2, count = 0;
    for (const component of retained) {
        const size = encoder.encode(JSON.stringify(component)).length + 1;
        if (bytes + size > 4 * 1024 * 1024) { more = true; break; }
        bytes += size; count++;
    }
    return { components: retained.slice(0, count), more_components: more };
}

function freezeComponents(input) {
    const rows = Array.isArray(input) ? input : input?.components;
    if (!Array.isArray(rows)) throw Error('components must be an array or a bounded component collection');
    return { more_components: input?.more_components === true || rows.length > 4096,
        incomplete_id_set: rows.length > 4096,
        components: rows.slice(0, 4096).map(row => ({ id: row?.id, kind: row?.kind, event: row?.event,
            bounds: row?.bounds ? { x: row.bounds.x, y: row.bounds.y, width: row.bounds.width, height: row.bounds.height } : null,
            metadata: row?.metadata ? { stability: row.metadata.stability, parent: row.metadata.parent,
                bounds_method: row.metadata.bounds_method, source: row.metadata.source ? {
                    module: row.metadata.source.module, source_sha256: row.metadata.source.source_sha256,
                    declaration: row.metadata.source.declaration, start_byte: row.metadata.source.start_byte,
                    end_byte: row.metadata.source.end_byte } : null } : undefined })) };
}

async function requestApi(path, body, signal, terminal = false) {
    const encoded = body === undefined ? undefined : JSON.stringify(body);
    const response = await fetch(
        endpoint + path,
        body === undefined
            ? { cache: 'no-store', signal }
            : {
                  method: 'POST',
                  headers: { 'Content-Type': 'application/json' },
                  body: encoded,
                  // Page unload can detach the caller before terminal delivery. Fetch
                  // keepalive admits at most 64 KiB of in-flight body per origin.
                  keepalive: terminal && new TextEncoder().encode(encoded).length <= 65536,
                  signal,
              },
    );
    if (!response.ok) {
        const error = Error(await response.text());
        error.status = response.status;
        throw error;
    }
    return response.status === 204 ? null : response.json();
}

// Call from a development entry after initializing FluxR WASM. The host owns its clock and checked publication boundary.
export async function attachOverlay({ setPaused, apply, components, instructions, protocol = 1,
    capabilities, snapshot, present, getPaused = () => false, acquirePause, signal, eventGeneration,
    disposeTimeoutMs = 250, openSource, resetInput = () => {} }) {
    if (protocol !== 1 && protocol !== 2) throw Error('Unsupported development protocol');
    if (!Number.isInteger(disposeTimeoutMs) || disposeTimeoutMs < 1 || disposeTimeoutMs > 1000)
        throw Error('disposeTimeoutMs must be 1..1000');
    if (attachments.has(document)) throw Error('Overlay already attached or disposing on this document');
    let disposed = false, finalized = false, finalizing = false, operations = 1,
        initialized = false, initializationFinished = false, timer = null, panelOpen = false, pauseOwned = false,
        closePanel = () => false, openPanel = () => false, viewStatus = () => ({}),
        releaseWasm = () => {}, terminal = async () => ({}), disposedResult;
    let phase = 'running', inputResetWarning = null;
    const transition = event => { phase = interactionTransition(phase, event); return phase; };
    const requests = new Set(), cleanups = [], sessions = new Map(), cancellation = new AbortController();
    let resolveDisposed;
    const disposal = new Promise(resolve => { resolveDisposed = resolve; });
    const current = () => { if (disposed) throw disposedError(); };
    const copy = value => value == null ? null : JSON.parse(JSON.stringify(value));
    async function finalize() {
        if (!disposed || operations || finalizing) return;
        finalizing = true;
        let result;
        try { result = await terminal(); }
        catch (error) { result = { cleanupError: diagnostic(error, 'Overlay cleanup failed') }; }
        try { releaseWasm(); }
        catch (error) { result.cleanupError = diagnostic(error, 'WASM release failed'); }
        finalized = true;
        attachments.delete(document);
        disposedResult = { ...result, state: 'disposed', protocol, phase };
        resolveDisposed(copy(disposedResult));
    }
    const finish = () => { operations--; void finalize(); };
    const begin = () => { current(); operations++; return finish; };
    function dispose() {
        if (!disposed) {
            disposed = true;
            transition('dispose');
            cancellation.abort();
            if (timer !== null) { clearTimeout(timer); timer = null; }
            for (const request of requests) request.abort();
            try { closePanel('dispose'); } catch {}
            for (const cleanup of cleanups.splice(0)) { try { cleanup(); } catch {} }
        }
        void finalize();
        return disposal;
    }
    const controller = {
        open: () => disposed ? false : openPanel(),
        close: () => closePanel(),
        dispose,
        status: () => copy(disposedResult ?? { ...viewStatus(), protocol, phase,
            state: disposed ? 'disposing' : initialized ? (panelOpen ? 'open' : 'closed') : 'initializing',
            pauseOwned, scheduled: timer !== null, requests: requests.size }),
    };
    attachments.set(document, controller);
    const abort = () => { void dispose(); };
    signal?.addEventListener('abort', abort, { once: true });
    cleanups.push(() => signal?.removeEventListener('abort', abort));
    if (signal?.aborted) void dispose();
    async function api(path, body) {
        current();
        const request = new AbortController();
        requests.add(request);
        try {
            const result = await requestApi(path, body, request.signal);
            if (typeof result?.session === 'string') sessions.set(result.session, path.startsWith('v2/') ? 2 : 1);
            current();
            return result;
        } finally { requests.delete(request); }
    }
    async function boundedRequest(path, body) {
        const request = new AbortController();
        let timeout;
        try {
            return await Promise.race([requestApi(path, body, request.signal, true), new Promise((_, reject) => {
                timeout = setTimeout(() => { request.abort(); reject(Error('Terminal delivery timed out')); }, disposeTimeoutMs);
            })]);
        } finally { clearTimeout(timeout); request.abort(); }
    }
    terminal = async () => {
        const closed = [];
        for (const [session, version] of sessions) {
            try { await boundedRequest(`${version === 2 ? 'v2/' : ''}${encodeURIComponent(session)}/close`, {}); closed.push({ session, closed: true }); }
            catch (error) { closed.push({ session, closed: error.status === 410, status: error.status ?? null }); }
        }
        return { sessions: closed };
    };
    try {
    current();
    const vm = new DevelopmentOverlay(JSON.stringify(await api('config')));
    releaseWasm = () => vm.free?.();
    const config = JSON.parse(vm.settings());
    const modal = document.createElement('dialog');
    modal.setAttribute('aria-label', 'Annotate the paused app');
    modal.setAttribute('aria-describedby', 'fluxr-interaction-help');
    modal.innerHTML = `<style>
      dialog.fluxr-annotation{position:fixed;inset:0;box-sizing:border-box;width:100vw;height:100dvh;max-width:none;max-height:none;padding:0;margin:0;border:0;background:transparent;color:#effafa;font:16px system-ui;touch-action:none;overflow:hidden}
      .fluxr-annotation::backdrop{background:#10222624}
      .fluxr-annotation .region{position:absolute;box-sizing:border-box;pointer-events:none;border:2px solid #67e0dd;background:#54e2dd25}
      .fluxr-annotation form{position:absolute;bottom:8px;left:8px;right:8px;margin:auto;max-width:560px;max-height:calc(100% - 16px);overflow:auto;overscroll-behavior:contain;box-sizing:border-box;background:#18282e;color:#eef6fa;border-radius:8px;padding:8px;display:grid;grid-template-columns:minmax(0,1fr) auto;gap:6px;align-items:center;touch-action:auto}
      .fluxr-annotation button,.fluxr-annotation textarea{font:inherit;margin:0;min-height:44px;box-sizing:border-box;border:1px solid #56727b;border-radius:5px;padding:5px 9px;background:#243c44;color:#fff}
      .fluxr-annotation textarea{width:100%;min-width:0;height:52px;resize:vertical;touch-action:auto}
      .fluxr-annotation .actions{display:flex;gap:4px;position:sticky;top:0;background:#18282e;z-index:2}.fluxr-annotation [hidden]{display:none}
      .fluxr-annotation .send{position:sticky;bottom:0;z-index:2}.fluxr-annotation .budget{grid-column:1/-1}
      .fluxr-annotation :focus-visible{outline:2px solid #67e0dd;outline-offset:2px}
      @media(max-width:480px){.fluxr-annotation .actions{grid-column:1/-1;grid-row:1;flex-wrap:wrap}.fluxr-annotation form>span{grid-column:1/-1}.fluxr-annotation button{max-width:100%;white-space:normal}}
      .fluxr-annotation .inspector{grid-column:1/-1;max-height:55dvh;overflow:auto;touch-action:auto}
      .fluxr-annotation select,.fluxr-annotation input{font:inherit;max-width:100%;box-sizing:border-box}
      .fluxr-annotation select{display:block;width:100%;min-height:120px}.fluxr-annotation pre{white-space:pre-wrap;overflow-wrap:anywhere;font:13px monospace}
      @media(max-height:400px){.fluxr-annotation .inspector{max-height:none}.fluxr-annotation select{min-height:88px}}
    </style>
    <div class="region" hidden></div><form><span role="status">Drag an area</span><div class="actions"><button type="button" class="target">Overlay feedback</button><button type="button" class="close" aria-label="Resume app">Resume</button></div><textarea hidden aria-label="Describe the change" aria-describedby="fluxr-note-budget" placeholder="Describe the change"></textarea><button hidden class="send">Send</button><small id="fluxr-note-budget" class="budget" role="status" aria-live="polite"></small></form>`;
    // Text from the host is inserted through textContent or escaped option text.
    modal.innerHTML = modal.innerHTML.replace('</form>', `<section class="inspector" aria-label="Component inspector"><p id="fluxr-interaction-help">Tab to select a component or request an empty region. Enter sends the note; Shift+Enter inserts a line. Escape resumes; the draft is retained.</p><label>Search components <input class="search" type="search"></label><select class="components" multiple size="6" aria-label="Frozen components; use arrows and Space to select"></select><p class="inventory" role="status"></p><button type="button" class="empty">Request an empty region</button><button type="button" class="refresh">Refresh snapshot</button><pre class="details"></pre><button type="button" class="source" disabled>Open admitted source</button><label><input class="events" type="checkbox"> Include selected recent events</label><pre class="event-details"></pre><details><summary>Retained preview history</summary><pre class="history"></pre></details></section></form>`);
    modal.className = 'fluxr-annotation';
    document.body.append(modal);
    cleanups.push(() => { try { modal.close(); } finally { modal.remove?.(); } });
    const get = (s) => modal.querySelector(s);
    const form = get('form'),
        note = get('textarea'),
        send = get('.send'),
        budget = get('.budget'),
        status = get('[role=status]'),
        region = get('.region');
    status.setAttribute('aria-live', 'polite');
    status.setAttribute('aria-atomic', 'true');
    let activePointer = null,
        target = 'app',
        session,
        sending = false,
        composing = false,
        previousFocus,
        frozen = [], frozenMore = false;
    let captured, reportDraft, polling = false, observation = 0, historyGeneration = null, displayedRegion = null;
    let inspection = null, selectedIds = null, receiptHistory = [], inspectionReady = false;
    const search = get('.search'), list = get('.components'), details = get('.details'), inventory = get('.inventory');
    const sourceButton = get('.source'), eventsToggle = get('.events');
    const escapeText = text => String(text).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
    function renderHistory() {
        get('.history').textContent = receiptHistory.length ? receiptHistory.map(r =>
            `Attempt ${r.attempt}: ${r.phase ?? (r.accepted ? 'activated (legacy; presentation unknown)' : 'rejected')}\n` +
            (r.error ? JSON.stringify(r.error) + '\n' : '') + (r.warnings ?? []).map(w => `${w.code}: ${w.message}`).join('\n')).join('\n\n') : 'No preview outcomes yet.';
    }
    function retainOutcome(outcome) {
        if (!outcome) return;
        const index = receiptHistory.findIndex(row => row.attempt === outcome.attempt);
        if (index >= 0) receiptHistory[index] = copy(outcome); else receiptHistory.push(copy(outcome));
        receiptHistory = receiptHistory.slice(-64); renderHistory();
    }
    function renderInspector(rebuildList = true) {
        const rows = inspection?.components ?? [];
        const query = search.value.toLowerCase().slice(0, 256);
        const matches = rows.filter(row => `${row.id} ${row.kind} ${row.metadata.parent ?? ''}`.toLowerCase().includes(query));
        if (rebuildList) list.innerHTML = matches.slice(0, 512).map(row => `<option value="${escapeText(row.id)}"${selectedIds?.has(row.id) ? ' selected' : ''}>${escapeText(row.metadata.parent ? row.metadata.parent + ' / ' : '')}${escapeText(row.id)} · ${escapeText(row.kind)} · ${escapeText(row.metadata.bounds_method)}</option>`).join('');
        list.disabled = !inspectionReady || sending || Boolean(v2?.pendingReport);
        eventsToggle.disabled = Boolean(v2?.pendingReport);
        inventory.textContent = !inspectionReady ? 'Loading snapshot; selection unavailable.' :
            `${rows.length} captured components; ${selectedIds === null ? 'region selection' : selectedIds.size + ' explicitly selected'}. ` +
            (!rows.length ? 'No components; use empty-region request. ' : '') +
            (inspection.more_components ? 'Component capture truncated/omitted entries. ' : '') +
            (matches.length > 512 ? 'List truncated to 512; refine search. ' : '');
        const selected = rows.filter(row => selectedIds?.has(row.id));
        const live = eventGeneration?.();
        const pinned = inspection?.code?.generation;
        details.textContent = `Runtime revision: ${live ?? 'unavailable'}; selected report revision: ${pinned ?? 'legacy unpinned'}\n` +
            (live != null && pinned != null && live !== pinned ? 'Running code differs; refresh/reselect explicitly.\n' : '') +
            `Frame: ${inspection?.frame ?? 'unavailable'}; presentation: ${inspection?.presentation ?? 'unavailable'}\n` +
            `Module: ${inspection?.module ?? 'unnamed/unavailable'}; source SHA-256: ${inspection?.code?.source_sha256 ?? 'unavailable'}\n` +
            (v2?.pendingReport ? `Report ${v2.pendingReport.report} delivery pending; retry retains this original snapshot and selection.\n` : '') +
            `State inspection: unsupported in this browser adapter.\n` +
            selected.slice(0, 16).map(row => `${row.id}: ${row.metadata.stability}; ${row.metadata.bounds_method} (bounds, not exact picking)\n` +
                (row.metadata.source ? JSON.stringify(row.metadata.source) : 'Source provenance unavailable')).join('\n') +
            (selected.length > 16 ? '\nDetails truncated to 16 selected rows.' : '');
        const source = selected.length === 1 ? selected[0].metadata.source : null;
        sourceButton.disabled = sending || !source || !inspection?.code || typeof openSource !== 'function' || capabilities?.source_inspection !== true;
        sourceButton.textContent = sourceButton.disabled ? 'Source navigation unavailable' : 'Open admitted source';
        const rowsEvents = inspection?.events ?? [];
        get('.event-details').textContent = eventsToggle.checked ? (inspection?.history_available ?
            JSON.stringify(rowsEvents.filter(row => selectedIds === null || selectedIds.has(row.id)).slice(-32), null, 2) : 'Event history unavailable for this snapshot.') : 'Recent events excluded; enable to inspect/include selected events. Display limited to 32; report bounded by host history.';
        renderHistory();
    }
    function syncHistory(generation) {
        if (!Number.isSafeInteger(generation) || generation < 1) return false;
        if (historyGeneration !== generation) { vm.reset_history(); historyGeneration = generation; }
        return true;
    }
    function recordEvent(id, action) {
        if (!v2 || syncHistory(eventGeneration?.())) vm.event(id, action);
    }
    let releasePause = () => {};
    function releasePointer() {
        if (activePointer !== null) {
            const pointer = activePointer;
            // Relinquish ownership before the browser emits lostpointercapture.
            activePointer = null;
            try {
                if (!modal.hasPointerCapture || modal.hasPointerCapture(pointer)) modal.releasePointerCapture?.(pointer);
            } catch {}
            vm.end();
        }
    }
    function resetHostInput(reason) {
        try { resetInput(reason); }
        catch (error) {
            inputResetWarning = diagnostic(error, 'unavailable');
            if (!disposed) status.textContent = 'Input reset warning: ' + inputResetWarning;
        }
    }
    function loseInteraction() {
        if (disposed || !panelOpen) return;
        const dragging = activePointer !== null;
        releasePointer();
        if (dragging) region.hidden = true;
        transition('lost');
        resetHostInput('lost');
    }
    function restoreFocus() {
        if (document.hasFocus?.() !== false && previousFocus?.isConnected === true && document.activeElement !== previousFocus)
            previousFocus.focus?.({ preventScroll: true });
        previousFocus = undefined;
    }
    closePanel = (reason = 'close') => {
        transition(reason === 'dispose' ? 'dispose' : 'close');
        if (!panelOpen) return false;
        releasePointer();
        panelOpen = false;
        resetHostInput(reason);
        if (vm.paused()) vm.toggle();
        modal.close();
        try { releasePause(); } finally { pauseOwned = false; releasePause = () => {}; }
        restoreFocus();
        return true;
    };
    cleanups.push(releasePointer);
    if (protocol === 2 && (typeof snapshot !== 'function' || typeof apply !== 'function'))
        throw Error('V2 requires admitted snapshot and checked compare-and-apply callbacks');
    const v2 = protocol === 2 ? await BrowserPreviewSession.connect({ vm, api, capabilities, instructions,
        snapshot, apply: (source, request) => apply(source, request, { signal: cancellation.signal }), present,
        isActive: () => !disposed,
        // Inspection remains independent of activation, but cannot relabel the
        // selected snapshot with a newer presentation while its note stays open.
        observe: async () => { if (!disposed && vm.paused()) await components(); },
        onOutcome: outcome => { if (!disposed) { retainOutcome(outcome); if (panelOpen) renderInspector(false); } },
        onWarning: message => { if (!disposed) status.textContent = 'Preview activated; observation warning: ' + message; },
    }) : null;
    current();
    function updateNoteBudget() {
        const result = noteBudget(note.value, config.note_limit);
        if (disposed) return result;
        budget.textContent = `${result.bytes}/${config.note_limit} UTF-8 bytes` +
            (result.bytes === 0 ? ' — enter a note' : result.bytes > config.note_limit ? ' — over limit' : '');
        send.disabled = sending || composing || !result.valid;
        return result;
    }
    note.oninput = () => { if (!disposed) updateNoteBudget(); };
    note.oncompositionstart = () => { if (!disposed) { composing = true; updateNoteBudget(); } };
    note.oncompositionend = () => { if (!disposed) { composing = false; updateNoteBudget(); } };
    updateNoteBudget();
    function display(r) {
        if (disposed) return;
        displayedRegion = { ...r };
        const origin = modal.getBoundingClientRect();
        Object.assign(region.style, {
            left: (r.x - (origin.left ?? origin.x ?? 0)) + 'px',
            top: (r.y - (origin.top ?? origin.y ?? 0)) + 'px',
            width: r.width + 'px',
            height: r.height + 'px',
        });
        region.hidden = false;
    }
    function editNote(focus = true) {
        if (disposed) return;
        transition('choose');
        note.hidden = send.hidden = false;
        updateNoteBudget();
        if (focus) note.focus({ preventScroll: true });
        if (focus && config.touch_keyboard) {
            try {
                navigator.virtualKeyboard?.show();
            } catch {}
        }
    }
    openPanel = () => {
        if (disposed || panelOpen || sending) return false;
        previousFocus = modal.contains?.(document.activeElement) ? undefined : document.activeElement;
        resetHostInput('open');
        current();
        if (acquirePause) {
            const release = acquirePause();
            if (typeof release !== 'function') throw Error('acquirePause must return a release function');
            releasePause = release;
            pauseOwned = true;
        } else if (!getPaused()) {
            setPaused(true);
            pauseOwned = true;
            releasePause = () => setPaused(false);
        }
        if (!vm.paused()) vm.toggle();
        panelOpen = true;
        transition('open');
        try {
            if (!v2?.pendingReport) {
                observation++;
                const opening = observation;
                inspection = null; selectedIds = null; inspectionReady = false;
                search.value = ''; eventsToggle.checked = false;
                if (v2) {
                    const viewport = { width: globalThis.innerWidth ?? 0, height: globalThis.innerHeight ?? 0,
                        device_scale: globalThis.devicePixelRatio ?? 1 };
                    const generation = eventGeneration?.();
                    const available = syncHistory(generation);
                    if (!available) vm.reset_history();
                    const history = JSON.parse(vm.capture_history());
                    try {
                        const host = snapshot();
                        const fallback = components();
                        // Copy bounded known fields now; no later host mutation can
                        // change the fallback observation during asynchronous hashing.
                        const pending = freezeComponents(fallback);
                        const token = observation;
                        captured = Promise.resolve(host).then(value => {
                            const selected = componentSnapshot(value.components === undefined ? pending : value,
                                value, token);
                            const coherent = available && generation === value.code?.generation;
                            return { value: { ...value, code: copy(value.code), components: selected.components,
                                more_components: selected.more_components,
                                viewport: copy(value.viewport ?? viewport), events: coherent ? history.events : [],
                                event_range: coherent ? history.event_range : { first: null, last: history.event_range.last },
                                history_available: coherent } };
                        }).catch(error => ({ error }));
                    } catch (error) { captured = Promise.resolve({ error }); }
                } else {
                    const inspected = componentSnapshot(components(), {}, observation);
                    frozen = inspected.components;
                    frozenMore = inspected.more_components;
                    inspection = { ...inspected, components: frozen }; inspectionReady = true;
                }
                if (v2) captured.then(result => {
                    if (disposed || opening !== observation || !panelOpen) return;
                    if (result.error) { inventory.textContent = 'Snapshot failed: ' + diagnostic(result.error, 'unavailable'); return; }
                    inspection = result.value; inspectionReady = true; renderInspector();
                });
            }
            renderInspector();
            current();
            status.textContent = (v2 ? 'Drag an area · revision-pinned previews' : 'Drag an area · legacy unpinned previews') +
                (inputResetWarning ? ' · Input reset warning: ' + inputResetWarning : '');
            note.hidden = send.hidden = region.hidden = true;
            target = 'app';
            releasePointer();
            modal.showModal();
            if (v2?.pendingReport) { display(v2.pendingReport.annotation.area); editNote(false); }
            return true;
        } catch (error) { closePanel(); throw error; }
    };
    function toggle() {
        if (disposed) return;
        if (panelOpen) closePanel(); else openPanel();
    }
    function listen(target, event, handler, options) {
        if (typeof target?.addEventListener !== 'function') return;
        const guarded = e => { if (!disposed) handler(e); };
        target.addEventListener(event, guarded, options);
        cleanups.push(() => target.removeEventListener?.(event, guarded, options));
    }
    listen(document,
        'keydown',
        (e) => {
            if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey || e.isComposing || composing) return;
            if (e.key === config.pause_key || (vm.paused() && e.key === 'Escape')) {
                e.preventDefault();
                e.stopImmediatePropagation();
                if (e.repeat) transition('repeat'); else toggle();
            }
        },
        true,
    );
    listen(globalThis, 'blur', loseInteraction);
    listen(document, 'visibilitychange', () => { if (document.hidden) loseInteraction(); });
    function reflow() {
        const viewport = interactionViewport(globalThis.visualViewport, globalThis.innerWidth, globalThis.innerHeight);
        Object.assign(modal.style, { inset: 'auto', left: viewport.left + 'px', top: viewport.top + 'px',
            width: viewport.width + 'px', height: viewport.height + 'px' });
        if (!region.hidden && displayedRegion) display(displayedRegion);
    }
    listen(globalThis, 'resize', reflow);
    listen(globalThis.visualViewport, 'resize', reflow);
    listen(globalThis.visualViewport, 'scroll', reflow);
    reflow();
    for (const action of ['click', 'change', 'input'])
        listen(document,
            action,
            (e) => {
                if (!vm.paused() && e.target instanceof Element) {
                    const el = e.target.closest('[data-fluxr-id],[id]');
                    if (el) recordEvent(el.dataset.fluxrId || el.id, action);
                }
            },
            true,
        );
    get('.close').onclick = () => { if (!disposed) closePanel(); };
    search.oninput = () => { if (!disposed) renderInspector(); };
    search.onkeydown = e => {
        if (e.key === 'Enter' && !e.isComposing && !e.ctrlKey && !e.metaKey && !e.altKey) e.preventDefault();
    };
    eventsToggle.onchange = () => { if (!disposed) renderInspector(); };
    list.onchange = () => {
        if (disposed || !panelOpen || sending || v2?.pendingReport || !inspectionReady) return;
        releasePointer();
        const valid = new Set(inspection.components.map(row => row.id));
        const chosen = Array.from(list.selectedOptions).map(option => option.value).filter(id => valid.has(id));
        if (chosen.length > 512) { status.textContent = 'Select at most 512 components.'; renderInspector(); return; }
        // Search hides rows, so retain selections outside the visible result set.
        const visible = new Set(Array.from(list.options).map(option => option.value));
        selectedIds = new Set([...(selectedIds ?? [])].filter(id => !visible.has(id)).concat(chosen));
        if (selectedIds.size > 512) { selectedIds = new Set(chosen); status.textContent = 'Selection limited to 512 components.'; }
        const parts = inspection.components.filter(row => selectedIds.has(row.id));
        if (parts.length) {
            const x = Math.min(...parts.map(row => row.bounds.x)), y = Math.min(...parts.map(row => row.bounds.y));
            const right = Math.max(...parts.map(row => row.bounds.x + row.bounds.width)), bottom = Math.max(...parts.map(row => row.bounds.y + row.bounds.height));
            vm.begin(x, y); display(JSON.parse(vm.drag(right, bottom))); vm.end();
        } else { vm.begin(0, 0); display(JSON.parse(vm.drag(1, 1))); vm.end(); }
        target = 'app'; renderInspector(false); editNote(false);
    };
    get('.empty').onclick = () => {
        if (disposed || !panelOpen || sending || v2?.pendingReport || !inspectionReady) return;
        releasePointer();
        selectedIds = new Set(); target = 'app'; vm.begin(0, 0); display(JSON.parse(vm.drag(1, 1))); vm.end(); renderInspector(); editNote();
    };
    get('.refresh').onclick = () => {
        if (disposed || sending || v2?.pendingReport) { status.textContent = 'Retry the retained report before refreshing.'; return; }
        closePanel(); openPanel();
    };
    sourceButton.onclick = async () => {
        if (disposed || sourceButton.disabled) return;
        const selected = inspection.components.filter(row => selectedIds?.has(row.id));
        const binding = copy({ code: inspection.code, module: selected[0].metadata.source.module, source: selected[0].metadata.source });
        try { await openSource(binding); }
        catch (error) { if (!disposed) status.textContent = 'Source open failed: ' + diagnostic(error, 'unavailable'); }
    };
    modal.oncancel = (e) => {
        e.preventDefault();
        if (!composing) toggle();
    };
    // close events are queued: an old event must not close a newly reopened dialog.
    modal.onclose = () => { if (!disposed && panelOpen && !modal.open) closePanel(); };
    get('.target').onclick = () => {
        if (disposed || !panelOpen || sending || v2?.pendingReport) return;
        releasePointer();
        target = 'overlay';
        const r = form.getBoundingClientRect();
        vm.begin(r.x, r.y);
        display(JSON.parse(vm.drag(r.right, r.bottom)));
        vm.end();
        recordEvent('overlay.panel', 'feedback selected');
        editNote();
    };
    modal.onpointerdown = (e) => {
        if (disposed || !panelOpen || activePointer !== null || form.contains(e.target) || !e.isPrimary || e.button !== 0 || sending || v2?.pendingReport) return;
        try { modal.setPointerCapture(e.pointerId); }
        catch { loseInteraction(); return; }
        activePointer = e.pointerId;
        transition('start');
        note.hidden = send.hidden = true;
        vm.begin(e.clientX, e.clientY);
        selectedIds = null; renderInspector();
        target = 'app';
        region.hidden = true;
    };
    modal.onpointermove = (e) => {
        if (disposed) return;
        if (activePointer === e.pointerId) display(JSON.parse(vm.drag(e.clientX, e.clientY)));
    };
    modal.onpointerup = (e) => {
        if (disposed || activePointer !== e.pointerId) return;
        display(JSON.parse(vm.drag(e.clientX, e.clientY)));
        releasePointer();
        editNote();
    };
    modal.onpointercancel = (e) => {
        if (e.pointerId === activePointer) loseInteraction();
    };
    modal.onlostpointercapture = e => { if (e.pointerId === activePointer) loseInteraction(); };
    note.onkeydown = (e) => {
        if (disposed) return;
        if (e.key === 'Enter' && !e.shiftKey && !e.altKey && !e.metaKey && !e.isComposing && !composing) {
            e.preventDefault();
            form.requestSubmit();
        }
    };
    let receipt;
    viewStatus = () => ({ session: v2?.session ?? session ?? null, transport: v2?.state ?? 'legacy_unpinned',
        history: copy(receiptHistory), selectedIds: selectedIds === null ? null : [...selectedIds], inputResetWarning,
        sending, pendingReceipt: copy(v2?.outcome?.receipt ?? receipt), pendingReport: copy(v2?.pendingReport) });
    terminal = async () => {
        const pending = v2?.outcome?.receipt ?? receipt;
        const ownerSession = v2?.session ?? session;
        let acknowledgement = null;
        if (pending && ownerSession) {
            try {
                const reply = await boundedRequest(`${v2 ? 'v2/' : ''}${encodeURIComponent(ownerSession)}/receipt`, pending);
                if (v2) {
                    const acknowledged = JSON.parse(vm.protocol_validate(JSON.stringify(reply.receipt)));
                    if (JSON.stringify({ ...acknowledged, duplicate: false }) !== JSON.stringify(pending))
                        throw Error('Terminal acknowledgement did not match the retained outcome');
                    v2.outcome = null;
                } else receipt = null;
                acknowledgement = 'delivered';
            } catch (error) { acknowledgement = diagnostic(error, 'Terminal acknowledgement failed'); }
        }
        const closed = [];
        for (const [id, version] of sessions) {
            try { await boundedRequest(`${version === 2 ? 'v2/' : ''}${encodeURIComponent(id)}/close`, {}); closed.push({ session: id, closed: true }); }
            catch (error) { closed.push({ session: id, closed: error.status === 410, status: error.status ?? null }); }
        }
        return { session: ownerSession ?? null, pendingReceipt: copy(v2?.outcome?.receipt ?? receipt),
            pendingReport: copy(v2?.pendingReport), draft: note.value, acknowledgement, sessions: closed };
    };
    cleanups.push(() => {
        for (const [node, handlers] of [[note, ['oninput', 'oncompositionstart', 'oncompositionend', 'onkeydown']],
            [form, ['onsubmit']], [modal, ['oncancel', 'onclose', 'onpointerdown', 'onpointerup', 'onpointermove', 'onpointercancel', 'onlostpointercapture']],
            [get('.close'), ['onclick']], [get('.target'), ['onclick']]])
            for (const handler of handlers) node[handler] = null;
        for (const selector of ['.search', '.components', '.events', '.empty', '.refresh', '.source'])
            for (const handler of ['onclick', 'oninput', 'onchange', 'onkeydown']) get(selector)[handler] = null;
    });
    function schedulePoll() {
        if (disposed || timer !== null) return;
        timer = setTimeout(() => { timer = null; return poll(); }, config.poll_ms);
    }
    async function poll() {
        if (disposed) return;
        const done = begin();
        try {
        if (v2) {
            try {
                const outcome = await v2.poll();
                if (disposed) return;
                if (outcome?.error) status.textContent = `Preview ${outcome.phase} (${outcome.error.code}): ${outcome.error.message}`;
                else if (outcome?.warnings.length) status.textContent = `Preview ${outcome.phase}; observation warning: ${outcome.warnings[0].message}`;
                else if (outcome) status.textContent = `Preview ${outcome.phase}`;
            }
            catch (error) { if (!disposed) status.textContent = diagnostic(error, 'Browser preview delivery failed'); }
            if (!disposed) {
                for (const completed of v2.completed.values()) retainOutcome(completed.receipt);
                retainOutcome(v2.outcome?.receipt);
                if (panelOpen) renderInspector();
            }
            if (!v2.expired) schedulePoll();
            return;
        }
        try {
            if (!receipt) {
                const patch = await api(session + '/preview');
                if (patch) {
                    let accepted = false, error;
                    try {
                        await apply(patch.source, undefined, { signal: cancellation.signal });
                        accepted = true;
                    } catch (e) {
                        error = diagnostic(e, 'Preview application rejected without a diagnostic.');
                    }
                    // Retain the application outcome until its receipt is acknowledged.
                    // Inspection observes a committed candidate; failure cannot undo it.
                    receipt = { attempt: patch.attempt, accepted, error };
                    retainOutcome(receipt);
                    if (accepted && !disposed && vm.paused()) {
                        try {
                            await components();
                        } catch (e) {
                            if (!disposed) status.textContent = 'Preview applied; component inspection warning: ' +
                                diagnostic(e, 'Component inspection failed without a diagnostic.');
                        }
                    }
                }
            }
            if (receipt && !disposed) {
                await api(session + '/receipt', receipt);
                receipt = null;
            }
        } catch (e) {
            if (!disposed) status.textContent = e.message;
        }
        schedulePoll();
        } finally { done(); }
    }
    form.onsubmit = async (e) => {
        e.preventDefault();
        if (disposed || !panelOpen || sending || phase !== 'editing') return;
        const validation = updateNoteBudget();
        if (composing || !validation.valid) return;
        const draft = note.value;
        const done = begin();
        try {
            sending = true;
            transition('send');
            form.setAttribute('aria-busy', 'true');
            updateNoteBudget();
            let parts =
                target === 'app'
                    ? frozen
                    : [
                          {
                              id: 'overlay.panel',
                              kind: 'annotation panel',
                              bounds: form.getBoundingClientRect().toJSON(),
                              metadata: { stability: 'stable', parent: null, bounds_method: 'client_rect', source: null },
                          },
                      ];
            const selected = region.getBoundingClientRect();
            for (const c of v2 || !eventsToggle.checked ? [] : parts) {
                const b = c.bounds;
                if (
                    c.event &&
                    b.x < selected.right &&
                    b.x + b.width > selected.left &&
                    b.y < selected.bottom &&
                    b.y + b.height > selected.top
                )
                    vm.event(c.id, c.event);
            }
            if (v2) {
                const capture = v2.pendingReport ? { value: {} } : await captured;
                current();
                if (!capture || capture.error) throw capture?.error ?? Error('Pause to capture an admitted report base');
                if (!v2.pendingReport && target === 'app') parts = capture.value.components;
                if (!v2.pendingReport && target === 'app' && selectedIds !== null) parts = parts.filter(row => selectedIds.has(row.id));
                const eventIds = new Set(parts.filter(row => {
                    const b = row.bounds;
                    return selectedIds !== null || (b.x < selected.right && b.x + b.width > selected.left &&
                        b.y < selected.bottom && b.y + b.height > selected.top);
                }).map(row => row.id));
                const reportCapture = { ...capture.value,
                    events: eventsToggle.checked ? (capture.value.events ?? []).filter(row => eventIds.has(row.id)) : [],
                    history_available: eventsToggle.checked && capture.value.history_available === true };
                if (!v2.pendingReport) reportDraft = draft;
                await v2.report(validation.canonical, parts, target, reportCapture);
                current();
                if (!polling) { polling = true; schedulePoll(); }
                if (note.value === reportDraft) note.value = '';
                reportDraft = undefined;
            } else {
                if (!eventsToggle.checked) vm.reset_history();
                if (target === 'app' && selectedIds !== null) parts = parts.filter(row => selectedIds.has(row.id));
                const report = JSON.parse(vm.report(validation.canonical, JSON.stringify(parts), target));
                report.more_components = Boolean(report.more_components || (target === 'app' && frozenMore));
                const metadata = new Map(parts.map(part => [part.id, part.metadata]));
                for (const selected of report.components ?? []) {
                    if (metadata.has(selected.id)) selected.metadata = copy(metadata.get(selected.id));
                }
                const reply = await api('report', { session, report, app: location.pathname, instructions });
                const first = !session;
                session = reply.session;
                if (first) schedulePoll();
                if (note.value === draft) note.value = '';
            }
            sending = false;
            transition('sent');
            closePanel();
        } catch (e) {
            transition('failed');
            if (!disposed) status.textContent = e.message;
        } finally {
            sending = false;
            if (!disposed) form.setAttribute('aria-busy', 'false');
            updateNoteBudget();
            done();
        }
    };
    initialized = true;
    return controller;
    } catch (error) {
        void dispose();
        initializationFinished = true;
        finish();
        const result = await disposal;
        if (error && typeof error === 'object') error.disposal = result;
        throw error;
    } finally { if (!initializationFinished) finish(); }
}
