//! The live objective with snap skills against exhaustive enumeration on small synthetic pools: every member set,
//! leader, snap placement and performance order simulated.

#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::{Rng, random_stream, roster, short_chart, synth_snaps};
use ournotes_search::search::oracle::brute_force_best_order_diagnostic as brute_force;
use ournotes_search::search::{
    Completion, Constraints, Objective, PlayInput, SearchRequest, evaluate, search_best_order_diagnostic as search,
};
use ournotes_sim::Error;
use ournotes_sim::live::model::{JudgementStream, Play};
use ournotes_sim::pool::Pool;

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn cases() -> u64 {
    env("OURNOTES_DECK_SNAPS_CASES", 3)
}

fn seed0() -> u64 {
    env("OURNOTES_DECK_SNAPS_SEED0", 0)
}

fn size() -> (i64, i64) {
    (env("OURNOTES_DECK_SNAPS_MEMBERS", 6) as i64, env("OURNOTES_DECK_SNAPS_SNAPS", 2) as i64)
}

fn notes() -> u64 {
    env("OURNOTES_DECK_SNAPS_NOTES", 24)
}

/// Compares the search with the oracle for K = 1, 3, 10, 1000 and re-evaluates every result; returns (rows
/// compared, decks enumerated).
fn check(pool: &Pool, objective: &Objective, constraints: &Constraints, label: &str) -> (usize, u64) {
    let all = SearchRequest {
        objective: objective.clone(),
        k: usize::MAX,
        constraints: constraints.clone(),
        time_limit: None,
    };
    let (want, evaluated) = brute_force(pool, &all).unwrap_or_else(|e| panic!("{label}: oracle failed: {e}"));
    let mut compared = 0;
    for k in [1usize, 3, 10, 1000] {
        let req = SearchRequest { objective: objective.clone(), k, constraints: constraints.clone(), time_limit: None };
        let got = search(pool, &req).unwrap_or_else(|e| panic!("{label}: search failed: {e}"));
        assert_eq!(got.completion, Completion::Complete);
        let w = &want[..k.min(want.len())];
        assert_eq!(got.results, w, "{label} k {k} {constraints:?}");
        for r in &got.results {
            let deck = pool.deck(r.members, r.snaps, r.performance_order).unwrap();
            assert_eq!(evaluate(pool, &deck, objective).unwrap(), (r.power, r.score), "{label}: evaluate disagrees");
        }
        compared += w.len();
    }
    (compared, evaluated)
}

fn variants(rng: &mut Rng, nm: i64, ns: i64) -> Vec<Constraints> {
    let all = vec![
        Constraints::default(),
        Constraints { leader: Some(rng.range(1, nm)), ..Default::default() },
        Constraints {
            include_members: vec![rng.range(1, nm)],
            exclude_snaps: vec![rng.range(1, ns)],
            ..Default::default()
        },
        Constraints { exclude_members: vec![rng.range(1, nm)], ..Default::default() },
        Constraints { no_snaps: true, ..Default::default() },
    ];
    let n = env("OURNOTES_DECK_SNAPS_VARIANTS", 2) as usize;
    all.into_iter().take(n.max(1)).collect()
}

