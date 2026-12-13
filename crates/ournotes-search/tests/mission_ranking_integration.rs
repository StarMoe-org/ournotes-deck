//! Mission formation constraints and explicit Gekisou ranking reward integration.
#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::{Rng, Synth, extend_table, replace_table, roster, set_column, synth_snaps};
use ournotes_search::search::{
    Completion, Constraints, GekisouObjective, Objective, PlayInput, SearchRequest, SeedSet, solve_physical,
    solve_physical_with_aggregation,
};
use ournotes_search::types::{
    Aggregation, Fraction, Limits, Metric, MetricLevel, MetricTerm, Optimality, RecommendationRequest, SimulationInput,
    Strategy,
};
use ournotes_search::{engine, handler::build_card_pool};
use ournotes_sim::cards::Roster;
use ournotes_sim::data::DeckData;
use ournotes_sim::event::{compute_event_point_gain, gekisou_ranking_event_point};
use ournotes_sim::live::model::JudgementStream;
use ournotes_sim::scenario::{ContextInput, Scenario, validate_mission_live_deck};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const EVENT: i64 = 7;
const STAGE: i64 = 501;

fn fixture() -> Synth {
    let mut s = synth_snaps(&mut Rng::new(131501), 8, 0, &[]);
    set_column(&mut s, "MasterMemberCard", &mut |r| {
        let id = r["_id"].as_i64().unwrap();
        r["_characterID"] = json!(if id == 8 { 2 } else { id });
        r["_cardType"] = json!(if id == 7 { 2 } else { 1 });
        r["_leaderSkillID"] = json!(4);
        r["_liveSkillID"] = json!(1);
        r["_gekisouSkillID"] = json!(0);
    });
    set_column(&mut s, "MasterLiveMusic", &mut |r| {
        r["_musicType"] = json!(1);
        r["_liveScoreRankGroup"] = json!(1);
        r["_gekisouMission1"] = json!(1);
        r["_gekisouMission2"] = json!(1);
        r["_gekisouMission3"] = json!(1);
    });
    replace_table(
        &mut s,
        "MasterMissionLiveStage",
        json!([
            {"_id": STAGE, "_musicId": 10, "_characterIds": [2, 2], "_cardTypes": [1], "_liveMusicType": 99, "_gekisouMission1": 2},
            {"_id": STAGE + 1, "_musicId": 10, "_characterIds": [9], "_cardTypes": []},
            {"_id": STAGE + 2, "_musicId": 10, "_characterIds": [], "_cardTypes": []}
        ]),
    );
    replace_table(
        &mut s,
        "MasterEvent",
        json!([
            {"_id": EVENT, "_liveEventPointGroup": 1, "_gekisouLiveRankingEventPointGroup": 9}
        ]),
    );
    replace_table(
        &mut s,
        "MasterGekisouLiveRankingEventPoint",
        json!([
            {"_id": 1, "_eventGroup": 9, "_ranking": 1, "_value": 500},
            {"_id": 2, "_eventGroup": 9, "_ranking": 2, "_value": 50_000}
        ]),
    );
    replace_table(
        &mut s,
        "MasterEventEffect",
        json!([
            {"_id": 1, "_eventId": EVENT, "_eventBonusType": 0, "_resourceTypeConstraint": 2, "_memberCardId": 8,
             "_rank1EffectValue": 10_000, "_rank2EffectValue": 10_000, "_rank3EffectValue": 10_000, "_rank4EffectValue": 10_000, "_rank5EffectValue": 10_000}
        ]),
    );
    replace_table(
        &mut s,
        "MasterLiveScoreRank",
        json!([
            {"_id": 1, "_group": 1, "_liveScoreRank": 2, "_requiredScore": 0, "_battleLiveRequiredScore": 0}
        ]),
    );
    replace_table(&mut s, "MasterLiveEventPoint", json!([{"_id": 1, "_group": 1, "_scoreRank": 2, "_value": 100}]));
    replace_table(&mut s, "MasterLiveChallengePoint", json!([{"_id": 1, "_scoreRank": 2, "_value": 10}]));
    replace_table(
        &mut s,
        "MasterLiveMusicBoostBonus",
        json!([
            {"_id": 1, "_consumedLiveBoostCount": 1, "_eventPointRate": 5}
        ]),
    );
    extend_table(
        &mut s,
        "MasterLiveSettings",
        vec![
            json!({"_id": 20, "_key": "gekisou_luck_gauge_max", "_value": "140"}),
            json!({"_id": 21, "_key": "gekisou_luck_gauge_max_rush", "_value": "70"}),
            json!({"_id": 22, "_key": "gekisou_luck_rush_score_bonus_percent", "_value": "10"}),
        ],
    );
    s
}

