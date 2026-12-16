const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const crypto = require('node:crypto');
const { spawnSync } = require('node:child_process');
const helper = path.resolve(__dirname, '../apps/desktop/src-tauri/src/native_prebuild.cjs');
const runtime = { platform: 'win32', arch: 'x64', versions: { modules: '137' } };
const name = 'better-sqlite3-v12.11.1-node-v137-win32-x64.tar.gz';
const digest = '4ee5e653174d6ddd301605d351798cdae2613da06c4f37ecdce263021fcf1255';
const json = (file, data) => fs.writeFileSync(file, JSON.stringify(data));
function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'sqlite 测试 '));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const pkg = path.join(root, 'package');
  const sqlite = path.join(pkg, 'node_modules', 'better-sqlite3');
  fs.mkdirSync(sqlite, { recursive: true });
  json(path.join(pkg, 'package.json'), {name: 'fixture', dependencies: {'better-sqlite3': '^12.6.2'}});
  json(path.join(pkg, 'npm-shrinkwrap.json'), {packages: {'node_modules/better-sqlite3': {version: '12.11.1'}}});
  json(path.join(sqlite, 'package.json'), {name:'better-sqlite3', version:'12.11.1', scripts: {install:'prebuild-install || node-gyp rebuild --release'}});
  return {root, pkg, sqlite};
}

test('用实际 Node 的 ABI 和依赖锁选择发行文件，复用 npm 的缓存键', t => {
  const {select, npmFilename} = require(helper);
  const {pkg} = fixture(t);
  const pin = select(pkg, 'locked', runtime);
  assert.equal(pin.asset, name);
  assert.equal(pin.sha256, digest);
  assert.equal(npmFilename(pin), '4d2ad7-' + name);
  for (const platform of ['win32', 'darwin']) for (const arch of ['x64', 'arm64']) {
    for (const modules of ['127', '137', '141', '147']) {
      const asset = select(pkg, 'locked', {platform, arch, versions:{modules}});
      assert.equal(asset.asset, `better-sqlite3-v12.11.1-node-v${modules}-${platform}-${arch}.tar.gz`);
      assert.match(asset.sha256, /^[a-f0-9]{64}$/);
    }
  }
});

test('只在需要时接管原生依赖，无锁范围等到解析后选包，未知版本禁止编译', t => {
  const {select} = require(helper);
  const {pkg} = fixture(t);
  assert.equal(select(pkg, 'legacy', runtime).state, 'deferred');
  assert.equal(select(pkg, 'installed', runtime).asset, name);
  assert.throws(() => select(pkg, 'locked', {...runtime, versions:{modules:'999'}}), /unsupported/);
  json(path.join(pkg, 'npm-shrinkwrap.json'), {packages: {'node_modules/better-sqlite3': {version:'12.99.0'}}});
  assert.throws(() => select(pkg, 'locked', runtime), /unsupported/);
  json(path.join(pkg, 'npm-shrinkwrap.json'), {packages: {}});
  assert.throws(() => select(pkg, 'locked', runtime), /lock/);
  json(path.join(pkg, 'package.json'), {name:'fixture'});
  for (const mode of ['locked', 'legacy']) assert.equal(select(pkg, mode, runtime).state, 'skip');
});

test('完整性校验在缓存命中和使用前都执行，损坏缓存不覆盖用户文件', t => {
  const {findCached, verifiedBytes, npmFilename, select} = require(helper);
  const {pkg, root} = fixture(t);
  const bytes = Buffer.from('verified fixture');
  const pin = {...select(pkg,'locked',runtime), sha256:crypto.createHash('sha256').update(bytes).digest('hex')};
  const npm = path.join(root, 'npm');
  fs.mkdirSync(path.join(npm, '_prebuilds'), {recursive:true});
  const managed = path.join(root, pin.asset);
  const existing = path.join(npm, '_prebuilds', npmFilename(pin));
  fs.writeFileSync(managed, 'broken');
  assert.equal(findCached(pin, root, [npm]), null);
  fs.writeFileSync(existing, bytes);
  assert.deepEqual(findCached(pin, root, [npm]), bytes);
  assert.equal(fs.readFileSync(managed,'utf8'), 'broken');
  fs.writeFileSync(existing,'changed');
  assert.throws(() => verifiedBytes(existing, pin), /integrity/);
  fs.writeFileSync(managed, bytes);
  assert.deepEqual(findCached(pin,root,[]), bytes);
});

