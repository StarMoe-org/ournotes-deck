#!/usr/bin/env node
// Freeze the worker merge byte-for-byte. No network, engine initialization, or search is involved.
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync, existsSync } from 'node:fs';
import { resolve, join } from 'node:path';

const options = Object.fromEntries(process.argv.slice(2).reduce((out, value, i, all) => {
  if (value.startsWith('--')) out.push([value.slice(2), all[i + 1]]);
  return out;
}, []));
for (const key of ['base', 'master', 'charts', 'out']) {
  if (!options[key]) throw new Error('Usage: node freeze-real.mjs --base FILE --master FILE --charts FILE --out EMPTY_DIRECTORY [--expected-sha256 HEX]');
}
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const sources = Object.fromEntries(['base', 'master', 'charts'].map(key => {
  const path = resolve(options[key]);
  const bytes = readFileSync(path);
  return [key, { path, bytes: bytes.length, sha256: sha(bytes), value: JSON.parse(bytes.toString('utf8')) }];
}));
const base = sources.base.value, overlay = sources.master.value, chartOverlay = sources.charts.value;
const merged = {
  ...base,
  provenance: {
    ...base.provenance,
    replay: {
      ...base.provenance.replay,
      musicLengthsMs: { ...base.provenance.replay.musicLengthsMs, ...chartOverlay.musicLengthsMs },
    },
  },
  master: { ...base.master, ...overlay.master },
  charts: [...base.charts, ...chartOverlay.charts],
};
const bytes = Buffer.from(JSON.stringify(merged), 'utf8');
const hash = sha(bytes);
if (options['expected-sha256'] && hash !== options['expected-sha256']) throw new Error(`Frozen dataset hash mismatch: ${hash}`);
const rows = name => {
  const table = merged.master[name];
  return table.rows.map(row => Object.fromEntries(table.columns.map((column, i) => [column.replace(/^_/, ''), row[i]])));
};
const members = rows('MasterMemberCard');
const snaps = rows('MasterSupportCard');
const roster = {
  format: 'ournotes-search-harness.rosters/1',
  small19x6: {
    memberIds: members.filter(row => row.characterID >= 1 && row.characterID <= 6 && [3, 4].includes(row.rarity)).map(row => row.id),
    snapIds: snaps.filter(row => [3, 4].includes(row.rarity)).slice(0, 6).map(row => row.id),
  },
  full89x92: { memberIds: members.map(row => row.id), snapIds: snaps.map(row => row.id) },
};
const out = resolve(options.out);
mkdirSync(out, { recursive: true });
for (const name of ['deck-data.json', 'manifest.json', 'rosters.json']) {
  if (existsSync(join(out, name))) throw new Error(`Refusing to replace frozen input: ${join(out, name)}`);
}
writeFileSync(join(out, 'deck-data.json'), bytes);
writeFileSync(join(out, 'rosters.json'), JSON.stringify(roster, null, 2) + '\n');
const manifest = {
  format: 'ournotes-search-harness.frozen-data/1',
  dataset: { file: 'deck-data.json', bytes: bytes.length, sha256: hash },
  sources: Object.fromEntries(Object.entries(sources).map(([key, { value, ...identity }]) => [key, identity])),
  counts: { charts: merged.charts.length, members: members.length, snaps: snaps.length, smallMembers: roster.small19x6.memberIds.length, smallSnaps: roster.small19x6.snapIds.length },
  merge: 'worker-order base, merged provenance.replay.musicLengthsMs, merged master, appended charts; JSON.stringify UTF-8',
};
writeFileSync(join(out, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n');
console.log(JSON.stringify({ directory: out, ...manifest }));
