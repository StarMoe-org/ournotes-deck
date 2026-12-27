//! Complete(7) frozen range score / fixed rank bonus invariance and Loop 2 one-`add_fixed`-per-frame serialization
//! (PR #1 P1 / P7 protections, native `LiveModel` ground truth).
use super::*;
use crate::live::skill::FactorCommand;
use crate::master::Master;
use crate::replay::RankConfirmation;
use serde_json::json;

fn ext_model(fevers: &[(i32, i32)], note_times: &[i32], score_length: i32) -> LiveModel {
    let lots: Vec<_> =
        (0..5).map(|kind| json!({"_id":kind+1,"_chanceLotType":kind,"_lotResult":3,"_weight":1})).collect();
    let tables = json!({
        "MasterLiveSettings":[
            {"_id":1,"_key":"note_score_adjustment_factor","_value":"3"},
            {"_id":2,"_key":"note_score_life_onus_factor","_value":"0.5"},
            {"_id":3,"_key":"life_base","_value":"1000"},
            {"_id":4,"_key":"life_denger","_value":"300"},
            {"_id":5,"_key":"gekisou_luck_gauge_max","_value":"140"},
            {"_id":6,"_key":"gekisou_luck_gauge_max_rush","_value":"70"},
            {"_id":7,"_key":"gekisou_luck_rush_score_bonus_percent","_value":"10"}],
        "MasterLiveNoteParameter":[{"_id":1,"_noteOperateType":1,"_scorePercent":100}],
        "MasterLiveJudgementParameter":[
            {"_id":1,"_noteSimulateJudgement":5,"_scorePercent":100,"_damage":0},
            {"_id":2,"_noteSimulateJudgement":6,"_scorePercent":100,"_damage":0}],
        "MasterLiveJudgementTiming":[
            {"_id":1,"_noteJudgementType":1,"_noteSimulateJudgement":5,"_afterMs":100},
            {"_id":2,"_noteJudgementType":1,"_noteSimulateJudgement":6,"_afterMs":100}],
        "MasterLiveGekisouLuckBasePoint":[
            {"_id":1,"_noteCategory":0,"_noteSimulateJudgement":5,"_weight":1,"_basePoint":0},
            {"_id":2,"_noteCategory":0,"_noteSimulateJudgement":6,"_weight":1,"_basePoint":0}],
        "MasterLiveGekisouLuckBonusLot":lots,
        "MasterSkillEffectSetting":[],
        "MasterLiveSkillEffect":[],
        "MasterGekisouSkill":[{"_id":1,"_gekisouMissionType":1}],
        "MasterGekisouSkillEffect":[]
    });
    let texts: Vec<_> = tables
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, rows)| (name.clone(), json!({"_allData":rows}).to_string()))
        .collect();
    let master =
        Master::from_json_tables(|name| texts.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()))
            .unwrap();
    let notes: Vec<LiveNote> = note_times
        .iter()
        .enumerate()
        .map(|(i, &time_ms)| LiveNote { note_id: i as i32 + 1, time_ms, note_operate_type: 1, judgement_type: 1 })
        .collect();
    let params = LiveParams {
        total_power: 1000,
        music_level: 20,
        converted_note_count: note_times.len() as i32,
        music_length_ms: score_length,
        score_music_length_ms: Some(score_length),
        skill_target_music_type: 0,
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: fevers.to_vec(), missions: vec![1, 1, 1] };
    LiveModel::new_gekisou_external(&master, &[Performer::default()], &notes, &[], params, &setup).unwrap()
}

fn schedule_frames(t_end: i32, note_times: &[i32], step_pattern: &[i32]) -> Vec<(i32, Vec<JudgedNote>, f32)> {
    let mut out = Vec::new();
    let mut judged = vec![false; note_times.len()];
    let mut t = 0i32;
    let mut step_idx = 0usize;
    while t <= t_end {
        let mut hits = Vec::new();
        for (ni, &nt) in note_times.iter().enumerate() {
            if !judged[ni] && t >= nt {
                judged[ni] = true;
                hits.push(JudgedNote { note_id: ni as i32 + 1, judgement: 5, judgement_time_ms: nt });
            }
        }
        let step = step_pattern[step_idx % step_pattern.len()];
        step_idx += 1;
        out.push((t, hits, step as f32 / 1000.0));
        t += step;
    }
    out
}

