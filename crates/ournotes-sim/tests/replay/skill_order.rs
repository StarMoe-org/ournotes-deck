use super::data_with_tables;
use ournotes_sim::data::DeckData;
use ournotes_sim::live::full::{JudgedNote, LiveModel, LiveNote, LiveParams, Performer};
use ournotes_sim::live::score::LiveScoreSettings;
use ournotes_sim::replay::{ReplayMode, ReplayRequest, ReplaySession};
use ournotes_sim::scenario::Scenario;
use serde_json::{Value, json};

/// Reference trajectory for native coordinates: `LiveModel` documented input contract is `deck` in skill order
/// (`deck[position]` = member at skill-order position `position`, i.e. `performers[skill_order[position]]`) and raw
/// chart skill events `(position, time)`. All other frame inputs mirror `run_inner`'s non-raw `Normal` loop.
fn native_position_reference(
    data: &DeckData,
    session: &ReplaySession,
    r: &ReplayRequest,
) -> (i32, i32, Vec<(i32, i32, i32)>) {
    assert!(matches!(r.mode, ReplayMode::Normal) && r.raw_runtime.is_none());
    let chart = data.charts.iter().find(|c| c.score_id == r.score_id).unwrap();
    let deck: Vec<Performer> =
        r.skill_order.iter().map(|&member| Performer::from(&r.performers[member])).collect();
    let notes: Vec<LiveNote> = chart
        .notes
        .iter()
        .zip(&chart.judgement_types)
        .map(|(n, &jt)| LiveNote {
            note_id: n.id,
            time_ms: n.time_ms,
            note_operate_type: n.note_type,
            judgement_type: jt,
        })
        .collect();
    let events: Vec<(i32, i32)> = chart.skill_events().iter().map(|e| (e.index, e.time_ms)).collect();
    let music_id = session.describe_chart(r.score_id).unwrap().music_id;
    let scene = Scenario::Free(music_id).resolve(&data.master).unwrap();
    let c = chart.chart(&LiveScoreSettings::from_master(&data.master).unwrap()).unwrap();
    let params = LiveParams {
        skill_target_music_type: scene.skill_target_music_type,
        total_power: r.power,
        // `data_with_tables` sets `MasterLiveMusicScore._musicScoreLevel` to 25.
        music_level: 25,
        converted_note_count: c.converted_note_count,
        music_length_ms: r.music_length_ms,
        score_music_length_ms: r.score_music_length_ms,
        assist_factor: r.assist_factor,
    };
    let mut model = LiveModel::new(&data.master, &deck, &notes, &events, params).unwrap();
    model.set_seed(r.seed);
    let mut trace = Vec::with_capacity(r.frames.len());
    for f in &r.frames {
        model.set_live_finished(f.live_finished);
        let judged: Vec<JudgedNote> = f
            .judgements
            .iter()
            .map(|j| JudgedNote {
                note_id: j.note_id,
                judgement: j.judgement,
                judgement_time_ms: j.judgement_time_ms,
            })
            .collect();
        model.frame_timed(f.time_ms, &judged, f.delta_seconds).unwrap();
        trace.push((model.score(), model.current_life(), model.current_combo()));
    }
    (model.score(), model.current_life(), trace)
}

#[test]
fn non_identity_skill_order_applies_equal_sid_live_skills_in_native_skill_state_order() {
    let mut d = data_with_tables(|rows| {
        // Both 3002 and 3003 explicitly mapped to phase 1 so they are listed and applied in one phase pass.
        rows["MasterSkillEffectSetting"] =
            json!([{"_id":1,"_skillEffectType":3002,"_phase":1},{"_id":2,"_skillEffectType":3003,"_phase":1}]);
        rows["MasterLiveSkillEffect"] = json!([
            {"_id":1,"_liveSkillID":1,"_level":1,"_skillEffectType":3002,"_effectValue":50,
                "_activationTimeSecond":1.0,"_skillTargetIDs":[]},
            {"_id":2,"_liveSkillID":1,"_level":2,"_skillEffectType":3003,"_effectValue":0,
                "_activationTimeSecond":1.0,"_skillTargetIDs":[]}
        ]);
    });
    // Chart skill positions 0 and 1 both fire at music time 1000ms.
    d.charts[0].skill_event_ms = vec![1000, 1000];
    let session = ReplaySession::new(d.clone());
    let mut r = session.template(101, 200000, 60).unwrap();
    // Formation member 0 has the guard skill (level 2); formation member 1 has the damage skill (level 1).
    r.performers[0].live_skill = Some((1, 2));
    r.performers[1].live_skill = Some((1, 1));
    // Non-identity native skill-order index list: position 0 performs member 1 (damage), position 1 performs
    // member 0 (guard).
    r.skill_order = vec![1, 0, 2, 3, 4];
    r.trace = true;

    let (ref_score, ref_life, ref_trace) = native_position_reference(&d, &session, &r);
    let result = session.run(&r).unwrap();
    let frame_idx = r.frames.iter().position(|f| f.time_ms == 1000).unwrap();
    assert_eq!(
        ref_trace[frame_idx].1, 950,
        "native ground-truth setup: 3002 damage (position 0) queues before 3003 guard (position 1) and is not blocked"
    );
    assert_eq!(ref_life, 950);
    assert_eq!(
        result.frames[frame_idx].life, ref_trace[frame_idx].1,
        "life at 1000ms must match native SkillStateId-ordered applier pass"
    );
    assert_eq!((result.score, result.life), (ref_score, ref_life), "final score/life must match native position model");
}

