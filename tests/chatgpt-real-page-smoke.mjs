// Separate, unauthenticated Playwright baseline. Never attach to the human
// Chromium Profile; never infer full app acceptance from this public page.
import fs from 'node:fs/promises';
import path from 'node:path';
const { chromium } = await import(process.env.LINGMIAO_PLAYWRIGHT_MODULE || 'playwright');
const output = process.env.CHATGPT_SMOKE_OUTPUT || 'chatgpt-poc-evidence';
await fs.mkdir(output, { recursive: true });
const browser = await chromium.launch({ channel: 'chromium', headless: process.env.CHATGPT_SMOKE_HEADLESS === '1', chromiumSandbox: true });
try {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  const page = await context.newPage();
  const missing = [];
  page.on('requestfailed', r => { try { missing.push({ origin: new URL(r.url()).origin, error: r.failure()?.errorText }); } catch {} });
  const response = await page.goto('https://chatgpt.com/', { waitUntil: 'domcontentloaded', timeout: 45000 });
  await page.waitForTimeout(4000);
  const evidence = { browserVersion: browser.version(), http: response?.status(), origin: new URL(page.url()).origin,
    title: await page.title(), resourceFailures: missing.slice(0, 50), scope: 'anonymous landing page only' };
  await page.screenshot({ path: path.join(output, 'chromium-public-landing.png') });
  await fs.writeFile(path.join(output, 'chromium-public-landing.json'), JSON.stringify(evidence, null, 2));
  console.log(JSON.stringify(evidence));
  if (response?.status() !== 200 || evidence.origin !== 'https://chatgpt.com') throw new Error('Real landing page not verified');
} finally { await browser.close(); }
