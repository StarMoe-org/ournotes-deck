//! Client 1.3.1 end-to-end search & recommendation tests:
//! - TryLive & Try Skip (`tryMusicId`, `extraEventPoint`, `skipScoreRank`, Challenge points on Try)
//! - ArenaLive with `musicId` + `arenaLeagueRegulationId` including `All = 99`
//! - Compound `[7005, 5000]` trigger (`CaptureOverrideTimeMs`) & `7013`/`7020`/`7021` `S_END` (`end_ms + 1`)
//!   comparing BranchAndBound against complete Exhaustive enumeration.

#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::{Rng, Synth, extend_table, replace_table, roster, set_column, short_chart, synth_snaps};
use ournotes_search::search::{
    Completion, Constraints, GekisouObjective, Objective, PlayInput, SearchRequest, SeedSet, solve_physical,
};
use ournotes_search::types::{Limits, Metric, Optimality, SimulationInput, Strategy};
use ournotes_sim::live::model::{JudgementStream, JustRule};
use ournotes_sim::replay::RankConfirmation;
use ournotes_sim::scenario::{ContextInput, Scenario};
use serde_json::{Value, json};

const EVENT: i64 = 8;
const TRY_MUSIC: i64 = 40;
const ARENA_ALL_REG: i64 = 81;

