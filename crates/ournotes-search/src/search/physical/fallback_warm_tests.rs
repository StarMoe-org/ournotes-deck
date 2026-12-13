//! Exact fallback regressions over a small synthetic unsupported-skill domain.

use crate::search::gate_tests::common::{self, Rng, replace_table, roster, set_column, synth_snaps};

use super::*;
use crate::search::{Constraints, PlayInput, budget::test_clock};
use ournotes_sim::{
    cards::Roster,
    live::{
        model::JudgementStream,
        skip::{Chart, ChartNote, SkillEvent},
    },
    master::Master,
};
use serde_json::json;

fn fixture() -> (Master, Roster, SearchRequest) {
    let mut synth = synth_snaps(&mut Rng::new(20261213), 8, 2, &[3]);
    set_column(&mut synth, "MasterMemberCard", &mut |row| {
        let id = row["_id"].as_i64().unwrap();
        row["_characterID"] = json!(if id >= 7 { id - 1 } else { id });
        row["_leaderSkillID"] = json!(0);
        row["_liveSkillID"] = json!(1);
        row["_gekisouSkillID"] = json!(0);
        row["_memberCardLevelGroup"] = json!(1);
        row["_cardType"] = json!(1);
        row["_bestMusicTagIDs"] = json!([]);
        let power = match id {
            6 => 8_000,
            7 => 12_000,
            8 => 50_000,
            _ => 1_000,
        };
        for stat in ["_performancePowerMax", "_technicPowerMax", "_visualPowerMax"] {
            row[stat] = json!(power);
        }
    });
    set_column(&mut synth, "MasterSupportCard", &mut |row| {
        row["_supportSkillId01"] = json!(0);
        row["_supportSkillId02"] = json!(0);
    });
    set_column(&mut synth, "MasterMemberCardLevel", &mut |row| {
        for stat in ["_performanceRate", "_technicRate", "_visualRate"] {
            row[stat] = json!(10_000);
        }
    });
    set_column(&mut synth, "MasterLiveMusicScore", &mut |row| {
        if row["_id"] == 1004 {
            row["_fullComboCount"] = json!(2);
        }
    });
    // Ordinary combo-score up is supported by the simulator, outside JointBounds' skill model.
    replace_table(
        &mut synth,
        "MasterLiveSkillEffect",
        json!([{
            "_id":1,"_liveSkillID":1,"_level":1,"_skillConditionGroup":0,
            "_skillEffectType":2002,"_effectValue":1_000,"_activationTimeSecond":5.0
        }]),
    );
    common::extend_table(
        &mut synth,
        "MasterSkillEffectSetting",
        vec![json!({"_id":2002,"_skillEffectType":2002,"_phase":2})],
    );
    let master = synth.master();
    let mut owned = roster(&mut Rng::new(20261214), &master);
    owned.player = Default::default();
    for member in &mut owned.members {
        member.level = Some(40);
        member.awake = 1;
        member.rank = 1;
        member.live_skill_level = 1;
    }
    let chart = Chart {
        notes: vec![ChartNote { id: 1, time_ms: 100, note_type: 1 }, ChartNote { id: 2, time_ms: 200, note_type: 1 }],
        skill_events: (0..5).map(|index| SkillEvent { index, time_ms: 0 }).collect(),
        converted_note_count: 2,
        last_timing_note_ms: 200,
    };
    let objective = Objective::LiveScore {
        score_id: 1004,
        play: PlayInput::Stream { stream: JudgementStream::theoretical_best(&chart), judgement_types: vec![1; 2] },
        chart,
        event: false,
        exclude_snap_skills: false,
        gekisou: None,
    };
    (
        master,
        owned,
        SearchRequest {
            objective,
            k: 1,
            constraints: Constraints {
                leader: Some(1),
                include_members: vec![2],
                exclude_members: vec![8],
                no_snaps: true,
                bindings: vec![(2, None)],
                ..Default::default()
            },
            time_limit: None,
        },
    )
}

fn solve(
    pool: &Pool,
    request: &SearchRequest,
    limits: &Limits,
    strategy: Strategy,
    aggregation: Aggregation,
) -> RecommendationOutcome {
    solve_physical_with_aggregation(
        pool,
        request,
        &Metric::Score,
        None,
        limits,
        &strategy,
        None,
        &SimulationInput::default(),
        aggregation,
    )
    .unwrap()
}

fn compile(pool: &Pool, request: &SearchRequest) -> crate::handler::ExecutionPlan {
    crate::handler::compile_execution(
        pool,
        request,
        &Metric::Score,
        None,
        None,
        &SimulationInput::default(),
        &Strategy::BranchAndBound,
        Aggregation::Expected,
    )
    .unwrap()
}

fn solve_compiled(
    pool: &Pool,
    request: &SearchRequest,
    limits: &Limits,
    plan: &crate::handler::ExecutionPlan,
) -> RecommendationOutcome {
    solve_physical_impl(
        pool,
        request,
        &Metric::Score,
        None,
        limits,
        &Strategy::BranchAndBound,
        None,
        &SimulationInput::default(),
        Aggregation::Expected,
        None,
        &[],
        Some(plan),
        Instant::now(),
        None,
        None,
    )
    .unwrap()
}

