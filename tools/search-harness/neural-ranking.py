#!/usr/bin/env python3
"""CPU-only 32->32->1 proposal-ranking experiment. Predictions are never scores or pruning bounds."""
import argparse
from collections import defaultdict
from fractions import Fraction
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import random
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location('page_bench_shared', HERE / 'page-bench.py')
bench = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bench)


def rows(data, name):
    table = data['master'].get(name)
    return [] if not table else [dict(zip((key.removeprefix('_') for key in table['columns']), row)) for row in table['rows']]


def validate_splits(groups):
    songs, families = {}, {}
    for group in groups:
        split = group['split']
        if split not in ('train', 'validation', 'holdout'):
            raise ValueError('unknown split')
        for seen, key, label in ((songs, group['songId'], 'song'), (families, group['rosterFamily'], 'roster')):
            if key in seen and seen[key] != split:
                raise ValueError(f'{label} leakage across {seen[key]} and {split}: {key}')
            seen[key] = split
    if set(songs.values()) != {'train', 'validation', 'holdout'}:
        raise ValueError('train, validation, and holdout must all be present')


def static_metadata(data):
    effects = {}
    for family, table, id_key in [('live','MasterLiveSkillEffect','liveSkillID'), ('gekisou','MasterGekisouSkillEffect','gekisouSkillID')]:
        values = defaultdict(float)
        for row in rows(data, table):
            if row.get('level') == 5:
                values[row.get(id_key)] += abs(row.get('effectValue', 0)) / 10000
        effects[family] = dict(values)
    return {'effects': effects, 'bands': {r['id']:r['bandID'] for r in rows(data,'MasterCharacter')}}


def feature_vector(candidate, members, snaps, song, chart, metadata):
    # Exactly 32 static inputs. No exact labels, engine search result, or Haneoka score is read here.
    result = []
    effects = metadata.get('effects', {})
    for mid in candidate['members']:
        row = members[mid]
        total = sum(row.get(k, 0) for k in ('performancePowerMax','technicPowerMax','visualPowerMax'))
        result.extend([total / 50000, row.get('rarity', 0) / 4,
                       float(row.get('cardType') == song.get('musicType')),
                       effects.get('live', {}).get(row.get('liveSkillID'), 0) / 100,
                       effects.get('gekisou', {}).get(row.get('gekisouSkillID'), 0) / 100])
    paired = [(members[mid], snaps[sid]) for mid, sid in zip(candidate['members'], candidate['snaps']) if sid is not None]
    snap_power = sum(sum(s.get(k,0) for k in ('performancePowerMax','technicPowerMax','visualPowerMax')) for _,s in paired)
    result.extend([snap_power / 50000, len(paired) / 5,
                   sum(s.get('cardType') == song.get('musicType') for _,s in paired) / 5,
                   sum(m.get('characterID') in s.get('characterIDs',[]) for m,s in paired) / 5,
                   sum(metadata.get('bands',{}).get(members[mid].get('characterID')) in song.get('bandIDs',[]) for mid in candidate['members']) / 5,
                   len(chart.get('notes',{}).get('id',[])) / 10000,
                   max(chart.get('notes',{}).get('timeMs', [0]) or [0]) / 200000])
    if len(result) != 32 or not all(math.isfinite(x) for x in result):
        raise ValueError('invalid 32-dimensional feature vector')
    return result


def canonical_team(member_ids, snap_ids, leader):
    pairs = dict(zip(member_ids, snap_ids))
    other = sorted(mid for mid in member_ids if mid != leader)
    ordered = [other[0], other[1], leader, other[2], other[3]]
    return {'members': ordered, 'snaps': [pairs[mid] for mid in ordered]}


