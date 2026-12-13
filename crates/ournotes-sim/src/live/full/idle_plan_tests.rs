//! Differential tests against the unchanged updater path, including private pools.
use super::*;
use crate::live::full::idle_plan::{take_idle_plan_stats, with_idle_plan_disabled};
use crate::live::full::life::LifeController;
use crate::live::random::LiveRandom;

fn effect(id: i64, phase: i64, trigger: Checker) -> CondEffect {
    CondEffect {
        effect_id: id,
        trigger_type: ONE_SHOT,
        act: 0.025,
        phase,
        trigger: Some(trigger),
        condition: Some(Checker::Probability(1.0)),
        execute_limit: 0,
        reset: None,
        row: id as usize,
        cumulative: Some(Cumulative::ElapsedTime { period: 10, elapsed: 0, previous: 0, count: 0, max: 1000 }),
    }
}

fn model() -> ConditionSkillUpdater {
    let mut never = effect(30, 2, Checker::Fixed(false));
    // A false trigger must not evaluate even an invalid condition.
    never.condition = Some(Checker::LifeAtLeast(None));
    ConditionSkillUpdater::new(
        vec![effect(20, 2, Checker::SameMemberLiveSkill(0)), effect(10, 1, Checker::SameMemberLiveSkill(0)), never],
        |_| Ok(Some(Checker::Probability(0.0))),
        None,
    )
    .unwrap()
}

fn same_state(actual: &ConditionSkillUpdater, reference: &ConditionSkillUpdater) {
    assert_eq!(actual.executing, reference.executing);
    assert_eq!(actual.stacks, reference.stacks);
    assert_eq!(actual.execute_count, reference.execute_count);
    assert_eq!(actual.trigger_checked, reference.trigger_checked);
    assert_eq!(format!("{:?}", actual.cache), format!("{:?}", reference.cache));
    assert_eq!(format!("{:?}", actual.effects), format!("{:?}", reference.effects));
    assert_eq!(format!("{:?}", actual.updaters), format!("{:?}", reference.updaters));
    assert_eq!(format!("{:?}", actual.sustained), format!("{:?}", reference.sustained));
}

fn context<'a>(
    life: &'a mut LifeController,
    random: &'a mut LiveRandom,
    time: i32,
    events: &'a [(i32, i32)],
) -> CheckCtx<'a> {
    CheckCtx {
        life,
        random,
        frame_time: time,
        judged: &[],
        events,
        live_effects: &[],
        gk: None,
        prev_confirmed_rank: None,
        current_combo: 0,
    }
}

#[test]
fn event_sleep_preserves_phase_order_rng_cumulative_and_recycling() {
    take_idle_plan_stats();
    let mut actual = model();
    let mut reference = with_idle_plan_disabled(model);
    assert!(actual.idle_plan.is_some());
    assert!(reference.idle_plan.is_none());
    let mut life_a = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut life_b = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut random_a = LiveRandom::new(-17);
    let mut random_b = LiveRandom::new(-17);
    let mut executions = 0;
    for frame in 0..80 {
        let t = frame * 10;
        // More than one full pool's sequential executions, plus overlapping ones.
        let events = if frame % 8 == 2 || frame % 8 == 3 { vec![(0, t - 3)] } else { vec![(1, t)] };
        let inp = FrameInput { time_ms: t, music_length_ms: 1000, is_live_finished: frame >= 75 };
        actual.begin_frame();
        reference.begin_frame();
        for phase in [1, 2] {
            let a = actual.update(phase, inp, &mut context(&mut life_a, &mut random_a, t, &events)).unwrap();
            let b = reference.update(phase, inp, &mut context(&mut life_b, &mut random_b, t, &events)).unwrap();
            assert_eq!(a, b, "frame {frame} phase {phase}");
            executions += a.iter().filter(|&&u| actual.updaters[u].state.state == EXECUTE_FRAME).count();
            same_state(&actual, &reference);
            assert_eq!(random_a.draws(), random_b.draws());
        }
    }
    let stats = take_idle_plan_stats();
    assert!(stats.slept_frames > 0 && stats.slept_calls > stats.slept_frames);
    assert!(executions > 10);
    assert_eq!(stats.enabled_eligible_updaters, 1);
    assert_eq!(stats.eligible_updaters, 2);
}

