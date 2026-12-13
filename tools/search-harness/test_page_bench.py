"""Contracts that prevent false speedups from seeds, changed pools, or censored progress."""
import contextlib
import copy
import importlib.util
import io
import json
import subprocess
import tempfile
import unittest
from fractions import Fraction
from pathlib import Path
import re
from types import SimpleNamespace
from unittest import mock

_spec = importlib.util.spec_from_file_location('page_bench', Path(__file__).with_name('page-bench.py'))
bench = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bench)

class PageBenchTests(unittest.TestCase):
    def test_input_identity_stays_strict_when_seed_changes(self):
        a = bench.input_identities({'data':'a','account':'b','request':'c'}, None)
        b = bench.input_identities({'data':'a','account':'b','request':'c'}, 'seed')
        self.assertEqual(a['domainIdentity'], b['domainIdentity'])
        self.assertNotEqual(a['inputIdentity'], b['inputIdentity'])
        with self.assertRaisesRegex(ValueError, 'input identities'):
            bench.check_comparison(a, b, False)
        bench.check_comparison(a, b, True)
        b['domainIdentity'] = 'different-roster'
        with self.assertRaisesRegex(ValueError, 'domain identities'):
            bench.check_comparison(a, b, True)

    def test_quality_uses_exact_fraction_and_censored_progress(self):
        events = [{'type':'progress','atMs':10,'summary':{'score':5,'exact':{'numerator':'11','denominator':'2'},'proven':False}},
                  {'type':'done','elapsedMs':20,'summary':{'score':6,'exact':{'numerator':'6','denominator':'1'},'proven':False}}]
        found = bench.quality_times(events, {'numerator':'6','denominator':'1'}, 3)
        self.assertEqual(found['timeToEqualQualityMs'], 23)
        self.assertIsNone(found['timeToProofMs'])
        self.assertTrue(found['qualityObservationUpperBound'])

    def test_exact_quality_does_not_use_rounded_display_score(self):
        events = [{'type':'done','elapsedMs':20,'summary':{'score':6,'exact':{'numerator':'599','denominator':'100'},'proven':False}}]
        found = bench.quality_times(events, {'numerator':'6','denominator':'1'}, 0)
        self.assertIsNone(found['timeToEqualQualityMs'])

    def test_rounded_live_score_equal_to_power_is_not_exact_power(self):
        self.assertIsNone(bench.exact_fraction({'score': 123, 'power': 123}))
        self.assertIsNone(bench.exact_fraction({'goalKind': 'freeLive', 'score': 123, 'power': 123}))
        self.assertEqual(bench.exact_fraction({'goalKind': 'power', 'score': 123, 'power': 123}), Fraction(123))

    def test_full_quality_comparison_checks_later_teams_and_tie_order(self):
        teams = [
            {'rank': 1, 'leader': {'member': 1, 'snap': None}, 'others': [{'member': 2, 'snap': 3}],
             'power': 100, 'value': {'score': 100, 'exact': {'numerator': '100', 'denominator': '1'}}},
            {'rank': 2, 'leader': {'member': 4, 'snap': None}, 'others': [{'member': 5, 'snap': 6}],
             'power': 90, 'value': {'score': 90, 'exact': {'numerator': '90', 'denominator': '1'}}},
        ]
        answer = {'status': 'ok', 'result': {'goal': {'kind': 'freeLive'},
                  'optimality': {'proven': True}, 'teams': teams}}
        baseline = bench.summary_of_answer(answer)
        same = bench.summary_of_answer(copy.deepcopy(answer))
        self.assertTrue(bench.same_quality_and_proof(baseline, same))
        changed = copy.deepcopy(answer)
        changed['result']['teams'][1]['leader']['member'] = 99
        self.assertFalse(bench.same_quality_and_proof(baseline, bench.summary_of_answer(changed)))
        changed = copy.deepcopy(answer)
        changed['result']['teams'].reverse()
        self.assertFalse(bench.same_quality_and_proof(baseline, bench.summary_of_answer(changed)))
        changed = copy.deepcopy(answer)
        changed['result']['optimality']['proven'] = False
        self.assertFalse(bench.same_quality_and_proof(baseline, bench.summary_of_answer(changed)))
        self.assertFalse(bench.same_quality_and_proof({'score': 100, 'exact': baseline['exact'], 'proven': True}, same))

    def test_engine_specific_team_field_shapes_do_not_hide_identical_power_teams(self):
        def answer(teams):
            return {'status': 'ok', 'result': {'goal': {'kind': 'power'}, 'optimality': {'proven': True}, 'teams': teams}}
        rust = [{'rank': 1, 'leader': {'member': 1, 'snap': 2}, 'others': [{'member': 3, 'snap': None}], 'power': 100, 'value': None}]
        other = [{'rank': 1, 'leader': {'member': 1, 'snap': 2}, 'others': [{'member': 3, 'snap': None}], 'power': 100,
                  'value': {'score': 100, 'exact': None, 'interval': None, 'payoff': None}, 'bestOrder': [0, 1]}]
        self.assertTrue(bench.same_quality_and_proof(bench.summary_of_answer(answer(rust)), bench.summary_of_answer(answer(other))))
        other[0]['value']['score'] = 99
        self.assertFalse(bench.same_quality_and_proof(bench.summary_of_answer(answer(rust)), bench.summary_of_answer(answer(other))))

    @staticmethod
    def answer(score=10, proven=True, goal_kind='freeLive'):
        return {'status': 'ok', 'result': {
            'goal': {'kind': goal_kind}, 'optimality': {'proven': proven}, 'elapsedMs': 30,
            'teams': [{'leader': {'member': 1, 'snap': 2}, 'others': [{'member': 3, 'snap': None}],
                       'power': 100, 'value': {'score': score, 'exact': {'numerator': str(score), 'denominator': '1'}}}],
        }}

    @classmethod
    def sample(cls, score=10, quality_at=20, proof_at=30, overhead=5, proposal=3, wall=200):
        summary = bench.summary_of_answer(cls.answer(score))
        return {
            **bench.input_identities({'data': 'data', 'account': 'account', 'request': 'request'}, None),
            'summary': summary, 'wallMs': wall, 'initializationAndTransportMs': overhead,
            'proposalOverhead': {'totalProposalMs': proposal},
            'events': [
                {'type': 'progress', 'atMs': quality_at, 'summary': {**summary, 'proven': False}},
                {'type': 'done', 'elapsedMs': proof_at, 'summary': summary},
            ],
        }

    @staticmethod
    def comparison(baseline, candidate):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bench.dump(root / 'before.sample.json', baseline)
            bench.dump(root / 'after.sample.json', candidate)
            args = SimpleNamespace(baseline=root / 'before.sample.json', candidate=root / 'after.sample.json',
                                   allow_seed_treatment=False, out=root / 'comparison.json')
            with contextlib.redirect_stdout(io.StringIO()):
                bench.compare(args)
            return bench.read(args.out)

    def test_compare_recomputes_common_target_and_both_observation_times(self):
        baseline = self.sample()
        candidate = self.sample(quality_at=10, proof_at=15, overhead=7, proposal=1, wall=50)
        baseline.update(qualityTarget={'numerator': '9', 'denominator': '1'}, timeToEqualQualityMs=1)
        candidate.update(qualityTarget={'numerator': '999', 'denominator': '1'}, timeToEqualQualityMs=999)
        compared = self.comparison(baseline, candidate)
        self.assertEqual(compared.get('qualityTarget'), {'numerator': '10', 'denominator': '1'})
        self.assertEqual(compared['baselineTiming']['timeToEqualQualityMs'], 28)
        self.assertEqual(compared['candidateTiming']['timeToEqualQualityMs'], 18)
        self.assertEqual(compared['baselineTiming']['timeToProofMs'], 38)
        self.assertEqual(compared['candidateTiming']['timeToProofMs'], 23)
        self.assertAlmostEqual(compared['equalQualitySpeedup'], 28 / 18)
        self.assertAlmostEqual(compared['proofSpeedup'], 38 / 23)
        self.assertEqual(compared['wallSpeedup'], 4)
        self.assertTrue(compared['baselineTiming']['qualityObservationUpperBound'])
        self.assertTrue(compared['sameQualityAndProof'])

    def test_compare_does_not_call_different_final_quality_a_proof_speedup(self):
        compared = self.comparison(self.sample(score=9), self.sample(score=10))
        self.assertEqual(compared.get('qualityTarget'), {'numerator': '10', 'denominator': '1'})
        self.assertIsNone(compared['baselineTiming']['timeToEqualQualityMs'])
        self.assertIsNone(compared['equalQualitySpeedup'])
        self.assertIsNone(compared['proofSpeedup'])
        self.assertFalse(compared['scoreEqual'])
        self.assertFalse(compared['sameQualityAndProof'])
        self.assertEqual(compared['wallSpeedup'], 1)

    def test_compare_requires_full_ordered_topk_before_proof_speedup(self):
        baseline, candidate = self.sample(), self.sample(quality_at=10, proof_at=15)
        candidate['summary']['teamResults'].append(copy.deepcopy(candidate['summary']['teamResults'][0]))
        compared = self.comparison(baseline, candidate)
        self.assertTrue(compared['top1QualityAndProofEqual'])
        self.assertFalse(compared['sameQualityAndProof'])
        self.assertIsNone(compared.get('proofSpeedup', 'missing'))
        self.assertAlmostEqual(compared['equalQualitySpeedup'], 28 / 18)

    def test_compare_common_target_includes_exact_progress_observations(self):
        baseline, candidate = self.sample(score=9), self.sample(score=9)
        baseline['events'].insert(0, {'type': 'progress', 'atMs': 5,
                                     'summary': bench.summary_of_answer(self.answer(10, proven=False))})
        compared = self.comparison(baseline, candidate)
        self.assertEqual(compared.get('qualityTarget'), {'numerator': '10', 'denominator': '1'})
        self.assertEqual(compared['baselineTiming']['timeToEqualQualityMs'], 13)
        self.assertIsNone(compared['candidateTiming']['timeToEqualQualityMs'])
        self.assertIsNone(compared['proofSpeedup'])

    def test_compare_recovers_power_goal_for_old_events_and_wall_overhead(self):
        baseline, candidate = self.sample(), self.sample()
        for sample, wall in ((baseline, 100), (candidate, 80)):
            sample['summary'] = bench.summary_of_answer(self.answer(goal_kind='power'))
            sample['summary']['exact'] = None
            sample.pop('initializationAndTransportMs')
            sample['processWallMs'] = wall
            sample['searchMs'] = 30
            sample['proposalOverhead'] = {}
            for event in sample['events']:
                event['summary'] = {'status': 'ok', 'power': 100, 'proven': event['type'] == 'done'}
        compared = self.comparison(baseline, candidate)
        self.assertEqual(compared.get('qualityTarget'), {'numerator': '100', 'denominator': '1'})
        self.assertEqual(compared['baselineTiming']['timeToEqualQualityMs'], 90)
        self.assertEqual(compared['candidateTiming']['timeToEqualQualityMs'], 70)

    def test_compare_refreshes_relative_answer_summary_and_telemetry(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sample = self.sample(score=9)
            sample['answer'] = 'answer.json'
            answer = self.answer(10)
            answer['result']['telemetry'] = {'environment': {'bounds': {'fallback': 'unsupported skill'}}}
            bench.dump(root / 'answer.json', answer)
            bench.dump(root / 'sample.json', sample)
            args = SimpleNamespace(baseline=root / 'sample.json', candidate=root / 'sample.json',
                                   allow_seed_treatment=False, out=root / 'comparison.json')
            with contextlib.redirect_stdout(io.StringIO()):
                bench.compare(args)
            compared = bench.read(args.out)
            self.assertEqual(compared['baseline']['exact'], {'numerator': '10', 'denominator': '1'})
            self.assertEqual(compared['baselineTelemetry']['boundsFallback'], 'unsupported skill')
            self.assertIsNone(compared['baselineTiming']['timeToEqualQualityMs'])

    def test_arena_interval_is_visible_without_fabricating_exact_equality(self):
        interval = {'lower': {'numerator': '1624764203178687', 'denominator': '67108864'},
                    'upper': {'numerator': '3249530587539717', 'denominator': '134217728'}}
        for nested in (False, True):
            with self.subTest(payoff=nested):
                answer = self.answer(24210873, goal_kind='arenaLive')
                value = {'score': 24210873, 'exact': None, 'interval': copy.deepcopy(interval)}
                answer['result']['teams'][0]['value'] = {'payoff': value} if nested else value
                summary = bench.summary_of_answer(answer)
                self.assertEqual(summary.get('interval'), interval)
                self.assertEqual(summary['teamResults'][0]['interval'], interval)
                self.assertIsNone(bench.exact_fraction(summary))
                self.assertFalse(bench.same_quality_and_proof(summary, copy.deepcopy(summary)))
                sample = self.sample()
                sample['summary'] = summary
                sample['events'] = [{'type': 'done', 'elapsedMs': 30, 'summary': summary}]
                compared = self.comparison(sample, sample)
                self.assertTrue(compared['top1IntervalEqual'])
                self.assertFalse(compared['scoreEqual'])
                self.assertFalse(compared['sameQualityAndProof'])
                self.assertIsNone(compared['qualityTarget'])
                self.assertIsNone(compared['equalQualitySpeedup'])
                self.assertIsNone(compared['proofSpeedup'])

    def test_interval_comparison_is_not_applicable_when_both_sides_are_exact(self):
        exact = {'numerator': '10', 'denominator': '1'}
        compared = self.comparison(self.sample(), self.sample(score=9))
        self.assertIsNone(compared['top1IntervalEqual'])
        candidate = self.sample(score=9)
        candidate['summary']['interval'] = {'lower': exact, 'upper': exact}
        self.assertFalse(self.comparison(self.sample(), candidate)['top1IntervalEqual'])

    def test_invalid_or_untimed_events_do_not_create_quality_or_proof_times(self):
        exact = {'numerator': '10', 'denominator': '1'}
        for event in (
            {'type': 'progress', 'atMs': 2, 'summary': {'status': 'invalid', 'exact': exact, 'proven': True}},
            {'type': 'done', 'summary': {'status': 'ok', 'exact': exact, 'proven': True}},
        ):
            with self.subTest(event=event):
                timing = bench.quality_times([event], exact)
                self.assertIsNone(timing['timeToEqualQualityMs'])
                self.assertIsNone(timing['timeToProofMs'])

    def test_final_telemetry_preserves_phase_names_fallback_and_work_sections(self):
        extract = getattr(bench, 'telemetry_of_answer', None)
        self.assertTrue(callable(extract), 'final-answer telemetry extraction is missing')
        answer = self.answer()
        answer['result']['telemetry'] = {
            'format': 'ournotes-deck.telemetry/1',
            'environment': {'domain': {'members': 19, 'snaps': 6},
                            'bounds': {'compiled': False, 'fallback': 'unsupported skill', 'compileMs': 2}},
            'phases': [{'name': name, 'wallMs': ms} for name, ms in (
                ('prepare', 4), ('boundCompile', 2), ('setup', 3), ('requestPrep', 1),
                ('Pool', 5), ('SnapLive', 6), ('prepare', 2))],
            'time': {'simulationMs': 17}, 'nodes': 42, 'leaves': {'evaluated': 8},
            'caches': {'candidates': {'hits': 6}}, 'lotteryRefinement': {'declines': {'unsupported': 1}},
        }
        telemetry = extract(answer)
        self.assertEqual(telemetry['phaseMs'], {'prepare': 6, 'boundCompile': 2, 'setup': 3,
                                               'requestPrep': 1, 'Pool': 5, 'SnapLive': 6})
        self.assertEqual(telemetry['boundsFallback'], 'unsupported skill')
        self.assertFalse(telemetry['bounds']['compiled'])
        self.assertEqual(telemetry['environment']['domain'], {'members': 19, 'snaps': 6})
        self.assertEqual(telemetry['timings']['simulationMs'], 17)
        self.assertEqual(telemetry['counters']['nodes'], 42)
        self.assertEqual(telemetry['counters']['leaves']['evaluated'], 8)
        self.assertEqual(telemetry['counters']['caches']['candidates']['hits'], 6)
        self.assertEqual(telemetry['counters']['lotteryRefinement']['declines']['unsupported'], 1)
        self.assertEqual(extract({})['phaseMs'], {})
        self.assertIsNone(extract({})['boundsFallback'])

    def test_source_identity_covers_recommend_wasm_sources_manifest_and_lock(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            files = ('crates/core/src/lib.rs', 'Cargo.toml', 'Cargo.lock',
                     'wasm/recommend/src/lib.rs', 'wasm/recommend/src/memory.rs',
                     'wasm/recommend/Cargo.toml', 'wasm/recommend/Cargo.lock',
                     'wasm/recommend/target/debug/planted.rs')
            for name in files:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name, encoding='utf-8')
            def git(command, **kwargs):
                return subprocess.CompletedProcess(command, 0, stdout='head\n' if 'rev-parse' in command else '', stderr='')
            with mock.patch.object(bench.subprocess, 'run', side_effect=git):
                before = bench.source_identity(root)
                for name in files[3:7]:
                    self.assertIn(name, before['sourceManifest'])
                    self.assertEqual(before['sourceManifest'][name], bench.sha(root / name))
                self.assertNotIn(files[-1], before['sourceManifest'])
                (root / files[3]).write_text('updated WASM adapter', encoding='utf-8')
                after = bench.source_identity(root)
            self.assertNotEqual(before['sourceSha256'], after['sourceSha256'])
            self.assertNotEqual(before['coreSourceSha256'], after['coreSourceSha256'])

    def test_exporter_declares_the_historical_arena_wire_goal(self):
        source = Path(__file__).with_name('export-page-cases.mjs').read_text(encoding='utf-8')
        declaration = re.search(r'const historicalArenaGoal = (\{.*?\n\});', source, re.S)
        self.assertIsNotNone(declaration, 'exporter must declare its explicit historical Arena goal')
        self.assertEqual(json.loads(declaration.group(1)), {
            'kind': 'arenaLive', 'musicId': 100119, 'arenaLeagueRegulationId': 1,
            'difficulty': 'expert', 'rank': 1, 'accuracy': {'greatFraction': 0, 'justFraction': 1},
        })

    def test_run_persists_final_quality_times_for_native_and_wasm(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bench.dump(root / 'data.json', {'frozen': '桌面'})
            data_hash = bench.sha(root / 'data.json')
            bench.dump(root / 'account.json', {'datasetId': data_hash})
            bench.dump(root / 'request.json', {'goal': {'kind': 'freeLive'}})
            bench.dump(root / 'case.json', {'format': 'ournotes-search-harness.page-case/1', 'id': 'small-free',
                                           'data': 'data.json', 'account': 'account.json', 'request': 'request.json'})
            for name in ('native.exe', 'glue.mjs', 'solver.wasm'):
                (root / name).write_bytes(b'fixture')
            bench.dump(root / 'native.json', {'kind': 'native', 'label': 'native', 'binary': str(root / 'native.exe')})
            bench.dump(root / 'wasm.json', {'kind': 'wasm', 'label': 'wasm', 'glue': str(root / 'glue.mjs'),
                                           'wasm': str(root / 'solver.wasm')})
            def engine(command, **kwargs):
                wasm = command[0] == 'node'
                answer = self.answer(10 if wasm else 9)
                answer['result']['telemetry'] = {
                    'environment': {'bounds': {'compiled': False, 'fallback': 'unsupported skill'}},
                    'phases': [{'name': 'prepare', 'wallMs': 4}, {'name': 'boundCompile', 'wallMs': 2}],
                    'nodes': 7,
                }
                bench.dump(command[-3], answer)
                events = [{'type': 'ready', 'setupMs': 11 if wasm else 7, 'datasetId': data_hash},
                          {'type': 'done', 'elapsedMs': 30, 'summary': bench.summary_of_answer(answer)}]
                return subprocess.CompletedProcess(command, 0, stdout='\n'.join(json.dumps(e) for e in events), stderr='')
            args = SimpleNamespace(repeat=1, engine=[root / 'native.json', root / 'wasm.json'],
                                   case=root / 'case.json', suite=None, out=root / 'reports', case_filter=None,
                                   seed=None, progress_interval_ms=10, node='node', timeout_seconds=1)
            with mock.patch.object(bench.subprocess, 'run', side_effect=engine), \
                 mock.patch.object(bench.time, 'perf_counter', side_effect=[0, .05, 1, 1.06]), \
                 contextlib.redirect_stdout(io.StringIO()):
                bench.run(args)
            report = bench.read(args.out / 'report.json')
            for sample in report['samples']:
                with self.subTest(engine=sample['engine']):
                    saved = bench.read(args.out / f'small-free.{sample["engine"]}.0.sample.json')
                    self.assertEqual(saved, sample, 'standalone sample must include the finalized quality target and timing')
                    self.assertEqual(saved['qualityTarget'], {'numerator': '10', 'denominator': '1'})
                    self.assertEqual(saved['setupMs'], 11 if sample['engine'] == 'wasm' else 7)
                    self.assertEqual(saved['telemetry']['boundsFallback'], 'unsupported skill')
                    self.assertEqual(saved['telemetry']['phaseMs']['boundCompile'], 2)
                    self.assertEqual(saved['telemetry']['counters']['nodes'], 7)
                    if sample['engine'] == 'wasm':
                        self.assertAlmostEqual(saved['timeToEqualQualityMs'], 60)
                    else:
                        self.assertIsNone(saved['timeToEqualQualityMs'])
                    self.assertAlmostEqual(saved['timeToProofMs'], saved['wallMs'])

if __name__ == '__main__': unittest.main()