def candidates_for(member_rows, snap_ids, count, seed):
    by_char = defaultdict(list)
    for row in member_rows:
        by_char[row['characterID']].append(row['id'])
    if len(by_char) < 5:
        raise ValueError('candidate roster has fewer than five characters')
    rng = random.Random(seed)
    found, seen = [], set()
    while len(found) < count:
        chars = rng.sample(sorted(by_char), 5)
        ids = [rng.choice(by_char[c]) for c in chars]
        available = list(snap_ids)
        snaps = []
        for _ in ids:
            sid = rng.choice(available) if available and rng.random() < .85 else None
            if sid is not None:
                available.remove(sid)
            snaps.append(sid)
        team = canonical_team(ids, snaps, rng.choice(ids))
        key = json.dumps(team)
        if key not in seen:
            found.append(team)
            seen.add(key)
    return found


def prepare(args):
    frozen = Path(args.frozen).resolve()
    data_path = frozen / 'deck-data.json'
    data = bench.read(data_path)
    full_account = bench.read(args.account)
    if full_account['datasetId'] != bench.sha(data_path):
        raise ValueError('account dataset identity mismatch')
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    if (out/'experiment.json').exists():
        raise ValueError('refusing to overwrite prepared experiment')
    mrows, srows = rows(data, 'MasterMemberCard'), rows(data, 'MasterSupportCard')
    songs = {r['id']:r for r in rows(data,'MasterLiveMusic')}
    charts = {c['scoreId']:c for c in data['charts']}
    members, snaps = {r['id']:r for r in mrows}, {r['id']:r for r in srows}
    meta = static_metadata(data)
    # These splits are declared before labels exist. Both song and roster family are disjoint.
    definitions = [('train-a','train',100001,range(1,7)), ('train-b','train',100002,range(7,13)),
                   ('validation-a','validation',100003,range(13,19)), ('holdout-a','holdout',100119,range(19,26))]
    groups = []
    for index,(family,split,song_id,chars) in enumerate(definitions):
        selected_m = [r for r in mrows if r['characterID'] in chars and r['rarity'] in (3,4)]
        selected_s = [r for r in srows if r['rarity'] in (3,4) and r['characterIDs'] and r['characterIDs'][0] in chars]
        mids, sids = [r['id'] for r in selected_m], [r['id'] for r in selected_s]
        account = json.loads(json.dumps(full_account))
        player = account['account']['_player']
        player['_memberCards'] = [r for r in player['_memberCards'] if r['_masterId'] in mids]
        player['_supportCards'] = [r for r in player['_supportCards'] if r['_masterId'] in sids]
        account['revision'] = f'harness-{family}-max-practice'
        request = {'format':'ournotes-deck.recommendation-request/2',
                   'goal':{'kind':'battleLive','musicId':song_id,'difficulty':'expert','rank':1,
                           'songRules':{'musicType':0,'missions':[3,3,3]}, 'accuracy':{'greatFraction':0,'justFraction':1}},
                   'metric':{'kind':'score'}, 'eventIds':[],
                   'constraints':{'leader':None,'includeMembers':[],'excludeMembers':[],'excludeSnaps':[],'noSnaps':False},
                   'k':5, 'limits':{'timeLimitMs':args.time_limit_ms}}
        candidate_start = time.perf_counter()
        candidates = candidates_for(selected_m,sids,args.candidates,args.seed + index)
        generation_ms = (time.perf_counter()-candidate_start)*1000
        feature_start = time.perf_counter()
        features = [feature_vector(c,members,snaps,songs[song_id],charts[songs[song_id]['expertID']],meta) for c in candidates]
        feature_ms = (time.perf_counter()-feature_start)*1000
        for suffix,value in [('account',account),('request',request),('candidates',candidates),('features',features)]:
            bench.dump(out/f'{family}.{suffix}.json',value)
        case = {'format':'ournotes-search-harness.page-case/1','id':f'neural-{family}', 'data':str(data_path),
                'account':f'{family}.account.json', 'request':f'{family}.request.json','rosterFamily':family}
        bench.dump(out/f'{family}.case.json',case)
        groups.append({'id':family,'split':split,'songId':song_id,'rosterFamily':family,'case':f'{family}.case.json',
                       'account':f'{family}.account.json','request':f'{family}.request.json','candidates':f'{family}.candidates.json',
                       'features':f'{family}.features.json', 'members':mids,'snaps':sids,'candidateCount':len(candidates),
                       'candidateGenerationMs':generation_ms,'featureMs':feature_ms})
    validate_splits(groups)
    experiment = {'format':'ournotes-search-harness.neural-experiment/1', 'data':str(data_path),'datasetSha256':bench.sha(data_path),
                  'groups':groups,'seed':args.seed,'architecture':[32,32,1], 'exactTop':16,
                  'featureContract':'32 static master/chart features; labels never read during candidate generation or feature extraction',
                  'splitContract':'Disjoint songs AND disjoint roster families across train/validation/holdout. Splits fixed before exact labels.',
                  'limits':'Theoretical-max owned rosters from real master, fixed 64 proposals; candidate optimum is not global optimum or game 1.3.1 certification.'}
    bench.dump(out/'experiment.json',experiment)
    print(json.dumps({'experiment':str(out/'experiment.json'),'groups':[{k:g[k] for k in ('id','split','songId','candidateCount')} for g in groups]}))


