// Requires matching development Node/WASM bindings; see tools/dev-overlay/README.md.
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
if (!process.env.FLUXR_OVERLAY_WASM_MODULE) throw Error('Set FLUXR_OVERLAY_WASM_MODULE to matching development Node/WASM fluxr.js');
const wasm = require(process.env.FLUXR_OVERLAY_WASM_MODULE);
const fixtureRoot = path.join(__dirname, '../../schemas/fixtures/development-overlay-v2');
const fixture = name => JSON.parse(fs.readFileSync(path.join(fixtureRoot, name + '.json'), 'utf8'));
const hash = text => crypto.createHash('sha256').update(text).digest('hex');
const context = vm.createContext({ TextEncoder });
vm.runInContext(fs.readFileSync(path.join(__dirname, '../dev-overlay/session-v2.js'), 'utf8')
    .replace('export class BrowserPreviewSession', 'class BrowserPreviewSession') +
    '\nglobalThis.BrowserPreviewSession = BrowserPreviewSession;', context);
const BrowserPreviewSession = context.BrowserPreviewSession;
const clone = value => JSON.parse(JSON.stringify(value));

function model() {
    const overlay = new wasm.DevelopmentOverlay('{}');
    overlay.toggle(); overlay.begin(0, 0); overlay.drag(100, 100); overlay.end();
    return overlay;
}

async function harness({ lostReceipt = false, lostReport = false, observe = async () => {},
    present, apply, snapshot } = {}) {
    const overlay = model(), reports = [], receipts = [], requests = [], acknowledgements = new Map();
    let active = fixture('report').code, applies = 0, previewGets = 0, expired = false;
    const caps = fixture('capabilities');
    const info = { session: 'session-node-contract', protocol: 2, report: 1, attempt: 1, candidate: 'candidate-node' };
    const api = async (route, body) => {
        if (expired) { const error = Error('expired browser session'); error.status = 410; throw error; }
        if (route === 'v2/session') return clone(info);
        if (route.endsWith('/report')) {
            reports.push(clone(body));
            if (lostReport) { lostReport = false; throw Error('report response lost'); }
            return { ...info, report: 2 };
        }
        if (route.endsWith('/preview')) { previewGets++; return requests.shift() ?? null; }
        if (route.endsWith('/receipt')) {
            receipts.push(clone(body));
            const duplicate = acknowledgements.has(body.attempt);
            acknowledgements.set(body.attempt, clone(body));
            if (lostReceipt) { lostReceipt = false; throw Error('receipt response lost'); }
            return { ...info, report: 2, attempt: 2, receipt: { ...body, duplicate } };
        }
        throw Error('Unexpected API route ' + route);
    };
    const session = await BrowserPreviewSession.connect({ vm: overlay, api, capabilities: caps,
        snapshot: snapshot ?? (async () => ({ code: clone(active), state_revision: null })),
        apply: async (source, request) => {
            applies++;
            if (apply) return apply(source, request);
            active = { ...active, generation: active.generation + 1, source_sha256: hash(source) };
            return { code: clone(active) };
        }, present, observe });
    const capture = { code: clone(active), state_revision: null, module: null, presentation: 'frame-1',
        frame: 1, clock: 120, viewport: { width: 800, height: 600, device_scale: 1 } };
    const report = () => session.report('Change the program', [], 'app', capture);
    function enqueue() {
        const request = fixture('request-module-without-name');
        Object.assign(request, { session: info.session, candidate: info.candidate, expected_code: capture.code });
        requests.push(request);
        return request;
    }
    return { session, overlay, reports, receipts, requests, acknowledgements, capture, report, enqueue,
        setActive: code => { active = code; }, expire: () => { expired = true; },
        counts: () => ({ applies, previewGets }) };
}

