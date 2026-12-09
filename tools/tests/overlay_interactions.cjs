const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');
const { harness, deferred, flush } = require('./overlay_harness.cjs');
const fixtureFile = process.env.FLUXR_OVERLAY_INTERACTION_FIXTURES || path.join(__dirname, '../../tests/fixtures/overlay-interactions.json');
const rows = JSON.parse(fs.readFileSync(fixtureFile, 'utf8'));
const key = (name, extra = {}) => ({ key: name, preventDefault() { this.prevented = true; }, stopImmediatePropagation() { this.stopped = true; }, ...extra });
function start(h, pointerId = 7) { const modal = [...h.dialogs][0]; modal.onpointerdown({ target: {}, isPrimary: true, button: 0, pointerId, clientX: 0, clientY: 0 }); return modal; }
function emitKey(h, event) { for (const listener of h.listeners.get('keydown')) listener(event); }
function choose(h) { h.nodes.get('.empty').onclick(); h.nodes.get('textarea').value = 'Retain this note'; }

for (const row of rows) test(`shared interaction: ${row.name}`, { timeout: 5000 }, () => {
    const h = harness(); let phase = 'running';
    assert.equal(row.events.length, row.phases.length);
    for (const [index, event] of row.events.entries()) {
        phase = h.transition(phase, event);
        assert.equal(phase, row.phases[index], `event ${index}: ${event}`);
    }
});

test('live keyboard workflow uses the same phases and preserves native text shortcuts', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach();
    const open = key('F12'); emitKey(h, open); await flush();
    assert.equal(open.prevented, true); assert.equal(controller.status().phase, 'selecting');
    choose(h); assert.equal(controller.status().phase, 'editing');
    const textarea = h.nodes.get('textarea');
    const shift = key('Enter', { shiftKey: true }), clipboard = key('v', { ctrlKey: true }), alt = key('Enter', { altKey: true });
    for (const event of [shift, clipboard, alt]) { textarea.onkeydown(event); assert.equal(event.prevented, undefined); }
    let submission; h.nodes.get('form').requestSubmit = () => { submission = h.submit(); };
    const gate = deferred(); h.gates.set('report', gate);
    const send = key('Enter'); textarea.onkeydown(send);
    assert.equal(send.prevented, true); assert.equal(controller.status().phase, 'sending');
    assert.equal(h.nodes.get('form').attributes['aria-busy'], 'true');
    await flush(); gate.resolve(); await submission;
    assert.equal(controller.status().phase, 'running'); assert.equal(controller.status().state, 'closed');
    assert.equal(h.nodes.get('form').attributes['aria-busy'], 'false');
    assert.equal(h.calls.filter(call => call.stage === 'report').length, 1);
    await controller.dispose();
});

test('capture loss, cancellation and synchronous lostcapture release once and preserve draft', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach(); controller.open(); await flush(); choose(h);
    const modal = start(h);
    assert.equal(controller.status().phase, 'selecting');
    modal.onlostpointercapture({ pointerId: 7 });
    assert.equal(h.stats().pointerReleases, 1); assert.equal(h.stats().pointerEnds, 2, 'empty choice plus one drag end');
    assert.equal(h.nodes.get('textarea').value, 'Retain this note');
    assert.equal(controller.status().phase, 'selecting');
    modal.onpointerup({ pointerId: 7, clientX: 100, clientY: 100 });
    modal.onpointercancel({ pointerId: 7 });
    assert.equal(h.stats().pointerReleases, 1); assert.equal(h.stats().pointerEnds, 2);
    start(h, 8); modal.onpointerup({ pointerId: 8, clientX: 100, clientY: 100 });
    assert.equal(h.stats().pointerReleases, 2); assert.equal(h.stats().pointerEnds, 3);
    assert.equal(controller.status().phase, 'editing');
    await controller.dispose(); assert.equal(h.stats().pointerReleases, 2);
});

test('blur/visibility loss cancel drag without resuming or stealing external focus', { timeout: 5000 }, async () => {
    const resets = [], h = harness({ windowEvents: true });
    const controller = await h.attach({ resetInput: reason => resets.push(reason) }); controller.open(); await flush(); choose(h); start(h);
    h.setDocumentFocus(false); h.emitWindow('blur'); h.hide(true);
    assert.equal(h.stats().pointerReleases, 1); assert.equal(h.stats().hostPaused, true);
    assert.equal(controller.status().phase, 'selecting'); assert.equal(h.nodes.get('textarea').value, 'Retain this note');
    controller.close(); controller.close();
    assert.equal(h.stats().restores, 0); assert.deepEqual(h.pauseWrites, [true, false]);
    assert.deepEqual(resets, ['open', 'lost', 'lost', 'close']);
    await controller.dispose(); assert.equal(h.stats().listeners, 0); assert.equal(h.stats().restores, 0);
});