def evaluator_identity(args):
    binary = Path(args.evaluator).resolve()
    return {'binary':str(binary),'binarySha256':bench.sha(binary), 'identity':bench.source_identity(args.source_root)}


def evaluate(args):
    experiment_path = Path(args.experiment).resolve()
    root = experiment_path.parent
    experiment = bench.read(experiment_path)
    validate_splits(experiment['groups'])
    if bench.sha(experiment['data']) != experiment['datasetSha256']:
        raise ValueError('dataset changed')
    provenance = evaluator_identity(args)
    before_core = provenance['identity']['coreSourceSha256']
    for group in experiment['groups']:
        output = root / f'{group["id"]}.labels.json'
        if output.exists():
            raise ValueError(f'refusing to overwrite labels: {output}')
        command = [provenance['binary'],experiment['data'],str(root/group['account']),str(root/group['request']),str(root/group['candidates']),str(output)]
        started = time.perf_counter()
        subprocess.run(command,check=True)
        wall_ms = (time.perf_counter()-started)*1000
        labels = bench.read(output)
        if len(labels['rows']) != group['candidateCount'] or any(not r.get('exact') for r in labels['rows']):
            raise ValueError('incomplete exact labels')
        labels.update({'provenance':provenance,'processWallMs':wall_ms,'split':group['split'],
                       'inputs':{key:bench.sha(root/group[key]) for key in ('account','request','candidates','features')}})
        bench.dump(output,labels)
        group['labels'] = output.name
    after = bench.source_identity(args.source_root)
    if before_core != after['coreSourceSha256']:
        raise ValueError('scorer source changed during collection; labels require stable source identity')
    experiment['labelProvenance'] = provenance
    bench.dump(experiment_path,experiment)


def torch_cpu():
    # Import only when training/inference is requested, so prepare/tests remain cheap and self contained.
    import torch
    torch.set_num_threads(1)
    torch.set_num_interop_threads(1)
    torch.manual_seed(1729)
    torch.use_deterministic_algorithms(True)
    return torch


def make_model(torch):
    return torch.nn.Sequential(torch.nn.Linear(32,32),torch.nn.ReLU(),torch.nn.Linear(32,1))


def values_for(rows_):
    return [float(Fraction(int(r['exact']['numerator']),int(r['exact']['denominator']))) for r in rows_]