fn data(s: &Synth) -> DeckData {
    let mut tables: serde_json::Map<String, Value> = s
        .tables
        .iter()
        .map(|(name, rows)| {
            let rows = rows.as_array().unwrap();
            let columns: Vec<_> = rows
                .iter()
                .flat_map(|r| r.as_object().unwrap().keys().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let values: Vec<Vec<Value>> = rows
                .iter()
                .map(|r| columns.iter().map(|key| r.get(key).cloned().unwrap_or(Value::Null)).collect())
                .collect();
            (name.clone(), json!({"columns": columns, "rows": values}))
        })
        .collect();
    common::every_table(&mut tables);
    DeckData::from_json(
        &json!({
            "format": "nnnotes.deck-data/1", "provenance": {"synthetic": true, "region": "jp"}, "master": tables,
            "charts": [{"scoreId": 1004,
                "notes": {"id": [1,2,3], "op": [1,1,1], "judgementType": [1,1,1], "timeMs": [100,200,300]},
                "skillEvents": {"timeMs": [0,50,100,150,200]},
                "fevers": {"startMs": [], "endMs": []}}]
        })
        .to_string(),
    )
    .unwrap()
}

fn request(data: &DeckData, scenario: Scenario) -> SearchRequest {
    let chart = data.chart(1004).unwrap();
    let context =
        ournotes_sim::scenario::ResolvedContext::resolve(&data.master, scenario, Some(1004), &[], vec![]).unwrap();
    SearchRequest {
        objective: Objective::LiveScore {
            score_id: 1004,
            play: PlayInput::Stream { stream: JudgementStream::theoretical_best(&chart), judgement_types: vec![1; 3] },
            chart,
            event: false,
            exclude_snap_skills: false,
            gekisou: Some(GekisouObjective { seeds: SeedSet::List(vec![0]), fevers: vec![] }),
        }
        .in_scenario(context),
        k: 100,
        constraints: Constraints { leader: Some(1), no_snaps: true, ..Default::default() },
        time_limit: None,
    }
}

fn solve(
    data: &DeckData,
    owned: &Roster,
    req: &SearchRequest,
    strategy: Strategy,
) -> ournotes_search::types::RecommendationOutcome {
    let pool = req.objective.context().unwrap().pool(&data.master, owned).unwrap();
    solve_physical(
        &pool,
        req,
        &Metric::Score,
        None,
        &Limits { time_limit_ms: None, ..Default::default() },
        &strategy,
        None,
        &SimulationInput::default(),
    )
    .unwrap()
}

#[test]
fn mission_stage_top_k_matches_simulator_filtered_complete_domain() {
    let data = data(&fixture());
    let owned = roster(&mut Rng::new(131502), &data.master);
    let unrestricted = request(&data, Scenario::Mission(10));
    let pool = unrestricted.objective.context().unwrap().pool(&data.master, &owned).unwrap();
    let stage = data.master.mission_live_stage(STAGE).unwrap();
    let oracle = solve(&data, &owned, &unrestricted, Strategy::Exhaustive)
        .results
        .into_iter()
        .filter(|r| {
            let members = r.members.map(|id| &pool.members[pool.member_index(id).unwrap()]);
            validate_mission_live_deck(stage, &members).is_ok()
        })
        .collect::<Vec<_>>();
    assert_eq!(oracle.len(), 8);
    assert!(oracle.iter().any(|r| r.members.contains(&2)));
    assert!(oracle.iter().any(|r| r.members.contains(&8)));
    let mut req = request(&data, Scenario::MissionStage(STAGE));
    for strategy in [Strategy::Exhaustive, Strategy::BranchAndBound] {
        for k in [1, 5, 100] {
            req.k = k;
            let outcome = solve(&data, &owned, &req, strategy.clone());
            assert_eq!(outcome.completion, Completion::Complete);
            assert_eq!(outcome.optimality, Optimality::Proven);
            assert_eq!(outcome.results, oracle[..k.min(oracle.len())]);
        }
    }
    req.k = 100;
    req.objective = request(&data, Scenario::MissionStage(STAGE + 1)).objective;
    assert!(solve(&data, &owned, &req, Strategy::BranchAndBound).results.is_empty());
}

fn payoff(ranking: i32) -> ContextInput {
    serde_json::from_value(json!({
        "powerSnapshot": {"eventIds": []},
        "resultClock": {"execution": "played", "serverNowJstTicks": 100},
        "eventPayoff": {"consumedCount": 1, "localEvents": [{"eventId": EVENT, "points": 0, "challengePoints": 0, "added": []}],
            "eventWindows": [{"eventId": EVENT, "startJstTicks": 0}], "extraEventPoint": 17, "gekisouRanking": ranking}
    })).unwrap()
}

#[test]
fn simultaneous_held_events_settle_each_ranking_group_and_member_bonus_once() {
    use ournotes_sim::event::LocalEvent;

    const OTHER: i64 = 8;
    const ENDED: i64 = 9;
    let mut s = fixture();
    extend_table(
        &mut s,
        "MasterEvent",
        vec![
            json!({"_id": OTHER, "_liveEventPointGroup": 2, "_gekisouLiveRankingEventPointGroup": 10}),
            json!({"_id": ENDED, "_liveEventPointGroup": 1, "_gekisouLiveRankingEventPointGroup": 9}),
        ],
    );
    extend_table(&mut s, "MasterLiveEventPoint", vec![json!({"_id": 2, "_group": 2, "_scoreRank": 2, "_value": 80})]);
    extend_table(
        &mut s,
        "MasterGekisouLiveRankingEventPoint",
        vec![json!({"_id": 3, "_eventGroup": 10, "_ranking": 2, "_value": 40})],
    );
    extend_table(
        &mut s,
        "MasterEventEffect",
        vec![
            json!({"_id": 2, "_eventId": OTHER, "_eventBonusType": 0, "_resourceTypeConstraint": 2, "_memberCardId": 2,
            "_rank1EffectValue": 5000, "_rank2EffectValue": 5000, "_rank3EffectValue": 5000,
            "_rank4EffectValue": 5000, "_rank5EffectValue": 5000}),
        ],
    );
    let data = data(&s);
    let owned = roster(&mut Rng::new(131506), &data.master);
    let input: ContextInput = serde_json::from_value(json!({
        "powerSnapshot": {"eventIds": []},
        "resultClock": {"execution": "played", "serverNowJstTicks": 100},
        "eventPayoff": {"consumedCount": 1, "extraEventPoint": 17, "gekisouRanking": 2,
            "eventWindows": [
                {"eventId": OTHER, "startJstTicks": 100},
                {"eventId": ENDED, "startJstTicks": 0, "endJstTicks": 100},
                {"eventId": EVENT, "startJstTicks": 0}
            ],
            "localEvents": [
                {"eventId": EVENT, "points": 200_000, "challengePoints": i32::MAX, "added": [11]},
                {"eventId": ENDED, "points": 99, "challengePoints": 88, "added": [22]},
                {"eventId": OTHER, "points": 31, "challengePoints": 41, "added": [33]}
            ]}
    }))
    .unwrap();
    let context = input.resolve(&data.master, Scenario::MissionStage(STAGE), Some(1004), &[]).unwrap();
    let pool = context.pool(&data.master, &owned).unwrap();
    let payoff = input.event_payoff.unwrap();
    let initial = payoff.local_events.clone();
    // Card 2 gives OTHER +50%, card 8 gives EVENT +100%. Group 9's 50,000 wraps to -179,496 or 70,503
    // after scaling, while group 10's 40 pays 300 or 200. The flat 17 applies once per held event.
    for (card, event_gain, other_gain) in [(2, -178_979, 917), (8, 71_520, 617)] {
        let deck = pool.deck([card, 3, 1, 4, 5], [None; 5], [0, 1, 2, 3, 4]).unwrap();
        for target in [EVENT, OTHER] {
            let preview = context.preview_event_points(&pool, &deck, &payoff, target, 0).unwrap();
            assert_eq!(preview.points, [(OTHER, other_gain), (EVENT, event_gain)]);
            assert_eq!(preview.challenge_points, [(OTHER, 50), (EVENT, 50)]);
            assert!(preview.missing_point_rows.is_empty());
            assert_eq!(
                preview.local_events,
                [
                    LocalEvent {
                        event_id: EVENT,
                        points: 200_000 + event_gain,
                        challenge_points: i32::MIN + 49,
                        added: vec![11, event_gain],
                    },
                    initial[1].clone(),
                    LocalEvent {
                        event_id: OTHER,
                        points: 31 + other_gain,
                        challenge_points: 91,
                        added: vec![33, other_gain],
                    },
                ]
            );
        }
    }
    assert_eq!(payoff.local_events, initial);
}

#[test]
fn explicit_final_ranking_settles_wrapping_reward_for_each_deck_and_proves_complete_top_k() {
    let data = data(&fixture());
    let owned = roster(&mut Rng::new(131503), &data.master);
    for ranking in [1, 2, 0, -1, 99] {
        let input = payoff(ranking);
        let context = input.resolve(&data.master, Scenario::MissionStage(STAGE), Some(1004), &[]).unwrap();
        let pool = context.pool(&data.master, &owned).unwrap();
        let mut req = request(&data, Scenario::MissionStage(STAGE));
        let Objective::InScenario { objective, .. } = req.objective else { panic!("context required") };
        req.objective = (*objective).in_scenario(context.clone());
        let metric = Metric::ClientEventPoints { event_id: EVENT };
        let limits = Limits { time_limit_ms: None, ..Default::default() };
        let exhaustive = solve_physical(
            &pool,
            &req,
            &metric,
            input.event_payoff.as_ref(),
            &limits,
            &Strategy::Exhaustive,
            None,
            &SimulationInput::default(),
        )
        .unwrap();
        assert_eq!(exhaustive.results.len(), 8);
        for r in &exhaustive.results {
            let bonus = if r.members.contains(&8) { 10_000 } else { 0 };
            let ranking_point = gekisou_ranking_event_point(&data.master, EVENT, ranking, bonus, 5).unwrap();
            let expected = compute_event_point_gain(100, bonus, 5, ranking_point, 17);
            let value = r.expected_payoff.as_ref().unwrap();
            assert_eq!(
                value.numerator.parse::<i128>().unwrap(),
                i128::from(expected) * value.denominator.parse::<i128>().unwrap()
            );
        }
        for k in [1, 5, 100] {
            req.k = k;
            let bounded = solve_physical(
                &pool,
                &req,
                &metric,
                input.event_payoff.as_ref(),
                &limits,
                &Strategy::BranchAndBound,
                None,
                &SimulationInput::default(),
            )
            .unwrap();
            assert_eq!(bounded.completion, Completion::Complete);
            assert_eq!(bounded.optimality, Optimality::Proven);
            assert_eq!(bounded.results, exhaustive.results[..k.min(8)]);
            assert!(bounded.telemetry.environment.bounds.fallback.as_deref().unwrap().contains("ranking"));
        }
    }
}

#[test]
fn signed_later_ranking_levels_preserve_complete_lexicographic_top_k() {
    use std::collections::BTreeMap;

    fn exact(value: &Fraction) -> (i128, i128) {
        (value.numerator.parse().unwrap(), value.denominator.parse().unwrap())
    }

    let data = data(&fixture());
    let owned = roster(&mut Rng::new(131503), &data.master);
    let input = payoff(2);
    let context = input.resolve(&data.master, Scenario::MissionStage(STAGE), Some(1004), &[]).unwrap();
    let pool = context.pool(&data.master, &owned).unwrap();
    let mut req = request(&data, Scenario::MissionStage(STAGE));
    let Objective::InScenario { objective, .. } = req.objective else { panic!("context required") };
    req.objective = (*objective).in_scenario(context);
    let limits = Limits { time_limit_ms: None, ..Default::default() };
    let terms = [Metric::ClientChallengePoints { event_id: EVENT }, Metric::ClientEventPoints { event_id: EVENT }];
    let combined = |levels: &[&[(usize, u32)]]| Metric::Combined {
        levels: levels
            .iter()
            .map(|level| {
                MetricLevel::new(
                    level.iter().map(|&(term, weight)| MetricTerm { metric: terms[term].clone(), weight }).collect(),
                )
            })
            .collect(),
    };
    let specifications: Vec<Vec<&[(usize, u32)]>> =
        vec![vec![&[(0, 1)], &[(1, 1)]], vec![&[(0, 1)], &[(0, 3), (1, 2)], &[(1, 3)]], vec![&[(1, 1)], &[(0, 1)]]];
    for aggregation in [Aggregation::Expected, Aggregation::Maximum] {
        // The oracle evaluates each primitive separately, without combined folding or unfolding.
        let standalone: Vec<_> = terms
            .iter()
            .map(|term| {
                solve_physical_with_aggregation(
                    &pool,
                    &req,
                    term,
                    input.event_payoff.as_ref(),
                    &limits,
                    &Strategy::Exhaustive,
                    None,
                    &SimulationInput::default(),
                    aggregation,
                )
                .unwrap()
            })
            .collect();
        let values: Vec<BTreeMap<_, _>> = standalone
            .iter()
            .map(|outcome| {
                assert_eq!(outcome.completion, Completion::Complete);
                assert_eq!(outcome.optimality, Optimality::Proven);
                assert_eq!(outcome.results.len(), 8);
                outcome
                    .results
                    .iter()
                    .map(|row| {
                        let payoff = row.expected_payoff.as_ref().or(row.objective_value.as_ref()).unwrap();
                        ((row.members, row.snaps, row.power), exact(payoff))
                    })
                    .collect()
            })
            .collect();
        assert_eq!(gekisou_ranking_event_point(&data.master, EVENT, 2, 0, 5).unwrap(), -179_496);
        assert!(values[1].iter().any(|((members, _, _), &(numerator, denominator))| {
            !members.contains(&8) && numerator == -178_979 * denominator
        }));
        for specification in &specifications {
            let metric = combined(specification);
            let mut oracle: Vec<_> = values[0]
                .iter()
                .map(|(team, &(_, denominator))| {
                    let sums = specification
                        .iter()
                        .map(|level| {
                            level
                                .iter()
                                .map(|&(term, weight)| {
                                    let (numerator, term_denominator) = values[term][team];
                                    assert_eq!(term_denominator, denominator);
                                    numerator * i128::from(weight)
                                })
                                .sum::<i128>()
                        })
                        .collect::<Vec<_>>();
                    (*team, sums, denominator)
                })
                .collect();
            oracle.sort_by(|(a, x, _), (b, y, _)| y.cmp(x).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
            for strategy in [Strategy::Exhaustive, Strategy::BranchAndBound] {
                for k in [1, 5, 100] {
                    let mut request = req.clone();
                    request.k = k;
                    let result = solve_physical_with_aggregation(
                        &pool,
                        &request,
                        &metric,
                        input.event_payoff.as_ref(),
                        &limits,
                        &strategy,
                        None,
                        &SimulationInput::default(),
                        aggregation,
                    )
                    .unwrap();
                    assert_eq!(result.completion, Completion::Complete);
                    assert_eq!(result.optimality, Optimality::Proven);
                    assert_eq!(result.results.len(), k.min(oracle.len()));
                    for (row, (team, levels, denominator)) in result.results.iter().zip(&oracle) {
                        assert_eq!((row.members, row.snaps, row.power), *team);
                        let payoff = row.expected_payoff.as_ref().or(row.objective_value.as_ref()).unwrap();
                        assert_eq!(exact(payoff), (levels[0], *denominator));
                        for (actual, &expected) in row.level_payoffs.as_ref().unwrap().iter().zip(levels) {
                            assert_eq!(exact(actual), (expected, *denominator));
                        }
                        let term_payoffs = row.term_payoffs.as_ref().unwrap();
                        for (actual, &(term, _)) in term_payoffs.iter().zip(specification.iter().flat_map(|l| l.iter()))
                        {
                            assert_eq!(exact(actual.as_ref().unwrap()), values[term][team]);
                        }
                        assert_eq!(
                            row.best_order.as_ref().unwrap().payoff.parse::<i128>().unwrap() * denominator,
                            levels[0]
                        );
                        for &(_, _, payoff) in &row.order_outcomes {
                            assert_eq!(payoff * denominator, levels[0]);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn certified_luck_rejects_signed_ranking_only_in_later_combined_levels() {
    let mut s = fixture();
    set_column(&mut s, "MasterLiveMusic", &mut |row| row["_gekisouMission1"] = json!(2));
    let mut data = data(&s);
    data.charts[0].fevers.push((100, 250));
    let owned = roster(&mut Rng::new(131507), &data.master);
    let mut req: RecommendationRequest = serde_json::from_value(json!({
        "format": ournotes_search::types::REQUEST_FORMAT,
        "execution": {"kind": "live", "scoreId": 1004, "gekisou": true, "play": {"kind": "theoreticalBest"}},
        "scenario": {"kind": "missionStage", "missionLiveStageId": STAGE},
        "context": payoff(2),
        "metric": {"kind": "combined", "levels": [
            {"terms": [{"metric": {"kind": "clientChallengePoints", "eventId": EVENT}, "weight": 1}]},
            {"terms": [{"metric": {"kind": "clientEventPoints", "eventId": EVENT}, "weight": 1}]}
        ]},
        "constraints": {"leader": 1, "noSnaps": true}, "limits": {"timeLimitMs": null}
    }))
    .unwrap();
    // The same lottery allows a signed primary level, or a secondary event metric without ranking.
    let mut primary = req.clone();
    let Metric::Combined { levels } = &mut primary.metric else { unreachable!() };
    levels.swap(0, 1);
    let mut unsigned = req.clone();
    unsigned.context.as_mut().unwrap().event_payoff.as_mut().unwrap().gekisou_ranking = None;
    for aggregation in [Aggregation::Expected, Aggregation::Maximum] {
        req.aggregation = aggregation;
        let error = build_card_pool(&data, &owned, &req).err().expect("signed secondary ranking must be rejected");
        assert!(
            matches!(&error, ournotes_sim::Error::Unsupported(message)
                if message.contains("signed ranking") && message.contains("later combined levels")
                    && message.contains("certified LUCK")),
            "{aggregation:?}: {error}"
        );
        for control in [&mut primary, &mut unsigned] {
            control.aggregation = aggregation;
            build_card_pool(&data, &owned, control).unwrap();
        }
    }
}

#[test]
fn typed_stage_request_parses_and_fixed_deck_rejects_invalid_formation() {
    let data = data(&fixture());
    let owned = roster(&mut Rng::new(131504), &data.master);
    let req: RecommendationRequest = serde_json::from_value(json!({
        "format": ournotes_search::types::REQUEST_FORMAT,
        "execution": {"kind": "live", "scoreId": 1004, "gekisou": true, "play": {"kind": "theoreticalBest"}},
        "scenario": {"kind": "missionStage", "missionLiveStageId": STAGE}, "metric": {"kind": "score"},
        "constraints": {"leader": 1, "noSnaps": true}, "limits": {"timeLimitMs": null}
    }))
    .unwrap();
    let built = build_card_pool(&data, &owned, &req).unwrap();
    assert_eq!(built.domain().members().len(), 7);
    let outcome = engine::recommend(&data, &owned, &req).unwrap();
    assert_eq!(outcome.optimality, Optimality::Proven);
    assert!(outcome.results.iter().all(|r| r.members.contains(&2) || r.members.contains(&8)));
    let error = ournotes_search::auxiliary::evaluate_built(&built, [3, 4, 1, 5, 6], [None; 5]).unwrap_err();
    assert!(error.to_string().contains("constraints"));
    let error = ournotes_search::auxiliary::evaluate_built(&built, [2, 4, 1, 5, 7], [None; 5]).unwrap_err();
    assert!(error.to_string().contains("constraints"));
}

#[test]
fn absent_final_ranking_preserves_previous_points_and_bounds() {
    let data = data(&fixture());
    let owned = roster(&mut Rng::new(131505), &data.master);
    let mut input = payoff(0);
    input.event_payoff.as_mut().unwrap().gekisou_ranking = None;
    let context = input.resolve(&data.master, Scenario::MissionStage(STAGE), Some(1004), &[]).unwrap();
    let pool = context.pool(&data.master, &owned).unwrap();
    let mut req = request(&data, Scenario::MissionStage(STAGE));
    let Objective::InScenario { objective, .. } = req.objective else { panic!("context required") };
    req.objective = (*objective).in_scenario(context);
    let metric = Metric::ClientEventPoints { event_id: EVENT };
    let limits = Limits { time_limit_ms: None, ..Default::default() };
    let bounded = solve_physical(
        &pool,
        &req,
        &metric,
        input.event_payoff.as_ref(),
        &limits,
        &Strategy::BranchAndBound,
        None,
        &SimulationInput::default(),
    )
    .unwrap();
    let oracle = solve_physical(
        &pool,
        &req,
        &metric,
        input.event_payoff.as_ref(),
        &limits,
        &Strategy::Exhaustive,
        None,
        &SimulationInput::default(),
    )
    .unwrap();
    assert_eq!(bounded.results, oracle.results);
    assert_eq!(bounded.optimality, Optimality::Proven);
    assert!(bounded.telemetry.environment.bounds.compiled);
    for r in &bounded.results {
        let expected = if r.members.contains(&8) { 1017 } else { 517 };
        let value = r.expected_payoff.as_ref().unwrap();
        assert_eq!(value.numerator.parse::<i128>().unwrap(), expected * value.denominator.parse::<i128>().unwrap());
    }
}

fn account(data: &DeckData) -> Value {
    json!({
        "format": "ournotes.account/1", "datasetId": data.sha256, "server": "jp", "revision": "stage-ranking-test",
        "coverage": {"_player._memberCards": "complete", "_player._supportCards": "complete", "_player._characters": "complete", "_player._bandItems": "complete",
            "_player._memory._musicGroups": "complete", "_player._memory._members": "complete", "_player._memory._supports": "complete"},
        "assumptions": [], "declared": {"_vip": {"_rank": 1}},
        "account": {"_player": {"_memberCards": (1..=8).map(|id| json!({"_masterId": id, "_exp": 0, "_awakeCount": 1, "_rank": 1, "_liveSkillLevel": 1, "_performanceSkillLevel": 1})).collect::<Vec<_>>(),
            "_supportCards": [], "_characters": [], "_bandItems": [], "_memory": {"_musicGroups": [], "_members": [], "_supports": []}}}
    })
}

#[test]
fn account_request_selects_stage_and_explicit_final_ranking_and_rejects_ambiguous_song() {
    let mut s = fixture();
    set_column(&mut s, "MasterCharacterRank", &mut |row| {
        row["_exp"] = json!((row["_rank"].as_i64().unwrap() - 1) * 100);
    });
    replace_table(
        &mut s,
        "MasterMemberCardLevelLimit",
        Value::Array(
            (1..=5)
                .map(|rarity| json!({"_id": rarity, "_rarity": rarity, "_awakeCount": 1, "_limitLevel": 40}))
                .collect(),
        ),
    );
    let data = data(&s);
    let account = account(&data).to_string();
    let mut req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "missionLive", "missionLiveStageId": STAGE, "difficulty": "expert"},
        "metric": {"kind": "eventPoints", "eventId": EVENT, "consumption": 1},
        "eventContext": {"rewardProjection": true, "resultClock": {"kind": "played", "serverNowJstTicks": 100},
            "eventWindows": [{"eventId": EVENT, "startJstTicks": 0}], "gekisouRanking": 1},
        "constraints": {"leader": 1, "noSnaps": true}, "k": 100, "limits": {"timeLimitMs": null}
    });
    let answer = engine::recommend_account(&data, &account, &req.to_string(), None);
    assert_eq!(
        answer.status,
        ournotes_search::recommendation::Status::Ok,
        "{:?} missing={:?}",
        answer.errors,
        answer.missing
    );
    let result = answer.result.as_ref().unwrap();
    assert!(result.optimality.proven);
    assert_eq!(result.teams.len(), 8);
    assert_eq!(result.goal["missionLiveStageId"], STAGE);
    for team in &result.teams {
        assert!(!team.layout.members.contains(&7));
        assert!(team.layout.members.contains(&2) || team.layout.members.contains(&8));
    }
    req["goal"]["musicId"] = json!(10);
    let answer = engine::recommend_account(&data, &account, &req.to_string(), None);
    assert_eq!(answer.status, ournotes_search::recommendation::Status::Invalid);
    assert!(answer.errors.iter().any(|error| error.path == "goal.missionLiveStageId"));
}
