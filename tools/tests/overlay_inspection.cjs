const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
const { harness, fixture } = require('./overlay_harness.cjs');
const wasm = require(process.env.FLUXR_OVERLAY_WASM_MODULE);
const context = vm.createContext({ TextEncoder });
const entry = fs.readFileSync(path.join(__dirname, '../dev-overlay/overlay.js'), 'utf8')
    .replace("import { DevelopmentOverlay } from '/pkg/fluxr.js';", '')
    .replace("import { BrowserPreviewSession } from './session-v2.js';", '')
    .replace('export async function attachOverlay', 'async function attachOverlay');
vm.runInContext(entry, context);
const normalize = (rows, capture, serial) => JSON.parse(JSON.stringify(context.componentSnapshot(rows, capture, serial)));
const pin = fixture('report').code;
const capture = { code: pin, module: 'app.fluxr', frame: 7 };
const row = (id, x = 10) => ({ id, kind: 'button', bounds: { x, y: 10, width: 10, height: 10 } });
const source = { module: 'app.fluxr', source_sha256: pin.source_sha256, declaration: 'render', start_byte: 0, end_byte: 12 };

test('explicit IDs survive insertion/reordering; absent, duplicated and reused positional IDs are frame-local', { timeout: 5000 }, () => {
    const first = normalize([row('a'), row('b')], capture, 1);
    const second = normalize([row('b'), row('unrelated'), row('a')], capture, 2);
    assert.deepEqual(first.components.map(c => c.id), ['a', 'b']);
    assert.deepEqual(second.components.filter(c => c.id !== 'unrelated').map(c => [c.id, c.metadata.stability]), [['a', 'stable'], ['b', 'stable']]);
    const unknown = normalize([row(undefined), row('duplicate'), row('duplicate'), { ...row('position-0'), metadata: { stability: 'frame_local' } }], capture, 3);
    const later = normalize([row(undefined)], { ...capture, frame: 8 }, 4);
    assert.ok(unknown.components.every(c => c.metadata.stability === 'frame_local' && c.id.startsWith('frame-')));
    assert.notEqual(unknown.components[0].id, later.components[0].id);
    assert.equal(new Set(unknown.components.map(c => c.id)).size, 4);
    const collision = normalize([row(undefined), row('frame-1-7-5:0')], capture, 5);
    assert.equal(new Set(collision.components.map(c => c.id)).size, 2);
    assert.equal(collision.components.find(c => c.metadata.stability === 'stable').id, 'frame-1-7-5:0');
});

test('source provenance is copied only from bounded matching admitted identity and parent references stay honest', { timeout: 5000 }, () => {
    const stable = { ...row('child'), metadata: { stability: 'stable', parent: 'parent', bounds_method: 'mesh_estimate', source } };
    const result = normalize([stable, row('parent')], capture, 1);
    assert.deepEqual(result.components.find(c => c.id === 'child').metadata.source, source);
    assert.equal(result.components.find(c => c.id === 'child').metadata.parent, 'parent');
    assert.equal(result.components.find(c => c.id === 'child').metadata.bounds_method, 'mesh_estimate');
    for (const changed of [{ source_sha256: '0'.repeat(64) }, { module: 'wrong.fluxr' }, { declaration: '' },
        { start_byte: 12, end_byte: 12 }, { end_byte: 8388609 }]) {
        const invalid = { ...stable, metadata: { ...stable.metadata, source: { ...source, ...changed } } };
        assert.equal(normalize([invalid], capture, 1).components[0].metadata.source, null);
    }
    const duplicateParent = normalize([stable, row('parent'), row('parent')], capture, 1);
    assert.equal(duplicateParent.components.find(c => c.id === 'child').metadata.parent, null);
    assert.equal(normalize([row('plain')], capture, 1).components[0].metadata.source, null);
});