fn run(stream_kind: u64, kinds: &[i64], tag: u64) {
    let (nm, ns) = size();
    let mut total = (0usize, 0u64);
    let (mut admitted, mut rejected_early) = (0u64, 0u64);
    for seed in seed0()..seed0() + cases() {
        let mut rng = Rng::new(seed ^ tag);
        let s = synth_snaps(&mut rng, nm, ns, kinds);
        let master = s.master();
        let r = roster(&mut rng, &master);
        let pool = Pool::new(&master, &r).unwrap();
        let n = notes() as usize / 2 + rng.below(notes()) as usize;
        let repeat = rng.chance(0.2);
        let (chart, judgement_types) = short_chart(&mut rng, n, repeat);
        let stream = match stream_kind {
            0 => JudgementStream::theoretical_best(&chart),
            _ => {
                let fps = [30, 60][rng.below(2) as usize];
                let mut s = random_stream(&mut rng, &chart, fps);
                // The diagnostic's score proof starts at time zero. Preserve
                // every generated frame and judgement while admitting its tail.
                for time in &mut s.frames {
                    *time = (*time).max(0);
                }
                if stream_kind == 2 {
                    // half of the notes missed: the life runs out
                    for r in s.judged.iter_mut() {
                        if rng.chance(0.5) {
                            r[2] = 1;
                        }
                    }
                }
                if stream_kind == 3 {
                    // many misses, and notes judged up to 3 frames early or up to 5 frames late
                    let last = s.frames.len() as i64 - 1;
                    for r in s.judged.iter_mut() {
                        if rng.chance(0.35) {
                            r[2] = [1, 2][rng.below(2) as usize];
                        }
                        if rng.chance(0.3) {
                            r[0] = (r[0] as i64 + rng.range(-3, 5)).clamp(0, last) as i32;
                        }
                    }
                    s.judged.sort_by_key(|r| r[0]);
                }
                s
            }
        };
        let has_early_note = stream.judged.iter().any(|row| {
            let note = chart.notes.iter().find(|note| note.id == row[1]).expect("generated note id");
            note.time_ms > stream.frames[row[0] as usize]
        });
        let score_id = [1004, 2003, 3001][rng.below(3) as usize];
        let objective = Objective::LiveScore {
            score_id,
            chart,
            play: PlayInput::Stream { stream, judgement_types },
            event: false,
            exclude_snap_skills: false,
            gekisou: None,
        };
        if has_early_note {
            assert_eq!(stream_kind, 3, "ordinary random streams must be causal");
            for constraints in variants(&mut rng, nm, ns) {
                let request = SearchRequest { objective: objective.clone(), k: 1, constraints, time_limit: None };
                let result = search(&pool, &request);
                assert!(
                    matches!(result, Err(Error::Domain(message)) if message.contains("before its chart time")),
                    "seed {seed}: early note must be outside the diagnostic proof domain"
                );
            }
            rejected_early += 1;
            continue;
        }
        admitted += 1;
        let t0 = std::time::Instant::now();
        let mut case = (0usize, 0u64);
        for c in variants(&mut rng, nm, ns) {
            let x = check(&pool, &objective, &c, &format!("seed {seed} stream {stream_kind}"));
            case.0 += x.0;
            case.1 += x.1;
        }
        eprintln!(
            "seed {seed}: {} rows compared, {} deck-orders simulated, {:.1} s",
            case.0,
            case.1,
            t0.elapsed().as_secs_f64()
        );
        total.0 += case.0;
        total.1 += case.1;
    }
    assert_eq!(admitted + rejected_early, cases());
    if stream_kind != 3 {
        assert_eq!(admitted, cases(), "causal generators must retain the optimizer-oracle coverage");
    }
    eprintln!(
        "snaps oracle (stream {stream_kind}, kinds {kinds:?}): {admitted} admitted, {rejected_early} early-note refusals, {} rows compared, {} deck-orders simulated",
        total.0, total.1
    );
}

#[test]
fn theoretical_best_matches_oracle() {
    run(0, &[], 0x5a95);
}

#[test]
fn random_stream_matches_oracle() {
    run(1, &[], 0x77e1);
}

#[test]
fn extensions_and_score_ups_match_oracle() {
    run(0, &[1, 2, 3, 4, 11], 0x0e47);
}

#[test]
fn life_and_conversions_match_oracle() {
    run(1, &[5, 6, 8, 1], 0x11fe);
}

/// Streams that empty the life, with snaps that recover life or guard and with snaps that do neither.
#[test]
fn life_zero_matches_oracle() {
    run(2, &[], 0x11f0);
    run(2, &[1, 3, 4, 6, 9, 11], 0x11f1);
}

/// Life recovery at skill events with the life running out, with and without guards. Causal judgements retain
/// optimizer-oracle comparisons; generated early judgements must receive the explicit domain refusal.
#[test]
fn recovery_with_early_and_late_judgements_matches_oracle() {
    run(3, &[5, 1, 3, 11], 0x2ec0);
    run(3, &[5, 8, 6, 4], 0x9d17);
}

#[test]
fn counted_and_random_triggers_match_oracle() {
    run(1, &[9, 10, 7, 2], 0xc0de);
}

