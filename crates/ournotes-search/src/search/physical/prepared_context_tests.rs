//! Request preparation stays separate from the public, correctness-first context oracle.
use super::*;
use crate::search::gate_tests::common::{
    Rng, extend_table, replace_table, roster, set_column, short_chart, synth_snaps,
};
use crate::search::{Constraints, GekisouObjective, PlayInput, SeedSet};
use ournotes_sim::cards::Roster;
use ournotes_sim::live::model::{JudgementStream, JustRule};
use ournotes_sim::master::Master;
use ournotes_sim::replay::RankConfirmation;
use ournotes_sim::scenario::{ResolvedContext, Scenario};
use serde_json::json;
use std::hint::black_box;

fn fixture() -> (Master, Roster) {
    let mut data = synth_snaps(&mut Rng::new(42_061), 7, 2, &[3, 5, 6]);
    set_column(&mut data, "MasterMemberCard", &mut |row| {
        row["_characterID"] = row["_id"].clone();
        row["_leaderSkillID"] = json!(4);
        row["_liveSkillID"] = json!(1 + row["_id"].as_i64().unwrap() % 3);
    });
    set_column(&mut data, "MasterLiveMusic", &mut |row| {
        row["_gekisouMission1"] = json!(1);
        row["_gekisouMission2"] = json!(3);
        row["_gekisouMission3"] = json!(1);
    });
    extend_table(
        &mut data,
        "MasterLiveSettings",
        vec![
            json!({"_id":20,"_key":"gekisou_luck_gauge_max","_value":"140"}),
            json!({"_id":21,"_key":"gekisou_luck_gauge_max_rush","_value":"70"}),
            json!({"_id":22,"_key":"gekisou_luck_rush_score_bonus_percent","_value":"10"}),
        ],
    );
    replace_table(
        &mut data,
        "MasterLiveGekisouRankingScoreBonus",
        json!(
            (1..=3)
                .flat_map(|pattern| (1..=3).flat_map(move |count| (1..=5).map(move |rank| {
                    json!({"_id":pattern*100+count*10+rank,"_missionPattern":pattern,"_count":count,"_rank":rank,
                "_scoreBonusPercent":if rank == 1 { 25 } else { 7 }})
                })))
                .collect::<Vec<_>>()
        ),
    );
    replace_table(&mut data, "MasterChallengeMusic", json!([{"_id":70,"_eventId":7,"_liveMusicId":10,"_musicType":4}]));
    replace_table(
        &mut data,
        "MasterArenaLeagueRegulation",
        json!([{"_id":80,"_leagueId":1,"_liveMusicType":99,
            "_gekisouMission1":3,"_gekisouMission2":1,"_gekisouMission3":1}]),
    );
    let master = data.master();
    let owned = roster(&mut Rng::new(42_062), &master);
    (master, owned)
}

