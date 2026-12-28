//! Round-3 deterministic adversarial fuzz / property tests (fixed seeds, reproducible failures).
//! Cross-checks: `lottery_free_orders` vs `OrderedLive` vs fresh `LiveModel` (pinned 0/1/2, full/subset orders),
//! `ScoreProgram` replay vs native play (incl. parameter power variation), idle/applier-plan optimizations vs
//! disabled per-frame simulation, and external/Solo overlapping Fever confirmation schedules.

use ournotes_sim::live::full::{
    GekisouSetup, JudgedNote, LiveModel, LiveNote, LiveParams, LivePlay, OrderedLive, Performer, PlayFrame,
    lottery_free_orders, luck_skills, without_trace,
};
#[cfg(feature = "search-diagnostics")]
use ournotes_sim::live::full::{with_applier_plan_disabled, with_idle_plan_disabled};
use ournotes_sim::live::random::LiveRandom;
use ournotes_sim::master::Master;
use ournotes_sim::replay::RankConfirmation;
use serde_json::{Value, json};
use std::collections::BTreeSet;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
}

/// Builds a master with score-ups, `2002` combo factors, `2004` target judgement factors, converter `13005`,
/// `15000` duration extension (positive and negative), life effects (`3000..=3004`), and a custom `2004` life-count
/// condition group (`_id` 2004 in `MasterSkillConditionSet`) reachable from one live effect row.
fn fuzz_master() -> Master {
    let mut live_effects = Vec::<Value>::new();
    let vals = [1500, 2500, 4000, 6000, 9000];
    for (i, &value) in vals.iter().enumerate() {
        let skill = 11 + i as i64;
        live_effects.push(json!({
            "_id": skill, "_liveSkillID": skill, "_level": 1, "_skillEffectType": 2000,
            "_effectValue": value, "_activationTimeSecond": 0.15 + 0.09 * i as f64, "_skillConditionGroup": 0,
            "_skillTargetIDs": []
        }));
    }
    // Skill 20: 13005 Perfect-target converter (mirrors exact_orders_tests converter recipe).
    live_effects.push(json!({
        "_id": 200, "_liveSkillID": 20, "_level": 1, "_skillEffectType": 13005,
        "_effectValue": 0, "_activationTimeSecond": 0.3, "_skillConditionGroup": 0, "_skillTargetIDs": [57]
    }));
    // Skill 21: 13005 converter on another skill id so two converter skills can coexist on different members.
    live_effects.push(json!({
        "_id": 210, "_liveSkillID": 21, "_level": 1, "_skillEffectType": 13005,
        "_effectValue": 0, "_activationTimeSecond": 0.22, "_skillConditionGroup": 0, "_skillTargetIDs": [57]
    }));
    // Skill 23: 2002 BPComboBonusFactorUp (0 master rows in production; exercised here on custom master).
    live_effects.push(json!({
        "_id": 230, "_liveSkillID": 23, "_level": 1, "_skillEffectType": 2002,
        "_effectValue": 12000, "_activationTimeSecond": 0.25, "_skillConditionGroup": 0, "_skillTargetIDs": []
    }));
    // Skill 24: 2004 target judgement note factor.
    live_effects.push(json!({
        "_id": 240, "_liveSkillID": 24, "_level": 1, "_skillEffectType": 2004,
        "_effectValue": 18000, "_activationTimeSecond": 0.18, "_skillConditionGroup": 0, "_skillTargetIDs": [57]
    }));
    // Skill 25: 15000 duration extension positive and negative variants (levels 1 and 2).
    live_effects.push(json!({
        "_id": 251, "_liveSkillID": 25, "_level": 1, "_skillEffectType": 15000,
        "_effectValue": 1800, "_activationTimeSecond": 0.1, "_skillConditionGroup": 0, "_skillTargetIDs": []
    }));
    live_effects.push(json!({
        "_id": 252, "_liveSkillID": 25, "_level": 2, "_skillEffectType": 15000,
        "_effectValue": -1200, "_activationTimeSecond": -0.0, "_skillConditionGroup": 0, "_skillTargetIDs": []
    }));
    // Life effects 3000..=3004 on skills 30..34.
    for (skill, et, value, act) in
        [(30, 3000, 600, 0.12), (31, 3001, 250, 0.2), (32, 3002, 90, 0.32), (33, 3003, 0, 0.08), (34, 3004, 4000, 0.15)]
    {
        live_effects.push(json!({
            "_id": skill * 10, "_liveSkillID": skill, "_level": 1, "_skillEffectType": et,
            "_effectValue": value, "_activationTimeSecond": act, "_skillConditionGroup": 0, "_skillTargetIDs": []
        }));
    }
    // Skill 35: score-up behind custom LifeCount (condition 2004) group.
    live_effects.push(json!({
        "_id": 350, "_liveSkillID": 35, "_level": 1, "_skillEffectType": 2000,
        "_effectValue": 22000, "_activationTimeSecond": 0.05, "_skillConditionGroup": 2004, "_skillTargetIDs": []
    }));

    let tables = json!({
        "MasterLiveSettings": [
            {"_id": 1, "_key": "note_score_adjustment_factor", "_value": "3"},
            {"_id": 2, "_key": "note_score_life_onus_factor", "_value": "0.5"},
            {"_id": 3, "_key": "life_base", "_value": "1000"},
            {"_id": 4, "_key": "life_denger", "_value": "300"},
            {"_id": 5, "_key": "gekisou_luck_gauge_max", "_value": "140"},
            {"_id": 6, "_key": "gekisou_luck_gauge_max_rush", "_value": "70"},
            {"_id": 7, "_key": "gekisou_luck_rush_score_bonus_percent", "_value": "10"}
        ],
        "MasterLiveNoteParameter": [{"_id": 1, "_noteOperateType": 1, "_scorePercent": 100}],
        "MasterLiveJudgementParameter": [
            {"_id": 1, "_noteSimulateJudgement": 5, "_scorePercent": 100, "_damage": 0},
            {"_id": 2, "_noteSimulateJudgement": 6, "_scorePercent": 110, "_damage": 0},
            {"_id": 3, "_noteSimulateJudgement": 4, "_scorePercent": 80, "_damage": 0},
            {"_id": 4, "_noteSimulateJudgement": 2, "_scorePercent": 0, "_damage": 30}
        ],
        "MasterLiveJudgementTiming": [
            {"_id": 1, "_noteJudgementType": 1, "_noteSimulateJudgement": 5, "_afterMs": 100},
            {"_id": 2, "_noteJudgementType": 1, "_noteSimulateJudgement": 6, "_afterMs": 100},
            {"_id": 3, "_noteJudgementType": 1, "_noteSimulateJudgement": 4, "_afterMs": 100},
            {"_id": 4, "_noteJudgementType": 1, "_noteSimulateJudgement": 2, "_afterMs": 100}
        ],
        "MasterLiveGekisouLuckBasePoint": [
            {"_id": 1, "_noteCategory": 0, "_noteSimulateJudgement": 5, "_weight": 1, "_basePoint": 0},
            {"_id": 2, "_noteCategory": 0, "_noteSimulateJudgement": 6, "_weight": 1, "_basePoint": 0}
        ],
        "MasterLiveGekisouLuckBonusLot": [],
        "MasterSkillTarget": [
            {"_id": 57, "_skillTargetType": 2, "_judgement": 5},
            {"_id": 58, "_skillTargetType": 2, "_judgement": 6}
        ],
        "MasterSkillCondition": [
            {"_id": 2004, "_conditionType": 2004, "_conditionValues": [], "_conditionTargetIDs": [], "_isPositive": true}
        ],
        "MasterSkillConditionSet": [
            {"_id": 2004, "_group": 2004, "_conditionIds": [2004]}
        ],
        "MasterSkillEffectSetting": [],
        "MasterLiveSkillEffect": live_effects,
        "MasterGekisouSkill": [{"_id": 1, "_gekisouMissionType": 1}],
        "MasterGekisouSkillEffect": []
    });
    let texts: Vec<(String, String)> =
        tables.as_object().unwrap().iter().map(|(k, v)| (k.clone(), json!({ "_allData": v }).to_string())).collect();
    Master::from_json_tables(|name| texts.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())).unwrap()
}

