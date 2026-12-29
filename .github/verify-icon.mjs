// Verify the actual Windows PE resources against the checked-in ICO, not just
// the resource compiler's success status. This runs before release packaging.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const [exePath, icoPath] = process.argv.slice(2);
const exe = readFileSync(exePath);
const ico = readFileSync(icoPath);
const pe = exe.readUInt32LE(0x3c);
assert.equal(exe.readUInt32LE(pe), 0x4550);
const coff = pe + 4;
const optional = coff + 20;
const magic = exe.readUInt16LE(optional);
assert.ok(magic === 0x10b || magic === 0x20b);
const dirs = optional + (magic === 0x20b ? 112 : 96);
const resourceRva = exe.readUInt32LE(dirs + 16);
const resourceSize = exe.readUInt32LE(dirs + 20);
assert.ok(resourceRva && resourceSize);
const sectionTable = optional + exe.readUInt16LE(coff + 16);
const sections = Array.from({ length: exe.readUInt16LE(coff + 2) }, (_, i) => {
    const o = sectionTable + 40 * i;
    return {
        rva: exe.readUInt32LE(o + 12),
        size: exe.readUInt32LE(o + 16),
        offset: exe.readUInt32LE(o + 20),
    };
});
function fileOffset(rva, size) {
    const s = sections.find(s => rva >= s.rva && rva - s.rva + size <= s.size);
    assert.ok(s, 'Resource RVA is outside PE file-backed sections');
    const o = s.offset + rva - s.rva;
    assert.ok(o + size <= exe.length);
    return o;
}
const root = fileOffset(resourceRva, resourceSize);
function entry(dir, id, child) {
    assert.ok(dir + 16 <= resourceSize);
    const pos = root + dir;
    const named = exe.readUInt16LE(pos + 12);
    const ids = exe.readUInt16LE(pos + 14);
    assert.ok(dir + 16 + 8 * (named + ids) <= resourceSize);
    for (let i = named; i < named + ids; ++i) {
        const p = pos + 16 + 8 * i;
        if (exe.readUInt32LE(p) !== id) continue;
        const target = exe.readUInt32LE(p + 4);
        assert.equal(Boolean(target >>> 31), child);
        return target & 0x7fffffff;
    }
    throw new Error('Missing Win32 resource ID ' + id);
}
function get(type, id) {
    const names = entry(0, type, true);
    const langs = entry(names, id, true);
    const data = entry(langs, 0, false);
    assert.ok(data + 16 <= resourceSize);
    const rva = exe.readUInt32LE(root + data);
    const len = exe.readUInt32LE(root + data + 4);
    const offset = fileOffset(rva, len);
    return exe.subarray(offset, offset + len);
}
const group = get(14, 1);
assert.deepEqual(group.subarray(0, 6), ico.subarray(0, 6));
const count = ico.readUInt16LE(4);
assert.equal(count, 7);
assert.equal(group.length, 6 + 14 * count);
for (let i = 0; i < count; ++i) {
    const e = 6 + 16 * i;
    const g = 6 + 14 * i;
    assert.deepEqual(group.subarray(g, g + 12), ico.subarray(e, e + 12));
    const size = ico.readUInt32LE(e + 8);
    const offset = ico.readUInt32LE(e + 12);
    assert.deepEqual(get(3, group.readUInt16LE(g + 12)), ico.subarray(offset, offset + size));
}
console.log('Verified embedded Windows icon: 1 group, 7 images, exact ICO bytes');
