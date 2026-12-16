'use strict';
// 由安装器嵌入，使用实际选中的 Node 运行。只处理本地文件，网络交给原生下载器。
const fs = require('node:fs');
const path = require('node:path');
const {createHash} = require('node:crypto');
const {execFileSync} = require('node:child_process');

// 固定上游 WiseLibs/better-sqlite3 发布资产的 SHA-256。升级依赖时一并审查。
const pins = {
  '12.11.1': {
    '127-win32-x64': '927b34496e946dc7c9a45636a03a039df72f10191ccc4960b8616d1a9319e45b',
    '127-win32-arm64': '895af65f470351e6252b03249dbea123f3246175471c3f59801b87a22e6ed5bf',
    '127-darwin-x64': '9c76d0dd927ad83941d29ba9cd3a4f507a88c14057afa0a3e0dbe93b5e251f4d',
    '127-darwin-arm64': '8855551fa9a93d7141c5ff2156dd418bde42f63c23255b309a5b29c7c77925e2',
    '137-win32-x64': '4ee5e653174d6ddd301605d351798cdae2613da06c4f37ecdce263021fcf1255',
    '137-win32-arm64': 'a6d712a918ece580882f83aee8c02d37c8841036eef68d208d71eb255d041e80',
    '137-darwin-x64': 'f9fe570a2ef7d6069196dd595f49bc8592574963dd1f249dcaa8878626773fc9',
    '137-darwin-arm64': '6eaefc8a9c088fea873365f7db2c0f89be6ea021ede62f6a71832f5130826a93',
    '141-win32-x64': 'c3a1e9556bca6a517cc0b524a51585e648f2982fdff78c6bcb0b267f778238aa',
    '141-win32-arm64': 'd472ea8b36ecf195e47bbcb70185bf3c3798ff0dde6ba211f8e884eb4768f3f5',
    '141-darwin-x64': '27e8e4f4ccbd476271f607866cdbf1555fb75d7b35bc997520eb93da7c40ce50',
    '141-darwin-arm64': 'e5a528210e820667d0c00d72db88c54f49b651e0b2861c349efba1d7d35b5cd5',
    '147-win32-x64': 'ff6d04d52e1625d4fbf4b7a62e4f282366953be40016ded4815a651b2160bff8',
    '147-win32-arm64': '65f177370ca2b4917501686b295f977585977a1276cc69898a50744dadb282d2',
    '147-darwin-x64': 'a2ecaf018ac3648dc752efa4a97de098d4d24b2425731c897de94ca1e8ae0b0e',
    '147-darwin-arm64': '449dc1a8d6faf652fd449a19af125746f45c0f0abb1a5d17ec9fd44e8f5e7e69',
  },
};
const moduleName = 'better-sqlite3';
const modulePath = 'node_modules/' + moduleName;
const readJson = file => JSON.parse(fs.readFileSync(file, 'utf8'));

function select(pkg, mode, runtime = process) {
  const root = readJson(path.join(pkg, 'package.json'));
  const requested = root.dependencies?.[moduleName] ?? root.optionalDependencies?.[moduleName];
  let version;
  if (mode === 'locked') {
    const lock = readJson(path.join(pkg, 'npm-shrinkwrap.json'));
    const packages = lock.packages || {};
    if (Object.keys(packages).some(k => k.endsWith('/' + modulePath) && !packages[k].dev)) {
      throw Error('lock');
    }
    version = packages[modulePath]?.version ?? lock.dependencies?.[moduleName]?.version;
    if (!version && requested) throw Error('lock');
    if (!version || (packages[modulePath]?.dev && !requested)) return {state: 'skip'};
  } else if (mode === 'legacy') {
    if (!requested) return {state: 'skip'};
    // 不猜测旧版安装包的版本范围。先禁止脚本，等 npm 解出实际版本后再选包。
    if (!/^\d+\.\d+\.\d+$/.test(requested)) return {state: 'deferred'};
    version = requested;
  } else if (mode === 'installed') {
    const dep = readJson(path.join(pkg, modulePath, 'package.json'));
    if (dep.name !== moduleName) throw Error('lock');
    version = dep.version;
  } else throw Error('lock');
  const target = `${runtime.versions.modules}-${runtime.platform}-${runtime.arch}`;
  if (typeof version !== 'string' || !Object.hasOwn(pins, version) || !Object.hasOwn(pins[version], target)) {
    throw Error('unsupported');
  }
  return {version, asset:`${moduleName}-v${version}-node-v${target}.tar.gz`, sha256:pins[version][target]};
}