test('repeat, modified shortcuts, Escape and programmatic dialog close use one boundary', { timeout: 5000 }, async () => {
    const h = harness(), resets = [], controller = await h.attach({ resetInput: reason => resets.push(reason) });
    for (const extra of [{repeat:true}, {ctrlKey:true}, {altKey:true}, {metaKey:true}, {shiftKey:true}, {isComposing:true}]) {
        const event = key('F12', extra); emitKey(h, event); assert.equal(controller.status().phase, 'running');
        if (!extra.repeat) assert.equal(event.prevented, undefined);
    }
    emitKey(h, key('F12')); await flush();
    emitKey(h, key('F12', { repeat: true })); assert.equal(controller.status().phase, 'selecting');
    choose(h); emitKey(h, key('Escape')); assert.equal(controller.status().phase, 'running');
    assert.equal(h.stats().restores, 1);
    controller.open(); await flush(); const modal = [...h.dialogs][0];
    // Native dialog close may restore focus itself before dispatching close.
    h.originalFocus.focus(); modal.open = false; modal.onclose(); modal.onclose();
    assert.equal(controller.status().phase, 'running'); assert.equal(h.stats().restores, 2, 'no extra explicit restoration');
    assert.deepEqual(h.pauseWrites, [true,false,true,false]);
    assert.deepEqual(resets, ['open','close','open','close']);
    await controller.dispose();
});

test('send failure and reopen retain editable draft and retry controls without rebinding', { timeout: 5000 }, async () => {
    const h = harness({ reportFailures: 1 }), controller = await h.attach(); controller.open(); await flush(); choose(h);
    await h.submit(); assert.equal(controller.status().phase, 'editing');
    const original = h.calls.find(call => call.stage === 'report').body;
    controller.close(); controller.open(); await flush();
    assert.equal(controller.status().phase, 'editing');
    assert.equal(h.nodes.get('textarea').hidden, false); assert.equal(h.nodes.get('.send').hidden, false);
    assert.equal(h.nodes.get('.region').hidden, false, 'retained original report area is visible');
    assert.equal(h.nodes.get('textarea').value, 'Retain this note');
    await h.submit(); assert.deepEqual(h.calls.filter(call => call.stage === 'report').at(-1).body, original);
    assert.equal(controller.status().phase, 'running'); await controller.dispose();
});

test('late async failure after close/dispose cannot reopen or restore focus twice', { timeout: 5000 }, async () => {
    const h = harness({ reportFailures: 1 }), controller = await h.attach(); controller.open(); await flush(); choose(h);
    // Snapshot may still be awaiting its microtask; the real owner operation is pending.
    const sending = h.submit(); controller.close(); const disposal = controller.dispose();
    await sending; await disposal;
    assert.equal(controller.status().phase, 'running'); assert.equal(controller.status().state, 'disposed');
    assert.equal(h.stats().restores, 1); assert.deepEqual(h.pauseWrites, [true,false]);
    assert.equal(h.stats().listeners, 0); assert.equal(h.stats().afterFree, 0);
});

test('narrow visual viewport reflows within visible bounds without changing draft/source/selection', { timeout: 5000 }, async () => {
    const h = harness({ windowEvents: true }), controller = await h.attach(); controller.open(); await flush(); choose(h);
    const modal = [...h.dialogs][0], selected = controller.status().selectedIds;
    const before = h.nodes.get('.details').textContent;
    h.resizeViewport({ width: 280, height: 190, offsetLeft: 12, offsetTop: 140 });
    assert.deepEqual(JSON.parse(JSON.stringify(modal.style)), { inset:'auto',left:'12px',top:'140px',width:'280px',height:'190px' });
    assert.equal(h.nodes.get('textarea').value, 'Retain this note'); assert.deepEqual(controller.status().selectedIds, selected);
    assert.equal(h.nodes.get('.details').textContent, before); assert.equal(controller.status().phase, 'editing');
    assert.equal(modal.attributes['aria-describedby'], 'fluxr-interaction-help');
    assert.equal(h.nodes.get('[role=status]').attributes['aria-live'], 'polite');
    assert.match(modal.innerHTML, /:focus-visible/); assert.match(modal.innerHTML, /max-height:calc\(100% - 16px\);overflow:auto/);
    assert.match(modal.innerHTML, /max-width:480px/); assert.match(modal.innerHTML, /\.send\{position:sticky;bottom:0/);
    const finite = h.viewport({ width:NaN,height:-1,offsetTop:Infinity },800,600);
    assert.deepEqual(JSON.parse(JSON.stringify(finite)), {width:800,height:1,left:0,top:0});
    await controller.dispose(); assert.equal(h.stats().listeners, 0);
});


test('host reset failure is observable and cannot duplicate or prevent pause release', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach({ resetInput() { throw Error('host input reset unavailable'); } });
    controller.open(); await flush();
    assert.match(controller.status().inputResetWarning, /unavailable/);
    assert.match(h.nodes.get('[role=status]').textContent, /Input reset warning/);
    controller.close(); controller.close(); await controller.dispose();
    assert.deepEqual(h.pauseWrites, [true,false]); assert.equal(h.stats().restores, 1);
});


test('queued close from the old modal cycle cannot close a new open cycle', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach(); controller.open(); await flush();
    const modal = [...h.dialogs][0]; controller.close(); controller.open();
    modal.onclose();
    assert.equal(modal.open, true); assert.equal(controller.status().phase, 'selecting');
    assert.deepEqual(h.pauseWrites, [true,false,true]);
    await controller.dispose(); assert.deepEqual(h.pauseWrites, [true,false,true,false]);
});
