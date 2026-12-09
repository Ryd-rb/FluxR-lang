import init, {
    Scene, configureTelemetry, recordTelemetryReload, telemetryReloadEnabled, telemetrySnapshot,
} from './pkg/fluxr.js';
import { startPlayback } from './playback.js';

const fields = { text: document.querySelector('#text'), typed: document.querySelector('#typed') };
const status = document.querySelector('#status');
const bucket = document.querySelector('#bucket');
const rope = document.querySelector('#rope');
let active;
let activeTrack;
let revision = 0;
let presented = 0;
let frames = 0;
let timer;
let compilerDigest;

async function sha256(bytes) {
    return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)),
        value => value.toString(16).padStart(2, '0')).join('');
}

async function identity() {
    // Capture synchronously before hashing so every field describes one admitted scene.
    const generation = revision;
    const source = active.text();
    const presentation = presented === generation ? `scene-${generation}-frame-${frames}` : null;
    const frame = frames;
    const source_sha256 = await sha256(new TextEncoder().encode(source));
    return { code: { generation, source_sha256, native_digest: compilerDigest,
        compiler_sha256: compilerDigest }, module: null, state_revision: null, presentation, frame };
}

async function preview(source, request) {
    const base = await identity();
    if (!['generation', 'source_sha256', 'native_digest', 'compiler_sha256'].every(key => base.code[key] === request.expected_code[key])
        || revision !== base.code.generation) {
        const error = Error('Report code revision is no longer current');
        error.code = 'stale_code';
        throw error;
    }
    if (request.payload_format !== 'scene_source' || request.module !== null || request.state.policy !== 'code_independent')
        throw Error('Scene editor supports code-independent scene source only');
    // No await occurs between the final revision fence and checked publication.
    if (!edit('text', source)) throw Error(status.textContent);
    return { code: (await identity()).code };
}

function edit(format, source) {
    const timing = telemetryReloadEnabled() ? performance.now() : null;
    const accepted = apply(format, source);
    if (timing !== null) {
        const elapsedUs = Math.min(0xffffffff, Math.round((performance.now() - timing) * 1000));
        recordTelemetryReload(accepted, elapsedUs);
    }
    return accepted;
}

function apply(format, source) {
    let next;
    let nextTrack;
    try {
        if (format !== 'text' && format !== 'typed') throw new Error('Expected text or typed');
        next = Scene.compile(source, format === 'typed');
        const typed = next.structured();
        const height = JSON.parse(typed)[2].find(([object, field]) => object === 41 && field === 1);
        if (!height) throw new Error('Preview requires bucket channel 41.1');
        if (height[3].some(([, value]) => value < -1120 || value > 510)) {
            throw new Error('Well height outside -1120..=510 mm');
        }
        nextTrack = next.bind_track(41, 1);
        fields.text.value = next.text();
        fields.typed.value = typed;
    } catch (error) {
        nextTrack?.free();
        next?.free();
        status.dataset.error = 'true';
        status.textContent = `Revision ${revision} running · ${error.message}`;
        return false;
    }
    activeTrack?.free();
    active?.free();
    active = next;
    activeTrack = nextTrack;
    revision += 1;
    status.dataset.error = 'false';
    status.textContent = `Revision ${revision} · ${format} applied`;
    return true;
}

const render = (time) => {
    const height = activeTrack.sample(Math.floor(time));
    const y = 168 - height / 11;
    bucket.setAttribute('transform', `translate(220 ${y})`);
    rope.setAttribute('d', `M220 76V${y - 32}`);
    presented = revision;
    frames += 1;
};

try {
    const wasm = await fetch(new URL('./pkg/fluxr_bg.wasm', import.meta.url));
    if (!wasm.ok) throw Error('Cannot load the matching scene compiler WASM');
    const wasmBytes = await wasm.arrayBuffer();
    compilerDigest = await sha256(wasmBytes);
    // The producer/native pin hashes the exact module bytes passed to initialization.
    await init({ module_or_path: wasmBytes });
    const response = await fetch('./well.fluxr');
    if (!response.ok || !edit('text', await response.text())) throw new Error('Example scene failed');
    for (const [format, input] of Object.entries(fields)) {
        input.addEventListener('input', () => {
            clearTimeout(timer);
            timer = setTimeout(() => edit(format, input.value), 180);
        });
    }
    window.sceneEditor = {
        edit,
        preview,
        identity,
        source: () => active.text(),
        inspect: (time = 0) => ({ revision, presented, frames, value: activeTrack.sample(time),
            presentation: presented === revision ? `scene-${revision}-frame-${frames}` : null }),
        encode: () => Array.from(active.encode()),
        replay: (assertions) => active.replay(assertions),
        telemetry: {
            configure: configureTelemetry,
            snapshot: () => JSON.parse(telemetrySnapshot()),
        },
    };
    startPlayback(render);
} catch (error) {
    status.dataset.error = 'true';
    status.textContent = error.message;
}