fn fixture() -> Synth {
    let mut synth = synth_snaps(&mut Rng::new(13101), 6, 1, &[3]);
    set_column(&mut synth, "MasterMemberCard", &mut |row| {
        let id = row["_id"].as_i64().unwrap();
        row["_characterID"] = json!(id);
        row["_cardType"] = json!((id % 5) + 1);
        row["_leaderSkillID"] = json!(4);
        row["_liveSkillID"] = json!(1);
    });
    set_column(&mut synth, "MasterLiveMusic", &mut |row| {
        row["_musicType"] = json!(1);
        row["_liveScoreRankGroup"] = json!(1);
        for key in ["_gekisouMission1", "_gekisouMission2", "_gekisouMission3"] {
            row[key] = json!(1);
        }
    });
    extend_table(
        &mut synth,
        "MasterLiveSettings",
        vec![
            json!({"_id":20,"_key":"gekisou_luck_gauge_max","_value":"140"}),
            json!({"_id":21,"_key":"gekisou_luck_gauge_max_rush","_value":"70"}),
            json!({"_id":22,"_key":"gekisou_luck_rush_score_bonus_percent","_value":"10"}),
        ],
    );
    replace_table(
        &mut synth,
        "MasterLiveGekisouRankingScoreBonus",
        Value::Array(
            (1..=3)
                .flat_map(|count| {
                    (1..=5).map(move |rank| {
                        json!({
                            "_id": count * 10 + rank, "_missionPattern": 1, "_count": count, "_rank": rank,
                            "_scoreBonusPercent": if rank == 1 { 25 } else { 0 }
                        })
                    })
                })
                .collect(),
        ),
    );
    replace_table(
        &mut synth,
        "MasterArenaLeagueRegulation",
        json!([{"_id": ARENA_ALL_REG, "_leagueId": 1, "_liveMusicType": 99, "_gekisouMission1": 1, "_gekisouMission2": 1, "_gekisouMission3": 1}]),
    );
    replace_table(
        &mut synth,
        "MasterTryMusic",
        json!([{"_id": TRY_MUSIC, "_eventId": EVENT, "_liveMusicId": 10, "_liveMusicType": 99}]),
    );
    replace_table(
        &mut synth,
        "MasterEvent",
        json!([{"_id": EVENT, "_eventType": 2, "_liveEventPointGroup": 1, "_liveEventRewardGroup": 37}]),
    );
    replace_table(
        &mut synth,
        "MasterEventEffect",
        json!([
            {"_id":1,"_eventId":EVENT,"_eventBonusType":0,"_resourceTypeConstraint":2,"_memberCardId":2,
             "_rank1EffectValue":2500,"_rank2EffectValue":2500,"_rank3EffectValue":2500,"_rank4EffectValue":2500,"_rank5EffectValue":2500},
            {"_id":2,"_eventId":EVENT,"_eventBonusType":0,"_resourceTypeConstraint":3,"_supportCardId":1,
             "_rank1EffectValue":1500,"_rank2EffectValue":1500,"_rank3EffectValue":1500,"_rank4EffectValue":1500,"_rank5EffectValue":1500},
            {"_id":3,"_eventId":EVENT,"_eventBonusType":2,"_resourceTypeConstraint":2,"_memberCardId":3,
             "_rank1EffectValue":2000,"_rank2EffectValue":2000,"_rank3EffectValue":2000,"_rank4EffectValue":2000,"_rank5EffectValue":2000}
        ]),
    );
    replace_table(
        &mut synth,
        "MasterLiveScoreRank",
        json!([
            {"_id":1,"_group":1,"_liveScoreRank":2,"_requiredScore":0,"_battleLiveRequiredScore":0},
            {"_id":2,"_group":1,"_liveScoreRank":5,"_requiredScore":50_000,"_battleLiveRequiredScore":50_000},
            {"_id":3,"_group":1,"_liveScoreRank":6,"_requiredScore":200_000,"_battleLiveRequiredScore":200_000}
        ]),
    );
    replace_table(
        &mut synth,
        "MasterLiveMusicBoostBonus",
        json!([
            {
                "_id": 1,
                "_consumedLiveBoostCount": 1,
                "_liveMusicRewardRate": 5,
                "_playerExpRate": 5,
                "_memberCardExpRate": 5,
                "_friendshipExpRate": 5,
                "_eventPointRate": 5
            }
        ]),
    );
    replace_table(
        &mut synth,
        "MasterLiveEventPoint",
        json!([
            {"_id":1,"_group":1,"_scoreRank":2,"_value":100},
            {"_id":2,"_group":1,"_scoreRank":5,"_value":300},
            {"_id":3,"_group":1,"_scoreRank":6,"_value":500}
        ]),
    );
    replace_table(
        &mut synth,
        "MasterLiveChallengePoint",
        json!([
            {"_id":1,"_scoreRank":2,"_value":10},
            {"_id":2,"_scoreRank":5,"_value":20},
            {"_id":3,"_scoreRank":6,"_value":30}
        ]),
    );
    replace_table(
        &mut synth,
        "MasterLiveEventReward",
        json!([
            {"_id":1,"_eventGroup":37,"_group":1,"_scoreRank":2,"_probability":10000,"_resourceType":4,"_resourceId":88,"_resourceCount":5},
            {"_id":2,"_eventGroup":37,"_group":1,"_scoreRank":5,"_probability":10000,"_resourceType":4,"_resourceId":88,"_resourceCount":10},
            {"_id":3,"_eventGroup":37,"_group":1,"_scoreRank":6,"_probability":10000,"_resourceType":4,"_resourceId":88,"_resourceCount":15}
        ]),
    );
    if let Some((_, rows)) = synth.tables.iter_mut().find(|(name, _)| name == "MasterParameter") {
        let rows = rows.as_array_mut().unwrap();
        rows.retain(|row| row["_id"] != "live_skip_result_score_rank");
        rows.push(json!({"_id": "live_skip_result_score_rank", "_type": "String", "_value": "D"}));
    }
    synth
}

