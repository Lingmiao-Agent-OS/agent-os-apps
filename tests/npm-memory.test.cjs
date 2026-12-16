const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const {spawnSync} = require('node:child_process')
const runner = fs.readFileSync(path.join(__dirname, '../apps/desktop/src-tauri/src/npm_memory.cjs'), 'utf8')
const bin = path.dirname(process.execPath)
const cli = fs.realpathSync(path.join(bin, process.platform === 'win32' ? 'node_modules/npm/bin/npm-cli.js' : 'npm'))
test('offline locked install bounds 805 local extractions and keeps integrity checks', t => {
  const cwd = fs.realpathSync(fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'lm npm ')))
  t.after(() => fs.rmSync(cwd, {recursive:true, force:true, maxRetries:4}))
  const write = (file, obj) => fs.writeFileSync(path.join(cwd,file), JSON.stringify(obj))
  fs.mkdirSync(path.join(cwd,'package'))
  write('package/package.json', {name:'fixture', version:'1.0.0'})
  const tar = spawnSync('tar',['-czf','dep.tgz','package'],{cwd})
  assert.equal(tar.status,0,String(tar.stderr))
  const integrity = 'sha512-'+require('node:crypto').createHash('sha512').update(fs.readFileSync(path.join(cwd,'dep.tgz'))).digest('base64')
  const pkg = {name:'app',version:'1.0.0',dependencies:{}}
  const packages = {'':pkg}
  for(let i=0;i<805;i++){
    pkg.dependencies['dep'+i]='file:dep.tgz'
    packages['node_modules/dep'+i]={name:'fixture',version:'1.0.0',resolved:'file:dep.tgz',integrity}
  }
  write('package.json',pkg)
  write('npm-shrinkwrap.json',{lockfileVersion:3,packages})
  const run = slots => spawnSync(process.execPath,['--max-old-space-size=192','--input-type=commonjs','-e',runner,'--',cli,slots,'--ignore-scripts','ci','--omit=dev','--global=false','--prefix',cwd,'--offline','--no-audit','--no-fund','--cache',path.join(cwd,'cache'+slots)],{cwd,encoding:'utf8',timeout:120000})
  const result = run('4')
  assert.equal(result.status,0,result.stderr.slice(-1500))
  assert.match(result.stderr,/LM_NPM_MEMORY 4 4 805 /)
  assert.equal(fs.readdirSync(path.join(cwd,'node_modules')).filter(x=>x.startsWith('dep')).length,805)
  packages['node_modules/dep0'].integrity = 'sha512-'+Buffer.alloc(64).toString('base64')
  write('npm-shrinkwrap.json',{lockfileVersion:3,packages})
  const bad = run('1')
  assert.notEqual(bad.status,0)
  assert.match(bad.stderr,/EINTEGRITY/)
  assert.match(bad.stderr,/LM_NPM_MEMORY 1 1 /)
})