test('real development WASM agrees with all T12 fixtures and required-nullable fields', { timeout: 5000 }, () => {
    const overlay = model();
    for (const file of fs.readdirSync(fixtureRoot).filter(name => name.endsWith('.json'))) {
        const input = fs.readFileSync(path.join(fixtureRoot, file), 'utf8');
        assert.deepEqual(JSON.parse(overlay.protocol_validate(input)), JSON.parse(input));
    }
    for (const file of fs.readdirSync(path.join(fixtureRoot, 'invalid'))) {
        assert.throws(() => overlay.protocol_validate(fs.readFileSync(path.join(fixtureRoot, 'invalid', file), 'utf8')), file);
    }
    assert.equal(overlay.protocol_sha256('Ã©ðŸ™‚\r\n'), hash('Ã©ðŸ™‚\r\n'));
    overlay.free();
});

test('real WASM report wrapper captures host code/presentation, viewport, clock and v1 annotation', { timeout: 3000 }, async () => {
    const h = await harness();
    await h.report();
    const report = h.reports[0];
    assert.equal(report.schema, 'fluxr-development-report-v2');
    assert.deepEqual(report.code, h.capture.code);
    assert.equal(report.presentation, 'frame-1');
    assert.equal(report.annotation.schema, 'fluxr-development-report-v1');
    assert.deepEqual(report.annotation.capture, { clock: 120, frame: 1, viewport: h.capture.viewport,
        instructions: '', more_components: false, tick: null });
    h.overlay.free();
});

test('stale report cannot apply after a more recent host/manual edit', { timeout: 3000 }, async () => {
    const h = await harness(); await h.report(); h.enqueue();
    h.setActive({ ...h.capture.code, generation: 2, source_sha256: hash('manual edit') });
    await h.session.poll();
    assert.equal(h.counts().applies, 0);
    assert.equal(h.receipts[0].phase, 'rejected');
    assert.equal(h.receipts[0].error.code, 'stale_code');
    h.overlay.free();
});

test('activated outcome survives inspection failure and lost receipt response without another apply', { timeout: 3000 }, async () => {
    const h = await harness({ lostReceipt: true, observe: async () => { throw ''; } });
    await h.report(); const request = h.enqueue();
    await assert.rejects(h.session.poll(), /response lost/);
    assert.equal(h.session.outcome.receipt.phase, 'activated');
    assert.equal(h.session.outcome.receipt.accepted, true);
    assert.equal(h.session.outcome.receipt.warnings[0].code, 'observation');
    assert.ok(h.session.outcome.receipt.warnings[0].message.length);
    await h.session.poll();
    assert.deepEqual(h.receipts[0], h.receipts[1]);
    assert.equal(h.counts().applies, 1);
    assert.equal(h.counts().previewGets, 1);
    assert.equal(h.acknowledgements.size, 1);
    h.requests.push(request); // A duplicate transport delivery cannot reapply either.
    await h.session.poll();
    assert.equal(h.counts().applies, 1);
    assert.equal(h.acknowledgements.size, 1);
    h.overlay.free();
});

test('presentation is optional and observation failure cannot rewrite activation as rejection', { timeout: 3000 }, async () => {
    for (const [present, phase] of [[async () => 'observed-frame', 'presented'],
        [async () => { throw Error('DOM observation unavailable'); }, 'activated']]) {
        const h = await harness({ present }); await h.report(); h.enqueue(); await h.session.poll();
        assert.equal(h.receipts[0].phase, phase);
        assert.equal(h.receipts[0].accepted, true);
        assert.equal(h.receipts[0].presentation, phase === 'presented' ? 'observed-frame' : null);
        assert.equal(h.receipts[0].warnings.length, phase === 'presented' ? 0 : 1);
        h.overlay.free();
    }
});

test('unknown sessions expire without reapplying a retained outcome or opening a new session', { timeout: 3000 }, async () => {
    const h = await harness({ lostReceipt: true }); await h.report(); h.enqueue();
    await assert.rejects(h.session.poll());
    h.expire();
    await assert.rejects(h.session.poll(), /expired/);
    assert.equal(h.session.expired, true);
    assert.equal(h.session.outcome.receipt.accepted, true);
    await assert.rejects(h.report(), /expired/);
    assert.equal(h.counts().applies, 1);
    h.overlay.free();
});