#[test]
fn try_played_and_try_skip_bounds_match_exhaustive_with_extra_pt_and_skip_rank() {
    let synth = fixture();
    let master = synth.master();
    let owned = roster(&mut Rng::new(13102), &master);
    let (mut chart, mut judgement_types) = short_chart(&mut Rng::new(13103), 8, false);
    for (i, note) in chart.notes.iter_mut().enumerate() {
        note.time_ms = 80 * (i as i32 + 1);
        note.note_type = 1;
    }
    chart.last_timing_note_ms = 640;
    judgement_types.fill(1);

    // 1) TryPlayed with extraEventPoint = 350 across eventPoints, challengePoints, and eventItems.
    let played_input: ContextInput = serde_json::from_value(json!({
        "powerSnapshot": {"eventIds": [EVENT], "capturedJstTicks": 50},
        "resultClock": {"execution": "played", "savedStartJstTicks": 99, "serverNowJstTicks": 100},
        "eventPayoff": {
            "consumedCount": 1,
            "localEvents": [{"eventId": EVENT, "points": 0, "challengePoints": 0, "added": []}],
            "eventWindows": [{"eventId": EVENT, "startJstTicks": 90, "endJstTicks": 110}],
            "extraEventPoint": 350
        }
    }))
    .unwrap();
    let ctx = played_input.resolve(&master, Scenario::Try(TRY_MUSIC), Some(1004), &[]).unwrap();
    assert_eq!(ctx.resolved.power_music.music_type, 99);
    assert!(ctx.resolved.calc_event_parameter);
    let pool = ctx.pool(&master, &owned).unwrap();
    let stream = JudgementStream::theoretical_best(&chart);
    let req = SearchRequest {
        objective: Objective::LiveScore {
            score_id: 1004,
            chart: chart.clone(),
            play: PlayInput::Stream { stream, judgement_types: judgement_types.clone() },
            event: false,
            exclude_snap_skills: false,
            gekisou: None,
        }
        .in_scenario(ctx),
        k: 5,
        constraints: Constraints { leader: Some(1), ..Default::default() },
        time_limit: None,
    };
    for metric in [
        Metric::ClientEventPoints { event_id: EVENT },
        Metric::ClientChallengePoints { event_id: EVENT },
        Metric::RankedEventItems { event_id: EVENT, resource_type: 4, resource_id: 88 },
    ] {
        let exhaustive = solve_physical(
            &pool,
            &req,
            &metric,
            played_input.event_payoff.as_ref(),
            &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
            &Strategy::Exhaustive,
            None,
            &SimulationInput::default(),
        )
        .unwrap();
        let bounded = solve_physical(
            &pool,
            &req,
            &metric,
            played_input.event_payoff.as_ref(),
            &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
            &Strategy::BranchAndBound,
            None,
            &SimulationInput::default(),
        )
        .unwrap();
        assert_eq!(bounded.completion, Completion::Complete);
        assert_eq!(bounded.optimality, Optimality::Proven);
        assert!(
            bounded.telemetry.environment.bounds.compiled,
            "{metric:?}: {:?}",
            bounded.telemetry.environment.bounds
        );
        assert_eq!(bounded.results, exhaustive.results, "TryPlayed {metric:?}");
    }

    // 2) TrySkip with explicit 1.3.1 skipScoreRank override (RANK_S = 6 vs MasterParameter default D = 2).
    let skip_input: ContextInput = serde_json::from_value(json!({
        "powerSnapshot": {"eventIds": [EVENT], "capturedJstTicks": 50},
        "resultClock": {"execution": "skip", "serverNowJstTicks": 100},
        "eventPayoff": {
            "consumedCount": 1,
            "localEvents": [{"eventId": EVENT, "points": 0, "challengePoints": 0, "added": []}],
            "eventWindows": [{"eventId": EVENT, "startJstTicks": 90, "endJstTicks": 110}],
            "skipScoreRank": 6
        }
    }))
    .unwrap();
    let skip_ctx = skip_input.resolve(&master, Scenario::Try(TRY_MUSIC), Some(1004), &[]).unwrap();
    let skip_pool = skip_ctx.pool(&master, &owned).unwrap();
    let skip_req = SearchRequest {
        objective: Objective::SkipScore { score_id: 1004, chart }.in_scenario(skip_ctx),
        k: 5,
        constraints: Constraints { leader: Some(1), ..Default::default() },
        time_limit: None,
    };
    for metric in [
        Metric::ClientEventPoints { event_id: EVENT },
        Metric::ClientChallengePoints { event_id: EVENT },
        Metric::RankedEventItems { event_id: EVENT, resource_type: 4, resource_id: 88 },
    ] {
        let exhaustive = solve_physical(
            &skip_pool,
            &skip_req,
            &metric,
            skip_input.event_payoff.as_ref(),
            &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
            &Strategy::Exhaustive,
            None,
            &SimulationInput::default(),
        )
        .unwrap();
        let bounded = solve_physical(
            &skip_pool,
            &skip_req,
            &metric,
            skip_input.event_payoff.as_ref(),
            &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
            &Strategy::BranchAndBound,
            None,
            &SimulationInput::default(),
        )
        .unwrap();
        assert_eq!(bounded.completion, Completion::Complete);
        assert_eq!(bounded.optimality, Optimality::Proven);
        assert_eq!(bounded.results, exhaustive.results, "TrySkip {metric:?}");
    }
    // Verify skipScoreRank=6 (RANK_S: base 500) actually paid more than MasterParameter default D (base 100).
    let best_pt: i128 = solve_physical(
        &skip_pool,
        &skip_req,
        &Metric::ClientEventPoints { event_id: EVENT },
        skip_input.event_payoff.as_ref(),
        &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
        &Strategy::BranchAndBound,
        None,
        &SimulationInput::default(),
    )
    .unwrap()
    .results[0]
        .expected_payoff
        .as_ref()
        .unwrap()
        .numerator
        .parse()
        .unwrap();
    assert!(best_pt >= 500, "skipScoreRank=S must pay at least 500 PT, got {best_pt}");
}

