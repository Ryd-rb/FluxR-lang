// Real browser lifecycle for an embedding host with its own focus and pause state.
const assert = require('node:assert/strict');

module.exports = async function lifecycle(browser, base) {
    const page = await browser.newPage({ viewport: { width: 650, height: 480 }, hasTouch: true });
    const errors = [];
    let abortingConfig = false;
    page.on('pageerror', e => errors.push(e.message));
    page.on('console', e => { if (e.type() === 'error') errors.push(e.text()); });
    page.on('requestfailed', r => {
        if (!(abortingConfig && r.url().endsWith('/__fluxr/config') && r.failure()?.errorText === 'net::ERR_ABORTED'))
            errors.push(r.url() + ' ' + r.failure()?.errorText);
    });
    try {
        await page.route('**/lifecycle-host.html', route => route.fulfill({
            contentType: 'text/html', body: '<!doctype html><link rel="icon" href="data:,"><button id="host">Return to app</button>'
        }));
        await page.goto(new URL('/lifecycle-host.html', base).href);
        await page.evaluate(async () => {
            const {default: init} = await import('/pkg/fluxr.js');
            await init();
            const {attachOverlay} = await import('/__fluxr/overlay.js');
            let paused = false;
            window.mount = async signal => {
                window.owner = await attachOverlay({
                    getPaused: () => paused, setPaused: next => { paused = next; },
                    components: () => [], apply: () => {}, instructions: 'Lifecycle fixture.', signal
                });
            };
            await window.mount();
        });
        await page.locator('#host').focus();
        await page.keyboard.press('F12');
        const dialog = page.locator('dialog[open]');
        await dialog.waitFor();
        const cdp = await page.context().newCDPSession(page);
        await cdp.send('Input.dispatchTouchEvent', {type:'touchStart',touchPoints:[{x:4,y:4}]});
        await cdp.send('Input.dispatchTouchEvent', {type:'touchMove', touchPoints:[{x:30,y:20}]});
        await page.waitForFunction(() => !document.querySelector('dialog .region').hidden);
        await cdp.send('Input.dispatchTouchEvent', {type:'touchCancel',touchPoints:[]});
        await page.waitForFunction(() => document.querySelector('dialog .region').hidden);
        await page.keyboard.press('Escape');
        await page.waitForFunction(() => document.activeElement?.id === 'host');
        await page.keyboard.press('F12');
        await page.mouse.move(4,4);
        await page.mouse.down();
        await page.mouse.move(34,24);
        await page.mouse.up();
        const note = dialog.getByRole('textbox', {name:'Describe the change'});
        await note.focus();
        await note.evaluate(n => {
            window.composition = [];
            for (const kind of ['compositionstart','compositionend']) n.addEventListener(kind, () => window.composition.push(kind));
        });
        await cdp.send('Input.imeSetComposition', {text:'入力',selectionStart:2,selectionEnd:2});
        await cdp.send('Input.insertText', {text:'入力'});
        assert.equal(await note.inputValue(), '入力');
        assert.deepEqual(await page.evaluate(() => window.composition), ['compositionstart','compositionend']);
        const disposed = await page.evaluate(() => window.owner.dispose());
        assert.equal(disposed.state,'disposed');
        assert.equal(await page.locator('dialog').count(),0);

        // Delay a new mount's real settings fetch, then revoke its signal while pending.
        let entered, release;
        const pending = new Promise(resolve => { entered=resolve; });
        const gate = new Promise(resolve => { release=resolve; });
        await page.route('**/__fluxr/config', async route => {
            entered();
            await gate;
            try { await route.continue(); } catch { /* The owning request was aborted. */ }
        });
        abortingConfig = true;
        await page.evaluate(() => {
            window.aborter = new AbortController();
            window.mountResult = window.mount(window.aborter.signal).then(() => 'mounted',e => e.disposal?.state || e.name);
        });
        let timeout;
        try {
            await Promise.race([pending,new Promise((_,reject) => {timeout=setTimeout(()=>reject(Error('Config request did not start')),5000);})]);
            await page.evaluate(() => window.aborter.abort());
        } finally { clearTimeout(timeout); release(); }
        assert.equal(await page.evaluate(() => window.mountResult),'disposed');
        await page.unroute('**/__fluxr/config');
        await page.evaluate(() => window.mount());
        await page.keyboard.press('F12');
        await dialog.waitFor();
        assert.equal(await page.locator('dialog').count(),1);
        await page.evaluate(() => window.owner.dispose());
        assert.equal(await page.locator('dialog').count(),0);
        assert.deepEqual(errors,[]);
        return {touchCancelled:true,focusRestored:true,chromiumIme:'入力',delayedMountDisposed:true,finalDialogs:0};
    } finally { await page.close(); }
};
