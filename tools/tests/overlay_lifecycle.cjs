// Actual attachment + compiled development WASM; no browser automation.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
const { createHash } = require('node:crypto');
if (!process.env.FLUXR_OVERLAY_WASM_MODULE) throw Error('Set FLUXR_OVERLAY_WASM_MODULE to matching development Node/WASM fluxr.js');
const wasm = require(process.env.FLUXR_OVERLAY_WASM_MODULE);
const fixture = name => JSON.parse(fs.readFileSync(path.join(__dirname, '../../schemas/fixtures/development-overlay-v2', name + '.json'), 'utf8'));
const clone = value => JSON.parse(JSON.stringify(value));
const hash = value => createHash('sha256').update(value).digest('hex');
const flush = () => new Promise(resolve => setImmediate(resolve));
function deferred() { let resolve; const promise = new Promise(done => { resolve = done; }); return { promise, resolve }; }

function harness({ initiallyPaused = false, applyGate, cooperative = false, receiptBeforeGate = true } = {}) {
    let clock = 0, serial = 0, hostPaused = initiallyPaused, active = fixture('report').code;
    let created = 0, frees = 0, afterFree = 0, applyCalls = 0, commits = 0, presentationCalls = 0, restores = 0;
    let nextSession = 0;
    const listeners = new Map(), dialogs = new Set(), timers = new Map(), nodes = new Map();
    const calls = [], gates = new Map(), pauseWrites = [], previews = [], serverSessions = new Map();
    const applyEntered = deferred();
    const rect = { x: 0, y: 0, left: 0, top: 0, width: 100, height: 100, right: 100, bottom: 100,
        toJSON() { return { x: 0, y: 0, width: 100, height: 100 }; } };
    class Element {
        constructor() { this.style = {}; this.value = ''; this.textContent = ''; this.hidden = false; this.isConnected = true; }
        setAttribute() {}
        focus() { document.activeElement = this; }
        getBoundingClientRect() { return rect; }
        contains() { return false; }
        closest() { return null; }
    }
    const originalFocus = new Element();
    originalFocus.focus = () => { restores++; document.activeElement = originalFocus; };
    const document = {
        activeElement: originalFocus,
        body: { append(modal) { dialogs.add(modal); modal.isConnected = true; } },
        createElement() {
            const modal = new Element(); modal.open = false; modal.pointers = new Set();
            modal.showModal = () => { assert.equal(modal.isConnected, true); modal.open = true; };
            modal.close = () => { modal.open = false; };
            modal.remove = () => { modal.isConnected = false; dialogs.delete(modal); };
            modal.setPointerCapture = pointer => { modal.pointers.add(pointer); };
            modal.hasPointerCapture = pointer => modal.pointers.has(pointer);
            modal.releasePointerCapture = pointer => { modal.pointers.delete(pointer); };
            const children = new Map();
            modal.querySelector = selector => {
                if (!children.has(selector)) children.set(selector, new Element());
                nodes.set(selector, children.get(selector));
                return children.get(selector);
            };
            return modal;
        },
        addEventListener(event, callback) {
            if (!listeners.has(event)) listeners.set(event, new Set());
            listeners.get(event).add(callback);
        },
        removeEventListener(event, callback) { listeners.get(event)?.delete(callback); },
    };
    const model = function(settings) {
        const real = new wasm.DevelopmentOverlay(settings); let freed = false; created++;
        return new Proxy(real, { get(target, key) {
            if (key === 'free') return () => { assert.equal(freed, false, 'one free per model'); freed = true; frees++; real.free(); };
            const value = target[key];
            if (typeof value !== 'function') return value;
            return (...args) => { if (freed) { afterFree++; throw Error('Use after WASM free'); } return value.apply(target, args); };
        } });
    };
    const response = (body, status = 200) => ({ ok: status < 400, status, json: async () => body, text: async () => JSON.stringify(body) });
    const fetch = async (url, options) => {
        const route = url.replace('/__fluxr/', ''), stage = route === 'config' ? 'config' : route === 'v2/session' ? 'session' : route.split('/').pop();
        const body = options.body ? JSON.parse(options.body) : null;
        calls.push({ route, stage, body, signal: options.signal });
        let value, status = 200;
        const process = () => {
            const id = route.split('/').find(part => part.startsWith('session-'));
            if (stage === 'config') value = {};
            else if (stage === 'session') {
                const session = 'session-' + (++nextSession).toString(16).padStart(32, '0');
                value = { session, report: 1, attempt: 1, candidate: 'candidate-' + nextSession };
                serverSessions.set(session, { pending: false, receipts: new Map() });
            } else if (stage === 'report') {
                if (route === 'report') {
                    const session = body.session ?? ('session-' + (++nextSession).toString(16).padStart(32, '0'));
                    if (!serverSessions.has(session)) serverSessions.set(session, { pending: false, receipts: new Map() });
                    value = { session };
                } else value = { session: id, report: 2, attempt: 1, candidate: 'candidate-' + nextSession };
            }
            else if (stage === 'preview') {
                value = previews.shift(); if (!value) status = 204;
                else serverSessions.get(id).pending = true;
            } else if (stage === 'receipt') {
                const session = serverSessions.get(id);
                const duplicate = session.receipts.has(body.attempt);
                session.receipts.set(body.attempt, clone(body)); session.pending = false;
                value = { session: id, report: 2, attempt: 2, candidate: 'candidate-next', receipt: { ...body, duplicate } };
                if (!route.startsWith('v2/')) status = 204;
            } else if (stage === 'close') {
                const session = serverSessions.get(id);
                if (session?.pending) { value = { message: 'Acknowledge the pending outcome first' }; status = 409; }
                else { value = { session: id, closed: true }; serverSessions.delete(id); }
            } else throw Error('Unknown test route ' + route);
        };
        if (stage !== 'receipt' || receiptBeforeGate) process();
        // Deliberately ignore AbortSignal so late continuations are exercised.
        if (gates.has(stage)) await gates.get(stage).promise;
        if (stage === 'receipt' && !receiptBeforeGate) process();
        return response(value, status);
    };
    const sandbox = vm.createContext({ TextEncoder, AbortController, DevelopmentOverlay: model, document, Element,
        location: { pathname: '/' }, innerWidth: 800, innerHeight: 600, devicePixelRatio: 1, fetch,
        setTimeout(callback, delay) { const id = ++serial; timers.set(id, { callback, at: clock + delay }); return id; },
        clearTimeout(id) { timers.delete(id); } });
    vm.runInContext(fs.readFileSync(path.join(__dirname, '../dev-overlay/session-v2.js'), 'utf8')
        .replace('export class BrowserPreviewSession', 'class BrowserPreviewSession'), sandbox);
    vm.runInContext(fs.readFileSync(path.join(__dirname, '../dev-overlay/overlay.js'), 'utf8')
        .replace("import { DevelopmentOverlay } from '/pkg/fluxr.js';", '')
        .replace("import { BrowserPreviewSession } from './session-v2.js';", '')
        .replace('export async function attachOverlay', 'async function attachOverlay'), sandbox);
    const options = { protocol: 2, capabilities: fixture('capabilities'),
        getPaused: () => hostPaused, setPaused: value => { hostPaused = value; pauseWrites.push(value); },
        snapshot: async () => ({ code: clone(active), module: null, state_revision: null, presentation: 'frame-1', frame: 1, clock: 10 }),
        components: () => [],
        apply: async (source, request, operation) => {
            applyCalls++; applyEntered.resolve(operation);
            if (applyGate) await applyGate.promise;
            if (cooperative && operation.signal.aborted) { const error = Error('Publication cancelled'); error.name = 'AbortError'; throw error; }
            commits++; active = { ...active, generation: active.generation + 1, source_sha256: hash(source) };
            return { code: clone(active) };
        }, present: async () => { presentationCalls++; return 'frame-2'; }, instructions: '' };
    function enqueue(controller) {
        if (controller.status().protocol === 1) { previews.push({ attempt: 1, source: 'checked legacy candidate' }); return; }
        const report = calls.filter(call => call.stage === 'report').at(-1).body;
        const request = fixture('request-module-without-name');
        Object.assign(request, { session: controller.status().session, candidate: 'candidate-' + nextSession,
            expected_code: report.code });
        previews.push(request);
    }
    function select(controller) {
        controller.open();
        const modal = [...dialogs][0];
        modal.onpointerdown({ target: {}, isPrimary: true, button: 0, pointerId: 7, clientX: 0, clientY: 0 });
        modal.onpointerup({ pointerId: 7, clientX: 100, clientY: 100 });
        nodes.get('textarea').value = 'Checked lifecycle change';
    }
    return { calls, gates, dialogs, listeners, timers, originalFocus, nodes, applyEntered, options,
        attach: extra => sandbox.attachOverlay({ ...options, ...extra }), enqueue, select,
        submit: () => nodes.get('form').onsubmit({ preventDefault() {} }),
        hotkey() { for (const listener of listeners.get('keydown') ?? []) listener({ key: 'F12', preventDefault() {}, stopImmediatePropagation() {} }); },
        fire() { const [id, timer] = [...timers].sort((a, b) => a[1].at - b[1].at)[0]; timers.delete(id); clock = timer.at; return timer.callback(); },
        stats: () => ({ created, frees, afterFree, applyCalls, commits, presentationCalls, restores, hostPaused,
            listeners: [...listeners.values()].reduce((sum, set) => sum + set.size, 0), dialogs: dialogs.size, timers: timers.size }),
        pauseWrites,
    };
}