struct Case {
    notes: Vec<LiveNote>,
    events: Vec<(i32, i32)>,
    params: LiveParams,
    setup: GekisouSetup,
    play: LivePlay,
    delta: Vec<f32>,
}

fn make_case(rng: &mut Rng, n_fevers: usize, non_luck_only: bool) -> Case {
    let music_length_ms = 1800;
    // 36 notes on a jittered grid; non_luck_only keeps all notes in 5/6 for converter-stability where possible.
    let mut times = Vec::new();
    let mut t = 70;
    while t < 1480 && times.len() < 40 {
        times.push(t);
        t += 18 + rng.below(28) as i32;
    }
    let notes: Vec<LiveNote> = times
        .iter()
        .enumerate()
        .map(|(i, &time_ms)| LiveNote { note_id: i as i32 + 1, time_ms, note_operate_type: 1, judgement_type: 1 })
        .collect();
    let params = LiveParams {
        skill_target_music_type: 0,
        music_band_ids: Default::default(),
        total_power: 120_000,
        music_level: 25,
        converted_note_count: notes.len() as i32,
        music_length_ms,
        score_music_length_ms: None,
        assist_factor: 1.0,
    };
    // Overlapping fevers in distinct 40ms score buckets (distinct end buckets -> no shared add_fixed bucket).
    let fevers = match n_fevers {
        1 => vec![(220, 600)],
        2 => vec![(220, 600), (340, 760)],
        _ => vec![(200, 560), (320, 680), (460, 840)],
    };
    let missions = match rng.below(3) {
        0 => vec![1; 3],
        1 => vec![3; 3],
        _ => (0..3).map(|i| if i % 2 == 0 { 1 } else { 3 }).collect(),
    };
    let mut events = Vec::<(i32, i32)>::new();
    for pos in 0..5i32 {
        let base = 90 + rng.below(140) as i32 + pos * 60;
        events.push((pos, base));
        events.push((pos, base + 400 + rng.below(200) as i32));
        if rng.below(3) == 0 {
            events.push((pos, base + 17));
        }
    }
    events.sort_by_key(|&(p, t)| (t, p));

    // Frame schedule with random steps and occasional non-advancing duplicate ticks.
    let mut frames = Vec::new();
    let mut delta = Vec::new();
    let mut ft = 0i32;
    while ft <= music_length_ms + 200 {
        let step = [6usize, 10, 16, 20, 34][rng.below(5)] as i32;
        let t = if rng.below(7) == 0 { ft } else { ft + step / 2 };
        let mut judged = Vec::new();
        for (i, n) in notes.iter().enumerate() {
            // Judge each note once at the first frame whose t exceeds its note time + per-note lag.
            let lag = 5 + (i % 4) as i32 * 14;
            let already = frames.iter().any(|f: &PlayFrame| f.judged.iter().any(|j| j.note_id == n.note_id));
            if !already && t >= n.time_ms + lag {
                let judgement =
                    if non_luck_only { if rng.below(5) == 0 { 6 } else { 5 } } else { [5, 5, 6, 4, 5][rng.below(5)] };
                judged.push(JudgedNote { note_id: n.note_id, judgement, judgement_time_ms: n.time_ms });
            }
        }
        let next_ft = if t == ft { ft + 10 } else { t + (step / 2).max(4) };
        let prev_t = frames.last().map_or(0, |frame: &PlayFrame| frame.time_ms);
        let dt = ((t - prev_t).max(0) as f32) / 1000.0;
        ft = next_ft;
        frames.push(PlayFrame { time_ms: t, judged });
        delta.push(dt.max(0.0));
    }
    Case {
        notes,
        events,
        params,
        setup: GekisouSetup { fevers, missions },
        play: LivePlay { frames, base_seed: (rng.next_u64() % 100_000) as i32 },
        delta,
    }
}

