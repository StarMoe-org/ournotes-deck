#!/usr/bin/env bun
// One-time export through the page's own account and goal builders; all data is local and frozen.
import { readFileSync, writeFileSync, mkdirSync, existsSync } from 'node:fs';
import { resolve, join, relative } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
const options = Object.fromEntries(process.argv.slice(2).reduce((out, value, i, all) => {
  if (value.startsWith('--')) out.push([value.slice(2), all[i + 1]]);
  return out;
}, []));
for (const key of ['frozen', 'frontend', 'out']) if (!options[key]) throw new Error('bun export-page-cases.mjs --frozen DIRECTORY --frontend FRONTEND_ROOT --out EMPTY_DIRECTORY [--time-limit-ms 1000]');
const root = resolve(options.frozen), frontend = resolve(options.frontend), out = resolve(options.out);
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const bytes = readFileSync(join(root, 'deck-data.json'));
const manifest = JSON.parse(readFileSync(join(root, 'manifest.json'), 'utf8'));
if (sha(bytes) !== manifest.dataset.sha256) throw new Error('frozen dataset hash mismatch');
const datasetId = sha(bytes), data = JSON.parse(bytes.toString('utf8'));
const importFile = name => import(pathToFileURL(join(frontend, name)).href);
const { defaultDeckGoalInput, recommendationRequest } = await importFile('src/lib/deck/goals.ts');
const { buildTheoreticalMaxBox } = await importFile('src/lib/deck/theoretical-box.ts');
const { boxAccountJson } = await importFile('src/lib/deck/account-envelope.ts');
const { gameSaveServer } = await importFile('src/config/account.ts');
const rows = name => {
  const table = data.master[name];
  return table.rows.map(row => Object.fromEntries(table.columns.map((key, i) => [key.replace(/^_/, ''), row[i]])));
};
const historicalArenaGoal = {
  "kind": "arenaLive", "musicId": 100119, "arenaLeagueRegulationId": 1,
  "difficulty": "expert", "rank": 1, "accuracy": { "greatFraction": 0, "justFraction": 1 }
};
// A historical protocol selector, independent of the frontend's current Auto season/schedule.
const arenaRegulations = data.master.MasterArenaLeagueRegulation
  ? rows('MasterArenaLeagueRegulation').filter(row => row.id === historicalArenaGoal.arenaLeagueRegulationId) : [];
if (arenaRegulations.length > 1) throw new Error('duplicate historical Arena regulation 1');
const arenaRegulation = arenaRegulations[0] ?? null;
if (arenaRegulation && Object.entries({ leagueId: 1, liveMusicType: 99, gekisouMission1: 2, gekisouMission2: 2, gekisouMission3: 2 })
  .some(([key, value]) => arenaRegulation[key] !== value)) throw new Error('historical Arena regulation 1 differs from the frozen league 1 / All / LUCK domain');
const levels = name => {
  const result = {};
  for (const row of rows(name).sort((a, b) => a.level - b.level)) (result[String(row.group)] ??= []).push([row.level, row.exp]);
  return result;
};
const bandItems = {};
for (const row of rows('MasterBandItemLevel')) (bandItems[String(row.bandItemId)] ??= []).push(row.level);
const memberRows = rows('MasterMemberCard'), snapRows = rows('MasterSupportCard');
const tables = {
  server: 'tw', characters: rows('MasterCharacter').filter(row => row.isNonPlayable === false).map(row => String(row.id)),
  characterRanks: rows('MasterCharacterRank').sort((a,b) => a.rank - b.rank).map(row => [row.rank, row.exp]),
  members: Object.fromEntries(memberRows.map(row => [String(row.id), row.memberCardLevelGroup])),
  snaps: Object.fromEntries(snapRows.map(row => [String(row.id), row.supportCardLevelGroup])),
  memberLevels: levels('MasterMemberCardLevel'), snapLevels: levels('MasterSupportCardLevel'), bandItems, memoryMusicGroups: [], memoryMusics: {},
};
const rosters = JSON.parse(readFileSync(join(root, 'rosters.json'), 'utf8'));
const timeLimitMs = options['time-limit-ms'] === 'null' ? null : Number(options['time-limit-ms'] ?? 1000);
if (timeLimitMs !== null && (!Number.isSafeInteger(timeLimitMs) || timeLimitMs < 0)) throw new Error('invalid time limit');
mkdirSync(out, { recursive: true });
const save = (name, text) => {
  const path = join(out, name);
  if (existsSync(path)) throw new Error(`refusing to overwrite ${path}`);
  writeFileSync(path, text);
};
const cases = [];
for (const name of ['small19x6', 'full89x92']) {
  const roster = rosters[name];
  const box = buildTheoreticalMaxBox(null, 'tw', {
    members: memberRows.filter(row => roster.memberIds.includes(row.id)).map(row => ({ id: row.id, rarity: row.rarity, characterId: row.characterID })),
    snaps: snapRows.filter(row => roster.snapIds.includes(row.id)).map(row => ({ id: row.id, rarity: row.rarity, characterIds: row.characterIDs })),
  }, tables);
  const account = boxAccountJson({ datasetId, server: gameSaveServer('tw') }, box, tables, { fallbackBandItems: true });
  save(`${name}.account.json`, account);
  for (const goal of ['power', 'free', 'battle', 'mission', 'battle-m333', ...(arenaRegulation ? ['arena'] : [])]) {
    // Reuse the page builder's envelope; only the explicit historical Arena selector bypasses Auto.
    const built = recommendationRequest({ ...defaultDeckGoalInput(), goal: goal === 'battle-m333' || goal === 'arena' ? 'battle' : goal, musicId: 100119,
      eventParameter: false, ...(goal === 'battle-m333' ? { songRules: { musicType: 0, missions: [3,3,3] } } : {}),
      timeLimit: timeLimitMs === null ? null : timeLimitMs / 1000 }, {
        event: null, now: 0, constraints: { includeMembers: [], includeSnaps: [], excludeMembers: [], excludeSnaps: [] },
      });
    const request = goal === 'arena' ? JSON.stringify({ ...JSON.parse(built), goal: historicalArenaGoal }) : built;
    const id = `${name}-${goal}`, requestFile = `${id}.request.json`;
    save(requestFile, request);
    const descriptor = { format: 'ournotes-search-harness.page-case/1', id, data: relative(out, join(root, 'deck-data.json')).replaceAll('\\', '/'),
      account: `${name}.account.json`, request: requestFile, rosterFamily: name,
      ...(goal === 'arena' ? { arenaSource: { kind: 'historicalRegulation', table: 'MasterArenaLeagueRegulation', row: arenaRegulation } } : {}),
      notes: 'Real frozen master/charts; page theoretical-max owned cards; no latest-game equivalence assertion.' };
    save(`${id}.case.json`, JSON.stringify(descriptor, null, 2) + '\n');
    cases.push(`${id}.case.json`);
  }
}
const builders = ['src/lib/deck/goals.ts','src/lib/deck/theoretical-box.ts','src/lib/deck/account-envelope.ts','src/lib/deck/arena.ts','src/lib/box/game-save.ts','src/lib/box/model.ts','src/config/account.ts'];
save('suite.json', JSON.stringify({ format: 'ournotes-search-harness.page-suite/1', datasetId, cases,
  generation: { frontend, builderHashes: Object.fromEntries(builders.map(name => [name, sha(readFileSync(join(frontend, name)))])) } }, null, 2) + '\n');
console.log(JSON.stringify({ suite: join(out, 'suite.json'), cases: cases.length, datasetId, timeLimitMs }));
