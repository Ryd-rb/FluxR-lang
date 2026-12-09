const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const fs = require('node:fs/promises');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { createVerificationServer, watchPageFailures } = require('./verify.cjs');

async function serve(t, root) {
    const server = createVerificationServer(root);
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    t.after(() => new Promise(resolve => server.close(resolve)));
    return (name) => new Promise((resolve, reject) => {
        const request = http.get({ hostname: '127.0.0.1', port: server.address().port, path: name }, response => {
            let body = '';
            response.setEncoding('utf8');
            response.on('data', chunk => { body += chunk; });
            response.on('end', () => resolve({ status: response.statusCode, mime: response.headers['content-type'], body }));
        });
        request.setTimeout(1000, () => request.destroy(Error('HTTP test timed out')));
        request.on('error', reject);
    });
}

test('exact verification handler serves the editor static module graph', { timeout: 3000 }, async t => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'fluxr-web-verify-'));
    t.after(() => fs.rm(root, { recursive: true }));
    for (const name of ['index.html', 'editor.js', 'playback.js', 'well.fluxr']) {
        await fs.copyFile(path.join(__dirname, name), path.join(root, name));
    }
    await fs.mkdir(path.join(root, 'pkg'));
    // Transport fixtures only: this check does not claim matching WASM execution.
    await fs.writeFile(path.join(root, 'pkg/fluxr.js'), 'export default function init() {}');
    await fs.writeFile(path.join(root, 'pkg/fluxr_bg.wasm'), 'wasm transport fixture');
    const get = await serve(t, root);
    const visited = new Set();
    async function moduleGraph(url) {
        if (visited.has(url)) return;
        visited.add(url);
        const response = await get(url);
        assert.equal(response.status, 200, url);
        assert.equal(response.mime, 'text/javascript');
        for (const match of response.body.matchAll(/\bfrom\s+['"]([^'"]+)['"]/g)) {
            const dependency = new URL(match[1], 'http://localhost' + url).pathname;
            await moduleGraph(dependency);
        }
    }
    await moduleGraph('/editor.js');
    assert.deepEqual([...visited].sort(), ['/editor.js', '/pkg/fluxr.js', '/playback.js']);
    assert.equal((await get('/pkg/fluxr_bg.wasm')).mime, 'application/wasm');
    assert.equal((await get('/')).status, 200);
    assert.equal((await get('/favicon.ico')).status, 204);
    for (const excluded of ['/verify.cjs', '/Cargo.toml', '/../Cargo.toml', '/pkg/../editor.js']) {
        assert.equal((await get(excluded)).status, 404, excluded);
    }
    await fs.unlink(path.join(root, 'playback.js'));
    const missing = await get('/playback.js');
    assert.equal(missing.status, 404);
    assert.match(missing.body, /playback\.js.*ENOENT/);
});

for (const [event, value, message] of [
    ['pageerror', Error('module initialization failed'), /Browser page error: module initialization failed/],
    ['requestfailed', { url: () => 'http://localhost/playback.js', failure: () => ({ errorText: 'connection closed' }) }, /playback\.js.*connection closed/],
    ['response', { status: () => 404, url: () => 'http://localhost/playback.js' }, /HTTP 404.*playback\.js/],
]) {
    test(`${event} interrupts a pending readiness wait with diagnostics`, { timeout: 1000 }, async () => {
        const page = new EventEmitter();
        const watcher = watchPageFailures(page);
        let finish;
        const wait = watcher.run(() => new Promise(resolve => { finish = resolve; }));
        await Promise.resolve();
        page.emit(event, value);
        await assert.rejects(wait, message);
        finish();
        watcher.dispose();
        assert.equal(page.listenerCount(event), 0);
    });
}

test('successful page operations retain their results and earlier errors stay fatal', { timeout: 1000 }, async () => {
    const page = new EventEmitter();
    const watcher = watchPageFailures(page);
    page.emit('response', { status: () => 200 });
    assert.equal(await watcher.run(async () => 9), 9);
    page.emit('pageerror', Error('late error'));
    await assert.rejects(watcher.run(async () => 9), /late error/);
    watcher.dispose();
});