test('attach/close/dispose/reattach owns one handler/dialog/poll chain and frees once', { timeout: 5000 }, async () => {
    const h = harness(), first = await h.attach();
    assert.equal(h.stats().listeners, 4); assert.equal(h.stats().dialogs, 1);
    await assert.rejects(h.attach(), /already attached/);
    h.select(first); await h.submit();
    assert.equal(first.status().state, 'closed');
    assert.equal(h.stats().timers, 1);
    const session = first.status().session;
    first.open(); first.close();
    assert.equal(first.status().session, session);
    h.enqueue(first); await h.fire();
    assert.equal(h.stats().commits, 1); // Closed annotation still processes previews.
    assert.equal(h.stats().timers, 1);
    const oldTimer = [...h.timers.values()][0].callback;
    const disposal = first.dispose(); assert.equal(first.dispose(), disposal);
    const result = await disposal;
    assert.equal(result.state, 'disposed'); assert.equal(result.pendingReceipt, null);
    assert.equal(h.stats().frees, 1); assert.equal(h.stats().listeners, 0); assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().timers, 0);
    await oldTimer(); assert.equal(h.stats().commits, 1);
    const second = await h.attach();
    h.hotkey(); assert.equal(second.status().state, 'open');
    assert.equal(first.open(), false); assert.equal(first.close(), false);
    await second.dispose();
    assert.equal(h.stats().frees, 2); assert.equal(h.stats().afterFree, 0);
});