def metrics(predictions, exact_rows, top=16):
    values = [Fraction(int(r['exact']['numerator']),int(r['exact']['denominator'])) for r in exact_rows]
    selected = sorted(range(len(values)),key=lambda i:(-float(predictions[i]),i))[:top]
    best = max(values)
    chosen = max(values[i] for i in selected)
    return {'candidateBest':str(best),'selectedBest':str(chosen),'regret':float(best-chosen),
            'relativeRegret':float((best-chosen)/best) if best else 0,
            'hitsCandidateBest':chosen==best,'selectedIndices':selected,
            'scope':'quality inside this fixed proposal list; no global proof'}


def train(args):
    path = Path(args.experiment).resolve()
    root = path.parent
    experiment = bench.read(path)
    validate_splits(experiment['groups'])
    train_groups = [g for g in experiment['groups'] if g['split']=='train']
    val_groups = [g for g in experiment['groups'] if g['split']=='validation']
    if not all('labels' in g for g in train_groups + val_groups):
        raise ValueError('exact labels missing')
    started = time.perf_counter()
    torch = torch_cpu()
    x, y = [], []
    for group in train_groups:
        x.extend(bench.read(root/group['features']))
        y.extend(values_for(bench.read(root/group['labels'])['rows']))
    x = torch.tensor(x,dtype=torch.float32)
    y = torch.tensor(y,dtype=torch.float32)
    mean,std = x.mean(0),x.std(0).clamp_min(.001)
    ymean,ystd = y.mean(),y.std().clamp_min(1)
    xn,yn = (x-mean)/std,(y-ymean)/ystd
    vx,vy = [],[]
    for group in val_groups:
        vx.extend(bench.read(root/group['features']))
        vy.extend(values_for(bench.read(root/group['labels'])['rows']))
    vx = (torch.tensor(vx,dtype=torch.float32)-mean)/std
    vy = (torch.tensor(vy,dtype=torch.float32)-ymean)/ystd
    model = make_model(torch)
    optimizer = torch.optim.Adam(model.parameters(),lr=.005,weight_decay=1e-4)
    best_loss,best_state,best_epoch = float('inf'),None,None
    for epoch in range(args.epochs):
        model.train()
        optimizer.zero_grad()
        loss = torch.nn.functional.mse_loss(model(xn).flatten(),yn)
        loss.backward()
        optimizer.step()
        with torch.no_grad():
            model.eval()
            val_loss = torch.nn.functional.mse_loss(model(vx).flatten(),vy).item()
        if val_loss < best_loss:
            best_loss = val_loss
            best_epoch = epoch + 1
            best_state = {k:v.detach().clone() for k,v in model.state_dict().items()}
    # Holdout labels/features were never opened for fitting, normalization, epoch choice, or tuning.
    checkpoint = {'format':'ournotes-search-harness.neural-model/1','architecture':[32,32,1], 'state':best_state,
                  'mean':mean,'std':std,'trainingGroups':[g['id'] for g in train_groups],
                  'validationGroups':[g['id'] for g in val_groups], 'bestEpoch':best_epoch, 'validationLoss':best_loss,
                  'trainingSeed':1729,'labelBinarySha256':experiment['labelProvenance']['binarySha256']}
    # A train-only ridge fit uses the identical normalization and target labels as the MLP.
    design = torch.cat((xn, torch.ones((xn.shape[0],1))), dim=1)
    penalty = torch.eye(33) * .01
    penalty[-1,-1] = 0
    checkpoint['linearWeights'] = torch.linalg.solve(design.T@design + penalty, design.T@yn)
    torch.save(checkpoint,args.model)
    result = {'model':str(Path(args.model).resolve()),'modelSha256':bench.sha(args.model),'torch':torch.__version__,'device':'cpu',
              'threads':1,'trainingWallMs':(time.perf_counter()-started)*1000,'bestEpoch':best_epoch,'validationLoss':best_loss,
              'holdoutUsedForTrainingOrTuning':False,'architecture':[32,32,1],
              'trainingInputs':{g['id']:{key:bench.sha(root/g[key]) for key in ('features','labels')} for g in train_groups+val_groups}}
    bench.dump(str(args.model)+'.training.json',result)
    print(json.dumps(result))