test('嵌入式检测只输出白名单状态，缺少可信文件时不读取错误包', t => {
  const {pkg, root} = fixture(t);
  const code = fs.readFileSync(helper,'utf8') + '\nmain(process.argv.slice(1))';
  json(path.join(pkg, 'npm-shrinkwrap.json'), {packages: {'node_modules/better-sqlite3': {version:'secret/path'}}});
  const res = spawnSync(process.execPath,['--input-type=commonjs','-e',code,'--','locked',pkg,root,root], {encoding:'utf8', cwd:root});
  assert.equal(res.status,0,res.stderr);
  assert.deepEqual(JSON.parse(res.stdout), {state:'unsupported'});
  assert.doesNotMatch(res.stdout+res.stderr,/secret/);
});

function embedded(cwd, ...args) {
  const code = fs.readFileSync(helper, 'utf8') + '\nmain(process.argv.slice(1))';
  const run = spawnSync(process.execPath,['--input-type=commonjs','-e',code,'--',...args], {
    cwd, encoding:'utf8', timeout:25000, env: {PATH:process.env.PATH, SystemRoot:process.env.SystemRoot, HOME:cwd, USERPROFILE:cwd},
  });
  assert.equal(run.status, 0, run.stderr);
  return JSON.parse(run.stdout);
}

test('正式安装器在锁定和旧版两条路径接入预检，依赖脚本在准备完成后才执行', () => {
  const source = fs.readFileSync(path.join(path.dirname(helper),'release.rs'),'utf8');
  const install = source.slice(source.indexOf('pub async fn install_or_repair_with_progress'));
  const prepare = install.indexOf('prebuild::Prebuild::prepare(');
  const disable = install.indexOf('npm.arg("--ignore-scripts")');
  const ci = install.indexOf('npm.args(["ci"');
  const legacy = install.indexOf('npm.args(["install", "--global"');
  const execute = install.indexOf('run_install(npm');
  const finish = install.indexOf('native.finish(');
  const activate = install.indexOf('validate_candidate(',finish);
  assert.ok(install.indexOf('stage_existing(') < prepare && install.indexOf('stage_existing(') > 0);
  assert.ok(install.indexOf('prebuild::Prebuild::prepare(',ci)>ci);
  assert.ok(prepare > 0 && prepare < disable && disable < ci && ci < legacy && legacy < execute);
  assert.ok(execute < finish && finish < activate);
});

const supported = ['darwin','win32'].includes(process.platform) && ['x64','arm64'].includes(process.arch) &&
  ['127','137','141','147'].includes(process.versions.modules);
const tar = process.platform === 'win32' ? path.join(process.env.SystemRoot,'System32','tar.exe') : '/usr/bin/tar';

test('缓存损坏时请求下载，候选文件被替换时阻止加载并保留原安装脚本', {skip: !supported}, t => {
  const {root,pkg,sqlite} = fixture(t);
  const cache = path.join(root,'cache');
  const stage = path.join(root,'stage');
  for (const dir of [cache,stage]) fs.mkdirSync(dir);
  const pin = require(helper).select(pkg, 'locked');
  fs.writeFileSync(path.join(cache,pin.asset),'bad');
  assert.deepEqual(embedded(stage,'locked',pkg,cache,stage),{state:'download',...pin});
  fs.writeFileSync(path.join(stage,pin.asset),'tampered');
  const before = fs.readFileSync(path.join(sqlite,'package.json'));
  assert.deepEqual(embedded(stage,'stage',pkg,cache,stage,tar),{state:'integrity'});
  assert.deepEqual(fs.readFileSync(path.join(sqlite,'package.json')),before);
  assert.ok(!fs.existsSync(path.join(sqlite,'build')));
});