test('report response loss retries the original capture rather than binding a new base', { timeout: 3000 }, async () => {
    const h = await harness({ lostReport: true });
    await assert.rejects(h.report(), /response lost/);
    h.capture.code.generation = 7;
    await h.report();
    assert.deepEqual(h.reports[0], h.reports[1]);
    assert.equal(h.reports[1].code.generation, 1);
    h.overlay.free();
});

test('slow asynchronous application has one poll chain, including direct overlapping polls', { timeout: 3000 }, async () => {
    let release, entered;
    const gate = new Promise(resolve => { release = resolve; });
    const started = new Promise(resolve => { entered = resolve; });
    const code = fixture('activation').code;
    const h = await harness({ apply: async () => { entered(); await gate; return { code }; } });
    await h.report(); h.enqueue();
    const first = h.session.poll(); await started;
    const second = h.session.poll();
    assert.equal(first, second);
    assert.equal(h.counts().applies, 1);
    assert.equal(h.receipts.length, 0);
    release(); await Promise.all([first, second]);
    assert.equal(h.receipts.length, 1);
    h.overlay.free();
});

test('all rejected throwable values stay rejected and invalid success evidence is unknown', { timeout: 3000 }, async () => {
    for (const cause of ['', undefined, null, Error('invalid')]) {
        const h = await harness({ apply: async () => { throw cause; } });
        await h.report(); h.enqueue(); await h.session.poll();
        assert.equal(h.receipts[0].accepted, false);
        assert.equal(h.receipts[0].phase, 'rejected');
        assert.ok(h.receipts[0].error.message.length);
        h.overlay.free();
    }
    const h = await harness({ apply: async () => undefined });
    await h.report(); h.enqueue(); await h.session.poll();
    assert.equal(h.receipts[0].phase, 'unknown');
    assert.equal(h.counts().applies, 1);
    h.overlay.free();
});

test('real overlay entry wires report-time capture, paused warnings and receipt retries to v2', { timeout: 5000 }, async () => {
    const nodes = new Map(), listeners = new Map(), timers = [], models = [], reports = [], receipts = [];
    let active = fixture('report').code, inspections = 0, applies = 0, lose = true;
    const rect = { x: 0, y: 0, left: 0, top: 0, right: 100, bottom: 100, width: 100, height: 100,
        toJSON() { return { x: 0, y: 0, width: 100, height: 100 }; } };
    const node = () => ({ value: '', style: {}, textContent: '', hidden: false, focus() {},
        setAttribute() {}, showModal() {}, close() {}, contains: () => false, getBoundingClientRect: () => rect });
    const modal = node(); modal.setPointerCapture = () => {};
    modal.querySelector = selector => { if (!nodes.has(selector)) nodes.set(selector, node()); return nodes.get(selector); };
    const info = { session: 'session-' + 'a'.repeat(32), report: 1, attempt: 1, candidate: 'candidate-node' };
    const requests = [];
    const sandbox = vm.createContext({ TextEncoder, BrowserPreviewSession, AbortController, clearTimeout() {},
        DevelopmentOverlay: function(settings) { const result = new wasm.DevelopmentOverlay(settings); models.push(result); return result; },
        document: { createElement: () => modal, body: { append() {} }, addEventListener: (key, callback) => listeners.set(key, callback) },
        location: { pathname: '/' }, innerWidth: 800, innerHeight: 600, devicePixelRatio: 2,
        setTimeout: callback => { timers.push(callback); },
        fetch: async (url, options) => {
            let body = {}, status = 200;
            if (url.endsWith('/config')) body = {};
            else if (url.endsWith('/session')) body = info;
            else if (url.endsWith('/report')) { reports.push(JSON.parse(options.body)); body = { ...info, report: 2 }; }
            else if (url.endsWith('/preview')) { body = requests.shift(); if (!body) status = 204; }
            else if (url.endsWith('/receipt')) {
                const receipt = JSON.parse(options.body); receipts.push(receipt);
                if (lose) { lose = false; throw Error('receipt response lost'); }
                body = { ...info, report: 2, attempt: 2, receipt: { ...receipt, duplicate: true } };
            } else throw Error('Unexpected request');
            return { ok: true, status, json: async () => body };
        } });
    const entry = fs.readFileSync(path.join(__dirname, '../dev-overlay/overlay.js'), 'utf8')
        .replace("import { DevelopmentOverlay } from '/pkg/fluxr.js';", '')
        .replace("import { BrowserPreviewSession } from './session-v2.js';", '')
        .replace('export async function attachOverlay', 'async function attachOverlay');
    vm.runInContext(entry, sandbox);
    await sandbox.attachOverlay({ protocol: 2, capabilities: fixture('capabilities'), setPaused() {},
        snapshot: async () => ({ code: clone(active), module: null, state_revision: null, presentation: 'frame-17', clock: 123, frame: 17 }),
        apply: async (source, request) => {
            assert.equal(request.expected_code.generation, active.generation);
            applies++; active = { ...active, generation: 2, source_sha256: hash(source) }; return { code: active };
        }, components: () => { if (++inspections > 2) throw Error('inspection unavailable'); return []; }, instructions: '' });
    const pause = () => listeners.get('keydown')({ key: 'F12', preventDefault() {}, stopImmediatePropagation() {} });
    pause();
    modal.onpointerdown({ target: {}, isPrimary: true, button: 0, pointerId: 1, clientX: 0, clientY: 0 });
    modal.onpointerup({ pointerId: 1, clientX: 100, clientY: 100 });
    nodes.get('textarea').value = 'Apply a checked change';
    await nodes.get('form').onsubmit({ preventDefault() {} });
    assert.equal(reports[0].annotation.capture.clock, 123);
    assert.equal(reports[0].annotation.capture.frame, 17);
    assert.equal(reports[0].annotation.capture.viewport.device_scale, 2);
    assert.equal(reports[0].presentation, 'frame-17');
    const request = fixture('request-module-without-name');
    Object.assign(request, { session: info.session, candidate: info.candidate, expected_code: reports[0].code });
    requests.push(request);
    pause();
    assert.equal(timers.length, 1); await timers.shift()();
    assert.equal(receipts[0].phase, 'activated');
    assert.equal(receipts[0].warnings[0].code, 'observation');
    assert.equal(timers.length, 1); await timers.shift()();
    assert.equal(applies, 1);
    assert.deepEqual(receipts[0], receipts[1]);
    for (const overlay of models) overlay.free();
});

