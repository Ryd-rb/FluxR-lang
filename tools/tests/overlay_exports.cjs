// Inspect executable exports and initialize both generated modules.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const [debug, release, staged, debugWeb, releaseWeb] = process.argv.slice(2);
for (const [dir, development] of [[debug,true], [release,false]]) {
    const wasm = require(path.join(dir, 'fluxr.js'));
    assert.equal(typeof wasm.Scene, 'function');
    assert.equal(typeof wasm.DevelopmentOverlay, development ? 'function' : 'undefined');
    const bytes = fs.readFileSync(path.join(dir, 'fluxr_bg.wasm'));
    const names = WebAssembly.Module.exports(new WebAssembly.Module(bytes)).map(e => e.name);
    const overlay = names.filter(name => /developmentoverlay/i.test(name));
    assert.equal(overlay.length > 0, development);
    if (development) {
        const session = new wasm.DevelopmentOverlay('{}');
        assert.equal(session.paused(), false);
        assert.equal(session.toggle(), true);
        session.free();
    }
    console.log(JSON.stringify({profile:development?'debug':'release', wasmExports:names.length,overlayExports:overlay.length}));
}
for (const [dir, development] of [[debugWeb, true], [releaseWeb, false]]) {
    const loader = fs.readFileSync(path.join(dir, 'fluxr.js'), 'utf8');
    assert.equal(/export class DevelopmentOverlay/.test(loader), development);
    const bytes = fs.readFileSync(path.join(dir, 'fluxr_bg.wasm'));
    assert.equal(WebAssembly.Module.exports(new WebAssembly.Module(bytes)).some(e => /developmentoverlay/i.test(e.name)), development);
}
for (const name of ['index.html','editor.js','playback.js']) {
    assert.doesNotMatch(fs.readFileSync(path.join(staged,name),'utf8'), /__fluxr\/|DevelopmentOverlay|attachOverlay/);
}
