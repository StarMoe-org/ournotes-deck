"""Prevent holdout leakage and accidental neural score fabrication."""
import importlib.util
import io
from contextlib import redirect_stdout, redirect_stderr
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('neural_ranking', Path(__file__).with_name('neural-ranking.py'))
neural = importlib.util.module_from_spec(spec)
spec.loader.exec_module(neural)

class NeuralContracts(unittest.TestCase):
    def test_split_rejects_song_or_roster_leakage(self):
        valid = [{'split':'train','songId':1,'rosterFamily':'a'}, {'split':'validation','songId':2,'rosterFamily':'b'}, {'split':'holdout','songId':3,'rosterFamily':'c'}]
        neural.validate_splits(valid)
        with self.assertRaisesRegex(ValueError, 'song'):
            neural.validate_splits(valid + [{'split':'holdout','songId':1,'rosterFamily':'c'}])
        with self.assertRaisesRegex(ValueError, 'roster'):
            neural.validate_splits(valid + [{'split':'holdout','songId':4,'rosterFamily':'a'}])

    def test_features_do_not_read_labels_and_have_32_dimensions(self):
        member = {'id':1,'characterID':1,'rarity':4,'cardType':1,'performancePowerMax':10,'technicPowerMax':20,'visualPowerMax':30}
        catalog = {i:dict(member, id=i, characterID=i) for i in range(1,6)}
        candidate = {'members':[1,2,3,4,5], 'snaps':[None]*5}
        song = {'musicType':1,'bandIDs':[1], 'bestMusicTagIDs':[]}
        first = neural.feature_vector(candidate, catalog, {}, song, {}, {})
        candidate['exactScore'] = 10**20
        self.assertEqual(first, neural.feature_vector(candidate, catalog, {}, song, {}, {}))
        self.assertEqual(len(first), 32)

    def test_propose_cli_defines_ranking_method_and_labeler_policy(self):
        required = ['--experiment', 'experiment.json', '--model', 'model.pt', '--group', 'holdout',
                    '--evaluator', 'evaluate.exe', '--source-root', '.', '--engine', 'engine.json', '--out', 'out']
        for options, method, allow in [([], 'neural', False),
                                       (['--method', 'power', '--allow-new-labeler'], 'power', True)]:
            with patch.object(neural.sys, 'argv', ['neural-ranking.py', 'propose', *required, *options]):
                with patch.object(neural, 'propose') as proposal, redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                    self.assertEqual(neural.main(), 0)
                    parsed = proposal.call_args.args[0]
                    self.assertEqual(parsed.method, method)
                    self.assertEqual(parsed.allow_new_labeler, allow)

if __name__ == '__main__': unittest.main()