test('initially paused host stays paused and valid focus/pointer ownership is released', { timeout: 5000 }, async () => {
    for (const connected of [true, false]) {
        const h = harness({ initiallyPaused: true }), controller = await h.attach();
        controller.open();
        h.originalFocus.isConnected = connected;
        const modal = [...h.dialogs][0];
        modal.onpointerdown({ target: {}, isPrimary: true, button: 0, pointerId: 8, clientX: 0, clientY: 0 });
        assert.equal(modal.pointers.size, 1);
        await controller.dispose();
        assert.equal(modal.pointers.size, 0);
        assert.equal(h.stats().hostPaused, true);
        assert.deepEqual(h.pauseWrites, []);
        assert.equal(h.stats().restores, connected ? 1 : 0);
    }
});

for (const stage of ['config', 'session']) {
    test(`abort during ${stage} loading ignores late response and releases startup resources`, { timeout: 5000 }, async () => {
        const h = harness(), gate = deferred(), cancellation = new AbortController();
        h.gates.set(stage, gate);
        const attaching = h.attach({ signal: cancellation.signal });
        await flush(); cancellation.abort();
        await assert.rejects(h.attach(), /already attached/);
        assert.equal(h.calls.find(call => call.stage === stage).signal.aborted, true);
        gate.resolve();
        await assert.rejects(attaching, error => error.name === 'AbortError' && error.disposal.state === 'disposed');
        assert.equal(h.stats().listeners, 0); assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().timers, 0);
        assert.equal(h.stats().frees, stage === 'config' ? 0 : 1);
        if (stage === 'session') assert.equal(h.calls.filter(call => call.stage === 'close').length, 1);
        h.gates.delete(stage);
        const next = await h.attach(); await next.dispose();
        assert.equal(h.stats().afterFree, 0);
    });
}