fn request(master: &Master, scene: Scenario, notes: usize) -> SearchRequest {
    let (mut chart, mut judgement_types) = short_chart(&mut Rng::new(42_063), notes, true);
    for (i, note) in chart.notes.iter_mut().enumerate() {
        note.time_ms = 80 * (i as i32 + 1);
        note.note_type = 1;
    }
    for (i, event) in chart.skill_events.iter_mut().enumerate() {
        event.time_ms = 100 * i as i32;
    }
    chart.last_timing_note_ms = notes as i32 * 80;
    judgement_types.fill(1);
    let fevers = if scene.is_gekisou() { vec![(160, 320), (400, 640)] } else { Vec::new() };
    let mut context = ResolvedContext::resolve(master, scene, Some(1004), &fevers, vec![]).unwrap();
    if scene.is_multiplayer_venue() {
        context.rank_confirmations = Some(vec![
            RankConfirmation { frame: 48, range: 0, rank: 2, percent: 17 },
            RankConfirmation { frame: 72, range: 1, rank: 1, percent: 31 },
        ]);
    }
    let mut stream = if scene.is_gekisou() {
        JudgementStream::theoretical_best_gekisou_at_fps(
            &chart,
            &judgement_types,
            &JustRule::new(master, &context.gekisou).unwrap(),
            90,
        )
        .unwrap()
    } else {
        JudgementStream::theoretical_best(&chart)
    };
    // Exercise normalization, damage, conversion and non-default delta times.
    stream.base_seed = if scene.is_gekisou() { 0 } else { -731 };
    stream.assist = true;
    for (i, row) in stream.judged.iter_mut().enumerate() {
        if i % 5 == 0 {
            row[2] = 1;
        } else if i % 5 == 1 {
            row[2] = 4;
        }
    }
    SearchRequest {
        objective: Objective::LiveScore {
            score_id: 1004,
            chart,
            play: PlayInput::Stream { stream, judgement_types },
            event: false,
            exclude_snap_skills: false,
            // Empty legacy seeds are intentionally irrelevant to native expectation.
            gekisou: scene.is_gekisou().then(|| GekisouObjective { seeds: SeedSet::List(vec![]), fevers }),
        }
        .in_scenario(context),
        k: 100,
        constraints: Constraints { leader: Some(3), ..Default::default() },
        time_limit: None,
    }
}

fn teams() -> [PhysicalDeck; 4] {
    [
        PhysicalDeck { members: [0, 1, 2, 3, 4], snaps: [None; 5] },
        PhysicalDeck { members: [0, 1, 2, 3, 5], snaps: [Some(0), None, None, None, None] },
        PhysicalDeck { members: [0, 4, 2, 5, 6], snaps: [None, Some(1), Some(0), None, None] },
        PhysicalDeck { members: [6, 5, 2, 4, 0], snaps: [None, None, Some(1), Some(0), None] },
    ]
}

fn with_engine<T>(
    pool: &Pool,
    request: &SearchRequest,
    simulation: &SimulationInput,
    f: impl FnOnce(&mut Engine<'_, '_>) -> T,
) -> T {
    let domain = crate::domain::CandidateDomain::build(pool, &request.constraints).unwrap();
    let context = request.objective.context().unwrap();
    let song = Some(context.resolved.power_music.clone());
    let event = context.resolved.calc_event_parameter;
    let limits = Limits { time_limit_ms: None, max_candidates: None, cache_entries: 64 };
    let mut engine = Engine {
        aggregation: Aggregation::Expected,
        pool,
        domain: &domain,
        request,
        prepared_live: std::cell::OnceCell::new(),
        metric: &Metric::Score,
        event_input: None,
        simulation,
        limits: &limits,
        budget: crate::search::budget::SearchBudget::unlimited(),
        stop: None,
        tel: Telemetry::default(),
        rec: Recorder::new(Instant::now()),
        correlated: false,
        correlated_recent: [[0; 2]; 5],
        resource: false,
        bound_scratch: Default::default(),
        bonus_scratch: Default::default(),
        order_steps: Default::default(),
        top: Vec::new(),
        certified: None,
        lottery_free: None,
        splice_skills: None,
        lottery_free_plans: Default::default(),
        seen: HashSet::new(),
        fifo: VecDeque::new(),
        team_scores: team_scores::TeamScores::new(64),
        programs: program_cache::ProgramCache::new(program_cache::DEFAULT_PROGRAM_CACHE_BYTES),
        song: song.as_ref(),
        event,
        skip: None,
        live: true,
        orders: uniform::all_orders(),
        positions: uniform::order_positions().into_iter().map(|(p, _)| p).collect(),
        seeded: HashSet::new(),
        root_order: None,
        warm: None,
        progress: None,
        offered: None,
    };
    f(&mut engine)
}

fn subject_context(engine: &Engine<'_, '_>, physical: &PhysicalDeck, power: i32) -> Result<FiniteSeedContext, Error> {
    engine.prepared_context(physical, power)
}