/// The snap skills change the best decks: the oracle's best score differs from that of the same pool whose snaps
/// have no support skills.
#[test]
fn snap_skills_change_the_ranking() {
    let mut differ = 0;
    for seed in 0..6u64 {
        let mut rng = Rng::new(seed ^ 0xd1ff);
        let s = synth_snaps(&mut rng, 6, 2, &[1, 2, 3, 11]);
        let master = s.master();
        let r = roster(&mut rng, &master);
        let (chart, judgement_types) = short_chart(&mut rng, 20, false);
        let stream = JudgementStream::theoretical_best(&chart);
        let objective = Objective::LiveScore {
            score_id: 1004,
            chart,
            play: PlayInput::Stream { stream, judgement_types },
            event: false,
            exclude_snap_skills: false,
            gekisou: None,
        };
        let mut bare = s.master();
        for c in bare.support_cards.iter_mut() {
            c.support_skill_id_01 = 0;
            c.support_skill_id_02 = 0;
        }
        bare.reindex().unwrap();
        let req = SearchRequest { objective, k: 1, constraints: Constraints::default(), time_limit: None };
        let a = search(&Pool::new(&master, &r).unwrap(), &req).unwrap();
        let b = search(&Pool::new(&bare, &r).unwrap(), &req).unwrap();
        if a.results.first().map(|x| x.score) != b.results.first().map(|x| x.score) {
            differ += 1;
        }
    }
    assert!(differ > 0, "snap skills never changed the best score");
}

#[test]
fn play_kind_must_match_the_objective() {
    let mut rng = Rng::new(3);
    let s = synth_snaps(&mut rng, 6, 2, &[]);
    let master = s.master();
    let r = roster(&mut rng, &master);
    let pool = Pool::new(&master, &r).unwrap();
    let (chart, judgement_types) = short_chart(&mut rng, 10, false);
    let stream = JudgementStream::theoretical_best(&chart);
    let notes = Play { notes: Vec::new(), life_at_event: vec![1000; 5], assist: false };
    for (play, exclude) in [
        (PlayInput::Notes(notes), false),
        (PlayInput::Stream { stream: stream.clone(), judgement_types: judgement_types.clone() }, true),
        (PlayInput::Stream { stream, judgement_types: vec![1] }, false),
    ] {
        let objective = Objective::LiveScore {
            score_id: 1004,
            chart: chart.clone(),
            play,
            event: false,
            exclude_snap_skills: exclude,
            gekisou: None,
        };
        let req = SearchRequest { objective, k: 3, constraints: Constraints::default(), time_limit: None };
        assert!(matches!(search(&pool, &req), Err(Error::Input(_))));
    }
}

#[test]
fn time_limit_returns_legal_decks() {
    let mut rng = Rng::new(11);
    let s = synth_snaps(&mut rng, 14, 6, &[]);
    let master = s.master();
    let r = roster(&mut rng, &master);
    let pool = Pool::new(&master, &r).unwrap();
    let (chart, judgement_types) = short_chart(&mut rng, 40, false);
    let stream = JudgementStream::theoretical_best(&chart);
    let objective = Objective::LiveScore {
        score_id: 1004,
        chart,
        play: PlayInput::Stream { stream, judgement_types },
        event: false,
        exclude_snap_skills: false,
        gekisou: None,
    };
    let req = SearchRequest {
        objective: objective.clone(),
        k: 5,
        constraints: Constraints::default(),
        time_limit: Some(std::time::Duration::from_millis(0)),
    };
    let out = search(&pool, &req).unwrap();
    for r in &out.results {
        let deck = pool.deck(r.members, r.snaps, r.performance_order).unwrap();
        assert_eq!(evaluate(&pool, &deck, &objective).unwrap(), (r.power, r.score));
    }
}