#[test]
fn post_freeze_backdated_disable_keeps_frozen_range_score_and_fixed_bonus() {
    // Range 0 `(80, 360)` and range 1 `(140, 520)` overlap; `end_ms` sit in distinct 40 ms score buckets.
    let fevers = [(80, 360), (140, 520)];
    let mut note_times = vec![40, 120, 160, 200, 240, 280, 320, 200, 260, 340, 420, 480, 1500, 1600];
    note_times.sort_unstable();
    note_times.dedup();
    let score_length = 2400;
    let frames = schedule_frames(score_length + 200, &note_times, &[16, 20, 33, 40, 17]);
    let mut model = ext_model(&fevers, &note_times, score_length);
    model
        .set_rank_confirmation_timeline(&[
            RankConfirmation { frame: 0, range: 0, rank: 1, percent: 25 },
            RankConfirmation { frame: 0, range: 1, rank: 1, percent: 40 },
        ])
        .unwrap();

    // File a positive note-score factor at t=20 (score frame 1) before any range note so it is active on every
    // range note when range 0 freezes at Complete(7).
    model.score.add_factor(FactorCommand {
        time_ms: 20,
        owner_id: 777,
        note_mill: 150_000,
        ..Default::default()
    });

    let mut next_frame = 0usize;
    let mut judged_before_freeze = std::collections::HashSet::new();
    let mut freeze0_seen = false;
    let mut settle_tail = 0usize;
    while next_frame < frames.len() {
        let (t, hits, dt) = &frames[next_frame];
        model.frame_timed(*t, hits, *dt).unwrap();
        if !freeze0_seen && model.gekisou_ranges()[0].state == 7 {
            freeze0_seen = true;
        } else if !freeze0_seen {
            // Notes judged in frames strictly before the freeze frame are already in the frozen snapshot.
            for h in hits {
                judged_before_freeze.insert(h.note_id);
            }
        }
        next_frame += 1;
        if model.gekisou_rank_bonuses().len() == fevers.len() {
            settle_tail += 1;
            if settle_tail >= 3 {
                break;
            }
        }
    }
    assert_eq!(model.gekisou_rank_bonuses().len(), 2, "both external confirmations must apply within the play");
    assert!(freeze0_seen);

    let ranges0 = model.gekisou_ranges();
    let frozen_range_score = ranges0[0].end_score.wrapping_sub(ranges0[0].start_score);
    let bonuses_before = model.gekisou_rank_bonuses().to_vec();
    let (_, _, b0, p0) = bonuses_before.iter().find(|b| b.0 == 0).copied().unwrap();
    assert_eq!(b0, ((i128::from(frozen_range_score) * i128::from(p0)) / 100) as i32);

    // Choose a target note inside `(start_ms, end_ms]` that was already judged before the freeze frame.
    let target_nt = note_times
        .iter()
        .copied()
        .find(|&nt| nt > 60 && nt <= fevers[0].1 - 40)
        .expect("target note inside range 0");
    let target_id = (note_times.iter().position(|&x| x == target_nt).unwrap() + 1) as i32;
    assert!(judged_before_freeze.contains(&target_id), "target note must be in the frozen snapshot already");
    assert!(target_nt > 20, "positive factor start must precede target note");

    let mut control = model.clone();
    // Backdated disable filed only on the `model` branch after freeze: time_ms == target_nt <= target note time,
    // so on the next rewind/re-execution factor-before-note applies the disable before computing that note.
    model.score.add_factor(FactorCommand {
        time_ms: target_nt,
        owner_id: 777,
        note_mill: -150_000,
        ..Default::default()
    });
    for (t, hits, dt) in &frames[next_frame..] {
        control.frame_timed(*t, hits, *dt).unwrap();
        model.frame_timed(*t, hits, *dt).unwrap();
    }

    let ranges_after_c = control.gekisou_ranges();
    let ranges_after_b = model.gekisou_ranges();
    assert_eq!(ranges_after_c[0].end_score.wrapping_sub(ranges_after_c[0].start_score), frozen_range_score);
    assert_eq!(ranges_after_b[0].end_score.wrapping_sub(ranges_after_b[0].start_score), frozen_range_score);
    assert_eq!(control.gekisou_rank_bonuses(), bonuses_before.as_slice());
    assert_eq!(model.gekisou_rank_bonuses(), bonuses_before.as_slice());
    assert!(
        model.score() < control.score(),
        "post-freeze backdated disable must lower final note score (got {} vs control {})",
        model.score(),
        control.score()
    );
}