#[test]
fn trigger_cached_in_first_phase_must_still_activate_second_phase() {
    let mut updater =
        ConditionSkillUpdater::new(vec![effect(1, 2, Checker::SameMemberLiveSkill(0))], |_| Ok(None), None).unwrap();
    let mut life = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut random = LiveRandom::new(1);
    let mut ctx = CheckCtx {
        life: &mut life,
        random: &mut random,
        frame_time: 100,
        judged: &[],
        events: &[(0, 97)],
        live_effects: &[],
        gk: None,
        prev_confirmed_rank: None,
        current_combo: 0,
    };
    let inp = FrameInput { time_ms: 100, music_length_ms: 1000, is_live_finished: false };
    updater.begin_frame();
    assert!(updater.update(1, inp, &mut ctx).unwrap().is_empty());
    // Even changing the supplied events between calls cannot erase the cached hit.
    ctx.events = &[];
    let changed = updater.update(2, inp, &mut ctx).unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(updater.updaters[changed[0]].state.execute_ms, 100);
}

#[test]
fn composite_reset_and_sustained_observers_are_not_admitted() {
    let mut reset = effect(1, 2, Checker::Fixed(false));
    reset.reset = Some(Checker::Probability(0.5));
    assert!(IdleTriggerPlan::compile(&[reset]).is_none());
    let mut sustained = effect(1, 2, Checker::Fixed(false));
    sustained.trigger_type = SUSTAINED;
    assert!(IdleTriggerPlan::compile(&[sustained]).is_none());
    let composite = Checker::And {
        items: vec![Checker::Probability(0.5), Checker::Fixed(false)],
        resettable: vec![false, false],
        override_ms: None,
        override_end_ms: None,
    };
    assert!(IdleTriggerPlan::compile(&[effect(1, 2, composite)]).is_none());
    assert!(IdleTriggerPlan::compile(&[effect(1, 2, Checker::Not(Box::new(Checker::Fixed(true))))]).is_none());
}

#[test]
fn idle_path_keeps_gate_errors_and_live_finished_cache_semantics() {
    let build =
        || ConditionSkillUpdater::new(vec![effect(1, 2, Checker::Fixed(false))], |_| Ok(None), Some(1)).unwrap();
    for finished in [false, true] {
        let mut actual = build();
        let mut reference = with_idle_plan_disabled(build);
        let mut life = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
        let mut random = LiveRandom::new(1);
        let mut ctx = CheckCtx {
            life: &mut life,
            random: &mut random,
            frame_time: 0,
            judged: &[],
            events: &[],
            live_effects: &[],
            gk: None,
            prev_confirmed_rank: None,
            current_combo: 0,
        };
        let inp = FrameInput { time_ms: 0, music_length_ms: 1000, is_live_finished: finished };
        let a = actual.update(1, inp, &mut ctx);
        let b = reference.update(1, inp, &mut ctx);
        assert_eq!(a.is_ok(), finished);
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        same_state(&actual, &reference);
    }
}

/// The state that outlasts a frame: everything but the frame's trigger cache and flags.
fn same_lasting_state(actual: &ConditionSkillUpdater, reference: &ConditionSkillUpdater) {
    assert_eq!(actual.executing, reference.executing);
    assert_eq!(actual.stacks, reference.stacks);
    assert_eq!(actual.execute_count, reference.execute_count);
    assert_eq!(format!("{:?}", actual.effects), format!("{:?}", reference.effects));
    assert_eq!(format!("{:?}", actual.updaters), format!("{:?}", reference.updaters));
    assert_eq!(format!("{:?}", actual.sustained), format!("{:?}", reference.sustained));
}