test('close during report delivery stays closed and retains the live session', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach(), gate = deferred();
    h.gates.set('report', gate); h.select(controller);
    const submission = h.submit(); await flush();
    controller.close(); assert.equal(controller.status().state, 'closed');
    gate.resolve(); await submission;
    assert.equal(controller.status().state, 'closed'); assert.equal(h.stats().timers, 1);
    assert.equal(h.stats().frees, 0);
    await controller.dispose();
});

for (const stage of ['report', 'preview']) {
    test(`dispose during ${stage} delivery cannot reopen, apply or schedule after a late response`, { timeout: 5000 }, async () => {
        const h = harness(), controller = await h.attach(), gate = deferred();
        h.select(controller);
        let operation;
        if (stage === 'report') { h.gates.set(stage, gate); operation = h.submit(); }
        else { await h.submit(); h.enqueue(controller); h.gates.set(stage, gate); operation = h.fire(); }
        await flush();
        const disposal = controller.dispose();
        assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().listeners, 0); assert.equal(h.stats().frees, 0);
        gate.resolve(); await operation;
        const result = await disposal;
        assert.equal(h.stats().commits, 0); assert.equal(h.stats().timers, 0); assert.equal(h.stats().afterFree, 0); assert.equal(h.stats().frees, 1);
        if (stage === 'preview') assert.equal(result.sessions[0].status, 409); // Pending server delivery is surfaced, not invented as rejected.
    });
}

for (const cooperative of [true, false]) {
    test(`dispose during ${cooperative ? 'cooperative' : 'already-running'} apply retains terminal truth and waits before freeing`, { timeout: 5000 }, async () => {
        const gate = deferred(), h = harness({ applyGate: gate, cooperative }), controller = await h.attach();
        h.select(controller); await h.submit(); h.enqueue(controller);
        const processing = h.fire(); const operation = await h.applyEntered.promise;
        const disposal = controller.dispose();
        assert.equal(operation.signal.aborted, true);
        assert.equal(h.stats().frees, 0);
        await assert.rejects(h.attach(), /disposing/);
        gate.resolve(); await processing;
        const result = await disposal;
        const receipt = h.calls.find(call => call.stage === 'receipt').body;
        assert.equal(receipt.accepted, !cooperative);
        assert.equal(receipt.phase, cooperative ? 'cancelled' : 'activated');
        assert.equal(h.stats().commits, cooperative ? 0 : 1);
        assert.equal(h.stats().presentationCalls, 0);
        assert.equal(result.pendingReceipt, null); assert.equal(result.acknowledgement, 'delivered');
        assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0); assert.equal(h.stats().timers, 0);
    });
}

test('dispose during receipt response loss drains the original accepted outcome once without reapplying', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach(), gate = deferred();
    h.select(controller); await h.submit(); h.enqueue(controller); h.gates.set('receipt', gate);
    const processing = h.fire(); await flush();
    assert.equal(h.calls.filter(call => call.stage === 'receipt').length, 1);
    const disposal = controller.dispose(); assert.equal(h.stats().frees, 0);
    h.gates.delete('receipt'); gate.resolve(); await processing;
    const result = await disposal;
    const receipts = h.calls.filter(call => call.stage === 'receipt').map(call => call.body);
    assert.equal(receipts.length, 2); assert.deepEqual(receipts[0], receipts[1]);
    assert.equal(receipts[0].accepted, true); assert.equal(h.stats().commits, 1);
    assert.equal(result.pendingReceipt, null); assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0);
});