fn apply_overrides(input: &mut FiniteSeedContext, simulation: &SimulationInput) {
    if let Some(value) = simulation.music_length_ms {
        input.params.music_length_ms = value;
    }
    if let Some(value) = simulation.score_music_length_ms {
        input.params.score_music_length_ms = Some(value);
    }
}

fn assert_context(actual: &FiniteSeedContext, reference: &FiniteSeedContext) {
    assert_eq!(actual.physical(), reference.physical());
    assert_eq!(actual.performers, reference.performers);
    assert_eq!(actual.notes, reference.notes);
    assert_eq!(actual.events, reference.events);
    assert_eq!(actual.play, reference.play);
    assert_eq!(actual.params, reference.params);
    assert_eq!(actual.gekisou, reference.gekisou);
    assert_eq!(actual.rank_confirmations, reference.rank_confirmations);
    assert_eq!(actual.delta_times, reference.delta_times);
    assert!(actual.lottery_free.is_none() && reference.lottery_free.is_none());
}

#[test]
fn prepared_context_matches_independent_context_in_all_120_orders_across_scenes_and_teams() {
    let (master, owned) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let mut comparisons = 0;
    let mut order_sensitive = false;
    for scene in [
        Scenario::Free(10),
        Scenario::Challenge(70),
        Scenario::Mission(10),
        Scenario::Battle(10),
        Scenario::Arena { live_music_id: 10, regulation_id: 80 },
    ] {
        let request = request(&master, scene, 9);
        for simulation in [
            SimulationInput::default(),
            SimulationInput { music_length_ms: Some(980), score_music_length_ms: Some(4000), ..Default::default() },
        ] {
            with_engine(&pool, &request, &simulation, |engine| {
                let mut powers = HashSet::new();
                let mut performers = Vec::new();
                for physical in teams() {
                    let mut reference = expectation::context(&pool, &physical, &request.objective).unwrap();
                    apply_overrides(&mut reference, &simulation);
                    let power = engine.pool.deck_power(&physical.as_deck(), engine.song, engine.event).unwrap().power();
                    powers.insert(power);
                    let actual = subject_context(engine, &physical, power).unwrap();
                    assert_context(&actual, &reference);
                    performers.push(actual.performers.clone());
                    let mut scores = HashSet::new();
                    for order in uniform::all_orders() {
                        let expected = reference.simulate_performance_order(&master, order).unwrap();
                        let got = actual.simulate_performance_order(&master, order).unwrap();
                        assert_eq!(got.performance_order, expected.performance_order);
                        assert_eq!(got.final_score, expected.final_score, "{scene:?} {physical:?} {order:?}");
                        assert_eq!(got.model.trace(), expected.model.trace());
                        assert_eq!(got.model.current_life(), expected.model.current_life());
                        assert_eq!(got.model.draws(), expected.model.draws());
                        assert_eq!(got.model.gekisou_rank_bonuses(), expected.model.gekisou_rank_bonuses());
                        assert_eq!(
                            got.model.rank_confirmation_applications(),
                            expected.model.rank_confirmation_applications()
                        );
                        assert_eq!(
                            format!("{:?}", got.model.gekisou_ranges()),
                            format!("{:?}", expected.model.gekisou_ranges())
                        );
                        if scene.is_multiplayer_venue() {
                            assert_eq!(got.model.rank_confirmation_applications().len(), 2);
                            assert_eq!(
                                got.model.gekisou_rank_bonuses().iter().map(|row| row.3).collect::<Vec<_>>(),
                                [17, 31]
                            );
                        }
                        scores.insert(got.final_score);
                        comparisons += 1;
                    }
                    order_sensitive |= scores.len() > 1;
                }
                assert!(powers.len() > 1, "fixture must distinguish powers");
                assert!(performers.windows(2).all(|pair| pair[0] != pair[1]));
            });
        }
    }
    assert_eq!(comparisons, 5 * 2 * 4 * 120);
    assert!(order_sensitive, "fixture must distinguish performance orders");
}