#[test]
fn stream_json_round_trip() {
    let text = r#"{"frames": [0, 16, 33], "judged": [[1, 7, 5, 16], [2, 8, 4, 30]], "baseSeed": 9}"#;
    let s: JudgementStream = serde_json::from_str(text).unwrap();
    assert_eq!(s.frames, vec![0, 16, 33]);
    assert_eq!(s.judged, vec![[1, 7, 5, 16], [2, 8, 4, 30]]);
    assert_eq!((s.base_seed, s.assist), (9, false));
    let back: JudgementStream = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back, s);
    let play = s.to_live_play().unwrap();
    assert_eq!(play.frames[1].judged.len(), 1);
    let bad = JudgementStream { frames: vec![5, 3], judged: vec![], base_seed: 0, assist: false, delta_times: None };
    assert!(matches!(bad.to_live_play(), Err(Error::Input(_))));
    let bad =
        JudgementStream { frames: vec![0], judged: vec![[1, 1, 5, 0]], base_seed: 0, assist: false, delta_times: None };
    assert!(matches!(bad.to_live_play(), Err(Error::Input(_))));
}

#[test]
fn conditions_3001_and_4013_use_branch_and_bound_and_match_exhaustive() {
    use common::{extend_table, replace_table, set_column};
    use ournotes_search::search::solve_physical;
    use ournotes_search::types::{Limits, Metric, Optimality, SimulationInput, Strategy};
    use ournotes_sim::scenario::{ResolvedContext, Scenario};
    use serde_json::json;

    let mut rng = Rng::new(4013);
    let mut s = synth_snaps(&mut rng, 6, 2, &[11]);
    // 5 members of band 1 and 1 member of band 2 so decks mix all-band-1 and non-uniform formations.
    let mut idx = 0i64;
    set_column(&mut s, "MasterMemberCard", &mut |r| {
        idx += 1;
        r["_characterID"] = json!(idx);
        r["_bandID"] = json!(if idx <= 5 { 1 } else { 2 });
        r["_liveSkillID"] = json!(if idx == 1 { 4 } else { 1 });
    });
    extend_table(
        &mut s,
        "MasterSkillTarget",
        vec![
            json!({"_id": 90, "_skillTargetType": 1, "_bandID": 1}),
            json!({"_id": 91, "_skillTargetType": 1, "_bandID": 2}),
        ],
    );
    extend_table(
        &mut s,
        "MasterSkillCondition",
        vec![
            json!({"_id": 901, "_conditionType": 3001, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [90]}),
            json!({"_id": 902, "_conditionType": 3001, "_conditionValues": [], "_isPositive": false, "_conditionTargetIDs": [90]}),
            json!({"_id": 911, "_conditionType": 4013, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [91]}),
            json!({"_id": 912, "_conditionType": 4013, "_conditionValues": [], "_isPositive": false, "_conditionTargetIDs": [91]}),
        ],
    );
    extend_table(
        &mut s,
        "MasterSkillConditionSet",
        vec![
            json!({"_id": 901, "_group": 901, "_conditionIds": [901]}),
            json!({"_id": 902, "_group": 902, "_conditionIds": [902]}),
            json!({"_id": 911, "_group": 911, "_conditionIds": [911]}),
            json!({"_id": 912, "_group": 912, "_conditionIds": [912]}),
        ],
    );
    extend_table(&mut s, "MasterLiveSkill", vec![json!({"_id": 4, "_skillCategories": [1]})]);
    extend_table(
        &mut s,
        "MasterLiveSkillEffect",
        (1..=5i64)
            .flat_map(|lv| {
                [
                    json!({"_id": 900 + lv * 2, "_liveSkillID": 4, "_level": lv, "_skillConditionGroup": 901,
                           "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 5.0,
                           "_effectValue": 2000}),
                    json!({"_id": 901 + lv * 2, "_liveSkillID": 4, "_level": lv, "_skillConditionGroup": 902,
                           "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 5.0,
                           "_effectValue": 500}),
                ]
            })
            .collect(),
    );
    replace_table(
        &mut s,
        "MasterSupportSkillEffect",
        (1..=5i64)
            .flat_map(|lv| {
                [
                    json!({"_id": 950 + lv * 2, "_supportSkillID": 12, "_level": lv, "_skillTriggerType": 1,
                           "_skillTriggerConditionGroup": 53, "_skillConditionGroup": 911,
                           "_skillReleaseConditionGroup": 0, "_skillTargetIDs": [], "_skillEffectType": 2000,
                           "_activationTimeSecond": 4.0, "_effectValue": 1800, "_maxEffectValue": 0,
                           "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
                           "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0}),
                    json!({"_id": 951 + lv * 2, "_supportSkillID": 13, "_level": lv, "_skillTriggerType": 1,
                           "_skillTriggerConditionGroup": 53, "_skillConditionGroup": 912,
                           "_skillReleaseConditionGroup": 0, "_skillTargetIDs": [], "_skillEffectType": 2000,
                           "_activationTimeSecond": 4.0, "_effectValue": 900, "_maxEffectValue": 0,
                           "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
                           "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0}),
                ]
            })
            .collect(),
    );
    let mut snap_idx = 0;
    set_column(&mut s, "MasterSupportCard", &mut |r| {
        snap_idx += 1;
        r["_supportSkillId01"] = json!(if snap_idx == 1 { 12 } else { 13 });
        r["_supportSkillId02"] = json!(0);
    });
    // Song 10 matches band 2; song 20 is multi-band matching band 2; song 30 matches neither.
    replace_table(
        &mut s,
        "MasterLiveMusic",
        json!([
            {"_id": 10, "_bandIDs": [2], "_musicType": 1, "_bestMusicTagIDs": [1], "_easyID": 1001, "_normalID": 1002, "_hardID": 1003, "_expertID": 1004},
            {"_id": 20, "_bandIDs": [7, 2], "_musicType": 2, "_bestMusicTagIDs": [2], "_easyID": 2001, "_normalID": 2002, "_hardID": 2003, "_expertID": 2004},
            {"_id": 30, "_bandIDs": [3], "_musicType": 99, "_bestMusicTagIDs": [], "_easyID": 3001, "_normalID": 3002, "_hardID": 3003, "_expertID": 3004},
        ]),
    );
    replace_table(
        &mut s,
        "MasterLiveMusicScore",
        json!([
            {"_id": 1004, "_musicScoreLevel": 24},
            {"_id": 2004, "_musicScoreLevel": 24},
            {"_id": 3004, "_musicScoreLevel": 24},
        ]),
    );
    let master = s.master();
    let owned = roster(&mut rng, &master);
    let (chart, judgement_types) = short_chart(&mut rng, 10, false);
    let stream = JudgementStream::theoretical_best(&chart);
    let limits = Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 };

    let mut top_scores = Vec::new();
    for (music_id, score_id) in [(10, 1004), (20, 2004), (30, 3004)] {
        let context =
            ResolvedContext::resolve(&master, Scenario::Free(music_id), Some(score_id), &[], Vec::new()).unwrap();
        let pool = context.pool(&master, &owned).unwrap();
        let req = SearchRequest {
            objective: Objective::LiveScore {
                score_id,
                chart: chart.clone(),
                play: PlayInput::Stream { stream: stream.clone(), judgement_types: judgement_types.clone() },
                event: false,
                exclude_snap_skills: false,
                gekisou: None,
            }
            .in_scenario(context),
            k: 5,
            constraints: Constraints { leader: Some(1), ..Default::default() },
            time_limit: None,
        };
        let bounded = solve_physical(
            &pool,
            &req,
            &Metric::Score,
            None,
            &limits,
            &Strategy::BranchAndBound,
            None,
            &SimulationInput::default(),
        )
        .unwrap();
        assert_eq!(bounded.completion, Completion::Complete, "music {music_id}");
        assert_eq!(bounded.optimality, Optimality::Proven, "music {music_id}");
        assert!(bounded.telemetry.environment.bounds.compiled, "music {music_id}");
        assert!(
            bounded.telemetry.environment.bounds.fallback.is_none(),
            "music {music_id} fell back: {:?}",
            bounded.telemetry.environment.bounds.fallback
        );
        let exhaustive = solve_physical(
            &pool,
            &req,
            &Metric::Score,
            None,
            &limits,
            &Strategy::Exhaustive,
            None,
            &SimulationInput::default(),
        )
        .unwrap();
        assert_eq!(bounded.results, exhaustive.results, "music {music_id}");
        top_scores.push(bounded.results[0].expected_score.clone());
    }
    assert_ne!(top_scores[0], top_scores[2], "4013 band match must affect the optimal score");
}