#[test]
fn arena_all_99_regulation_bounds_match_exhaustive() {
    let synth = fixture();
    let master = synth.master();
    let owned = roster(&mut Rng::new(13104), &master);
    let (mut chart, mut judgement_types) = short_chart(&mut Rng::new(13105), 8, false);
    for (i, note) in chart.notes.iter_mut().enumerate() {
        note.time_ms = 80 * (i as i32 + 1);
        note.note_type = 1;
    }
    chart.last_timing_note_ms = 640;
    judgement_types.fill(1);
    let fevers = vec![(160, 320)];
    let network = vec![RankConfirmation { frame: 48, range: 0, rank: 1, percent: 25 }];
    let input: ContextInput = serde_json::from_value(json!({
        "powerSnapshot": {"eventIds": [], "capturedJstTicks": 50},
        "resultClock": {"execution": "played", "savedStartJstTicks": 99, "serverNowJstTicks": 100},
        "eventPayoff": {
            "consumedCount": 1,
            "localEvents": [{"eventId": EVENT, "points": 0, "challengePoints": 0, "added": []}],
            "eventWindows": [{"eventId": EVENT, "startJstTicks": 90, "endJstTicks": 110}],
            "multiplayerScorePolicy": {"kind": "sameScore", "players": 5}
        }
    }))
    .unwrap();
    let mut ctx = input
        .resolve(&master, Scenario::Arena { live_music_id: 10, regulation_id: ARENA_ALL_REG }, Some(1004), &fevers)
        .unwrap();
    assert_eq!(ctx.resolved.power_music.music_type, 99);
    assert_eq!(ctx.resolved.skill_target_music_type, 99);
    ctx.rank_confirmations = Some(network.clone());
    let pool = ctx.pool(&master, &owned).unwrap();
    let rule = JustRule::new(&master, &ctx.gekisou).unwrap();
    let stream = JudgementStream::theoretical_best_gekisou(&chart, &judgement_types, &rule).unwrap();
    let req = SearchRequest {
        objective: Objective::LiveScore {
            score_id: 1004,
            chart,
            play: PlayInput::Stream { stream, judgement_types },
            event: false,
            exclude_snap_skills: false,
            gekisou: Some(GekisouObjective { seeds: SeedSet::List(vec![0]), fevers }),
        }
        .in_scenario(ctx),
        k: 5,
        constraints: Constraints { leader: Some(1), ..Default::default() },
        time_limit: None,
    };
    let exhaustive = solve_physical(
        &pool,
        &req,
        &Metric::Score,
        None,
        &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
        &Strategy::Exhaustive,
        Some(&network),
        &SimulationInput::default(),
    )
    .unwrap();
    let bounded = solve_physical(
        &pool,
        &req,
        &Metric::Score,
        None,
        &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
        &Strategy::BranchAndBound,
        Some(&network),
        &SimulationInput::default(),
    )
    .unwrap();
    assert_eq!(bounded.completion, Completion::Complete);
    assert_eq!(bounded.optimality, Optimality::Proven);
    assert!(bounded.telemetry.environment.bounds.compiled);
    assert_eq!(bounded.results, exhaustive.results);
}