async function editorHarness(development) {
    const wasmBytes = fs.readFileSync(path.join(path.dirname(process.env.FLUXR_OVERLAY_WASM_MODULE), 'fluxr_bg.wasm'));
    const nodes = new Map(), frames = [], fetched = [], initializations = [];
    let adapter;
    const document = { querySelector(selector) {
        if (!nodes.has(selector)) nodes.set(selector, { value: '', dataset: {}, tagName: 'DIV', id: selector.slice(1),
            addEventListener() {}, setAttribute() {}, getBoundingClientRect: () => ({ toJSON: () => ({ x: 0, y: 0, width: 10, height: 10 }) }) });
        return nodes.get(selector);
    }, getElementById(id) { return this.querySelector('#' + id); } };
    const globals = { Scene: wasm.Scene, document, window: {}, performance, setTimeout, clearTimeout,
        init: async (...arguments_) => { initializations.push(arguments_); },
        configureTelemetry: wasm.configureTelemetry, recordTelemetryReload: wasm.recordTelemetryReload,
        telemetryReloadEnabled: wasm.telemetryReloadEnabled, telemetrySnapshot: wasm.telemetrySnapshot,
        requestAnimationFrame: callback => { frames.push(callback); },
        fetch: async url => {
            fetched.push(String(url));
            return String(url).endsWith('fluxr_bg.wasm')
                ? { ok: true, arrayBuffer: async () => wasmBytes }
                : { ok: true, text: async () => fs.readFileSync(path.join(__dirname, '../../web/well.fluxr'), 'utf8') };
        },
    };
    if (development) Object.assign(globals, { TextEncoder, URL, crypto: crypto.webcrypto, AbortController,
        attachOverlay: options => { adapter = options; return Promise.resolve({ dispose: async () => ({ state: 'disposed' }) }); } });
    const sandbox = vm.createContext(globals);
    const playback = fs.readFileSync(path.join(__dirname, development ? '../dev-overlay/playback.js' : '../../web/playback.js'), 'utf8')
        .replace("import { attachOverlay } from '/__fluxr/overlay.js';", '')
        .replaceAll('export async function', 'async function').replaceAll('export function', 'function')
        .replace('import.meta.url', "'http://127.0.0.1/playback.js'");
    vm.runInContext(playback, sandbox);
    const editor = fs.readFileSync(path.join(__dirname, '../../web/editor.js'), 'utf8')
        .replace(/import init, \{[\s\S]*?\} from '.\/pkg\/fluxr.js';/, '')
        .replace("import { initializePlayback, startPlayback } from './playback.js';", '');
    await vm.runInContext(`(async () => { ${editor} })()`, sandbox);
    const scene = sandbox.window.sceneEditor;
    assert.ok(scene, document.querySelector('#status').textContent);
    frames.shift()(0);
    return { scene, adapter, nodes, fetched, initializations, wasmBytes, sandbox };
}