#[test]
fn same_frame_completions_with_zero_percent_apply_one_fixed_score_per_play_frame() {
    let mut found: Option<Vec<(i32, i32)>> = None;
    for e0 in [320, 360, 400, 440] {
        let fevers = [(100, e0), (100, e0 + 40)];
        let mut note_times: Vec<i32> = (0..24).map(|i| 80 + i * 40).collect();
        note_times.sort_unstable();
        let frames = schedule_frames(4000, &note_times, &[60]);
        let mut probe = ext_model(&fevers, &note_times, 4000);
        for (t, hits, dt) in &frames {
            probe.frame_timed(*t, hits, *dt).unwrap();
            let states: Vec<u8> = probe.gekisou_ranges().iter().map(|r| r.state).collect();
            if states.iter().filter(|&&s| s == 7).count() >= 2 {
                found = Some(fevers.to_vec());
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let fevers = found.expect("two overlapping ranges with ends one 40ms frame apart complete on the same play frame");

    for (p0, p1) in [(0i64, 0i64), (0, 25), (30, 0)] {
        let mut note_times: Vec<i32> = (0..24).map(|i| 80 + i * 40).collect();
        note_times.sort_unstable();
        let frames = schedule_frames(4000, &note_times, &[60]);
        let mut m = ext_model(&fevers, &note_times, 4000);
        m.set_rank_confirmation_timeline(&[
            RankConfirmation { frame: 0, range: 0, rank: 1, percent: p0 },
            RankConfirmation { frame: 0, range: 1, rank: 1, percent: p1 },
        ])
        .unwrap();
        let mut seen_frame: [Option<usize>; 2] = [None, None];
        for (i, (t, hits, dt)) in frames.iter().enumerate() {
            let before = m.gekisou_rank_bonuses().len();
            m.frame_timed(*t, hits, *dt).unwrap();
            let after = m.gekisou_rank_bonuses().len();
            assert!(after >= before && after - before <= 1, "at most one rank bonus (one add_fixed) per play frame");
            for b in m.gekisou_rank_bonuses() {
                if b.0 < 2 && seen_frame[b.0].is_none() {
                    seen_frame[b.0] = Some(i);
                }
            }
        }
        assert!(seen_frame[0].is_some() && seen_frame[1].is_some(), "both bonuses applied");
        assert_ne!(
            seen_frame[0], seen_frame[1],
            "two ranges completing on the same frame with ready confirmations must apply bonuses on different frames"
        );
        let ranges = m.gekisou_ranges();
        for &(idx, _rank, bonus, pct) in m.gekisou_rank_bonuses() {
            let rs = ranges[idx].end_score.wrapping_sub(ranges[idx].start_score);
            assert_eq!(bonus, ((i128::from(rs) * i128::from(pct)) / 100) as i32);
            if pct == 0 {
                assert_eq!(bonus, 0, "zero-percent confirmation still files a zero fixed bonus cleanly");
            }
        }
    }
}

#[test]
fn late_external_confirmation_matches_unranked_plus_bonus_without_rewind_loss() {
    // Regression for `can_advance_quiet`: when range 0 completes before any rank confirmation arrives,
    // `score.fixed` is still empty after Complete(7)'s rewind to `r.end_ms`. Subsequent frames must still
    // re-execute already-filed notes/factors above the rewound cursor instead of skipping them.
    let fevers = [(400, 1200), (400, 1240), (400, 1280)];
    let note_times: Vec<i32> = (0..32).map(|i| 100 + i * 100).collect();
    let frames = schedule_frames(4200, &note_times, &[16]);
    let late_frame = frames.iter().position(|&(t, _, _)| t >= 3300).expect("late frame after all completions");

    let mut unranked = ext_model(&fevers, &note_times, 4200);
    let mut ranked = ext_model(&fevers, &note_times, 4200);
    ranked
        .set_rank_confirmation_timeline(&[
            RankConfirmation { frame: late_frame, range: 0, rank: 1, percent: 100 },
            RankConfirmation { frame: late_frame, range: 1, rank: 2, percent: 100 },
            RankConfirmation { frame: late_frame, range: 2, rank: 3, percent: 100 },
        ])
        .unwrap();

    for &(t, ref hits, dt) in &frames {
        unranked.frame_timed(t, hits, dt).unwrap();
        ranked.frame_timed(t, hits, dt).unwrap();
    }

    let unranked_ranges = unranked.gekisou_ranges();
    let ranked_ranges = ranked.gekisou_ranges();
    assert_eq!(unranked_ranges.len(), 3);
    for idx in 0..3 {
        assert_eq!(
            unranked_ranges[idx].start_score, ranked_ranges[0].start_score,
            "range {idx} unranked start_score must match frozen baseline without double-undo"
        );
        assert!(unranked_ranges[idx].start_score > 0);
    }
    assert_eq!(ranked.gekisou_rank_bonuses().len(), 3);
    let bonus_sum: i32 = ranked.gekisou_rank_bonuses().iter().fold(0i32, |acc, b| acc.wrapping_add(b.2));
    assert_eq!(ranked.score(), unranked.score().wrapping_add(bonus_sum));
}