test('bounded normalization and WASM selection keep actual omissions and late-row metadata', { timeout: 5000 }, () => {
    const rows = Array.from({ length: 600 }, (_, index) => row(`offscreen-${index}`, 1000));
    rows.push({ ...row('selected-late'), metadata: { stability: 'stable', bounds_method: 'conservative_volume', source } });
    const normalized = normalize(rows, capture, 1);
    const model = new wasm.DevelopmentOverlay('{}'); model.toggle(); model.begin(0, 0); model.drag(100, 100); model.end();
    const report = { schema: 'fluxr-development-report-v2', session: 'metadata-session', report: 1, host: 'metadata-host',
        module: 'app.fluxr', code: pin, state_revision: null, presentation: null, annotation: { capture: { more_components: false } } };
    const output = JSON.parse(model.report_v2('Inspect selected metadata', JSON.stringify(normalized.components), 'app', JSON.stringify(report)));
    assert.equal(output.annotation.components.length, 1);
    assert.equal(output.annotation.components[0].id, 'selected-late');
    assert.equal(output.annotation.components[0].metadata.bounds_method, 'conservative_volume');
    assert.deepEqual(output.annotation.components[0].metadata.source, source);
    const many = Array.from({ length: 5000 }, (_, index) => row(`component-${index}`));
    const start = process.hrtime.bigint();
    const bounded = normalize(many, capture, 2);
    report.annotation.capture.more_components = bounded.more_components;
    const limited = JSON.parse(model.report_v2('Inspect bounded metadata', JSON.stringify(bounded.components), 'app', JSON.stringify(report)));
    const elapsed = Number(process.hrtime.bigint() - start) / 1000;
    assert.equal(bounded.components.length, 4096);
    assert.equal(bounded.more_components, true);
    assert.equal(limited.annotation.components.length, 512);
    assert.equal(limited.annotation.more_components, true);
    assert.ok(Buffer.byteLength(JSON.stringify(limited)) < 8388608);
    process.stdout.write(`BROWSER_INSPECTION_BOUND scanned=4096 selected=512 json_bytes=${Buffer.byteLength(JSON.stringify(limited))} elapsed_us=${Math.round(elapsed)}\n`);
    model.free();
});

test('v2 selection retains original components/code/frame/viewport through an asynchronous accepted preview', { timeout: 5000 }, async () => {
    const h = harness();
    const part = { ...row('stable'), metadata: { stability: 'stable', bounds_method: 'client_rect', source: { ...source } } };
    const controller = await h.attach({ components: () => [part] });
    h.select(controller); await h.submit();
    h.select(controller); // Freeze a second observation before the first report's preview arrives.
    const original = JSON.parse(JSON.stringify(part));
    part.bounds.x = 80; part.metadata.source.declaration = 'newer-host-mutation';
    h.enqueue(controller); await h.fire();
    assert.equal(h.stats().commits, 1);
    await h.submit();
    const reports = h.calls.filter(call => call.stage === 'report').map(call => call.body);
    assert.equal(reports[1].code.generation, 1);
    assert.deepEqual(reports[1].annotation.components[0].bounds, original.bounds);
    assert.equal(reports[1].annotation.components[0].metadata.source.declaration, original.metadata.source.declaration);
    assert.equal(reports[1].annotation.capture.frame, 1);
    assert.equal(reports[1].annotation.capture.viewport.width, 800);
    await controller.dispose();
});

test('stable DOM event history resets before a new admitted generation and freezes its range', { timeout: 5000 }, async () => {
    const h = harness(); let generation = 1;
    const controller = await h.attach({ eventGeneration: () => generation, components: () => [row('stable')],
        snapshot: async () => ({ code: { ...pin, generation }, module: null, state_revision: null, presentation: null, frame: generation }) });
    const input = h.nodes.get('textarea'); input.closest = () => ({ id: 'stable', dataset: {} });
    const emit = () => { for (const listener of h.listeners.get('input')) listener({ target: input }); };
    emit(); h.select(controller); h.nodes.get('.events').checked = true; await h.submit();
    generation = 2;
    emit(); h.select(controller); h.nodes.get('.events').checked = true; await h.submit();
    const reports = h.calls.filter(call => call.stage === 'report').map(call => call.body);
    assert.deepEqual(reports[0].annotation.events.map(e => e.sequence), [1]);
    assert.deepEqual(reports[1].annotation.events.map(e => e.sequence), [2]);
    assert.deepEqual(reports[1].annotation.event_range, { first: 2, last: 2 });
    assert.equal(reports[1].annotation.capture.history_available, true);
    await controller.dispose();
});

test('v1 carries adapter omission and available metadata additively without claiming source pins', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach({ protocol: 1,
        components: () => ({ components: [{ ...row('stable'), metadata: { stability: 'stable', bounds_method: 'scene_wide', source } }], more_components: true }) });
    h.select(controller); await h.submit();
    const report = h.calls.find(call => call.stage === 'report').body.report;
    assert.equal(report.schema, 'fluxr-development-report-v1');
    assert.equal(report.more_components, true);
    assert.equal(report.components[0].metadata.bounds_method, 'scene_wide');
    assert.equal(report.components[0].metadata.source, null);
    await controller.dispose();
});