function npmFilename(pin) {
  const url = `https://github.com/WiseLibs/better-sqlite3/releases/download/v${pin.version}/${pin.asset}`;
  return createHash('sha512').update(url).digest('hex').slice(0, 6) + '-' + pin.asset;
}

function verifiedBytes(file, pin) {
  const stat = fs.lstatSync(file);
  if (!stat.isFile() || stat.size > 8 * 1024 * 1024) throw Error('integrity');
  const bytes = fs.readFileSync(file);
  if (createHash('sha256').update(bytes).digest('hex') !== pin.sha256) throw Error('integrity');
  return bytes;
}

function findCached(pin, cache, npmCaches) {
  const paths = [path.join(cache, pin.asset), ...npmCaches.map(dir => path.join(dir, '_prebuilds', npmFilename(pin)))];
  for (const file of paths) {
    try { return verifiedBytes(file, pin); } catch { /* 未命中或损坏时尝试下一来源。 */ }
  }
  return null;
}

// 仅在一次性候选目录内操作。先校验并实际加载二进制，其他包仍由 npm 执行生命周期。
function stageBinary(pkg, stage, tar) {
  const pin = select(pkg, 'installed');
  const bytes = verifiedBytes(path.join(stage, pin.asset), pin);
  const relative = 'build/Release/better_sqlite3.node';
  const binary = execFileSync(tar, ['-xzOf', '-', relative], {
    input: bytes, timeout: 15000, maxBuffer: 16 * 1024 * 1024, windowsHide: true, stdio:['pipe','pipe','pipe'],
  });
  const dep = path.join(fs.realpathSync(pkg), modulePath);
  const file = path.join(dep, 'package.json');
  if (fs.realpathSync(dep) !== dep || !fs.lstatSync(file).isFile()) throw Error('lock');
  const meta = readJson(file);
  const scripts = meta.scripts;
  if (scripts?.install !== 'prebuild-install || node-gyp rebuild --release' ||
      scripts.preinstall || scripts.postinstall || scripts.prepare) throw Error('lock');
  const target = path.join(dep, relative);
  for (const directory of [path.join(dep, 'build'), path.dirname(target)]) {
    fs.mkdirSync(directory, {recursive: true});
    if (fs.realpathSync(directory) !== directory) throw Error('lock');
  }
  // Incremental installs can already have a binary in the private stage.
  let existing;
  try { existing=fs.lstatSync(target); } catch(e) { if(e.code!=='ENOENT') throw e; }
  if (existing) {
    if (!existing.isFile()) throw Error('lock');
    fs.unlinkSync(target);
  }
  fs.writeFileSync(target, binary, {flag: 'wx'});
  require(target);
  // 保留显式 install，删除该字段会触发 npm 针对 binding.gyp 的隐式编译。
  meta.scripts.install = `node -e "require('./${relative}')"`;
  fs.writeFileSync(file, JSON.stringify(meta));
}

function main([mode, pkg, cache, stage, ...args]) {
  let result;
  try {
    if (mode === 'stage') {
      stageBinary(pkg, stage, args[0]);
      result = {state:'staged'};
    } else {
      const pin = select(pkg, mode);
      if (pin.state) result = pin;
      else {
        const bytes = findCached(pin, cache, args);
        if (bytes) fs.writeFileSync(path.join(stage, pin.asset), bytes, {flag:'wx'});
        result = {state:bytes ? 'cached' : 'download', ...pin};
      }
    }
  } catch (e) {
    const state = ['unsupported','lock','integrity'].includes(e.message) ? e.message : 'failed';
    result = {state};
  }
  process.stdout.write(JSON.stringify(result));
}

module.exports = {select, npmFilename, verifiedBytes, findCached, stageBinary};
