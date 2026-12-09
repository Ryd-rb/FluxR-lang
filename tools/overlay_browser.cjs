// Real development browser flow on a private loopback OverlayServer. No image assertions.
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core');

async function focusByTab(page, selector) {
    for (let i = 0; i < 32; ++i) {
        if (await page.locator(selector).evaluate(node => node === document.activeElement)) return;
        await page.keyboard.press('Tab');
    }
    throw Error('Cannot reach ' + selector + ' by Tab');
}

async function main() {
    const base = new URL(process.argv[2]);
    assert.equal(base.hostname, '127.0.0.1');
    const browser = await chromium.launch({executablePath:process.env.FLUXR_OVERLAY_BROWSER, headless:true});
    try {
        const page = await browser.newPage({viewport:{width:720,height:540}});
        page.setDefaultTimeout(7500);
        const errors = [], sent = [], acknowledged = [], unload = [];
        let closingUrl=null;
        page.on('pageerror', e => errors.push(e.message));
        page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
        page.on('requestfailed', r => {
            const reason=r.failure()?.errorText;
            if (r.url()===closingUrl && reason==='net::ERR_ABORTED') unload.push(reason);
            else errors.push(r.url()+' '+reason);
        });
        page.on('response', r => { if (r.status()>=400) errors.push(r.status()+' '+r.url()); });
        // The bridge accepts the first successful activation before its response is lost.
        // An unreadable success body exercises the adapter's genuine receipt retry.
        let interrupted=false;
        await page.route('**/__fluxr/v2/*/receipt', async route => {
            const receipt=route.request().postDataJSON();
            const response=await route.fetch();
            assert.ok(response.ok());
            sent.push(receipt);
            const reply=await response.json();
            acknowledged.push(reply.receipt);
            if (receipt.accepted && !interrupted) {
                interrupted=true;
                await route.fulfill({status:200,contentType:'application/json',body:'{'});
            } else {
                await route.fulfill({response});
            }
        });
        await page.goto(base.href);
        const modal=page.locator('dialog.fluxr-annotation');
        await modal.waitFor({state:'attached'});
        await page.waitForFunction(()=>typeof document.querySelector('dialog form')?.onsubmit==='function');
        const before=await page.evaluate(()=>window.sceneEditor.inspect());
        const source=await page.locator('#text').inputValue();
        await page.keyboard.press('F12');
        await modal.waitFor({state:'visible'});
        await page.waitForFunction(()=>document.querySelector('dialog .components')?.options.length>0);
        await focusByTab(page,'dialog .components');
        await page.keyboard.press('Home');
        if (!await page.locator('dialog .components').evaluate(n=>n.selectedOptions.length))
            await page.keyboard.press('Space');
        assert.ok(await page.locator('dialog .components').evaluate(n=>n.selectedOptions.length));
        await focusByTab(page,'dialog textarea');
        await page.keyboard.insertText('manual browser check');
        const reportPromise=page.waitForResponse(r=>r.request().method()==='POST' && /\/report$/.test(r.url()));
        await page.keyboard.press('Enter');
        const reportResponse=await reportPromise;
        assert.ok(reportResponse.ok());
        const activity=await reportResponse.json();
        await modal.waitFor({state:'hidden'});
        const report=reportResponse.request().postDataJSON();
        assert.equal(report.code.generation,before.revision);
        assert.ok(report.annotation.components.length>0);
        const path='/__fluxr/v2/'+encodeURIComponent(report.session);
        async function preview(id,payload) {
            const status=await page.request.get(new URL(path+'/activity',base).href);
            assert.ok(status.ok());
            const next=await status.json();
            const request={schema:'fluxr-development-request-v2',session:report.session,report:report.report,
                attempt:next.attempt,candidate:next.candidate,module:null,expected_code:report.code,
                state:{policy:'code_independent'},payload_format:'scene_source',payload,
                payload_sha256:createHash('sha256').update(payload).digest('hex')};
            const response=await page.request.post(new URL(path+'/preview',base).href,
                {headers:{Origin:base.origin},data:request});
            assert.ok(response.ok(),await response.text());
            const deadline=Date.now()+8500;
            while (Date.now()<deadline) {
                if (id==='accepted' && acknowledged.some(r=>r.attempt===request.attempt && !r.accepted)) throw Error(JSON.stringify(acknowledged.at(-1)));
                if (acknowledged.some(r=>r.attempt===request.attempt &&
                    (id==='accepted' ? r.duplicate===true : !r.accepted))) return request.attempt;
                await new Promise(resolve=>setTimeout(resolve,30));
            }
            throw Error('Incomplete '+id+' receipt: '+JSON.stringify(acknowledged));
        }
        const rejected=await preview('rejected','incomplete scene source');
        assert.equal((await page.evaluate(()=>window.sceneEditor.inspect())).revision,before.revision);
        const revised=source.replace(/0:(-?\d+)/, (_, n)=>'0:'+(Number(n)-13));
        assert.notEqual(source,revised);
        const accepted=await preview('accepted',revised);
        const stale=await preview('stale',source);
        const staleReceipt=acknowledged.find(r=>r.attempt===stale);
        assert.equal(staleReceipt.error.code,'stale_code');
        const after=await page.evaluate(()=>window.sceneEditor.inspect());
        assert.equal(after.revision,before.revision+1);
        assert.equal(after.presented,after.revision);
        const retries=sent.filter(r=>r.attempt===accepted);
        assert.ok(retries.length>=2);
        assert.deepEqual(retries[0],retries[1]);
        await page.setViewportSize({width:360,height:320});
        await page.keyboard.press('F12');
        await modal.waitFor({state:'visible'});
        await focusByTab(page,'dialog .empty');
        await page.keyboard.press('Enter');
        const note=page.locator('dialog textarea');
        await note.pressSequentially('draft retained');
        for (const selector of ['dialog .send','dialog .close']) {
            await focusByTab(page,selector);
            // Browser focus scrolls its containing form; verify the action's
            // actual client hit point inside the reduced visual viewport.
            assert.ok(await page.locator(selector).evaluate(node => {
                const r=node.getBoundingClientRect();
                const hit=document.elementFromPoint(r.x+r.width/2,r.y+r.height/2);
                return node===hit || node.contains(hit);
            }),selector+' clipped at 360x320');
        }
        await page.keyboard.press('Escape');
        await modal.waitFor({state:'hidden'});
        await page.keyboard.press('F12');
        await modal.waitFor({state:'visible'});
        assert.equal(await note.inputValue(),'draft retained');
        await page.keyboard.press('Escape');
        await page.unroute('**/__fluxr/v2/*/receipt');
        closingUrl=new URL(path+'/close',base).href;
        await page.reload();
        await modal.waitFor({state:'attached'});
        await page.waitForFunction(()=>typeof document.querySelector('dialog form')?.onsubmit==='function');
        await page.keyboard.press('F12');
        await modal.waitFor({state:'visible'});
        assert.equal(await modal.count(),1);
        // Chromium may dispose the old request observer after unloading. Only the
        // bridge's actual 410 proves that the session and its retained state closed.
        let closedStatus=0;
        for (let i=0;i<80 && closedStatus!==410;i++) {
            closedStatus=(await page.request.get(new URL(path+'/activity',base).href)).status();
            if (closedStatus!==410) await new Promise(resolve=>setTimeout(resolve,30));
        }
        assert.equal(closedStatus,410);
        assert.deepEqual(errors,[]);
        const lifecycle = await require('./overlay_browser_lifecycle.cjs')(browser, base);
        console.log(JSON.stringify({browser:browser.version(),engine:'Chromium',headless:true,
            report:report.report,session:activity.session,selection:report.annotation.components.map(c=>c.id),
            afterSend:'dialog closed and scene resumed',rejected,accepted,stale,staleCode:staleReceipt.error.code,phase:retries[0].phase,
            receiptTransmissions:retries.length,revisionBefore:before.revision,revisionAfter:after.revision,
            presented:after.presented,retainedDraft:true,narrowActionsReachable:true,reattachedDialogs:1,closedStatus,lifecycle,unloadObserver:unload,pageErrors:errors}));
    } finally {await browser.close();}
}
main().catch(e=>{console.error(e);process.exitCode=1;});