test('ordinary release playback keeps init(), legacy public editor surface and no crypto dependency', { timeout: 5000 }, async () => {
    const h = await editorHarness(false);
    assert.equal(h.initializations.length, 1);
    assert.equal(h.initializations[0].length, 0);
    assert.equal(h.sandbox.crypto, undefined);
    assert.deepEqual(h.fetched, ['./well.fluxr']);
    assert.deepEqual(Object.keys(h.scene).sort(), ['edit', 'encode', 'inspect', 'replay', 'telemetry']);
    assert.equal(h.scene.inspect().presented, 1);
    assert.equal(h.scene.replay(fs.readFileSync(path.join(__dirname, '../../web/well.replay.json'), 'utf8')), 9);
});

test('development-only playback uses actual Scene WASM and fences manual edits before publication', { timeout: 5000 }, async () => {
    const h = await editorHarness(true), { scene, adapter } = h;
    assert.equal(adapter.protocol, 2);
    assert.equal(adapter.capabilities.payload_formats[0], 'scene_source');
    assert.equal(adapter.capabilities.state_observation, false);
    assert.equal(adapter.capabilities.restore_state, false);
    assert.deepEqual(Buffer.from(h.initializations[0][0].module_or_path), h.wasmBytes);
    assert.deepEqual(Object.keys(scene).sort(), ['edit', 'encode', 'inspect', 'replay', 'telemetry']);
    const initial = await adapter.snapshot();
    assert.equal(initial.components.length, 5);
    assert.ok(initial.components.every(component => component.metadata.stability === 'stable'
        && component.metadata.bounds_method === 'client_rect' && component.metadata.source === null));
    const source = h.nodes.get('#text').value;
    assert.equal(initial.code.compiler_sha256, hash(h.wasmBytes));
    assert.equal(initial.code.source_sha256, hash(source));
    assert.notEqual(initial.code.native_digest, initial.code.compiler_sha256);
    assert.equal(scene.edit('text', source.replaceAll(':510', ':240')), true);
    const request = { expected_code: initial.code, payload_format: 'scene_source', module: null, state: { policy: 'code_independent' } };
    await assert.rejects(adapter.apply(source, request), error => error.code === 'stale_code');
    assert.equal(scene.inspect().value, 240);
    request.expected_code = (await adapter.snapshot()).code;
    const pending = adapter.apply(source, request);
    assert.equal(scene.edit('text', source.replaceAll(':510', ':365')), true);
    await assert.rejects(pending, error => error.code === 'stale_code');
    assert.equal(scene.inspect().value, 365);
    request.expected_code = (await adapter.snapshot()).code;
    const accepted = await adapter.apply(source, request);
    assert.equal(accepted.code.generation, request.expected_code.generation + 1);
    assert.notEqual(scene.inspect().presented, accepted.code.generation);
    const presentation = adapter.present(accepted);
    assert.equal(scene.inspect().presented, accepted.code.generation);
    assert.match(presentation, /^scene-4-frame-/);
});
