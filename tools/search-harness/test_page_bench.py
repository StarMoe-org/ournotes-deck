"""Contracts that prevent false speedups from seeds, changed pools, or censored progress."""
import copy
import importlib.util
import unittest
from fractions import Fraction
from pathlib import Path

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

if __name__ == '__main__': unittest.main()
