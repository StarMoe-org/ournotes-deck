#!/usr/bin/env node
// Isolated WASM process: plain page protocol, no worker overlay adaptation or pool filtering.
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { performance } from 'node:perf_hooks';
import { createHash } from 'node:crypto';
const [gluePath, wasmPath, dataPath, accountPath, requestPath, outputPath, seedPath = '-', interval = '10'] = process.argv.slice(2);
if (!outputPath) throw new Error('wasm-page-worker.mjs GLUE WASM DATA ACCOUNT REQUEST OUTPUT [SEED|-] [INTERVAL_MS]');
const emit = value => process.stdout.write(JSON.stringify(value) + '\n');
const summary = answer => {
  const result = answer.result, team = result?.teams?.[0];
  return { status: answer.status, score: team?.value?.payoff?.score ?? team?.value?.score ?? team?.power ?? null,
    exact: team?.value?.payoff?.exact ?? team?.value?.exact ?? null, power: team?.power ?? null,
    proven: result?.optimality?.proven === true, exitReason: result?.exitReason ?? null,
    engineElapsedMs: result?.elapsedMs ?? null, teams: result?.teams?.length ?? 0 };
};
const setup = performance.now();
const module = await import(pathToFileURL(resolve(gluePath)).href);
if (typeof module.default === 'function') await module.default({ module_or_path: readFileSync(wasmPath) });
const bytes = readFileSync(dataPath);
const solver = new module.DeckSolver(new Uint8Array(bytes), { datasetId: createHash('sha256').update(bytes).digest('hex') });
const account = readFileSync(accountPath, 'utf8'), request = readFileSync(requestPath, 'utf8');
const seed = seedPath === '-' ? undefined : readFileSync(seedPath, 'utf8');
emit({ type: 'ready', setupMs: performance.now() - setup, datasetId: solver.datasetId,
  transport: 'account/1+recommendation-request/2', seeded: seed !== undefined });
const started = performance.now();
const raw = solver.recommend(account, request, text => {
  const atMs = performance.now() - started;
  try { emit({ type: 'progress', atMs, summary: summary(JSON.parse(text)) }); } catch { /* Never unwind through WASM. */ }
}, Number(interval), seed);
const elapsedMs = performance.now() - started;
writeFileSync(outputPath, raw);
emit({ type: 'done', elapsedMs, summary: summary(JSON.parse(raw)) });
solver.free?.();