#[test]
fn external_gekisou_delayed_confirmation_branch_and_bound_matches_exhaustive() {
    let synth = fixture();
    let master = synth.master();
    let owned = roster(&mut Rng::new(13106), &master);
    let (mut chart, mut judgement_types) = short_chart(&mut Rng::new(13107), 8, false);
    for (i, note) in chart.notes.iter_mut().enumerate() {
        note.time_ms = 80 * (i as i32 + 1);
        note.note_type = 1;
    }
    chart.last_timing_note_ms = 640;
    judgement_types.fill(1);
    for fevers in [vec![(160, 320)], vec![(100, 260), (100, 300)]] {
        check_delayed_external_ranges(&master, &owned, chart.clone(), judgement_types.clone(), fevers, true);
    }
    check_delayed_external_ranges(&master, &owned, chart, judgement_types, vec![(160, 320), (160, 640)], false);
}

fn check_delayed_external_ranges(
    master: &ournotes_sim::master::Master,
    owned: &ournotes_sim::cards::Roster,
    chart: ournotes_sim::live::skip::Chart,
    judgement_types: Vec<i32>,
    fevers: Vec<(i32, i32)>,
    late: bool,
) {
    let input: ContextInput = serde_json::from_value(json!({
        "powerSnapshot": {"eventIds": [], "capturedJstTicks": 50},
        "resultClock": {"execution": "played", "savedStartJstTicks": 99, "serverNowJstTicks": 100},
        "eventPayoff": {
            "consumedCount": 1,
            "localEvents": [{"eventId": EVENT, "points": 0, "challengePoints": 0, "added": []}],
            "eventWindows": [{"eventId": EVENT, "startJstTicks": 90, "endJstTicks": 110}],
            "multiplayerScorePolicy": {"kind": "sameScore", "players": 5}
        }
    }))
    .unwrap();
    let mut ctx = input.resolve(master, Scenario::Battle(10), Some(1004), &fevers).unwrap();
    let rule = JustRule::new(master, &ctx.gekisou).unwrap();
    let stream = JudgementStream::theoretical_best_gekisou(&chart, &judgement_types, &rule).unwrap();
    let delayed_frame = stream.frames.len().saturating_sub(fevers.len() + 1);
    let network: Vec<_> = (0..fevers.len())
        .map(|range| RankConfirmation { frame: if late { delayed_frame } else { 0 }, range, rank: 1, percent: 25 })
        .collect();
    ctx.rank_confirmations = Some(network.clone());
    let pool = ctx.pool(master, owned).unwrap();
    let req = SearchRequest {
        objective: Objective::LiveScore {
            score_id: 1004,
            chart,
            play: PlayInput::Stream { stream, judgement_types },
            event: false,
            exclude_snap_skills: false,
            gekisou: Some(GekisouObjective { seeds: SeedSet::List(vec![0]), fevers }),
        }
        .in_scenario(ctx),
        k: 5,
        constraints: Constraints { leader: Some(1), ..Default::default() },
        time_limit: None,
    };
    let exhaustive = solve_physical(
        &pool,
        &req,
        &Metric::Score,
        None,
        &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
        &Strategy::Exhaustive,
        Some(&network),
        &SimulationInput::default(),
    )
    .unwrap();
    let bounded = solve_physical(
        &pool,
        &req,
        &Metric::Score,
        None,
        &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
        &Strategy::BranchAndBound,
        Some(&network),
        &SimulationInput::default(),
    )
    .unwrap();
    assert_eq!(bounded.completion, Completion::Complete);
    assert_eq!(bounded.optimality, Optimality::Proven);
    assert_eq!(bounded.telemetry.environment.bounds.compiled, late, "{:?}", bounded.telemetry.environment.bounds);
    if !late {
        assert!(bounded.telemetry.environment.bounds.fallback.as_deref().is_some_and(|reason| {
            reason.contains("a confirmed rank bonus can be visible inside another range's frozen score")
        }));
    }
    assert_eq!(bounded.results, exhaustive.results);
}