// CI obtains the pinned asset once; the install itself must work offline.
function ciPrebuild(pin, root) {
  const dest=path.join(root,pin.asset);
  const urls=[
    'https://cloud-cli.oss-cn-beijing.aliyuncs.com/dependencies/better-sqlite3/v'+pin.version+'/'+pin.asset,
    'https://github.com/WiseLibs/better-sqlite3/releases/download/v'+pin.version+'/'+pin.asset,
  ];
  for (const url of urls) {
    const get=spawnSync('curl',['-q','--proto','=https','--proto-redir','=https','-fsSL','--max-time','45','--max-filesize','8388608','--retry','1','-o',dest,url],{timeout:100000});
    console.log('SQLite prebuild',pin.asset,new URL(url).hostname,'curl status',get.status);
    if(get.status!==0)continue;
    require(helper).verifiedBytes(dest,pin);
    return dest;
  }
  assert.fail('No verified SQLite prebuild available for '+pin.asset);
}
test('离线 npm ci 和原生模块加载成功，其他安装脚本及根 postinstall 仍运行', {
  skip: !supported || (!process.env.LINGMIAO_TEST_PREBUILD && process.env.GITHUB_ACTIONS!=='true'),
}, t => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'sqlite offline 测试 ')));
  t.after(() => fs.rmSync(root, {recursive:true,force:true}));
  const pkg = path.join(root,'workbench');
  const stage = path.join(root,'stage');
  const cache = path.join(root,'native-prebuilds');
  for (const dir of [pkg,stage,cache]) fs.mkdirSync(dir);
  const npm = process.env.npm_execpath || path.resolve(path.dirname(process.execPath),
    process.platform==='win32'?'node_modules/npm/bin/npm-cli.js':'../lib/node_modules/npm/bin/npm-cli.js');
  const env = {
    PATH:process.env.PATH, SystemRoot:process.env.SystemRoot, ComSpec:process.env.ComSpec,
    HOME:root, USERPROFILE:root, APPDATA:root, LOCALAPPDATA:root, TEMP:root, TMP:root,
  };
  function run(...args) {
    const result = spawnSync(process.execPath,[npm,'--prefix',pkg,'--cache',path.join(root,'npm-cache'),
      '--logs-dir',path.join(root,'logs'),'--offline','--global=false','--no-audit','--no-fund','--no-update-notifier',
      '--foreground-scripts',...args], {cwd:pkg, env, encoding:'utf8',timeout:30000});
    assert.equal(result.status,0,result.stdout+'\n'+result.stderr);
    return result.stdout;
  }
  const marker = name => `node -e "require('fs').writeFileSync('${name}', 'ok')"`;
  function localPackage(name, version, scripts) {
    const dir = path.join(root, name);
    fs.mkdirSync(path.join(dir,'package'),{recursive:true});
    json(path.join(dir,'package','package.json'),{name,version,scripts});
    const result = spawnSync(tar, ['-czf','-','package'], {cwd:dir,env});
    assert.equal(result.status,0,result.stderr);
    fs.writeFileSync(path.join(pkg,name+'.tgz'),result.stdout);
    return 'file:'+name+'.tgz';
  }
  const dependencies = {
    'better-sqlite3':localPackage('better-sqlite3','12.11.1',{install:'prebuild-install || node-gyp rebuild --release'}),
    'fixture-other':localPackage('fixture-other','1.0.0',{install:marker('other-ran')}),
  };
  json(path.join(pkg,'package.json'),{name:'fixture-root',version:'1.0.0',dependencies,scripts:{postinstall:marker('root-ran')}});
  run('install','--ignore-scripts','--package-lock-only');
  fs.renameSync(path.join(pkg,'package-lock.json'),path.join(pkg,'npm-shrinkwrap.json'));
  const pin = require(helper).select(pkg,'locked');
  fs.copyFileSync(process.env.LINGMIAO_TEST_PREBUILD || ciPrebuild(pin,root),path.join(cache,pin.asset));
  assert.equal(embedded(stage,'locked',pkg,cache,stage).state,'cached');
  run('ci','--omit=dev','--ignore-scripts');
  assert.ok(!fs.existsSync(path.join(pkg,'root-ran')));
  const manifest = path.join(pkg,'node_modules/better-sqlite3/package.json');
  const original = fs.readFileSync(manifest);
  assert.deepEqual(embedded(stage,'stage',pkg,cache,stage,tar),{state:'staged'});
  assert.doesNotMatch(JSON.parse(fs.readFileSync(manifest)).scripts.install,/node-gyp|prebuild-install/);
  assert.doesNotMatch(run('rebuild'),/node-gyp|prebuild-install/);
  fs.writeFileSync(manifest,original);
  for (const marker of ['node_modules/fixture-other/other-ran','root-ran']) {
    assert.equal(fs.readFileSync(path.join(pkg,marker),'utf8'),'ok');
  }
});