#[test]
fn frames_skipped_while_sleeping_match_called_updaters() {
    // An idle-plan skill, and a skill whose trigger draws (no idle plan) that sleeps once the live finished.
    let build = || {
        let drawing = ConditionSkillUpdater::new(
            vec![effect(40, 1, Checker::Probability(0.5))],
            |_| Ok(Some(Checker::Probability(0.0))),
            None,
        )
        .unwrap();
        vec![model(), drawing]
    };
    let (mut called, mut skipped) = (with_idle_plan_disabled(build), build());
    let mut life_a = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut life_b = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut random_a = LiveRandom::new(5);
    let mut random_b = LiveRandom::new(5);
    let mut slept = [0; 2];
    for frame in 0..120 {
        let t = frame * 10;
        let events = if frame % 9 == 4 || frame % 9 == 5 { vec![(0, t - 2)] } else { vec![(1, t)] };
        let inp = FrameInput { time_ms: t, music_length_ms: 1000, is_live_finished: frame >= 100 };
        for u in 0..2 {
            called[u].begin_frame();
            skipped[u].begin_frame();
        }
        let mut sleeping = FrameSleep::default();
        for phase in [1, 2] {
            for u in 0..2 {
                let a = called[u].update(phase, inp, &mut context(&mut life_a, &mut random_a, t, &events)).unwrap();
                if sleeping.skip(phase, u, &skipped[u], &events, inp.is_live_finished, None) {
                    assert!(a.is_empty(), "frame {frame} phase {phase} skill {u}");
                    slept[u] += usize::from(phase == 1);
                    continue;
                }
                let b = skipped[u].update(phase, inp, &mut context(&mut life_b, &mut random_b, t, &events)).unwrap();
                assert_eq!(a, b, "frame {frame} phase {phase} skill {u}");
            }
            assert_eq!(random_a.draws(), random_b.draws(), "frame {frame} phase {phase}");
        }
        for u in 0..2 {
            same_lasting_state(&called[u], &skipped[u]);
        }
    }
    // The idle-plan skill sleeps between its events; the drawing one only after the finish.
    assert!(slept[0] > 30 && slept[0] < 120, "{slept:?}");
    assert!(slept[1] > 0 && slept[1] <= 20, "{slept:?}");
}

#[test]
fn a_gate_that_would_fail_is_not_skipped() {
    let updater = ConditionSkillUpdater::new(vec![effect(1, 2, Checker::Fixed(false))], |_| Ok(None), Some(1)).unwrap();
    assert!(!updater.sleeps(&[], false, None));
    assert!(!updater.sleeps(&[], true, None));
}

#[test]
fn phase_capability_matches_reference_with_stateful_triggers_releases_and_sustained_effects() {
    for phases in [[1, 1, 1], [2, 2, 2], [2, 1, 2]] {
        let build = || {
            let mut one = effect(30, phases[0], Checker::ElapsedTime { period: 60, elapsed: 0, previous: 0 });
            one.condition = Some(Checker::Probability(0.75));
            one.execute_limit = 2;
            one.reset = Some(Checker::ElapsedTime { period: 190, elapsed: 0, previous: 0 });
            let mut sustained = effect(10, phases[1], Checker::SameMemberLiveSkill(0));
            sustained.trigger_type = SUSTAINED;
            sustained.act = 0.0;
            let mut timed = effect(20, phases[2], Checker::SameMemberLiveSkill(0));
            timed.trigger_type = SUSTAINED;
            timed.condition = Some(Checker::ElapsedTime { period: 20, elapsed: 0, previous: 0 });
            ConditionSkillUpdater::new(vec![one, sustained, timed], |_| Ok(Some(Checker::Probability(0.25))), None)
                .unwrap()
        };
        for seed in [-17, 0, 11] {
            let mut actual = build();
            let mut reference = with_idle_plan_disabled(build);
            let mut life_a = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
            let mut life_b = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
            let mut random_a = LiveRandom::new(seed);
            let mut random_b = LiveRandom::new(seed);
            let mut visited_states = [0u8; 3];
            for frame in 0..120 {
                let t = frame * 10;
                let events = if frame % 12 < 4 { vec![(0, t - 3)] } else { vec![] };
                let input =
                    FrameInput { time_ms: t, music_length_ms: 1000, is_live_finished: (80..90).contains(&frame) };
                actual.begin_frame();
                reference.begin_frame();
                let mut sleeping = FrameSleep::default();
                for phase in [1, 2] {
                    let a = if sleeping.skip(phase, 0, &actual, &events, input.is_live_finished, None) {
                        vec![]
                    } else {
                        actual.update(phase, input, &mut context(&mut life_a, &mut random_a, t, &events)).unwrap()
                    };
                    let b =
                        reference.update(phase, input, &mut context(&mut life_b, &mut random_b, t, &events)).unwrap();
                    assert_eq!(a, b, "phases={phases:?} seed={seed} frame={frame} phase={phase}");
                    same_lasting_state(&actual, &reference);
                    assert_eq!(random_a.draws(), random_b.draws());
                    for updater in &actual.updaters {
                        visited_states[updater.effect] |= 1 << updater.state.state;
                    }
                }
            }
            for (effect, states) in visited_states.into_iter().enumerate() {
                assert_ne!(states & (1 << EXECUTE_FRAME), 0, "effect {effect} must start");
                assert_ne!(states & (1 << END_FRAME), 0, "effect {effect} must end");
            }
            assert!(random_a.draws() > 20, "exercise active release and condition checks");
        }
    }
}

