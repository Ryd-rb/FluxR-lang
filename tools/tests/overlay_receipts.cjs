// Run from the repository root: node --test tools/tests/overlay_receipts.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');

const source = fs.readFileSync(path.join(__dirname, '../dev-overlay/overlay.js'), 'utf8')
    .replace("import { DevelopmentOverlay } from '/pkg/fluxr.js';", '')
    .replace("import { BrowserPreviewSession } from './session-v2.js';", '')
    .replace('export async function attachOverlay', 'async function attachOverlay');

function deferred() {
    let resolve;
    const promise = new Promise((done) => { resolve = done; });
    return { promise, resolve };
}

async function harness({ apply = () => {}, components = () => [], loseReceipt = false } = {}) {
    const timers = [], receipts = [], acknowledgements = new Map(), listeners = new Map();
    const nodes = new Map();
    const node = () => ({ style: {}, hidden: false, value: '', textContent: '',
        focus() {}, setAttribute() {}, showModal() {}, close() {},
        getBoundingClientRect: () => ({ toJSON: () => ({}) }) });
    const modal = node();
    modal.querySelector = (selector) => {
        if (!nodes.has(selector)) nodes.set(selector, node());
        return nodes.get(selector);
    };
    let paused = false, applies = 0, inspections = 0, previews = 0;
    const patches = [{ attempt: 1, source: 'checked candidate' }];
    class DevelopmentOverlay {
        reset_history() {}
        begin() {}
        end() {}
        drag() { return JSON.stringify({x:0,y:0,width:1,height:1}); }
        settings() { return JSON.stringify({ pause_key: 'F12', poll_ms: 200, note_limit: 4096 }); }
        paused() { return paused; }
        toggle() { return paused = !paused; }
        report() { return '{}'; }
    }
    const context = vm.createContext({ DevelopmentOverlay, TextEncoder, AbortController, clearTimeout() {},
        document: { createElement: () => modal, body: { append() {} },
            addEventListener: (type, callback) => listeners.set(type, callback) },
        location: { pathname: '/' },
        setTimeout: (callback) => { timers.push(callback); },
        fetch: async (url, options) => {
            let body, status = 200;
            if (url.endsWith('/config')) body = {};
            else if (url.endsWith('/report')) body = { session: 'session-test' };
            else if (url.endsWith('/preview')) {
                previews++;
                body = patches.shift();
                if (!body) status = 204;
            } else if (url.endsWith('/receipt')) {
                body = JSON.parse(options.body);
                receipts.push(body);
                // Model a committed receipt whose response is lost. A retry is idempotent.
                acknowledgements.set(body.attempt, body);
                if (loseReceipt) { loseReceipt = false; throw Error('receipt response lost'); }
                status = 204;
            } else throw Error(`Unexpected request: ${url}`);
            return { ok: true, status, json: async () => body };
        },
    });
    vm.runInContext(source, context, { filename: 'overlay.js' });
    await context.attachOverlay({ setPaused() {},
        apply: (candidate) => { applies++; assert.equal(candidate, 'checked candidate'); return apply(); },
        components: () => { inspections++; return components(inspections); }, instructions: '' });
    const pause = () => listeners.get('keydown')({ key: 'F12', preventDefault() {}, stopImmediatePropagation() {} });
    const submit = () => {
        nodes.get('.empty').onclick();
        if (!nodes.get('textarea').value) nodes.get('textarea').value = 'Test report';
        return nodes.get('form').onsubmit({ preventDefault() {} });
    };
    pause();
    await submit(); // Sending the first report resumes and starts exactly one poll chain.
    return { pause, submit, timers, receipts, acknowledgements, patches,
        status: nodes.get('[role=status]'),
        poll: () => { assert.equal(timers.length, 1); return timers.shift()(); },
        counts: () => ({ applies, inspections, previews }) };
}

test('accepted application keeps its outcome when paused component inspection throws', { timeout: 2000 }, async () => {
    const h = await harness({ components: (call) => {
        if (call > 2) throw Error('inspection unavailable');
        return [];
    } });
    h.pause();
    await h.poll();
    assert.deepEqual(h.receipts, [{ attempt: 1, accepted: true }]);
    assert.match(h.status.textContent, /warning.*inspection unavailable/i);
});

test('asynchronous component rejection is an observation warning', { timeout: 2000 }, async () => {
    const h = await harness({ components: (call) => call > 2 ? Promise.reject('') : [] });
    h.pause();
    await h.poll();
    assert.equal(h.receipts[0].accepted, true);
    assert.match(h.status.textContent, /warning.+\S/i);
});

for (const [label, cause] of [
    ['Error', Error('invalid candidate')], ['empty string', ''], ['whitespace', '  '],
    ['undefined', undefined], ['null', null], ['zero', 0], ['false', false],
    ['object', {}], ['unprintable object', Object.create(null)],
]) {
    for (const asynchronous of [false, true]) {
        test(`rejects ${label} (${asynchronous ? 'async' : 'sync'})`, { timeout: 2000 }, async () => {
            const h = await harness({ apply: () => {
                if (asynchronous) return Promise.reject(cause);
                throw cause;
            } });
            await h.poll();
            assert.equal(h.receipts[0].accepted, false);
            assert.equal(typeof h.receipts[0].error, 'string');
            assert.ok(h.receipts[0].error.trim().length > 0);
            assert.equal(h.counts().inspections, 1);
        });
    }
}

for (const rejected of [false, true]) {
    test(`receipt response loss retries the same ${rejected ? 'rejected' : 'accepted'} outcome without reapplying`, { timeout: 2000 }, async () => {
        const h = await harness({ loseReceipt: true, apply: () => { if (rejected) throw Error('invalid'); } });
        await h.poll();
        await h.poll();
        assert.equal(h.counts().applies, 1);
        assert.equal(h.counts().previews, 1);
        assert.equal(h.receipts.length, 2);
        assert.deepEqual(h.receipts[0], h.receipts[1]);
        assert.equal(h.acknowledgements.size, 1);
        await h.poll();
        assert.equal(h.counts().previews, 2);
        assert.equal(h.counts().applies, 1);
    });
}

for (const paused of [false, true]) {
    test(`normal asynchronous acceptance while ${paused ? 'paused' : 'running'} serializes application and polling`, { timeout: 2000 }, async () => {
        const gate = deferred(), entered = deferred();
        const h = await harness({ apply: () => { entered.resolve(); return gate.promise; } });
        if (paused) h.pause();
        const poll = h.poll();
        await entered.promise;
        assert.equal(h.timers.length, 0);
        assert.equal(h.receipts.length, 0);
        if (paused) await h.submit(); // A subsequent report must not create another chain.
        assert.equal(h.timers.length, 0);
        if (paused) h.pause();
        gate.resolve();
        await poll;
        assert.equal(h.receipts[0].accepted, true);
        assert.equal(h.counts().inspections, paused ? 4 : 1);
        assert.equal(h.timers.length, 1);
    });
    test(`normal rejection while ${paused ? 'paused' : 'running'} skips observation`, { timeout: 2000 }, async () => {
        const h = await harness({ apply: () => { throw Error('invalid checked source'); } });
        if (paused) h.pause();
        await h.poll();
        assert.equal(h.receipts[0].accepted, false);
        assert.match(h.receipts[0].error, /invalid checked source/);
        assert.equal(h.counts().inspections, paused ? 2 : 1);
    });
}
