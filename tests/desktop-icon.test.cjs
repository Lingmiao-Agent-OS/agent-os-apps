const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');

const dir = path.resolve(__dirname, '../apps/desktop/src-tauri/icons');
const sizes = [16, 24, 32, 48, 64, 128, 256];

function pixels(png, size) {
  assert.equal(png.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  assert.equal(png.readUInt32BE(16), size);
  assert.equal(png.readUInt32BE(20), size);
  assert.equal(png[24], 8);
  assert.equal(png[25], 6, 'icon must have RGBA transparency');
  assert.equal(png[28], 0);
  const chunks = [];
  for (let pos = 8; pos + 12 <= png.length;) {
    const length = png.readUInt32BE(pos);
    assert.ok(pos + 12 + length <= png.length);
    const type = png.toString('ascii', pos + 4, pos + 8);
    if (type === 'IDAT') chunks.push(png.subarray(pos + 8, pos + 8 + length));
    pos += length + 12;
    if (type === 'IEND') break;
  }
  const stride = size * 4, raw = zlib.inflateSync(Buffer.concat(chunks));
  assert.equal(raw.length, size * (stride + 1));
  const result = Buffer.alloc(size * stride);
  for (let y = 0; y < size; y++) {
    const filter = raw[y * (stride + 1)];
    assert.ok(filter <= 4);
    for (let x = 0; x < stride; x++) {
      const pos = y * stride + x;
      const a = x >= 4 ? result[pos - 4] : 0;
      const b = y ? result[pos - stride] : 0;
      const c = y && x >= 4 ? result[pos - stride - 4] : 0;
      const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
      const paeth = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      result[pos] = (raw[y * (stride + 1) + x + 1] + [0, a, b, (a + b) >> 1, paeth][filter]) & 255;
    }
  }
  return result;
}

test('Windows icons retain macOS rounded artwork at every desktop icon size', () => {
  const ico = fs.readFileSync(path.join(dir, 'icon.ico'));
  const icns = fs.readFileSync(path.join(dir, 'icon.icns'));
  const source = new Map();
  for (let pos = 8; pos + 8 <= icns.length;) {
    const length = icns.readUInt32BE(pos + 4);
    assert.ok(length >= 8 && pos + length <= icns.length);
    const png = icns.subarray(pos + 8, pos + length);
    if (png.subarray(0, 8).toString('hex') === '89504e470d0a1a0a')
      source.set(png.readUInt32BE(16), png);
    pos += length;
  }
  assert.equal(ico.readUInt16LE(0), 0);
  assert.equal(ico.readUInt16LE(2), 1);
  assert.equal(ico.readUInt16LE(4), sizes.length);
  let next = 6 + 16 * sizes.length;
  sizes.forEach((size, i) => {
    const entry = 6 + 16 * i;
    assert.equal(ico[entry] || 256, size);
    assert.equal(ico[entry + 1] || 256, size);
    assert.equal(ico.readUInt16LE(entry + 4), 1);
    assert.equal(ico.readUInt16LE(entry + 6), 32);
    const length = ico.readUInt32LE(entry + 8);
    const offset = ico.readUInt32LE(entry + 12);
    assert.equal(offset, next);
    next = offset + length;
    assert.ok(length > 0 && next <= ico.length);
    const png = ico.subarray(offset, next);
    if ([32, 64, 128, 256].includes(size)) assert.deepEqual(png, source.get(size), 'preserve original macOS artwork exactly');
    const rgba = pixels(png, size);
    const alpha = (x, y) => rgba[4 * (y * size + x) + 3];
    assert.deepEqual([alpha(0, 0), alpha(size - 1, 0), alpha(0, size - 1), alpha(size - 1, size - 1)], [0, 0, 0, 0]);
    assert.equal(alpha(size >> 1, size >> 1), 255);
    let transparent = 0;
    for (let p = 3; p < rgba.length; p += 4) if (rgba[p] === 0) transparent++;
    assert.ok(transparent > size * size * 0.1 && transparent < size * size * 0.7);
  });
  assert.equal(next, ico.length);
});