#[test]
fn prepared_context_owns_inputs_and_rechecks_decks_after_first_use() {
    let (master, owned) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let request = request(&master, Scenario::Battle(10), 9);
    with_engine(&pool, &request, &SimulationInput::default(), |engine| {
        let physical = teams()[2];
        let reference = expectation::context(&pool, &physical, &request.objective).unwrap();
        let mut first = subject_context(engine, &physical, reference.params.total_power).unwrap();
        first.notes.clear();
        first.events.clear();
        first.play.frames.clear();
        first.delta_times.clear();
        first.gekisou.as_mut().unwrap().missions.clear();
        first.rank_confirmations.as_mut().unwrap().clear();
        first.performers[0].support_skills.clear();
        let next = subject_context(engine, &physical, reference.params.total_power).unwrap();
        assert_context(&next, &reference);
        for invalid in [
            PhysicalDeck { members: [0, 0, 2, 3, 4], ..physical },
            PhysicalDeck { members: [0, 1, 2, 3, usize::MAX], ..physical },
            PhysicalDeck { snaps: [Some(0); 5], ..physical },
            PhysicalDeck { snaps: [Some(usize::MAX), None, None, None, None], ..physical },
        ] {
            let expected = expectation::context(&pool, &invalid, &request.objective).unwrap_err();
            assert_eq!(subject_context(engine, &invalid, reference.params.total_power).unwrap_err(), expected);
        }
    });
}

#[test]
fn prepared_context_preserves_objective_and_stream_validation_errors() {
    let (master, owned) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let physical = teams()[0];
    let base = request(&master, Scenario::Mission(10), 9);
    for fault in 0..7 {
        let mut request = base.clone();
        let Objective::InScenario { context, objective } = &mut request.objective else { unreachable!() };
        let Objective::LiveScore { play: PlayInput::Stream { stream, judgement_types }, gekisou, .. } =
            objective.as_mut()
        else {
            unreachable!()
        };
        match fault {
            0 => judgement_types.pop().map(|_| ()).unwrap(),
            1 => stream.delta_times = Some(vec![f32::NAN; stream.frames.len()]),
            2 => stream.judged[0][2] = 6, // Just outside a Just-count range.
            3 => gekisou.as_mut().unwrap().fevers = vec![(1, 2)],
            4 => stream.base_seed = 17, // The original objective is validated after normalization.
            5 => context.score_id = Some(1104),
            _ => context.power_event_ids.push(7),
        }
        let expected = expectation::context(&pool, &physical, &request.objective).unwrap_err();
        with_engine(&pool, &request, &SimulationInput::default(), |engine| {
            assert!(engine.prepared_live.get().is_none());
            assert_eq!(subject_context(engine, &physical, 123).unwrap_err(), expected);
            assert!(engine.prepared_live.get().is_none(), "failed validation must never install a live");
        });
    }
}

#[test]
fn prepared_live_stays_lazy_for_zero_and_expired_budgets() {
    let (master, owned) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let request = request(&master, Scenario::Mission(10), 9);
    for elapsed in [Duration::ZERO, Duration::from_secs(2)] {
        with_engine(&pool, &request, &SimulationInput::default(), |engine| {
            let started = Instant::now().checked_sub(elapsed).unwrap();
            engine.budget = crate::search::budget::SearchBudget::new(started, Some(Duration::ZERO)).unwrap();
            assert!(!engine.consider(teams()[0]).unwrap());
            assert_eq!(engine.stop, Some(ExitReason::TimeLimit));
            assert!(engine.prepared_live.get().is_none());
            assert_eq!(engine.tel.leaves.visited, 0);
            assert_eq!(engine.tel.leaves.started, 0);
            assert!(engine.top.is_empty());
        });
    }
}