fn permutations() -> Vec<[usize; 5]> {
    let mut out = Vec::new();
    for a in 0..5 {
        for b in (0..5).filter(|&b| b != a) {
            for c in (0..5).filter(|&c| c != a && c != b) {
                for d in (0..5).filter(|&d| d != a && d != b && d != c) {
                    out.push([a, b, c, d, 10 - a - b - c - d]);
                }
            }
        }
    }
    out
}

fn native_scores_ordered_live(master: &Master, deck: &[Performer], c: &Case, orders: &[[usize; 5]]) -> Vec<i32> {
    let ol = OrderedLive {
        performers: deck.to_vec(),
        notes: c.notes.clone(),
        events: c.events.clone(),
        params: c.params,
        gekisou: Some(c.setup.clone()),
        rank_confirmations: None,
        play: c.play.clone(),
        delta_times: c.delta.clone(),
        lottery_free: None,
    };
    without_trace(|| orders.iter().map(|o| ol.simulate(master, o, LiveRandom::new(0)).unwrap().score()).collect())
}

fn native_scores_fresh_model(master: &Master, deck: &[Performer], c: &Case, orders: &[[usize; 5]]) -> Vec<i32> {
    orders
        .iter()
        .map(|o| {
            let ord_deck: Vec<Performer> = o.iter().map(|&m| deck[m].clone()).collect();
            let mut m = LiveModel::new_gekisou(master, &ord_deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
            m.run_with_random(&c.play, &c.delta, LiveRandom::new(0)).unwrap()
        })
        .collect()
}

#[test]
fn fuzz_lottery_free_orders_pinned_0_1_2_bit_exact() {
    let master = fuzz_master();
    let skills = std::sync::Arc::new(luck_skills(&master).unwrap());
    let mut rng = Rng::new(0xC0FFEE12345678);
    let all = permutations();
    let mut ok_by_pinned = [0usize; 3];
    let mut runs_by_pinned = [0usize; 3];
    let mut nonvacuous_checked = 0usize;

    for pinned_target in 0..3usize {
        for iter in 0..8 {
            let n_fevers = if iter % 2 == 0 { 3 } else { 2 };
            let mut c = make_case(&mut rng, n_fevers, true);
            // Combo mission 1: no LUCK lottery ranges (verified by has_luck == false).
            c.setup.missions = vec![1; 3];
            let mut deck: Vec<Performer> = (0..5)
                .map(|m| Performer {
                    live_skill: Some((11 + m as i64, 1)),
                    band_id: 1 + m as i64,
                    character_id: 10 + m as i64,
                    card_type: 1 + (m % 2) as i64,
                    ..Default::default()
                })
                .collect();
            let conv_skills = [20i64, 21, 20];
            let positions: Vec<usize> = if pinned_target == 0 {
                Vec::new()
            } else if pinned_target == 1 {
                vec![rng.below(5)]
            } else {
                let a = rng.below(5);
                let mut b = (a + 1 + rng.below(4)) % 5;
                if b == a {
                    b = (a + 1) % 5;
                }
                vec![a, b]
            };
            for (k, &m) in positions.iter().enumerate() {
                deck[m].live_skill = Some((conv_skills[k % 2], 1));
            }

            let rich_factors = iter % 2 == 1;
            if rich_factors {
                let non_conv: Vec<usize> = (0..5).filter(|m| !positions.contains(m)).collect();
                if !non_conv.is_empty() {
                    deck[non_conv[0]].live_skill = Some((if iter % 4 == 1 { 23 } else { 24 }, 1));
                }
            }

            let req: Vec<[usize; 5]> = match iter % 3 {
                0 => all.clone(),
                1 => all.iter().step_by(7).copied().collect(),
                _ => all.iter().step_by(11).copied().collect(),
            };

            runs_by_pinned[pinned_target] += 1;
            let got = lottery_free_orders(
                &master, &skills, &deck, &c.notes, &c.events, c.params, &c.setup, &c.play, &c.delta, None, &req,
            );
            match got {
                Ok(scores) => {
                    assert_eq!(scores.len(), req.len());
                    ok_by_pinned[pinned_target] += 1;
                    let want_ol = native_scores_ordered_live(&master, &deck, &c, &req);
                    assert_eq!(scores, want_ol, "pinned={pinned_target} iter={iter} mismatch (OrderedLive)");
                    let want_fm = native_scores_fresh_model(&master, &deck, &c, &req);
                    assert_eq!(scores, want_fm, "pinned={pinned_target} iter={iter} mismatch (LiveModel)");
                    nonvacuous_checked += 1;
                    if !rich_factors {
                        assert!(
                            scores.iter().collect::<BTreeSet<_>>().len() > 1,
                            "order permutations must change score in non-trivial splice cases (pinned={pinned_target} iter={iter})"
                        );
                    }
                }
                Err(e) => {
                    if pinned_target == 1
                        && let ournotes_sim::error::Error::Unsupported(msg) = &e
                    {
                        assert!(
                            !msg.contains("a judgement is converted"),
                            "pinned_target=1 mislabeled: pinned was actually empty (iter={iter}): {msg}"
                        );
                    }
                    assert!(
                        rich_factors,
                        "pure 2000+converter splice must succeed for pinned={pinned_target} iter={iter}, got {e:?}"
                    );
                    assert!(
                        matches!(
                            e,
                            ournotes_sim::error::Error::Unsupported(_) | ournotes_sim::error::Error::Capacity(_)
                        ),
                        "unexpected hard error from lottery_free_orders: {e:?}"
                    );
                }
            }
        }
    }
    assert!(nonvacuous_checked >= 12, "too few splices executed: {nonvacuous_checked}");
    for p in 0..3 {
        assert!(
            ok_by_pinned[p] >= 4,
            "pinned={p} splice succeeded too rarely: {} / {}",
            ok_by_pinned[p],
            runs_by_pinned[p]
        );
    }
}

#[test]
fn fuzz_score_program_and_plan_toggles_match_native() {
    let master = fuzz_master();
    let mut rng = Rng::new(0xBADC_0FFE_E123_4567);
    let skill_pool = [11i64, 12, 13, 14, 15, 21, 23, 24, 25, 25, 30, 31, 32, 33, 34, 35];
    let mut prog_checked = 0usize;
    let mut prog_power_checked = 0usize;

    for case_idx in 0..120 {
        let n_fevers = 1 + rng.below(3);
        let c = make_case(&mut rng, n_fevers, case_idx % 3 != 0);
        let deck: Vec<Performer> = (0..5)
            .map(|m| {
                let sk = skill_pool[rng.below(skill_pool.len())];
                let level = if sk == 25 && rng.below(2) == 0 { 2 } else { 1 };
                Performer {
                    live_skill: Some((sk, level)),
                    support_skills: Vec::new(),
                    band_id: 1 + m as i64,
                    character_id: 10 + m as i64,
                    card_type: 1 + (m % 2) as i64,
                    tag_ids: Vec::new(),
                    live_skill_categories: Vec::new(),
                    gekisou_skill_categories: Vec::new(),
                    gekisou_mission_type: 1,
                    gekisou_skill: None,
                    gekisou_support_skills: Vec::new(),
                }
            })
            .collect();

        let run_plain = || {
            let mut m = LiveModel::new_gekisou(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
            m.run_with_random(&c.play, &c.delta, LiveRandom::new(42)).map(|_| m.score())
        };
        let s0 = run_plain();
        #[cfg(feature = "search-diagnostics")]
        {
            let run_ap_off = || {
                with_applier_plan_disabled(|| {
                    let mut m =
                        LiveModel::new_gekisou(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
                    m.run_with_random(&c.play, &c.delta, LiveRandom::new(42)).map(|_| m.score())
                })
            };
            let s2 = run_ap_off();
            match (&s0, &s2) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a, b, "case {case_idx}: applier-plan disabled changed score ({a} vs {b})")
                }
                _ => assert!(s0.is_err() && s2.is_err(), "applier-plan toggle disagrees on error outcome"),
            }
        }
        #[cfg(feature = "search-diagnostics")]
        {
            let s1 = with_idle_plan_disabled(|| {
                let mut m = LiveModel::new_gekisou(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
                m.run_with_random(&c.play, &c.delta, LiveRandom::new(42)).map(|_| m.score())
            });
            match (&s0, &s1) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "case {case_idx}: idle-plan disabled changed score ({a} vs {b})"),
                _ => assert!(s0.is_err() && s1.is_err(), "idle-plan toggle disagrees on error outcome"),
            }
        }

        // ScoreProgram recording vs native model score, and evaluate at origin and shifted power.
        let mut rec = LiveModel::new_gekisou(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
        rec.begin_score_program_recording().unwrap();
        if let Ok(rec_score) = rec.run_with_random(&c.play, &c.delta, LiveRandom::new(42)) {
            if let Ok(s) = &s0 {
                assert_eq!(rec_score, *s, "recorded play score vs plain");
            }
            if let Some(prog) = rec.recorded_score_program().unwrap() {
                assert_eq!(
                    prog.evaluate(prog.origin_power()),
                    prog.origin_score(),
                    "case {case_idx}: program origin mismatch"
                );
                assert_eq!(prog.origin_score(), rec_score, "case {case_idx}: program origin_score mismatch");
                if let Ok(s_native) = &s0 {
                    assert_eq!(
                        prog.evaluate(c.params.total_power),
                        *s_native,
                        "case {case_idx}: program native mismatch"
                    );
                }
                prog_checked += 1;
                if case_idx % 3 == 0 {
                    let p2 = c.params.total_power.saturating_add(77_777);
                    let mut m2 = LiveModel::new_gekisou(
                        &master,
                        &deck,
                        &c.notes,
                        &c.events,
                        LiveParams { total_power: p2, ..c.params },
                        &c.setup,
                    )
                    .unwrap();
                    if let Ok(native2) = m2.run_with_random(&c.play, &c.delta, LiveRandom::new(42)) {
                        assert_eq!(
                            prog.evaluate(p2),
                            native2,
                            "case {case_idx}: program power-parameter mismatch at {p2}"
                        );
                        prog_power_checked += 1;
                    }
                }
            }
        } else {
            assert!(s0.is_err(), "recording run errored on a play plain native completed");
        }
    }
    assert!(prog_checked >= 70, "ScoreProgram coverage too low: {prog_checked}");
    assert!(prog_power_checked >= 20, "ScoreProgram power variation coverage too low: {prog_power_checked}");
}