fn payoff(deck: &RecommendedDeck) -> i128 {
    deck.expected_payoff.as_ref().or(deck.objective_value.as_ref()).unwrap().numerator.parse().unwrap()
}

fn legal(pool: &Pool, request: &SearchRequest, outcome: &RecommendationOutcome) {
    let domain = crate::domain::CandidateDomain::build(pool, &request.constraints).unwrap();
    for result in &outcome.results {
        let deck = pool.deck(result.members, result.snaps, [0, 1, 2, 3, 4]).unwrap();
        let physical = PhysicalDeck { members: deck.members, snaps: deck.snaps };
        domain.check_fixed(pool, &physical).unwrap();
    }
}

#[test]
fn first_fallback_seed_beats_low_id_order_with_one_candidate_and_remains_unproven() {
    let (master, owned, request) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let limits = Limits { time_limit_ms: Some(4_000), max_candidates: Some(1), cache_entries: 0 };
    for aggregation in [Aggregation::Expected, Aggregation::Maximum] {
        let cold = solve(&pool, &request, &limits, Strategy::Exhaustive, aggregation);
        let seeded = solve(&pool, &request, &limits, Strategy::BranchAndBound, aggregation);
        assert_eq!(seeded.results.len(), 1);
        assert!(seeded.telemetry.environment.bounds.fallback.as_deref().unwrap().contains("2002"));
        assert!(!seeded.telemetry.environment.bounds.compiled);
        assert!(
            payoff(&seeded.results[0]) > payoff(&cold.results[0]),
            "{aggregation:?}: a single candidate must improve the weak low-ID first team"
        );
        assert!(seeded.results[0].members.contains(&7));
        assert_eq!(seeded.telemetry.leaves.visited, 1);
        assert_eq!(seeded.telemetry.incumbents.warm_start.evaluations, 1);
        assert_eq!(seeded.telemetry.environment.traversal, Traversal::Exhaustive);
        assert!(matches!(seeded.strategy, Strategy::BranchAndBound));
        assert_eq!(seeded.exit_reason, ExitReason::CandidateLimit);
        assert_eq!(seeded.optimality, Optimality::Unproven);
        assert!(!seeded.telemetry.proof.complete);
        assert!(seeded.telemetry.proof.global_upper_bound.is_none());
        legal(&pool, &request, &seeded);
    }
}

#[test]
fn unlimited_fallback_still_visits_every_team_and_matches_exhaustive_with_cache_disabled() {
    let (master, owned, mut request) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    request.k = 32; // All seven legal teams, including both cards of the sixth character separately.
    let limits = Limits { time_limit_ms: None, max_candidates: None, cache_entries: 0 };
    for aggregation in [Aggregation::Expected, Aggregation::Maximum] {
        let exhaustive = solve(&pool, &request, &limits, Strategy::Exhaustive, aggregation);
        let seeded = solve(&pool, &request, &limits, Strategy::BranchAndBound, aggregation);
        assert_eq!(exhaustive.results.len(), 7);
        assert_eq!(seeded.results, exhaustive.results);
        assert_eq!(seeded.telemetry.leaves.visited, 7, "seeds must not be reevaluated by traversal");
        assert!(seeded.telemetry.incumbents.warm_start.evaluations > 0);
        assert_eq!(seeded.exit_reason, ExitReason::Exhausted);
        assert_eq!(seeded.optimality, Optimality::Proven);
        assert!(seeded.telemetry.proof.complete);
        legal(&pool, &request, &seeded);
    }
}

#[test]
fn snap_constraints_filter_illegal_power_proposals_without_losing_exact_teams() {
    let (master, owned, mut request) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    request.k = 64;
    request.constraints.no_snaps = false;
    request.constraints.include_snaps = vec![1];
    request.constraints.exclude_snaps = vec![2];
    request.constraints.bindings = vec![(2, Some(1)), (3, None)];
    let limits = Limits { time_limit_ms: None, max_candidates: None, cache_entries: 0 };
    let exhaustive = solve(&pool, &request, &limits, Strategy::Exhaustive, Aggregation::Expected);
    let seeded = solve(&pool, &request, &limits, Strategy::BranchAndBound, Aggregation::Expected);
    assert!(!exhaustive.results.is_empty());
    assert_eq!(seeded.results, exhaustive.results);
    assert_eq!(seeded.telemetry.leaves.visited, exhaustive.telemetry.leaves.visited);
    assert!(seeded.telemetry.proof.complete);
    legal(&pool, &request, &seeded);
}

