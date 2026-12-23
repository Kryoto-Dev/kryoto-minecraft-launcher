// The README's pictures (docs/screenshots/*.webp), taken again from the app
// itself: its browser preview with the sample instances of `?shots` (src/lib/preview.ts).
//
//   pnpm dev                                    the page server, in another window
//   node scripts/screenshots.mjs                all of them but the two with baby mobs
//   node scripts/screenshots.mjs --game "$env:APPDATA\to.kryo.minecraft"   all eight
//
// The baby mobs come out of an installed Minecraft (26.1 or newer), read by
// crates/kryoto-mc's `mobs` example; the browser has no game to read. The mods
// are Modrinth's own answer, so this needs the internet.
// LAUNCHER_TEST_URL: another page server. PLAYWRIGHT_BROWSER_CHANNEL=msedge: an
// installed browser instead of Playwright's own. Look at every picture before
// you commit it.
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright'

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..')
const base = process.env.LAUNCHER_TEST_URL ?? 'http://localhost:1425'
const at = process.argv.indexOf('--game')
let mobs = []
if (at > 0) {
  const file = path.join(mkdtempSync(path.join(tmpdir(), 'kryoto-mobs-')), 'mobs.json')
  const read = spawnSync('cargo', ['run', '--manifest-path', 'crates/kryoto-mc/Cargo.toml', '--example', 'mobs', '--', process.argv[at + 1], file], { cwd: root, stdio: 'inherit' })
  if (read.status !== 0) process.exit(read.status ?? 1)
  mobs = JSON.parse(readFileSync(file, 'utf8'))
}

const browser = await chromium.launch({ ...(process.env.PLAYWRIGHT_BROWSER_CHANNEL ? { channel: process.env.PLAYWRIGHT_BROWSER_CHANNEL } : {}) })
// 1600x1003, as the pictures have been: the window as it first opens, 1180 wide.
const context = await browser.newContext({ viewport: { width: 1180, height: 740 }, deviceScaleFactor: 1600 / 1180, colorScheme: 'dark', locale: 'en-GB' })
await context.addInitScript((all) => { window.__KRYOTO_MOBS__ = all }, mobs)
const page = await context.newPage()
const button = (name) => page.getByRole('button', { name, exact: typeof name === 'string' }).first()

async function save(name) {
  await page.mouse.move(590, 2)
  await page.waitForFunction(() => [...document.images].every((i) => i.complete), null, { timeout: 30_000 })
  await page.waitForTimeout(3500)
  const png = await page.screenshot()
  const data = await page.evaluate(async (url) => {
    const image = new Image()
    image.src = url
    await image.decode()
    const canvas = Object.assign(document.createElement('canvas'), { width: image.naturalWidth, height: image.naturalHeight })
    canvas.getContext('2d').drawImage(image, 0, 0)
    return canvas.toDataURL('image/webp', 0.9)
  }, `data:image/png;base64,${png.toString('base64')}`)
  writeFileSync(path.join(root, 'docs', 'screenshots', `${name}.webp`), Buffer.from(data.split(',')[1], 'base64'))
  console.log(`docs/screenshots/${name}.webp`)
}

try {
  await page.goto(`${base}/?shots`)
  await button('Play').waitFor()
  await page.waitForTimeout(9000)
  const tab = (name) => page.getByRole('tab', { name }).or(page.getByRole('link', { name })).first().click()
  if (mobs.length) await save('home')

  await tab(/^Versions/i)
  await save('versions')

  await tab(/^Downloads/i)
  await save('downloads')

  if (mobs.length) {
    await tab(/^Settings/i)
    await button('Interface').click()
    await page.getByText('Baby mobs', { exact: true }).first().scrollIntoViewIfNeeded()
    await page.mouse.wheel(0, 2000)
    await save('baby-mobs')
  }

  await tab(/^Play/i)
  await button('New instance').click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('button', { name: 'Fabric' }).or(dialog.getByRole('radio', { name: 'Fabric' })).first().click()
  await save('new-instance')
  await page.keyboard.press('Escape')

  await button('Join a server').click()
  await save('join-server')
  await page.keyboard.press('Escape')

  await button(/^Fabric 26\.3/).click()
  await save('mods')
  await button('Browse Modrinth').click()
  await save('modrinth')
} finally {
  await browser.close()
}