#[test]
fn prepared_leaf_uses_supplied_power_and_program_hits_match_all_120_reference_scores() {
    let (master, owned) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let request = request(&master, Scenario::Free(10), 9);
    let simulation =
        SimulationInput { music_length_ms: Some(980), score_music_length_ms: Some(4000), ..Default::default() };
    with_engine(&pool, &request, &simulation, |engine| {
        let physical = teams()[2];
        let base = expectation::context(&pool, &physical, &request.objective).unwrap();
        // First encounter admits the identity; the first real evaluation below can record a program.
        engine.programs.capture_budget_for(
            physical.members,
            &base.performers,
            &mut engine.tel.caches.program_admissions,
        );
        let mut sums = Vec::new();
        for power in [base.params.total_power, base.params.total_power + 10_000] {
            let mut reference = base.clone();
            reference.params.total_power = power;
            apply_overrides(&mut reference, &simulation);
            let expected = expectation::aggregate(
                uniform::all_orders()
                    .into_iter()
                    .map(|order| {
                        let result = reference.simulate_performance_order(&master, order).unwrap();
                        SeedOutcome {
                            root_seed: 0,
                            weight: 1,
                            performance_order: order,
                            final_score: result.final_score,
                            terminal_payoff: result.final_score.into(),
                        }
                    })
                    .collect(),
            )
            .unwrap();
            let Leaf::Evaluated(actual) = engine.evaluate_orders(&physical, power, None).unwrap() else {
                panic!("unlimited uncapped leaf must finish")
            };
            assert_eq!(actual.outcomes.len(), 120);
            assert_eq!(actual, expected, "power={power}");
            sums.push(actual.expected_score.numerator);
        }
        assert_ne!(sums[0], sums[1], "fixture must detect stale or recomputed power");
        assert!(engine.tel.caches.program_orders_reused > 0, "fixture must exercise the program cache");
    });
}

#[test]
#[ignore = "manual release microbenchmark; reports timings without a machine-dependent assertion"]
fn prepared_context_microbenchmark() {
    let (master, owned) = fixture();
    let pool = Pool::new(&master, &owned).unwrap();
    let iterations = std::env::var("PREPARED_CONTEXT_ITERS").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(500);
    for notes in [9, 1000] {
        for scene in [Scenario::Free(10), Scenario::Mission(10)] {
            let request = request(&master, scene, notes);
            with_engine(&pool, &request, &SimulationInput::default(), |engine| {
                let powers = teams().map(|p| pool.deck_power(&p.as_deck(), engine.song, engine.event).unwrap().power());
                let started = Instant::now();
                black_box(subject_context(engine, &teams()[0], powers[0]).unwrap());
                let cold_us = started.elapsed().as_secs_f64() * 1e6;
                let mut original_ns = Vec::new();
                let mut prepared_ns = Vec::new();
                for round in 0..7 {
                    let mut run = |prepared: bool| {
                        let started = Instant::now();
                        for i in 0..iterations {
                            let team = i % teams().len();
                            let input = if prepared {
                                subject_context(engine, black_box(&teams()[team]), black_box(powers[team]))
                            } else {
                                expectation::context(&pool, black_box(&teams()[team]), black_box(&request.objective))
                            };
                            black_box(input.unwrap());
                        }
                        let ns = started.elapsed().as_secs_f64() * 1e9 / iterations as f64;
                        if prepared { prepared_ns.push(ns) } else { original_ns.push(ns) }
                    };
                    run(round % 2 == 0);
                    run(round % 2 != 0);
                }
                original_ns.sort_by(f64::total_cmp);
                prepared_ns.sort_by(f64::total_cmp);
                eprintln!(
                    "context benchmark {scene:?}: notes={notes} frames={} iterations={iterations} cold={cold_us:.1}us original={:.1}ns prepared={:.1}ns speedup={:.2}x",
                    subject_context(engine, &teams()[0], powers[0]).unwrap().play.frames.len(),
                    original_ns[3],
                    prepared_ns[3],
                    original_ns[3] / prepared_ns[3]
                );
            });
        }
    }
}
