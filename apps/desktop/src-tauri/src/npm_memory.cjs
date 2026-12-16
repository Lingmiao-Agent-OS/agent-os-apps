// Invoked by the managed Node executable with -e, never installed into npm.
const fs = require('node:fs')
const path = require('node:path')
const {createRequire} = require('node:module')
const cli = process.argv[1]
const limit = process.argv.splice(2, 1)[0] === '1' ? 1 : 4
process.execArgv.length = 0
let active = 0, peak = 0, completed = 0, rss = 0
const heap = Math.round(require('node:v8').getHeapStatistics().heap_size_limit / 1048576)
function report(slots) {
  rss = Math.max(rss, Math.ceil(process.memoryUsage.rss() / 1048576))
  process.stderr.write('LM_NPM_MEMORY ' + [slots, peak, completed, heap, rss].join(' ') + '\n')
}
function throttle() {
  const root = fs.realpathSync(path.resolve(cli, '../../node_modules'))
  function resolve(from, name) {
    const target = fs.realpathSync(createRequire(from).resolve(name))
    const rel = path.relative(root, target)
    if (path.isAbsolute(rel) || rel.startsWith('..')) throw Error('external module')
    return target
  }
  const pacote = require(resolve(resolve(cli, '@npmcli/arborist'), 'pacote'))
  const extract = pacote.extract
  if (typeof extract !== 'function') return false
  const queue = []
  async function bounded(...args) {
    if (active >= limit) await new Promise(resume => queue.push(resume))
    else active++
    peak = Math.max(peak, active)
    try {
      const result = await extract.apply(this, args)
      if (++completed % 32 === 0) report(limit)
      return result
    } finally {
      if (queue.length) queue.shift()()
      else active--
    }
  }
  pacote.extract = bounded
  return pacote.extract === bounded
}
let enabled = false
try { enabled = throttle() } catch { /* npm without bundled pacote */ }
report(enabled ? limit : 0)
process.on('exit', () => report(enabled ? limit : 0))
require(cli)