#[test]
fn non_identity_skill_order_matches_native_position_model_for_factors_conditions_and_rng() {
    let mut d = data_with_tables(|rows: &mut Value| {
        rows["MasterSkillEffectSetting"] = json!([{"_id":1,"_skillEffectType":2000,"_phase":2}]);
        rows["MasterSkillCondition"] = json!([
            {"_id":1,"_conditionType":4011,"_conditionValues":[50],"_isPositive":true},
            {"_id":2,"_conditionType":4010,"_conditionValues":[],"_isPositive":true},
            {"_id":3,"_conditionType":4011,"_conditionValues":[80],"_isPositive":true},
            {"_id":4,"_conditionType":4011,"_conditionValues":[70],"_isPositive":true}
        ]);
        rows["MasterSkillConditionSet"] = json!([
            {"_id":1,"_group":1,"_conditionIds":[1]},
            {"_id":2,"_group":3,"_conditionIds":[3]},
            {"_id":3,"_group":10,"_conditionIds":[2]},
            {"_id":4,"_group":11,"_conditionIds":[1]},
            {"_id":5,"_group":12,"_conditionIds":[4]}
        ]);
        rows["MasterLiveSkillEffect"] = json!([
            {"_id":1011,"_liveSkillID":101,"_level":1,"_skillEffectType":2000,"_effectValue":12345,
                "_activationTimeSecond":1.0,"_skillConditionGroup":1,"_skillTargetIDs":[]},
            {"_id":1012,"_liveSkillID":101,"_level":2,"_skillEffectType":2000,"_effectValue":67891,
                "_activationTimeSecond":1.0,"_skillConditionGroup":3,"_skillTargetIDs":[]}
        ]);
        rows["MasterSupportSkillEffect"] = json!([
            {"_id":901,"_supportSkillID":900,"_level":1,"_skillTriggerType":1,"_activationTimeSecond":1.0,
                "_skillTriggerConditionGroup":10,"_skillConditionGroup":11,"_skillEffectType":2000,
                "_effectValue":11111,"_skillTargetIDs":[]},
            {"_id":801,"_supportSkillID":800,"_level":1,"_skillTriggerType":1,"_activationTimeSecond":1.0,
                "_skillTriggerConditionGroup":10,"_skillConditionGroup":12,"_skillEffectType":2000,
                "_effectValue":22222,"_skillTargetIDs":[]}
        ]);
    });
    d.charts[0].skill_event_ms = vec![300, 300];
    let session = ReplaySession::new(d.clone());
    for order in [vec![1, 0, 2, 3, 4], vec![2, 0, 1, 4, 3], vec![3, 2, 4, 1, 0]] {
        let mut r = session.template(101, 200000, 60).unwrap();
        // Native position 0 holds the level-2 live skill and support 900; position 1 holds level-1 and support 800
        // for the swap permutation; other permutations place them at other slots.
        for p in r.performers.iter_mut() {
            p.live_skill = None;
            p.support_skills.clear();
        }
        r.performers[1].live_skill = Some((101, 2));
        r.performers[1].support_skills = vec![(900, 1)];
        r.performers[0].live_skill = Some((101, 1));
        r.performers[0].support_skills = vec![(800, 1)];
        r.skill_order = order.clone();
        r.seed = 7;
        r.trace = true;

        let (ref_score, ref_life, ref_trace) = native_position_reference(&d, &session, &r);
        let result = session.run(&r).unwrap();
        let got_trace: Vec<(i32, i32, i32)> =
            result.frames.iter().map(|f| (f.score, f.life, f.combo)).collect();
        assert_eq!(
            (result.score, result.life),
            (ref_score, ref_life),
            "skillOrder {order:?} final score/life must match native skill-order position coordinates"
        );
        assert_eq!(got_trace, ref_trace, "skillOrder {order:?} frame trace must match native position coordinates");
    }
}