def propose(args):
    started = time.perf_counter()
    path = Path(args.experiment).resolve()
    root = path.parent
    experiment = bench.read(path)
    validate_splits(experiment['groups'])
    group = next(g for g in experiment['groups'] if g['id']==args.group)
    data = bench.read(experiment['data'])
    candidates = bench.read(root/group['candidates'])
    request = bench.read(root/group['request'])
    song = next(r for r in rows(data,'MasterLiveMusic') if r['id']==group['songId'])
    chart = next(c for c in data['charts'] if c['scoreId']==song['expertID'])
    members = {r['id']:r for r in rows(data,'MasterMemberCard')}
    snaps = {r['id']:r for r in rows(data,'MasterSupportCard')}
    meta = static_metadata(data)
    feature_start = time.perf_counter()
    features = [feature_vector(c,members,snaps,song,chart,meta) for c in candidates]
    feature_ms = (time.perf_counter()-feature_start)*1000
    initialization_start = time.perf_counter()
    checkpoint = None
    if args.method in ('neural', 'linear'):
        torch = torch_cpu()
        checkpoint = torch.load(args.model,map_location='cpu',weights_only=True)
        trained = checkpoint['trainingGroups'] + checkpoint['validationGroups']
        if group['split']=='holdout' and group['id'] in trained:
            raise ValueError('model training metadata contains holdout')
        model = make_model(torch)
        model.load_state_dict(checkpoint['state'])
        model.eval()
    initialization_ms = (time.perf_counter()-initialization_start)*1000
    inference_start = time.perf_counter()
    if args.method in ('neural','linear'):
        with torch.no_grad():
            x = torch.tensor(features,dtype=torch.float32)
            xn = (x-checkpoint['mean'])/checkpoint['std']
            predictions = (model(xn).flatten() if args.method=='neural' else torch.cat((xn,torch.ones((xn.shape[0],1))),dim=1)@checkpoint['linearWeights']).tolist()
    else:
        # A cheap, label-free raw power proxy; it deliberately claims no exact gameplay score.
        predictions = [sum(f[i] for i in (0,5,10,15,20,25)) for f in features]
        if args.method=='diverse':
            first = max(range(len(features)),key=lambda i:(predictions[i],-i))
            ordering = [first]
            while len(ordering)<len(features):
                remaining = [i for i in range(len(features)) if i not in ordering]
                ordering.append(max(remaining,key=lambda i:(min(sum((a-b)**2 for a,b in zip(features[i],features[j])) for j in ordering), predictions[i], -i)))
            predictions = [float(-ordering.index(i)) for i in range(len(features))]
    inference_ms = (time.perf_counter()-inference_start)*1000
    selected = sorted(range(len(candidates)),key=lambda i:(-predictions[i],i))[:16]
    out = Path(args.out).resolve()
    out.mkdir(parents=True,exist_ok=True)
    if (out/'proposal.json').exists():
        raise ValueError('refusing to overwrite proposal experiment')
    selected_path = out/'selected.candidates.json'
    bench.dump(selected_path,[candidates[i] for i in selected])
    exact_start = time.perf_counter()
    labels_path = out/'selected.exact.json'
    command = [str(Path(args.evaluator).resolve()),experiment['data'],str(root/group['account']),str(root/group['request']),str(selected_path),str(labels_path)]
    subprocess.run(command,check=True)
    exact_ms = (time.perf_counter()-exact_start)*1000
    exact = bench.read(labels_path)
    if len(exact['rows']) != 16:
        raise ValueError('missing exact proposal evaluations')
    ranked = sorted(exact['rows'],key=lambda r:(-Fraction(int(r['exact']['numerator']),int(r['exact']['denominator'])), -r['power'],r['members']))
    seed_path = out/'seed.json'
    bench.dump(seed_path,{'teams':[{'members':r['members'],'snaps':r['snaps']} for r in ranked[:5]]})
    # Optional offline evaluation reads heldout labels only AFTER predictions and exact selection have finished.
    metric = metrics(predictions,bench.read(root/group['labels'])['rows']) if group.get('labels') else None
    evaluator = evaluator_identity(args)
    labeler_changed = checkpoint is not None and evaluator['binarySha256'] != checkpoint['labelBinarySha256']
    if labeler_changed and not args.allow_new_labeler:
        raise ValueError('proposal evaluator differs from training-label evaluator; pass --allow-new-labeler only for an explicit new-scorer re-evaluation')
    report = {'format':'ournotes-search-harness.neural-proposal/1','group':group['id'],'split':group['split'],'songId':group['songId'],
              'candidateCount':len(candidates),'exactCount':16,'architecture':[32,32,1],'device':'cpu','threads':1,
              'modelSha256':bench.sha(args.model),'datasetSha256':bench.sha(experiment['data']),
              'inputHashes':{key:bench.sha(root/group[key]) for key in ('account','request','candidates')},
              'featureMs':feature_ms,'initializationMs':initialization_ms,'inferenceMs':inference_ms,'exactProcessWallMs':exact_ms,
              'totalProposalMs':(time.perf_counter()-started)*1000 + group['candidateGenerationMs'],
              'candidateGenerationMs':group['candidateGenerationMs'], 'seed':str(seed_path),'seedSha256':bench.sha(seed_path),
              'selectedIndices':selected,'heldoutMetrics':metric,'exactBest':ranked[0]['exact'],'globalOptimalityProven':False,
              'evaluator':evaluator,'limits':'Predictions only select proposals. All proposed scores are re-evaluated exactly; full-domain search/proof must run separately.'}
    bench.dump(out/'proposal.json',report)
    native = bench.read(args.engine)
    if native['kind']!='native':
        raise ValueError('seed experiment requires explicit native manifest')
    native.update({'label':native['label']+'-neural','seed':str(seed_path),'proposalReport':str(out/'proposal.json')})
    bench.dump(out/'engine-neural.json',native)
    print(json.dumps({k:report[k] for k in ('group','featureMs','initializationMs','inferenceMs','exactProcessWallMs','totalProposalMs','heldoutMetrics','seed')}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode',required=True)
    p = modes.add_parser('prepare')
    p.add_argument('--frozen',required=True)
    p.add_argument('--account',required=True)
    p.add_argument('--out',required=True)
    p.add_argument('--candidates',type=int,default=64,choices=[64])
    p.add_argument('--seed',type=int,default=1729)
    p.add_argument('--time-limit-ms',type=int,default=1000)
    p = modes.add_parser('labels')
    p.add_argument('--experiment',required=True)
    p.add_argument('--evaluator',required=True)
    p.add_argument('--source-root',required=True)
    p = modes.add_parser('train')
    p.add_argument('--experiment',required=True)
    p.add_argument('--model',required=True)
    p.add_argument('--epochs',type=int,default=300)
    p = modes.add_parser('propose')
    p.add_argument('--method', choices=['neural', 'linear', 'power', 'diverse'], default='neural')
    p.add_argument('--allow-new-labeler', action='store_true')
    p.add_argument('--experiment',required=True)
    p.add_argument('--model',required=True)
    p.add_argument('--group',required=True)
    p.add_argument('--evaluator',required=True)
    p.add_argument('--source-root',required=True)
    p.add_argument('--engine',required=True)
    p.add_argument('--out',required=True)
    args = parser.parse_args()
    try:
        {'prepare':prepare,'labels':evaluate,'train':train,'propose':propose}[args.mode](args)
    except (ValueError,KeyError,OSError,StopIteration,subprocess.CalledProcessError) as exc:
        print(str(exc),file=sys.stderr)
        return 1
    return 0

if __name__ == '__main__':
    sys.exit(main())
