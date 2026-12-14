#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::{Rng, roster, short_chart, synth_snaps};
use ournotes_search::search::{
    Completion, Constraints, Objective, PlayInput, SearchRequest, solve_physical_with_aggregation,
};
use ournotes_search::types::{
    Aggregation, ExitReason, Limits, Metric, Optimality, RecommendationOutcome, SimulationInput, Strategy,
};
use ournotes_sim::live::model::JudgementStream;
use ournotes_sim::pool::Pool;

fn large_choice_fixture() -> (ournotes_sim::master::Master, ournotes_sim::cards::Roster, SearchRequest) {
    let mut master = synth_snaps(&mut Rng::new(44_901), 5, 25, &[11]).master();
    for member in &mut master.member_cards {
        member.character_id = member.id;
        member.leader_skill_id = 4;
        member.performance_power_max = 8_000;
        member.technic_power_max = 8_000;
        member.visual_power_max = 8_000;
    }
    for snap in &mut master.support_cards {
        snap.rarity = 3;
        snap.card_type = 1;
        snap.character_ids.clear();
        snap.performance_power_max = 500;
        snap.technic_power_max = 500;
        snap.visual_power_max = 500;
    }
    master.reindex().unwrap();
    let mut owned = roster(&mut Rng::new(44_902), &master);
    for member in &mut owned.members {
        member.level = Some(1);
        member.awake = 1;
        member.rank = 1;
        member.live_skill_level = 1;
    }
    for snap in &mut owned.snaps {
        snap.level = Some(1);
        snap.rank = 1;
    }
    owned.player = Default::default();
    let (chart, judgement_types) = short_chart(&mut Rng::new(44_903), 2, false);
    let request = SearchRequest {
        objective: Objective::LiveScore {
            score_id: 1004,
            play: PlayInput::Stream { stream: JudgementStream::theoretical_best(&chart), judgement_types },
            chart,
            event: false,
            exclude_snap_skills: false,
            gekisou: None,
        },
        k: 5,
        constraints: Constraints {
            leader: Some(1),
            include_members: vec![2, 3, 4, 5],
            bindings: (1..=4).map(|id| (id, Some(id))).collect(),
            ..Default::default()
        },
        time_limit: None,
    };
    (master, owned, request)
}

fn run(
    master: &ournotes_sim::master::Master,
    owned: &ournotes_sim::cards::Roster,
    request: &SearchRequest,
    strategy: Strategy,
    limits: Limits,
) -> RecommendationOutcome {
    let pool = Pool::new(master, owned).unwrap();
    solve_physical_with_aggregation(
        &pool,
        request,
        &Metric::Score,
        None,
        &limits,
        &strategy,
        None,
        &SimulationInput::default(),
        Aggregation::Maximum,
    )
    .unwrap()
}

#[test]
fn large_choice_maximum_route_matches_exhaustive_and_preserves_constrained_ties() {
    let (master, owned, request) = large_choice_fixture();
    let limits = Limits { time_limit_ms: None, max_candidates: None, cache_entries: 0 };
    let exhaustive = run(&master, &owned, &request, Strategy::Exhaustive, limits.clone());
    let bounded = run(&master, &owned, &request, Strategy::BranchAndBound, limits);

    assert_eq!(exhaustive.completion, Completion::Complete);
    assert_eq!(bounded.completion, Completion::Complete);
    assert_eq!(bounded.optimality, Optimality::Proven);
    assert_eq!(bounded.results, exhaustive.results);
    assert_eq!(bounded.telemetry.environment.bounds.choices, 5 * 26);
    assert!(
        bounded
            .results
            .windows(2)
            .all(|pair| { pair[0].objective_value == pair[1].objective_value && pair[0].power == pair[1].power })
    );
    assert!(bounded.results.iter().all(|result| result.members == [2, 3, 1, 4, 5]));
    assert!(bounded.results.iter().all(|result| {
        result.snaps[0] == Some(2)
            && result.snaps[1] == Some(3)
            && result.snaps[2] == Some(1)
            && result.snaps[3] == Some(4)
    }));
}

#[test]
fn large_choice_maximum_timeout_keeps_partial_proof_unproven() {
    let (master, owned, request) = large_choice_fixture();
    let stopped = run(
        &master,
        &owned,
        &request,
        Strategy::BranchAndBound,
        Limits { time_limit_ms: Some(0), max_candidates: None, cache_entries: 0 },
    );

    assert_eq!(stopped.completion, Completion::TimedOut);
    assert_eq!(stopped.exit_reason, ExitReason::TimeLimit);
    assert_eq!(stopped.optimality, Optimality::Unproven);
    assert!(stopped.results.is_empty());
}