#[test]
fn zero_time_or_candidate_budget_does_not_start_power_seeding() {
    let (master, owned, request) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let plan = compile(&pool, &request);
    for (time_limit_ms, max_candidates, exit_reason) in
        [(Some(0), None, ExitReason::TimeLimit), (None, Some(0), ExitReason::CandidateLimit)]
    {
        let run = || {
            let limits = Limits { time_limit_ms, max_candidates, cache_entries: 0 };
            let outcome = solve_compiled(&pool, &request, &limits, &plan);
            assert!(outcome.results.is_empty());
            assert_eq!(outcome.telemetry.leaves.visited, 0);
            assert_eq!(outcome.telemetry.incumbents.warm_start.evaluations, 0);
            assert_eq!(outcome.exit_reason, exit_reason);
            assert!(!outcome.telemetry.proof.complete);
        };
        if time_limit_ms == Some(0) {
            run();
        } else {
            test_clock::with_expiry("table-member", 1, || {
                let before = test_clock::now().unwrap();
                run();
                assert_eq!(test_clock::now().unwrap(), before, "zero candidates must skip the Power solver");
            });
        }
    }
}

#[test]
fn power_preparation_and_verification_share_seed_budget_then_resume_global_budget() {
    let (master, owned, request) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let plan = compile(&pool, &request);
    // Two seconds tests the quarter share; eight seconds and no limit test the one-second cap.
    for time_limit_ms in [Some(2_000), Some(8_000), None] {
        for stage in ["table-member", "verify-candidate", "verify-finished"] {
            let limits = Limits { time_limit_ms, max_candidates: Some(1), cache_entries: 0 };
            test_clock::with_expiry(stage, 1, || {
                let before = test_clock::now().unwrap();
                let outcome = solve_compiled(&pool, &request, &limits, &plan);
                assert_eq!(test_clock::now().unwrap().duration_since(before), Duration::from_secs(1));
                assert_eq!(outcome.telemetry.incumbents.warm_start.evaluations, 0, "{stage}");
                assert_eq!(outcome.telemetry.leaves.visited, 1, "the seed timeout must leave time for traversal");
                assert_eq!(outcome.exit_reason, ExitReason::CandidateLimit);
                assert!(!outcome.telemetry.proof.complete);
            });
        }
    }
}

#[test]
fn exact_seed_evaluations_share_the_quarter_budget_and_resume_traversal_after_expiry() {
    let (master, owned, request) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let limits = Limits { time_limit_ms: Some(4_000), max_candidates: Some(2), cache_entries: 0 };
    let plan = compile(&pool, &request);
    test_clock::with_expiry("fallback-seed-evaluated", 1, || {
        let outcome = solve_compiled(&pool, &request, &limits, &plan);
        assert_eq!(outcome.telemetry.incumbents.warm_start.evaluations, 1);
        assert_eq!(outcome.telemetry.leaves.visited, 2);
        assert!(outcome.telemetry.nodes > 0, "the exhaustive traversal must resume after warmup");
        assert_eq!(outcome.exit_reason, ExitReason::CandidateLimit);
        assert!(!outcome.telemetry.proof.complete);
    });
}

#[test]
fn interrupted_exact_seed_is_revisited_before_the_exhaustive_proof_completes() {
    let (master, owned, mut request) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    request.k = 32;
    let limits = Limits { time_limit_ms: None, max_candidates: None, cache_entries: 0 };
    let exhaustive = solve(&pool, &request, &limits, Strategy::Exhaustive, Aggregation::Maximum);
    let mut plan = compile(&pool, &request);
    plan.aggregation = Aggregation::Maximum;
    let mut interrupted = false;
    let mut report = |outcome: RecommendationOutcome| {
        if !interrupted && outcome.telemetry.leaves.started > 0 {
            interrupted = true;
            // The progress hook runs inside the maximum scorer's cancellation check. Force its one-second seed
            // deadline to pass while the global budget stays unlimited, after exact simulation has started.
            std::thread::sleep(Duration::from_millis(1_050));
        }
    };
    let seeded = solve_physical_impl(
        &pool,
        &request,
        &Metric::Score,
        None,
        &limits,
        &Strategy::BranchAndBound,
        None,
        &SimulationInput::default(),
        Aggregation::Maximum,
        None,
        &[],
        Some(&plan),
        Instant::now(),
        Some(ProgressHook { interval: Duration::ZERO, report: &mut report }),
        None,
    )
    .unwrap();
    assert!(interrupted, "exercise expiry inside the exact scorer");
    assert_eq!(seeded.telemetry.leaves.partial, 1);
    assert_eq!(seeded.telemetry.incumbents.warm_start.evaluations, 0);
    assert_eq!(
        seeded.telemetry.leaves.visited,
        exhaustive.telemetry.leaves.visited + 1,
        "the interrupted seed must be revisited, including with candidate caching disabled"
    );
    assert_eq!(seeded.telemetry.leaves.evaluated, exhaustive.telemetry.leaves.evaluated);
    assert_eq!(seeded.results, exhaustive.results);
    assert!(seeded.telemetry.proof.complete);
    assert_eq!(seeded.exit_reason, ExitReason::Exhausted);
}
