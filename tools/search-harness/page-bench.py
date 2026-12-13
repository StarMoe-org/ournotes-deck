#!/usr/bin/env python3
"""Serial page-protocol benchmarks. Run with Python -I; real inputs/reports belong in ignored work/."""
import argparse
from fractions import Fraction
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import time

FORMAT = 'ournotes-search-harness.page-run/1'
HERE = Path(__file__).resolve().parent


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def hash_json(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def read(path):
    return json.loads(Path(path).read_text(encoding='utf-8'))


def dump(path, value):
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def source_identity(root):
    root = Path(root).resolve()
    manifest = {}
    for base in ('crates', 'src', 'tests', 'tools/search-harness', 'wasm/recommend'):
        folder = root / base
        if not folder.exists():
            continue
        for current, dirs, files in os.walk(folder):
            dirs[:] = sorted(d for d in dirs if d not in ('target', '__pycache__', '.git', 'node_modules') and not d.startswith('target-'))
            for filename in sorted(files):
                path = Path(current) / filename
                if path.suffix in ('.rs', '.toml', '.lock', '.py', '.mjs', '.cjs'):
                    manifest[path.relative_to(root).as_posix()] = sha(path)
    for name in ('Cargo.toml', 'Cargo.lock', 'rustfmt.toml'):
        if (root / name).exists():
            manifest[name] = sha(root / name)
    head = subprocess.run(['git', '-C', str(root), 'rev-parse', 'HEAD'], capture_output=True, text=True, encoding='utf-8', check=True)
    dirty = subprocess.run(['git', '-C', str(root), 'status', '--porcelain', '--untracked-files=no'], capture_output=True, text=True, encoding='utf-8', check=True)
    core = {key: value for key, value in manifest.items() if key.startswith(('crates/', 'src/', 'wasm/recommend/')) or key in ('Cargo.toml', 'Cargo.lock')}
    return {'sourceRoot': str(root), 'sourceHead': head.stdout.strip(), 'trackedChanges': dirty.stdout.splitlines(),
            'sourceManifest': manifest, 'sourceSha256': hash_json(manifest), 'coreSourceSha256': hash_json(core)}


def input_identities(hashes, seed_hash):
    # No weakening of the existing run.py identity contract: seeded inputs stay distinct.
    return {'domainIdentity': hash_json(hashes), 'inputIdentity': hash_json({**hashes, 'seed': seed_hash})}


def check_comparison(a, b, allow_seed_treatment=False):
    if a['inputIdentity'] != b['inputIdentity']:
        if not allow_seed_treatment:
            raise ValueError('input identities differ; use explicit --allow-seed-treatment for a controlled seed experiment')
        if a['domainIdentity'] != b['domainIdentity']:
            raise ValueError('domain identities differ; changing pools, request, or dataset is not a seed treatment')


def exact_fraction(summary):
    value = summary.get('exact')
    if value and value.get('numerator') is not None:
        return Fraction(int(value['numerator']), int(value['denominator']))
    # Only a declared Power objective has an exact integer value without a score fraction.
    if summary.get('goalKind') == 'power' and summary.get('power') is not None:
        return Fraction(int(summary['power']))
    return None


def quality_times(events, target, overhead_ms=0):
    target = Fraction(int(target['numerator']), int(target['denominator'])) if target else None
    quality = proof = None
    for event in events:
        if event.get('type') not in ('progress', 'done'):
            continue
        summary = event.get('summary') or {}
        at = event.get('atMs', event.get('elapsedMs'))
        if summary.get('status') not in (None, 'ok') or at is None:
            continue
        at += overhead_ms
        value = exact_fraction(summary)
        if target is not None and quality is None and value is not None and value >= target:
            quality = at
        if proof is None and summary.get('proven') is True:
            proof = at
    return {'timeToEqualQualityMs': quality, 'timeToProofMs': proof,
            'qualityObservationUpperBound': True,
            'qualityTimingNote': 'First observed progress/final event; events are interval-censored, not exact incumbent insertion times.'}


def quality_events(sample):
    goal_kind = (sample.get('summary') or {}).get('goalKind')
    return [{**event, 'summary': {**(event.get('summary') or {}),
                                'goalKind': (event.get('summary') or {}).get('goalKind') or goal_kind}}
            for event in sample.get('events', [])]


def quality_target(samples):
    values = []
    for sample in samples:
        summaries = [sample.get('summary') or {}]
        summaries += [event['summary'] for event in quality_events(sample) if event.get('type') in ('progress', 'done')]
        for summary in summaries:
            if summary.get('status') not in (None, 'ok'):
                continue
            value = exact_fraction(summary)
            if value is not None:
                values.append(value)
    target = max(values, default=None)
    return {'numerator': str(target.numerator), 'denominator': str(target.denominator)} if target is not None else None


def timing_of_sample(sample, target):
    proposal_ms = (sample.get('proposalOverhead') or {}).get('totalProposalMs', 0)
    overhead_ms = sample.get('initializationAndTransportMs')
    if overhead_ms is None:
        process_ms = sample.get('processWallMs', max(0, sample['wallMs'] - proposal_ms))
        elapsed_ms = sample.get('searchMs')
        if elapsed_ms is None:
            elapsed_ms = next((event.get('elapsedMs') for event in sample.get('events', [])
                               if event.get('type') == 'done' and event.get('elapsedMs') is not None), None)
        if elapsed_ms is None:
            # Setup alone is only part of the process overhead; do not label it end-to-end timing.
            return {**quality_times([], target), 'observationOverheadMs': None,
                    'qualityTimingNote': 'End-to-end observation timing unavailable: no process/search overhead was recorded.'}
        overhead_ms = max(0, process_ms - elapsed_ms)
    extra = overhead_ms + proposal_ms
    return {**quality_times(quality_events(sample), target, extra), 'observationOverheadMs': extra}


def build(args):
    root = Path(args.source_root).resolve()
    source_wrapper = HERE / 'src/bin/benchmark_page.rs'
    wrapper = root / 'tools/search-harness/src/bin/benchmark_page.rs'
    if wrapper != source_wrapper:
        if wrapper.exists() and sha(wrapper) != sha(source_wrapper):
            raise ValueError(f'refusing to overwrite different instrumentation: {wrapper}')
        if not wrapper.exists():
            shutil.copyfile(source_wrapper, wrapper)
    before = source_identity(root)
    target = Path(args.target_dir).resolve() if args.target_dir else root / 'tools/search-harness/target-page'
    command = ['cargo', 'build', '--release', '--locked', '--manifest-path', str(root / 'tools/search-harness/Cargo.toml'),
               '--bin', 'benchmark_page', '--target-dir', str(target)]
    subprocess.run(command, check=True)
    after = source_identity(root)
    if before['coreSourceSha256'] != after['coreSourceSha256'] or before['sourceHead'] != after['sourceHead']:
        raise ValueError('core source changed during build; wait for edits to finish and rebuild')
    binary = target / 'release' / ('benchmark_page.exe' if os.name == 'nt' else 'benchmark_page')
    manifest = {'format': 'ournotes-search-harness.page-engine/1', 'kind': 'native', 'label': args.label,
                'binary': str(binary), 'binarySha256': sha(binary), 'instrumentationSha256': sha(wrapper),
                'buildCommand': command, 'identity': before, 'host': platform.platform(),
                'rustc': subprocess.run(['rustc', '--version'], check=True, capture_output=True, text=True).stdout.strip()}
    dump(args.out, manifest)
    print(json.dumps({key: manifest[key] for key in ('label', 'binary', 'binarySha256', 'instrumentationSha256')}), flush=True)


def engine_identity(config):
    kind = config['kind']
    if kind == 'native':
        actual = sha(config['binary'])
        if config.get('binarySha256') and config['binarySha256'] != actual:
            raise ValueError('native binary hash changed since build')
        return {**config, 'binarySha256': actual}
    if kind != 'wasm':
        raise ValueError('engine kind must be native or wasm')
    return {**config, 'glueSha256': sha(config['glue']), 'binarySha256': sha(config['wasm']),
            'instrumentationSha256': sha(HERE / 'wasm-page-worker.mjs'),
            'sourceAttestation': config.get('sourceAttestation', 'existing-artifact; claimedSourceHead is a label, not a verified build')}


def team_identity(entry, goal_kind):
    # Engines wrap a Power value and label ranks/orders differently; the team and its exact value are the comparison.
    value = entry.get('value') or {}
    payoff = value.get('payoff') or {}
    score = payoff['score'] if payoff.get('score') is not None else value.get('score')
    if score is None and goal_kind == 'power':
        score = entry.get('power')
    exact = payoff['exact'] if payoff.get('exact') is not None else value.get('exact')
    interval = payoff['interval'] if payoff.get('interval') is not None else value.get('interval')
    others = entry.get('others')
    if others is not None:
        others = sorted(others, key=lambda pair: (pair['member'], pair.get('snap') is not None, pair.get('snap') or 0))
    return {'leader': entry.get('leader'), 'others': others, 'power': entry.get('power'), 'song': entry.get('song'),
            'score': score, 'exact': exact, 'interval': interval}


def summary_of_answer(answer, goal_kind=None):
    result = answer.get('result') or {}
    teams = result.get('teams') or []
    team = (teams or [{}])[0]
    goal_kind = (result.get('goal') or {}).get('kind', goal_kind)
    ordered = [team_identity(entry, goal_kind) for entry in teams]
    top = ordered[0] if ordered else {}
    return {'status': answer.get('status'), 'score': top.get('score'),
            'exact': top.get('exact'), 'interval': top.get('interval'), 'power': team.get('power'), 'goalKind': goal_kind,
            'proven': result.get('optimality', {}).get('proven') is True,
            'exitReason': result.get('exitReason'), 'engineElapsedMs': result.get('elapsedMs'), 'teams': len(teams),
            'teamResults': ordered}


def telemetry_of_answer(answer):
    """Expose reported phases and work counters without inferring uninstrumented sub-phases."""
    telemetry = ((answer or {}).get('result') or {}).get('telemetry') or {}
    environment = telemetry.get('environment') or {}
    bounds = environment.get('bounds') or {}
    phases = telemetry.get('phases') or []
    phase_ms = {}
    for phase in phases:
        if phase.get('name') is not None and phase.get('wallMs') is not None:
            name = phase['name']
            phase_ms[name] = phase_ms.get(name, 0) + phase['wallMs']
    return {'format': telemetry.get('format'), 'environment': environment, 'phases': phases, 'phaseMs': phase_ms,
            'bounds': bounds, 'boundsFallback': bounds.get('fallback'), 'timings': telemetry.get('time') or {},
            'counters': {key: value for key, value in telemetry.items()
                         if key not in ('format', 'environment', 'phases', 'time')}}


def same_quality_and_proof(a, b):
    exact = exact_fraction(a)
    return (a.get('status') == b.get('status') == 'ok' and exact is not None and exact == exact_fraction(b)
            and bool(a.get('teamResults')) and a.get('teamResults') == b.get('teamResults')
            and bool(a.get('proven')) == bool(b.get('proven')))


def run(args):
    if args.repeat < 1:
        raise ValueError('--repeat must be positive')
    engines = [engine_identity(read(path)) for path in args.engine]
    if len({e['label'] for e in engines}) != len(engines):
        raise ValueError('engine labels must be unique')
    cases = [Path(args.case).resolve()] if args.case else [Path(args.suite).resolve().parent / name for name in read(args.suite)['cases']]
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    samples = []
    for case_path in cases:
        case = read(case_path)
        if args.case_filter and args.case_filter not in case['id']:
            continue
        if case['format'] != 'ournotes-search-harness.page-case/1':
            raise ValueError('expected page-case/1; do not pass OwnedSnapshot/internal request')
        paths = {key: (case_path.parent / case[key]).resolve() for key in ('data', 'account', 'request')}
        hashes = {key: sha(path) for key, path in paths.items()}
        goal_kind = (read(paths['request']).get('goal') or {}).get('kind')
        if read(paths['account'])['datasetId'] != hashes['data']:
            raise ValueError('account datasetId differs from frozen data')
        for repeat in range(args.repeat):
            # Rotate order, but never start engines or samples concurrently.
            order = engines[repeat % len(engines):] + engines[:repeat % len(engines)]
            for engine in order:
                label = engine['label']
                if any(c not in 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_.' for c in label):
                    raise ValueError('unsafe label')
                prefix = out / f'{case["id"]}.{label}.{repeat}'
                answer_path = Path(str(prefix) + '.answer.json')
                if answer_path.exists():
                    raise ValueError(f'refusing to overwrite report {answer_path}')
                seed_path = args.seed or engine.get('seed')
                seed_hash = sha(seed_path) if seed_path else None
                overhead = read(engine['proposalReport']) if engine.get('proposalReport') else {}
                proposal_ms = overhead.get('totalProposalMs', 0)
                common = [str(paths[key]) for key in ('data', 'account', 'request')] + [str(answer_path), str(seed_path or '-'), str(args.progress_interval_ms)]
                command = ([engine['binary']] + common) if engine['kind'] == 'native' else [args.node, str(HERE / 'wasm-page-worker.mjs'), engine['glue'], engine['wasm']] + common
                print(json.dumps({'running': case['id'], 'engine': label, 'repeat': repeat}), flush=True)
                start = time.perf_counter()
                try:
                    process = subprocess.run(command, capture_output=True, text=True, encoding='utf-8', timeout=args.timeout_seconds)
                    wall_ms = (time.perf_counter() - start) * 1000
                    Path(str(prefix) + '.stdout.jsonl').write_text(process.stdout, encoding='utf-8')
                    Path(str(prefix) + '.stderr.txt').write_text(process.stderr, encoding='utf-8')
                    events = [json.loads(line) for line in process.stdout.splitlines() if line.strip().startswith('{')]
                    for event in events:
                        if isinstance(event.get('summary'), dict):
                            event['summary']['goalKind'] = goal_kind
                    answer = read(answer_path) if answer_path.exists() else None
                    ready = next((e for e in events if e.get('type') == 'ready'), {})
                    done = next((e for e in events if e.get('type') == 'done'), {})
                    if ready and ready.get('datasetId') != hashes['data']:
                        raise ValueError('engine initialized a different dataset')
                    sample = {'case': case['id'], 'engine': label, 'repeat': repeat,
                              **input_identities(hashes, seed_hash), 'inputHashes': {**hashes, 'case': sha(case_path), 'seed': seed_hash},
                              'seedTreatment': seed_path is not None, 'proposalOverhead': overhead,
                              'wallMs': wall_ms + proposal_ms, 'processWallMs': wall_ms, 'setupMs': ready.get('setupMs'),
                              'searchMs': done.get('elapsedMs'), 'returnCode': process.returncode, 'answer': str(answer_path),
                              'summary': summary_of_answer(answer, goal_kind) if answer else None,
                              'telemetry': telemetry_of_answer(answer), 'events': events,
                              'error': process.stderr[-4000:] if process.returncode else None}
                    sample['initializationAndTransportMs'] = max(0, wall_ms - done.get('elapsedMs', 0)) if done else None
                except subprocess.TimeoutExpired as exc:
                    sample = {'case': case['id'], 'engine': label, 'repeat': repeat, **input_identities(hashes, seed_hash),
                              'inputHashes': {**hashes, 'case': sha(case_path), 'seed': seed_hash}, 'seedTreatment': seed_path is not None,
                              'proposalOverhead': overhead, 'telemetry': telemetry_of_answer(None),
                              'summary': None, 'events': [], 'error': f'external process timeout ({exc.timeout}s)',
                              'wallMs': args.timeout_seconds * 1000 + proposal_ms,
                              'processWallMs': args.timeout_seconds * 1000, 'answer': str(answer_path),
                              'returnCode': None}
                samples.append(sample)
                print(json.dumps({'case': case['id'], 'engine': label, 'wallMs': sample['wallMs'], 'summary': sample['summary'], 'error': sample.get('error')}), flush=True)
    for sample in samples:
        peers = [s for s in samples if s['domainIdentity'] == sample['domainIdentity']]
        target_doc = quality_target(peers)
        sample['qualityTarget'] = target_doc
        sample['qualityTargetOrigin'] = 'best exact top1 observed across these runs; not an oracle unless independently proven'
        sample.update(timing_of_sample(sample, target_doc))
        prefix = out / f'{sample["case"]}.{sample["engine"]}.{sample["repeat"]}'
        dump(str(prefix) + '.sample.json', sample)
    groups = []
    for case_name in dict.fromkeys(s['case'] for s in samples):
        for engine in engines:
            values = [s for s in samples if s['case'] == case_name and s['engine'] == engine['label']]
            if not values:
                continue
            walls = [s['wallMs'] for s in values]
            groups.append({'case': case_name, 'engine': engine['label'], 'repeats': len(values), 'medianWallMs': statistics.median(walls),
                           'p95WallMs': sorted(walls)[max(0, __import__('math').ceil(.95 * len(walls))-1)],
                           'proven': sum(bool((s['summary'] or {}).get('proven')) for s in values),
                           'timeToEqualQualityMs': [s['timeToEqualQualityMs'] for s in values], 'timeToProofMs': [s['timeToProofMs'] for s in values]})
    report = {'format': FORMAT, 'host': platform.platform(), 'sequential': True, 'engines': engines, 'groups': groups, 'samples': samples,
              'limits': 'No claim of native game 1.3.1 equivalence. Existing WASM source claims are unverified unless build provenance is supplied. Proof status comes from each engine.'}
    dump(out / 'report.json', report)
    print(json.dumps({'report': str(out / 'report.json'), 'groups': groups}), flush=True)


def compare(args):
    a, b = read(args.baseline), read(args.candidate)
    check_comparison(a, b, args.allow_seed_treatment)
    for path, sample in ((args.baseline, a), (args.candidate, b)):
        if sample.get('answer') and sample.get('returnCode') in (None, 0) and not sample.get('error'):
            answer_path = Path(sample['answer'])
            if not answer_path.is_absolute():
                answer_path = Path(path).resolve().parent / answer_path
            answer = read(answer_path)
            sample['summary'] = summary_of_answer(answer, (sample.get('summary') or {}).get('goalKind'))
            sample['telemetry'] = telemetry_of_answer(answer)
    sa, sb = a.get('summary') or {}, b.get('summary') or {}
    target = quality_target((a, b))
    ta, tb = timing_of_sample(a, target), timing_of_sample(b, target)
    equal = same_quality_and_proof(sa, sb)
    def speedup(key):
        before, after = ta[key], tb[key]
        return before / after if before is not None and after is not None and after > 0 else None
    proof_comparable = (equal and sa.get('proven') is True and sb.get('proven') is True
                        and ta['timeToEqualQualityMs'] is not None and tb['timeToEqualQualityMs'] is not None)
    result = {'inputIdentityEqual': a['inputIdentity'] == b['inputIdentity'], 'domainIdentityEqual': a['domainIdentity'] == b['domainIdentity'],
              'explicitSeedTreatment': args.allow_seed_treatment, 'scoreEqual': exact_fraction(sa) == exact_fraction(sb) and exact_fraction(sa) is not None,
              'baseline': sa, 'candidate': sb,
              'wallSpeedup': a['wallMs'] / b['wallMs'] if b['wallMs'] else None,
              'top1QualityAndProofEqual': sa.get('status') == sb.get('status') == 'ok' and exact_fraction(sa) == exact_fraction(sb) and bool(sa.get('proven')) == bool(sb.get('proven')) and exact_fraction(sa) is not None,
              'sameQualityAndProof': equal,
              'top1IntervalEqual': None if sa.get('interval') is None and sb.get('interval') is None
              else sa.get('interval') == sb.get('interval'),
              'qualityTarget': target,
              'qualityTargetOrigin': 'best exact top1 observed in this pair, including progress; not an oracle unless independently proven',
              'baselineTiming': ta, 'candidateTiming': tb,
              'equalQualitySpeedup': speedup('timeToEqualQualityMs'),
              'proofSpeedup': speedup('timeToProofMs') if proof_comparable else None,
              'baselineTelemetry': a.get('telemetry'), 'candidateTelemetry': b.get('telemetry'),
              'timingSemantics': 'wallSpeedup is raw wall time. equalQualitySpeedup uses one exact top1 threshold and observation upper bounds, including process and proposal overhead. proofSpeedup additionally requires identical ordered TopK and proven final results. Equal intervals do not establish exact equality. top1IntervalEqual is null when neither side reports an interval.'}
    if args.out:
        dump(args.out, result)
    print(json.dumps(result))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    p = modes.add_parser('build', help='Build identical benchmark_page instrumentation against a specified core worktree')
    p.add_argument('--source-root', required=True)
    p.add_argument('--label', required=True)
    p.add_argument('--target-dir')
    p.add_argument('--out', required=True)
    p = modes.add_parser('run', help='Run frozen page cases serially; each --engine is a native build manifest or WASM config')
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument('--suite')
    group.add_argument('--case')
    p.add_argument('--engine', action='append', required=True)
    p.add_argument('--out', required=True)
    p.add_argument('--repeat', type=int, default=3)
    p.add_argument('--case-filter')
    p.add_argument('--progress-interval-ms', type=int, default=10)
    p.add_argument('--timeout-seconds', type=float, default=600)
    p.add_argument('--seed', help='Controlled treatment; included in input identity, never ignored by comparisons')
    p.add_argument('--node', default='node')
    p = modes.add_parser('compare', help='Compare two .sample.json files without weakening input identity')
    p.add_argument('--baseline', required=True)
    p.add_argument('--candidate', required=True)
    p.add_argument('--allow-seed-treatment', action='store_true')
    p.add_argument('--out')
    args = parser.parse_args()
    try:
        {'build': build, 'run': run, 'compare': compare}[args.mode](args)
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as exc:
        print(str(exc), file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