#[test]
fn fuzz_external_overlapping_fevers_confirmation_schedules() {
    let master = fuzz_master();
    let mut rng = Rng::new(0x5EED_9999_ABCD_0001);
    let pcts = [-50i64, 0, 1, 25, 50, 100, 175, 400];
    let mut ok_cases = 0usize;
    let mut solo_ok_cases = 0usize;

    for case_idx in 0..80 {
        let n_fevers = if case_idx % 2 == 0 { 3 } else { 2 };
        let mut c = make_case(&mut rng, n_fevers, true);
        c.setup.missions = (0..3).map(|_| if case_idx % 4 == 0 { 3 } else { 1 }).collect();
        let deck: Vec<Performer> =
            (0..5).map(|m| Performer { live_skill: Some((11 + m as i64, 1)), ..Default::default() }).collect();

        let mut confs = Vec::<RankConfirmation>::new();
        for range in 0..n_fevers {
            if rng.below(4) == 0 {
                continue; // missing confirmation for this range
            }
            // Include late confirmations (near or after range end) and out-of-order arrival frames.
            let frame = if rng.below(3) == 0 {
                rng.below(c.play.frames.len()).max(20)
            } else {
                rng.below(c.play.frames.len().min(240))
            };
            confs.push(RankConfirmation {
                frame,
                range,
                rank: 1 + rng.below(5) as i32,
                percent: pcts[rng.below(pcts.len())],
            });
        }
        confs.sort_by_key(|c| (c.frame, c.range));

        if confs.len() >= 2 {
            let mut bad_dup = confs.clone();
            bad_dup[1].range = bad_dup[0].range;
            let mut m =
                LiveModel::new_gekisou_external(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
            assert!(m.set_rank_confirmation_timeline(&bad_dup).is_err(), "duplicate range must be rejected");
        }
        {
            let bad_rank = [RankConfirmation { frame: 0, range: 0, rank: 0, percent: 10 }];
            let mut m =
                LiveModel::new_gekisou_external(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
            assert!(m.set_rank_confirmation_timeline(&bad_rank).is_err(), "rank 0 must be rejected");
            let bad_rank6 = [RankConfirmation { frame: 0, range: 0, rank: 6, percent: 10 }];
            assert!(m.set_rank_confirmation_timeline(&bad_rank6).is_err(), "rank 6 must be rejected");
        }

        let mut direct =
            LiveModel::new_gekisou_external(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
        direct.set_rank_confirmation_timeline(&confs).unwrap();
        let direct_res = direct.run_with_random(&c.play, &c.delta, LiveRandom::new(0));

        // Independent unranked baseline (skills 11..=15 are pure 2000 score-up with no rank dependency).
        // Catches quiet-advance / rewind bugs that corrupt both `direct` and `OrderedLive` identically when
        // `score.fixed` is still empty.
        let mut unranked =
            LiveModel::new_gekisou_external(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
        let unranked_score = unranked
            .run_with_random(&c.play, &c.delta, LiveRandom::new(0))
            .unwrap_or_else(|e| panic!("case {case_idx}: unranked baseline failed: {e:?}"));

        // Reversed input order must sort identically inside set_rank_confirmation_timeline (access.rs).
        let mut reversed_confs = confs.clone();
        reversed_confs.reverse();
        let mut direct_rev =
            LiveModel::new_gekisou_external(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
        direct_rev.set_rank_confirmation_timeline(&reversed_confs).unwrap();
        let rev_res = direct_rev.run_with_random(&c.play, &c.delta, LiveRandom::new(0));
        match (&direct_res, &rev_res) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a, b, "case {case_idx}: reversed confirmation order changed MultiLive score");
                assert_eq!(
                    direct.gekisou_rank_bonuses(),
                    direct_rev.gekisou_rank_bonuses(),
                    "case {case_idx}: reversed confirmation order changed bonuses"
                );
            }
            _ => assert!(direct_res.is_err() && rev_res.is_err(), "reversed order Ok/Err mismatch"),
        }

        let ol = OrderedLive {
            performers: deck.clone(),
            notes: c.notes.clone(),
            events: c.events.clone(),
            params: c.params,
            gekisou: Some(c.setup.clone()),
            rank_confirmations: Some(reversed_confs.clone()),
            play: c.play.clone(),
            delta_times: c.delta.clone(),
            lottery_free: None,
        };
        let ol_model = without_trace(|| ol.simulate(&master, &[0, 1, 2, 3, 4], LiveRandom::new(0)));
        let ol_res = ol_model.as_ref().map(|m| m.score());

        match (&direct_res, &ol_res) {
            (Ok(ds), Ok(os)) => {
                ok_cases += 1;
                assert_eq!(ds, os, "case {case_idx}: external timeline vs OrderedLive mismatch");
                assert_eq!(direct.score(), *ds);
                let bonuses = direct.gekisou_rank_bonuses();
                let apps = direct.rank_confirmation_applications();
                assert_eq!(bonuses.len(), apps.len(), "case {case_idx}: bonus/application count mismatch");
                let total_frames = c.play.frames.len();
                // `add_fixed` runs in `gekisou_after` before `frames_played += 1` (0-based `app_frame`) and files on
                // the next `calculate()`; a confirmation on the final frame (`app_frame + 1 == total_frames`) stays pending.
                let flushed_bonus_sum: i32 = bonuses
                    .iter()
                    .zip(apps)
                    .filter(|&(&(b_idx, _, _, _), &(app_frame, a_idx))| {
                        assert_eq!(b_idx, a_idx, "case {case_idx}: bonus/application range mismatch");
                        app_frame + 1 < total_frames
                    })
                    .fold(0i32, |acc, (&(_, _, bonus, _), _)| acc.wrapping_add(bonus));
                assert_eq!(
                    *ds,
                    unranked_score.wrapping_add(flushed_bonus_sum),
                    "case {case_idx}: ranked score must equal unranked baseline + sum(flushed bonuses) \
                     (unranked={unranked_score}, flushed_bonus_sum={flushed_bonus_sum}, frames={total_frames}, \
                     confs={confs:?}, bonuses={bonuses:?}, apps={apps:?})"
                );
                if let Ok(olm) = &ol_model {
                    assert_eq!(
                        direct.gekisou_rank_bonuses(),
                        olm.gekisou_rank_bonuses(),
                        "case {case_idx}: bonus vector differs between direct timeline and OrderedLive"
                    );
                }
                let confirmed_ranges: BTreeSet<usize> = confs.iter().map(|c| c.range).collect();
                let bonus_ranges: BTreeSet<usize> = direct.gekisou_rank_bonuses().iter().map(|b| b.0).collect();
                assert!(
                    bonus_ranges.is_subset(&confirmed_ranges),
                    "case {case_idx}: bonus applied to unconfirmed range (missing confirmation must not add bonus)"
                );
            }
            (Err(de), Err(oe)) => {
                assert_eq!(
                    std::mem::discriminant(de),
                    std::mem::discriminant(*oe),
                    "case {case_idx}: error kind mismatch: direct={de:?}, ol={oe:?}"
                );
            }
            other => panic!(
                "case {case_idx}: direct vs OrderedLive error disagreement: {}",
                match other {
                    (Ok(_), Err(e)) => format!("direct Ok, ol Err {e:?}"),
                    (Err(e), Ok(_)) => format!("direct Err {e:?}, ol Ok"),
                    _ => "unreachable".into(),
                }
            ),
        }

        // Solo reporting controller adapter (`new_gekisou_ranked`, _soloScoreController semantics):
        // self-consistency under input permutation and bonus range containment.
        let mut solo = LiveModel::new_gekisou_ranked(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
        solo.set_rank_confirmation_timeline(&confs).unwrap();
        let solo_res = solo.run_with_random(&c.play, &c.delta, LiveRandom::new(0));
        let mut solo_rev =
            LiveModel::new_gekisou_ranked(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
        solo_rev.set_rank_confirmation_timeline(&reversed_confs).unwrap();
        let solo_rev_res = solo_rev.run_with_random(&c.play, &c.delta, LiveRandom::new(0));
        match (&solo_res, &solo_rev_res) {
            (Ok(sa), Ok(sb)) => {
                solo_ok_cases += 1;
                assert_eq!(sa, sb, "case {case_idx}: Solo adapter changed score on input permutation");
                assert_eq!(solo.gekisou_rank_bonuses(), solo_rev.gekisou_rank_bonuses());
                let bonus_ranges: BTreeSet<usize> = solo.gekisou_rank_bonuses().iter().map(|b| b.0).collect();
                let confirmed_ranges: BTreeSet<usize> = confs.iter().map(|c| c.range).collect();
                assert!(bonus_ranges.is_subset(&confirmed_ranges));
            }
            (Err(ea), Err(eb)) => {
                assert_eq!(
                    std::mem::discriminant(ea),
                    std::mem::discriminant(eb),
                    "case {case_idx}: Solo error kind mismatch: a={ea:?}, b={eb:?}"
                );
            }
            _ => panic!("case {case_idx}: Solo Ok/Err permutation mismatch"),
        }
    }
    assert!(ok_cases >= 40, "expected substantial MultiLive Ok coverage, got {ok_cases}");
    assert!(solo_ok_cases >= 40, "expected substantial Solo Ok coverage, got {solo_ok_cases}");
}

#[test]
fn fuzz_extreme_delta_times_signed_zero_and_power_boundaries() {
    let master = fuzz_master();
    let mut rng = Rng::new(0x77D0_0000_2026_1226);
    let deltas_pool = [0.0f32, -0.0f32, 0.0005, 0.004, 0.033, 0.125, 0.25];

    for case_idx in 0..80 {
        let n_fevers = 1 + rng.below(3);
        let mut c = make_case(&mut rng, n_fevers, case_idx % 2 == 0);
        for dt in &mut c.delta {
            *dt = deltas_pool[rng.below(deltas_pool.len())];
        }
        let total_power = match case_idx % 4 {
            0 => i32::MAX / 8,
            1 => 1_000_000_000,
            2 => 1,
            _ => 120_000,
        };
        c.params.total_power = total_power;
        let skill_pool = [11i64, 12, 13, 23, 24, 25, 30, 31, 32, 33, 34, 35];
        let deck: Vec<Performer> = (0..5)
            .map(|m| Performer {
                live_skill: Some((skill_pool[rng.below(skill_pool.len())], 1)),
                band_id: 1 + m as i64,
                character_id: 10 + m as i64,
                card_type: 1,
                ..Default::default()
            })
            .collect();

        let run_plain = || {
            let mut m = LiveModel::new_gekisou(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
            m.run_with_random(&c.play, &c.delta, LiveRandom::new(7)).map(|s| (s, m.score()))
        };
        let _a = run_plain();
        #[cfg(feature = "search-diagnostics")]
        {
            let run_ap_off = || {
                with_applier_plan_disabled(|| {
                    let mut m =
                        LiveModel::new_gekisou(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
                    m.run_with_random(&c.play, &c.delta, LiveRandom::new(7)).map(|s| (s, m.score()))
                })
            };
            let b = run_ap_off();
            match (&_a, &b) {
                (Ok(x), Ok(y)) => {
                    assert_eq!(x.0, y.0, "case {case_idx}: score changed with applier plan off");
                    assert_eq!(x.1, y.1, "case {case_idx}: final score() changed with applier plan off");
                }
                _ => assert!(_a.is_err() && b.is_err(), "case {case_idx}: Ok/Err divergence on extreme inputs"),
            }
        }

        // ScoreProgram must never disagree with native within its admitted domain (origin and power shifts).
        let mut rec = LiveModel::new_gekisou(&master, &deck, &c.notes, &c.events, c.params, &c.setup).unwrap();
        rec.begin_score_program_recording().unwrap();
        if let Ok(rs) = rec.run_with_random(&c.play, &c.delta, LiveRandom::new(7))
            && let Some(prog) = rec.recorded_score_program().unwrap()
        {
            assert_eq!(
                prog.evaluate(prog.origin_power()),
                rs,
                "case {case_idx}: extreme-delta program origin mismatch"
            );
        }
    }
}

#[test]
fn fuzz_pinned_3_converters_refuse_lottery_free_but_native_paths_agree() {
    let master = fuzz_master();
    let skills = std::sync::Arc::new(luck_skills(&master).unwrap());
    let mut rng = Rng::new(0x3333_9999_C0C0_2026);
    let all = permutations();
    let sub: Vec<[usize; 5]> = all.iter().step_by(10).copied().collect();
    for iter in 0..6 {
        let n_fevers = if iter % 2 == 0 { 3 } else { 2 };
        let mut c = make_case(&mut rng, n_fevers, true);
        c.setup.missions = vec![1; 3];
        let mut deck: Vec<Performer> = (0..5)
            .map(|m| Performer {
                live_skill: Some((11 + m as i64, 1)),
                band_id: 1 + m as i64,
                character_id: 10 + m as i64,
                card_type: 1,
                ..Default::default()
            })
            .collect();
        let a = rng.below(5);
        let mut b = (a + 1 + rng.below(4)) % 5;
        if b == a {
            b = (a + 1) % 5;
        }
        let mut d = (b + 1 + rng.below(4)) % 5;
        while d == a || d == b {
            d = (d + 1) % 5;
        }
        deck[a].live_skill = Some((20, 1));
        deck[b].live_skill = Some((21, 1));
        deck[d].live_skill = Some((20, 1));

        for ord_list in [&all, &sub] {
            let got = lottery_free_orders(
                &master, &skills, &deck, &c.notes, &c.events, c.params, &c.setup, &c.play, &c.delta, None, ord_list,
            );
            match got {
                Err(ournotes_sim::error::Error::Unsupported(msg)) => {
                    assert!(msg.contains("more performers convert"), "unexpected refusal reason: {msg}");
                }
                other => panic!("pinned=3 must refuse lottery_free_orders, got {other:?}"),
            }
            let ol = native_scores_ordered_live(&master, &deck, &c, ord_list);
            let fm = native_scores_fresh_model(&master, &deck, &c, ord_list);
            assert_eq!(ol, fm, "pinned=3 OrderedLive vs LiveModel mismatch iter={iter}");
        }
    }
}