#[test]
fn snap_condition_5022_branch_and_bound_matches_exhaustive() {
    let mut synth = fixture();
    extend_table(
        &mut synth,
        "MasterSkillCondition",
        vec![json!({
            "_id": 50220, "_conditionType": 5022, "_conditionValues": [],
            "_conditionTargetIDs": [], "_isPositive": true
        })],
    );
    extend_table(
        &mut synth,
        "MasterSkillConditionSet",
        vec![json!({"_id": 50220, "_group": 50220, "_conditionIds": [50220]})],
    );
    // Add two 5022-triggered support skills (one ONE_SHOT, one SUSTAINED) and assign them to Snaps.
    extend_table(
        &mut synth,
        "MasterSupportSkillEffect",
        vec![
            json!({
                "_id": 50221, "_supportSkillID": 50221, "_level": 1, "_skillTriggerType": 1,
                "_skillTriggerConditionGroup": 50220, "_skillEffectType": 2000, "_effectValue": 3000, "_activationTimeSecond": 0.4
            }),
            json!({
                "_id": 50222, "_supportSkillID": 50222, "_level": 1, "_skillTriggerType": 2,
                "_skillTriggerConditionGroup": 50220, "_skillEffectType": 2000, "_effectValue": 2500, "_activationTimeSecond": 0.0
            }),
        ],
    );
    set_column(&mut synth, "MasterSupportCard", &mut |row| {
        let id = row["_id"].as_i64().unwrap();
        if id == 1 {
            row["_supportSkillId01"] = json!(50221);
        } else if id == 2 {
            row["_supportSkillId01"] = json!(50222);
        }
    });
    let master = synth.master();
    let owned = roster(&mut Rng::new(13108), &master);
    let (mut chart, mut judgement_types) = short_chart(&mut Rng::new(13109), 8, false);
    for (i, note) in chart.notes.iter_mut().enumerate() {
        note.time_ms = 80 * (i as i32 + 1);
        note.note_type = 1;
    }
    chart.last_timing_note_ms = 640;
    judgement_types.fill(1);
    let input: ContextInput = serde_json::from_value(json!({
        "powerSnapshot": {"eventIds": [], "capturedJstTicks": 50}
    }))
    .unwrap();
    let ctx = input.resolve(&master, Scenario::Free(10), Some(1004), &[]).unwrap();
    let pool = ctx.pool(&master, &owned).unwrap();
    let stream = JudgementStream::theoretical_best(&chart);
    let req = SearchRequest {
        objective: Objective::LiveScore {
            score_id: 1004,
            chart,
            play: PlayInput::Stream { stream, judgement_types },
            event: false,
            exclude_snap_skills: false,
            gekisou: None,
        }
        .in_scenario(ctx),
        k: 5,
        constraints: Constraints { leader: Some(1), ..Default::default() },
        time_limit: None,
    };
    let exhaustive = solve_physical(
        &pool,
        &req,
        &Metric::Score,
        None,
        &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
        &Strategy::Exhaustive,
        None,
        &SimulationInput::default(),
    )
    .unwrap();
    let bounded = solve_physical(
        &pool,
        &req,
        &Metric::Score,
        None,
        &Limits { time_limit_ms: None, max_candidates: None, cache_entries: 32 },
        &Strategy::BranchAndBound,
        None,
        &SimulationInput::default(),
    )
    .unwrap();
    assert_eq!(bounded.completion, Completion::Complete);
    assert_eq!(bounded.optimality, Optimality::Proven);
    assert!(bounded.telemetry.environment.bounds.compiled);
    assert_eq!(bounded.results, exhaustive.results);
}
