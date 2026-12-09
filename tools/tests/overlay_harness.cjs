// Actual attachment + compiled development WASM; no browser automation.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { createHash } = require('node:crypto');
if (!process.env.FLUXR_OVERLAY_WASM_MODULE) throw Error('Set FLUXR_OVERLAY_WASM_MODULE to matching development Node/WASM fluxr.js');
const wasm = require(process.env.FLUXR_OVERLAY_WASM_MODULE);
const fixture = name => JSON.parse(fs.readFileSync(path.join(__dirname, '../../schemas/fixtures/development-overlay-v2', name + '.json'), 'utf8'));
const clone = value => JSON.parse(JSON.stringify(value));
const hash = value => createHash('sha256').update(value).digest('hex');
const flush = () => new Promise(resolve => setImmediate(resolve));
function deferred() { let resolve; const promise = new Promise(done => { resolve = done; }); return { promise, resolve }; }

function harness({ initiallyPaused = false, applyGate, cooperative = false, receiptBeforeGate = true, reportFailures = 0, windowEvents = false } = {}) {
    let clock = 0, serial = 0, hostPaused = initiallyPaused, active = fixture('report').code;
    let created = 0, frees = 0, afterFree = 0, applyCalls = 0, commits = 0, presentationCalls = 0, restores = 0;
    let nextSession = 0, pointerReleases = 0, pointerEnds = 0, documentFocused = true;
    const windowListeners = new Map(), viewportListeners = new Map();
    const visualViewport = { width: 800, height: 600, offsetLeft: 0, offsetTop: 0,
        addEventListener(event, callback) { if (!viewportListeners.has(event)) viewportListeners.set(event, new Set()); viewportListeners.get(event).add(callback); },
        removeEventListener(event, callback) { viewportListeners.get(event)?.delete(callback); } };
    const listeners = new Map(), dialogs = new Set(), timers = new Map(), nodes = new Map();
    const calls = [], gates = new Map(), pauseWrites = [], previews = [], serverSessions = new Map();
    const applyEntered = deferred();
    const rect = { x: 0, y: 0, left: 0, top: 0, width: 100, height: 100, right: 100, bottom: 100,
        toJSON() { return { x: 0, y: 0, width: 100, height: 100 }; } };
    class Element {
        constructor() { this.style = {}; this.value = ''; this.textContent = ''; this.hidden = false; this.isConnected = true; this.attributes = {}; }
        setAttribute(name, value) { this.attributes[name] = value; }
        focus() { document.activeElement = this; }
        getBoundingClientRect() { return rect; }
        contains() { return false; }
        closest() { return null; }
    }
    const originalFocus = new Element();
    originalFocus.focus = () => { restores++; document.activeElement = originalFocus; };
    const document = {
        activeElement: originalFocus,
        hasFocus: () => documentFocused,
        body: { append(modal) { dialogs.add(modal); modal.isConnected = true; } },
        createElement() {
            const modal = new Element(); modal.open = false; modal.pointers = new Set();
            modal.showModal = () => { assert.equal(modal.isConnected, true); modal.open = true; document.activeElement = modal; };
            modal.close = () => { modal.open = false; };
            modal.remove = () => { modal.isConnected = false; dialogs.delete(modal); };
            modal.setPointerCapture = pointer => { modal.pointers.add(pointer); };
            modal.hasPointerCapture = pointer => modal.pointers.has(pointer);
            modal.releasePointerCapture = pointer => { if (modal.pointers.delete(pointer)) { pointerReleases++; modal.onlostpointercapture?.({ pointerId: pointer }); } };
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
            return (...args) => { if (freed) { afterFree++; throw Error('Use after WASM free'); } if (key === 'end') pointerEnds++; return value.apply(target, args); };
        } });
    };
    const response = (body, status = 200) => ({ ok: status < 400, status, json: async () => body, text: async () => JSON.stringify(body) });
    const fetch = async (url, options) => {
        const route = url.replace('/__fluxr/', ''), stage = route === 'config' ? 'config' : route === 'v2/session' ? 'session' : route.split('/').pop();
        const body = options.body ? JSON.parse(options.body) : null;
        calls.push({ route, stage, body, signal: options.signal });
        if (stage === 'report' && reportFailures-- > 0) return response({ message: 'Temporary report failure' }, 503);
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
        ...(windowEvents ? { visualViewport,
            addEventListener(event, callback) { if (!windowListeners.has(event)) windowListeners.set(event, new Set()); windowListeners.get(event).add(callback); },
            removeEventListener(event, callback) { windowListeners.get(event)?.delete(callback); } } : {}),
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
        stats: () => ({ created, frees, afterFree, applyCalls, commits, presentationCalls, restores, hostPaused, pointerReleases, pointerEnds,
            listeners: [...listeners.values(), ...windowListeners.values(), ...viewportListeners.values()].reduce((sum, set) => sum + set.size, 0), dialogs: dialogs.size, timers: timers.size }),
        pauseWrites,
        focused: () => document.activeElement,
        emitWindow(event) { for (const listener of windowListeners.get(event) ?? []) listener({}); },
        resizeViewport(values) { Object.assign(visualViewport, values); for (const listener of viewportListeners.get('resize') ?? []) listener({}); },
        setDocumentFocus(value) { documentFocused = value; },
        hide(value) { document.hidden = value; for (const listener of listeners.get('visibilitychange') ?? []) listener({}); },
        transition: sandbox.interactionTransition,
        viewport: sandbox.interactionViewport,
    };
}


module.exports = { harness, deferred, flush, fixture };