#[test]
fn a_phase_not_named_by_the_native_loop_keeps_the_general_update_path() {
    let build = || ConditionSkillUpdater::new(vec![effect(1, 7, Checker::Fixed(true))], |_| Ok(None), None).unwrap();
    let mut actual = build();
    let mut reference = with_idle_plan_disabled(build);
    let mut life_a = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut life_b = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut random_a = LiveRandom::new(3);
    let mut random_b = LiveRandom::new(3);
    for (time, phase) in [(100, 1), (100, 2), (100, 7), (101, 0), (150, -1)] {
        if phase == 1 || time > 100 {
            actual.begin_frame();
            reference.begin_frame();
        }
        let input = FrameInput { time_ms: time, music_length_ms: 1000, is_live_finished: false };
        let a = actual.update(phase, input, &mut context(&mut life_a, &mut random_a, time, &[])).unwrap();
        let b = reference.update(phase, input, &mut context(&mut life_b, &mut random_b, time, &[])).unwrap();
        assert_eq!(a, b);
        same_state(&actual, &reference);
        assert_eq!(random_a.draws(), random_b.draws());
    }
}

#[test]
fn unsupported_trigger_type_still_fails_in_a_phase_without_effects() {
    let mut invalid = effect(1, 2, Checker::Fixed(true));
    invalid.trigger_type = 99;
    let mut updater = ConditionSkillUpdater::new(vec![invalid], |_| Ok(None), None).unwrap();
    let mut life = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
    let mut random = LiveRandom::new(9);
    let input = FrameInput { time_ms: 100, music_length_ms: 1000, is_live_finished: false };
    assert!(matches!(updater.update(1, input, &mut context(&mut life, &mut random, 100, &[])), Err(Error::Game(_))));
}

#[test]
fn a_phase_without_effects_sleeps_after_first_phase_checks_even_with_active_instances() {
    for index in [0, 64] {
        for rate in [0.0, 1.0] {
            let mut updater = ConditionSkillUpdater::new(
                vec![effect(1, 1, Checker::Probability(rate))],
                |_| Ok(Some(Checker::Probability(0.0))),
                None,
            )
            .unwrap();
            let mut life = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
            let mut random = LiveRandom::new(9);
            let input = FrameInput { time_ms: 100, music_length_ms: 1000, is_live_finished: false };
            let mut sleeping = FrameSleep::default();
            updater.begin_frame();
            assert!(!sleeping.skip(1, index, &updater, &[], false, None));
            updater.update(1, input, &mut context(&mut life, &mut random, 100, &[])).unwrap();
            assert_eq!(random.draws(), if rate == 0.0 { 1 } else { 2 });
            assert_eq!(updater.executing.is_empty(), rate == 0.0);
            let before = updater.clone();
            let draws = random.draws();
            assert!(updater.update(2, input, &mut context(&mut life, &mut random, 100, &[])).unwrap().is_empty());
            same_state(&updater, &before);
            assert_eq!(random.draws(), draws);
            assert!(
                sleeping.skip(2, index, &updater, &[], false, None),
                "a phase with no effect must not visit the updater (index {index}, trigger rate {rate})"
            );
        }
    }
}
