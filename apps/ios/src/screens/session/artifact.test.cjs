// Standalone renderer regression. Run with Playwright Core and its WebKit installed.
// opdev node artifact.test.cjs
const { webkit } = require(process.argv[2] || "playwright-core");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const read = name => fs.readFileSync(path.join(__dirname, name), "utf8");
const draw = new Function("source", "svgOnly", read("artifact.js"));

async function test(browser) {
    const page = await browser.newPage({ isMobile: true, viewport: { width: 390, height: 320 } });
    const requests = [];
    await page.route("**/*", route => {
        requests.push(route.request().url());
        return route.abort();
    });
    async function render(source, svgOnly = false) {
        await page.setContent(read("artifact.html"));
        // Playwright evaluates through the browser, like a native callAsyncJavaScript.
        return page.evaluate(`(${draw})(${JSON.stringify(source)}, ${svgOnly})`);
    }
    const html = await render(`<!doctype html><html><head>
        <style>@import 'https://invalid.test/theme'; h1 { color: red; background: url(https://invalid.test/a) }</style>
        <base href="file:///"><link rel="preconnect" href="https://invalid.test">
        <meta http-equiv="refresh" content="0;url=https://invalid.test">
        </head><body><h1 onclick="alert(1)">Hello</h1>
        <script>window.executed = true</script><img src="https://invalid.test/img">
        <iframe src="chro-preview://app/file"></iframe><object data="file:///secret"></object>
        <svg onload="window.executed=true"><image href="https://invalid.test/image"/>
        <foreignObject><script>window.executed=true</script></foreignObject></svg></body></html>`);
    assert.equal(html.width, 390);
    assert.ok(html.height > 20);
    assert.equal(await page.locator("h1").innerText(), "Hello");
    assert.equal(await page.locator("h1").evaluate(node => getComputedStyle(node).color), "rgb(255, 0, 0)");
    assert.equal(await page.locator("script,base,link,body meta,iframe,object,image,img,[onclick],[onload],foreignObject").count(), 0);
    assert.equal(await page.evaluate(() => window.executed), undefined);
    const svg = await render(`<svg viewBox="0 0 200 100"><circle cx="50" cy="50" r="25"/>
        <use href="file:///secret"/><animate attributeName="href" /></svg>`, true);
    assert.ok(svg.height >= 180 && svg.height < 230);
    assert.ok((await page.locator("circle").boundingBox()).width > 80);
    assert.equal(await page.locator("use,animate").count(), 0);
    assert.equal(await render("<p>wrong type</p>", true), null);
    assert.equal(await render("<script>alert(1)</script>"), null);
    assert.deepEqual(requests, []);
    console.log("WebKit HTML, SVG and isolation checks passed");
}

webkit.launch().then(async browser => {
    try {
        await test(browser);
    } finally {
        await browser.close();
    }
}).catch(error => {
    console.error(error);
    process.exitCode = 1;
});
