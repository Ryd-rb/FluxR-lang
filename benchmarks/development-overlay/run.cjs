// Bounded Node/WASM semantic workloads. No browser, renderer, or image oracle.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const vm = require('node:vm');
const crypto = require('node:crypto');
const { spawnSync } = require('node:child_process');
const { performance } = require('node:perf_hooks');
const root = path.resolve(__dirname, '../..');
const args = process.argv.slice(2);
const arg = name => args[args.indexOf(name) + 1];
const modulePath = process.env.FLUXR_OVERLAY_WASM_MODULE;
assert(modulePath && path.isAbsolute(modulePath), 'absolute admitted Node/WASM module required');
const loadStart = performance.now();
const wasm = require(modulePath);
const loadMs = performance.now() - loadStart;
if (args.includes('--startup-only')) { process.stdout.write(JSON.stringify({ module_load_ms: loadMs })); process.exit(0); }
const out = path.resolve(arg('--out'));
assert(!out.startsWith(root + path.sep) && out !== root, 'outputs must stay outside the source checkout');
fs.mkdirSync(out, { recursive: true });
const config = JSON.parse(fs.readFileSync(path.join(__dirname, 'config.json'), 'utf8'));
if (args.includes('--smoke')) Object.assign(config, { samples: 3, warmup: 1, startup_samples: 2 });
const { harness, flush, fixture } = require('../../tools/tests/overlay_harness.cjs');
const sha = value => crypto.createHash('sha256').update(value).digest('hex');
const sceneSource = fs.readFileSync(path.join(root, 'web/well.fluxr'), 'utf8');
const samples = {}, checks = {}, retention = [], cpuStart = process.cpuUsage();
let collecting = true, sink = 0;
function push(name, ms) { if (collecting) (samples[name] ??= []).push(ms); }
function timed(name, run) { const start = performance.now(); const result = run(); push(name, performance.now() - start); return result; }
async function timedAsync(name, run) { const start = performance.now(); const result = await run(); push(name, performance.now() - start); return result; }
async function measure(name, run) {
    for (let i = 0; i < config.warmup; i++) { collecting = false; await run(i); }
    collecting = true;
    for (let i = 0; i < config.samples; i++) await timedAsync(name, () => run(i));
}
function memory(label) { global.gc?.(); retention.push({ label, ...process.memoryUsage(), wasm_linear_bytes: wasm.__wasm?.memory?.buffer?.byteLength ?? null }); }
function summary(values) {
    const ordered = [...values].sort((a,b) => a-b), n = ordered.length;
    return { n, unit: 'ms', p50: ordered[Math.ceil(n * .5)-1], p95: ordered[Math.ceil(n * .95)-1],
        min: ordered[0], max: ordered[n-1], mean: values.reduce((a,b) => a+b,0)/n, samples: values };
}
function busy(ms) { const until = performance.now() + ms; while (performance.now() < until) sink++; }
function model(limit = 64) { const m = new wasm.DevelopmentOverlay(JSON.stringify({history_limit:limit})); m.toggle(); m.begin(0,0); m.drag(128,128); m.end(); return m; }
async function kernelOnly(mode) {
    const scene=wasm.Scene.compile(sceneSource,false),track=scene.bind_track(41,1);
    let owner, controller;
    if(mode!=='disabled'){owner=harness();controller=await owner.attach();if(mode==='open'){controller.open();await flush();}}
    const run=()=>{let sum=0;for(let i=0;i<config.scene_batch;i++)sum+=track.sample(i%6600);return sum;};
    const expected=run();for(let i=0;i<config.kernel_warmup_batches;i++)assert.equal(run(),expected);
    const values=[];for(let i=0;i<config.samples;i++){const start=performance.now();assert.equal(run(),expected);values.push(performance.now()-start);}
    if(controller){await controller.dispose();assert.equal(owner.stats().frees,1);assert.equal(owner.stats().listeners,0);}
    track.free();scene.free();process.stdout.write(JSON.stringify({samples:values,sum:expected}));
}
async function main() {
    if(args.includes('--kernel')) return kernelOnly(arg('--kernel'));
    memory('loaded_baseline');
    for (let i = 0; i < config.startup_samples; i++) {
        const start = performance.now();
        const child = spawnSync(process.execPath, [__filename, '--startup-only'], { env: process.env, encoding:'utf8', timeout:10000, maxBuffer:65536 });
        assert.equal(child.status, 0, child.stderr); push('fresh_process_startup', performance.now()-start);
        push('fresh_process_wasm_require', JSON.parse(child.stdout).module_load_ms);
    }
    await measure('scene_compile_bind_free', () => { const s = wasm.Scene.compile(sceneSource,false); const t=s.bind_track(41,1); t.free(); s.free(); });
    for(const [name,count] of [['small',config.small_scene_tracks],['large',config.large_scene_tracks]]) {
        const lines=sceneSource.trim().split(/\r?\n/);const tail=lines[1].slice(lines[1].indexOf(' '));
        const source=lines[0]+'\n'+Array.from({length:count},(_,i)=>(41+i)+tail).join('\n')+'\n';
        let scene;
        await measure(`scene_compile_${name}_tracks`,()=>{const compiled=wasm.Scene.compile(source,false);compiled.free();});
        scene=wasm.Scene.compile(source,false);const tracks=Array.from({length:count},(_,i)=>scene.bind_track(41+i,1));
        await measure(`scene_execute_${name}_tracks`,()=>{let sum=0;for(let i=0;i<32;i++)for(const track of tracks)sum+=track.sample(i*100);sink=sum;assert(Number.isFinite(sum));});
        checks[`scene_${name}`]={tracks:count,samples_per_track:32,source_bytes:Buffer.byteLength(source)};
        for(const track of tracks)track.free();scene.free();
    }
    const active = wasm.Scene.compile(sceneSource,false), track=active.bind_track(41,1);
    let expectedSum=0; for(let i=0;i<config.scene_batch;i++) expectedSum+=track.sample(i%6600);
    const execute = () => { let sum=0; for(let i=0;i<config.scene_batch;i++) sum += track.sample(i%6600); sink=sum; assert.equal(sum,expectedSum); };
    for(const mode of ['disabled','closed','open']) {
        const child=spawnSync(process.execPath,['--expose-gc',__filename,'--out',out,'--kernel',mode,...(args.includes('--smoke')?['--smoke']:[])],{env:process.env,encoding:'utf8',timeout:10000,maxBuffer:65536});
        assert.equal(child.status,0,child.stderr); const result=JSON.parse(child.stdout);
        samples[`scene_batch_${mode}`]=result.samples;
        checks[`kernel_${mode}`]={scene_batch:config.scene_batch,kernel_warmup_batches:config.kernel_warmup_batches,sum:result.sum,independent_process:true};
    }
    assert.equal(checks.kernel_disabled.sum,checks.kernel_closed.sum);assert.equal(checks.kernel_closed.sum,checks.kernel_open.sum);
    for(const limit of [0,64,512]) {
        const overlay=model(limit);
        await measure(`scene_batch_event_history_${limit}`, () => { execute(); for(let i=0;i<config.history_events;i++) overlay.event('bucket','sampled activity'); });
        const rows=JSON.parse(overlay.capture_history()); assert.equal(rows.events.length,Math.min(limit,config.history_events));
        checks[`history_${limit}`] = { retained_events:rows.events.length, serialized_bytes:Buffer.byteLength(JSON.stringify(rows)) };
        overlay.reset_history(); assert.equal(JSON.parse(overlay.capture_history()).events.length,0); overlay.free();
    }
    const context=vm.createContext({ TextEncoder });
    vm.runInContext(fs.readFileSync(path.join(root,'tools/dev-overlay/overlay.js'),'utf8')
        .replace("import { DevelopmentOverlay } from '/pkg/fluxr.js';",'')
        .replace("import { BrowserPreviewSession } from './session-v2.js';",'')
        .replace('export async function attachOverlay','async function attachOverlay'),context);
    const binaryHash=sha(fs.readFileSync(path.join(path.dirname(modulePath),'fluxr_bg.wasm')));
    const pin={generation:1,source_sha256:sha(sceneSource),native_digest:sha(JSON.stringify({wasm:binaryHash,benchmark_bindings:sha(fs.readFileSync(__filename))})),compiler_sha256:binaryHash};
    const overlay=model();
    for(const [name,count] of [['small',config.small_components],['large',config.large_components]]) {
        const components=Array.from({length:count},(_,i)=>({id:`component-${String(i).padStart(4,'0')}`,kind:'button',bounds:{x:(i%64)*2,y:Math.floor(i/64)*2,width:2,height:2},metadata:{stability:'stable',bounds_method:'client_rect'}}));
        let normalized;
        await measure(`normalize_${name}`,()=>{ normalized=context.componentSnapshot(components,{code:pin,frame:1},1); });
        const parts=JSON.stringify(normalized.components);
        const reportContext={...fixture('report'),code:pin,module:null,annotation:{capture:{more_components:normalized.more_components}}};
        let report;
        await measure(`report_wasm_${name}`,()=>{ report=JSON.parse(overlay.report_v2('Measure selected parts',parts,'app',JSON.stringify(reportContext))); });
        assert.equal(report.annotation.components.length,Math.min(count,512));
        checks[`components_${name}`]={input:count,selected:report.annotation.components.length,more_components:report.annotation.more_components,wire_bytes:Buffer.byteLength(JSON.stringify(report))};
        if(count>512) assert.equal(report.annotation.more_components,true);
    }
    overlay.free();
    // Real protocol/Scene preparation with owner callbacks; transport is an
    // in-memory double. HTTP publication is measured separately by Python.
    vm.runInContext(fs.readFileSync(path.join(root,'tools/dev-overlay/session-v2.js'),'utf8').replace('export class BrowserPreviewSession','class BrowserPreviewSession'),context);
    const Session=vm.runInContext('BrowserPreviewSession',context), m=model();
    let live={...pin,source_sha256:sha(sceneSource)}, scene=wasm.Scene.compile(sceneSource,false), bound=scene.bind_track(41,1), frame=0, queue=[];
    const info={session:'benchmark-session',report:1,attempt:1,candidate:'candidate-1'};
    const caps={...fixture('capabilities'),host:'benchmark-scene',payload_formats:['scene_source']};
    const counts={prepared:0,activated:0,presented:0,rejected:0,stale:0}; let inject=0;
    const session=await Session.connect({vm:m,capabilities:caps,
        api:async(route,body)=>{
            if(route==='v2/session') return {...info};
            if(route.endsWith('/report')) { info.report=body.report+1; return {...info}; }
            if(route.endsWith('/preview')) return queue.shift()??null;
            if(route.endsWith('/receipt')) { info.attempt++; info.candidate=`candidate-${info.attempt}`; return {...info,receipt:body}; }
            throw Error(route);
        }, snapshot:async()=>({code:{...live},state_revision:null}),
        apply:async(source,request)=>{
            const prepared=timed(inject?'positive_prepare_injected':'preview_scene_prepare',()=>{ if(inject) busy(inject); const next=wasm.Scene.compile(source,false); const nextTrack=next.bind_track(41,1); return {next,nextTrack}; }); counts.prepared++;
            return timed('preview_checked_js_activation',()=>{ assert.deepEqual(JSON.parse(JSON.stringify(request.expected_code)),live); bound.free();scene.free();scene=prepared.next;bound=prepared.nextTrack;live={...live,generation:live.generation+1,source_sha256:sha(source)};counts.activated++;return {code:{...live}}; });
        },present:async()=>timed('preview_node_observation_callback',()=>{sink=bound.sample(100);counts.presented++;return `scene-${live.generation}-frame-${++frame}`;})});
    async function cycle(kind) {
        const capture={code:{...live},module:null,state_revision:null,presentation:null,frame,clock:0,events:[],event_range:{first:null,last:0},history_available:false};
        const report=await timedAsync('preview_report_creation_double_delivery',()=>session.report('Measure preview phases',[],'app',capture));
        const request={...fixture('request-scene-source'),session:info.session,report:report.report,attempt:info.attempt,candidate:info.candidate,expected_code:{...report.code},payload:kind==='reject'?'invalid scene':sceneSource,payload_sha256:sha(kind==='reject'?'invalid scene':sceneSource)};
        if(kind==='stale') request.expected_code.generation++;
        queue.push(request); const receipt=await timedAsync(`preview_end_to_end_${kind}`,()=>session.poll());
        if(kind==='reject') {assert.equal(receipt.phase,'rejected');counts.rejected++;}
        else if(kind==='stale') {assert.equal(receipt.phase,'rejected');counts.stale++;}
        else assert.equal(receipt.phase,'presented',JSON.stringify(receipt.error));
    }
    await measure('preview_cycle_success',()=>cycle('success'));
    for(const kind of ['reject','stale']) { collecting=true; for(let i=0;i<3;i++) await cycle(kind); }
    inject=config.positive_delay_ms; collecting=true; await cycle('positive_delay'); inject=0;
    assert(samples.positive_prepare_injected.at(-1)>=config.positive_delay_ms*.9);
    checks.preview={...counts,reports:session.reports.size,receipts:session.completed.size,phase_scope:'real Scene compile/check + JS owner CAS and observation callbacks; no DOM/device presentation'};
    bound.free();scene.free();m.free();
    memory('after_bounded_preview_history');
    // Reach equivalent released boundaries; allocator/linear-memory high-water is
    // not asserted to shrink. Explicit ownership counters are checked separately.
    let resources=[];
    for(const count of [4,16]) {
        resources=[]; for(let i=0;i<count;i++){const owner=harness();const c=await owner.attach();resources.push({owner,c});}
        memory(`positive_retained_${count}_attachments`);
        checks[`retained_${count}`]={live_models:resources.reduce((n,r)=>n+r.owner.stats().created-r.owner.stats().frees,0)};
        for(const resource of resources){await resource.c.dispose();assert.equal(resource.owner.stats().created,resource.owner.stats().frees);assert.equal(resource.owner.stats().listeners,0);}
        resources=[]; memory(`released_${count}_attachments`);
    }
    await measure('attachment_open_close_dispose',async()=>{const owner=harness();const c=await owner.attach();c.open();await flush();c.close();await c.dispose();assert.equal(owner.stats().frees,1);assert.equal(owner.stats().timers,0);assert.equal(owner.stats().listeners,0);});
    checks.positive_control={retained_models_increased:checks.retained_16.live_models>checks.retained_4.live_models,injected_prepare_ms:config.positive_delay_ms,observed_prepare_ms:samples.positive_prepare_injected.at(-1)};
    // Cooperative cancellation of a delayed admission: no post-cancel activation.
    await measure('cancel_delayed_snapshot_disposal',async()=>{const owner=harness();let release;const barrier=new Promise(resolve=>{release=resolve;});let entered=false;
        const c=await owner.attach({snapshot:async()=>{entered=true;await barrier;return {code:pin};}}); c.open();await flush();assert(entered);const disposal=c.dispose();release();await disposal;assert.equal(owner.stats().commits,0);assert.equal(owner.stats().afterFree,0);});
    track.free();active.free();memory('final_released_boundary');
    const git=spawnSync('git',['rev-parse','HEAD'],{cwd:root,encoding:'utf8'}).stdout.trim();
    const dirty=spawnSync('git',['status','--porcelain'],{cwd:root,encoding:'utf8'}).stdout.trim();
    const sourceHashes=Object.fromEntries(['tools/dev-overlay/overlay.js','tools/dev-overlay/session-v2.js','tools/dev-overlay/playback.js','web/well.fluxr','benchmarks/development-overlay/run.cjs'].map(file=>[file,sha(fs.readFileSync(path.join(root,file)))]));
    const output={source_hashes:sourceHashes,format:'fluxr-overlay-node-benchmark-v1',timestamp:new Date().toISOString(),source_commit:git,dirty,
        node:process.version,v8:process.versions.v8,os:{platform:os.platform(),release:os.release(),arch:os.arch(),cpu:os.cpus()[0].model,logical_cpus:os.cpus().length,total_memory:os.totalmem()},
        wasm:{module:modulePath,module_sha256:sha(fs.readFileSync(modulePath)),binary_sha256:sha(fs.readFileSync(path.join(path.dirname(modulePath),'fluxr_bg.wasm'))),module_load_ms:loadMs,profile:'existing development wasm; same binary for every comparison'},
        config,method:{clock:'performance.now milliseconds',quantile:'nearest rank ceil(p*n)-1',warmup_excluded:config.warmup,forced_gc_only_at_memory_boundaries:true,profiler:process.execArgv},metrics:Object.fromEntries(Object.entries(samples).map(([name,values])=>[name,summary(values)])),retention,checks,cpu_us:process.cpuUsage(cpuStart),sink};
    fs.writeFileSync(path.join(out,'node-results.json'),JSON.stringify(output,null,2)+'\n');
    process.stdout.write(JSON.stringify({tests:'semantic assertions passed',metrics:Object.keys(samples).length,output:path.join(out,'node-results.json')})+'\n');
}
main().catch(error=>{console.error(error);process.exitCode=1;});