test('bounded terminal drain surfaces an accepted receipt and tolerates a late network response after free', { timeout: 5000 }, async () => {
    const applyGate = deferred(), h = harness({ applyGate, receiptBeforeGate: false }), controller = await h.attach({ disposeTimeoutMs: 20 });
    h.select(controller); await h.submit(); h.enqueue(controller);
    const processing = h.fire(); await h.applyEntered.promise;
    const gate = deferred(); h.gates.set('receipt', gate);
    const disposal = controller.dispose(); applyGate.resolve(); await processing; await flush();
    assert.equal(h.stats().timers, 1);
    await h.fire();
    const result = await disposal;
    assert.equal(result.pendingReceipt.accepted, true); assert.equal(result.pendingReceipt.phase, 'activated');
    assert.match(result.acknowledgement, /timed out/); assert.equal(result.sessions[0].status, 409);
    assert.equal(h.stats().frees, 1); assert.equal(h.stats().timers, 0);
    gate.resolve(); await flush();
    assert.equal(h.stats().afterFree, 0); assert.equal(h.stats().commits, 1);
});

test('host pause leases release exactly their own token', { timeout: 5000 }, async () => {
    const h = harness(), tokens = new Set(['external']);
    const controller = await h.attach({ acquirePause() { const token = {}; tokens.add(token); return () => tokens.delete(token); } });
    controller.open(); assert.equal(tokens.size, 2);
    controller.close(); assert.deepEqual([...tokens], ['external']);
    controller.open(); await controller.dispose(); assert.deepEqual([...tokens], ['external']);
    assert.deepEqual(h.pauseWrites, []);
});

test('dispose while a live snapshot is delayed prevents entry to apply', { timeout: 5000 }, async () => {
    const h = harness(), gate = deferred(); let snapshots = 0;
    const captured = { code: fixture('report').code, module: null, state_revision: null, presentation: null };
    const controller = await h.attach({ snapshot: async () => { if (++snapshots > 1) await gate.promise; return captured; } });
    h.select(controller); await h.submit(); h.enqueue(controller);
    const processing = h.fire(); await flush();
    const disposal = controller.dispose(); assert.equal(h.stats().frees, 0);
    gate.resolve(); await processing; await disposal;
    assert.equal(h.stats().applyCalls, 0); assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0);
});

test('failed initialization removes allocated dialog/model before rejection and permits reattachment', { timeout: 5000 }, async () => {
    const h = harness(), capabilities = fixture('capabilities'); capabilities.versions = [2];
    await assert.rejects(h.attach({ capabilities }), error => error.disposal.state === 'disposed');
    assert.equal(h.stats().created, 1); assert.equal(h.stats().frees, 1);
    assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().listeners, 0);
    const controller = await h.attach(); await controller.dispose();
    assert.equal(h.stats().afterFree, 0);
});

test('legacy v1 application retains accepted truth through disposal and releases its session', { timeout: 5000 }, async () => {
    const applyGate = deferred(), h = harness({ applyGate }), controller = await h.attach({ protocol: 1 });
    h.select(controller); await h.submit(); h.enqueue(controller);
    const processing = h.fire(); await h.applyEntered.promise;
    const disposal = controller.dispose(); assert.equal(h.stats().frees, 0);
    applyGate.resolve(); await processing;
    const result = await disposal;
    assert.equal(h.calls.find(call => call.stage === 'receipt').body.accepted, true);
    assert.equal(result.pendingReceipt, null); assert.equal(result.sessions[0].closed, true);
    assert.equal(h.stats().commits, 1); assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0);
});
