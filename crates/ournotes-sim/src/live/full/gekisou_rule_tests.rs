//! Client 1.3.1 Gekisou rule, pending-judgement and condition checker parity (Group 3 BUG-1..4).
use super::gekisou::{
    Env, LuckHandle, M_COMBO, M_LUCK, S_COMPLETE, S_DELAY, S_END, S_FINISH, S_PLAYING, S_STANDBY, S_START,
};
use super::*;
use serde_json::json;

struct NoHandle;

impl LuckHandle for NoHandle {
    fn add(&mut self, _t: i32, _percent: i32) -> i32 {
        1
    }

    fn disable(&mut self, _t: i32, _id: i32) -> Result<(), Error> {
        Ok(())
    }
}

fn rule_model() -> LiveModel {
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
    let times = [100, 140, 180, 220, 300];
    let notes: Vec<_> = times
        .iter()
        .enumerate()
        .map(|(i, &time_ms)| LiveNote { note_id: i as i32 + 1, time_ms, note_operate_type: 1, judgement_type: 1 })
        .collect();
    let params = LiveParams {
        total_power: 1000,
        music_level: 20,
        converted_note_count: times.len() as i32,
        music_length_ms: 4000,
        score_music_length_ms: Some(4000),
        skill_target_music_type: 0,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: vec![(10, 2000)], missions: vec![1, 1, 1] };
    LiveModel::new_gekisou(&master, &[Performer::default()], &notes, &[], params, &setup).unwrap()
}

#[test]
fn cumulative_rule_end_frame_disables_from_finish_time_and_sequence() {
    // Native GekisouController.DisableCumulativeJustCountBonus (C#:1338-1358, 0x59b438c N) keeps the rule in
    // _cumulativeJustCountBonusRules and sets EndTimeMs = finishTimeMs, EndJudgementSequence = _judgementSequence - 1;
    // ComputeCumulativeJustCountBonus (C#:1417-1420) skips iff endTimeMs < timeMs ||
    // (endSeq <= sequence && endTimeMs <= timeMs). CumulativeJustCountBonusUpApplier.RemoveRule (C#:48-56) only removes
    // the applier's ruleIdMap entry. Deleting the rule loses its bonus on retroactive recounts of earlier Just notes.
    let mut m = rule_model();
    m.frame_timed(0, &[], 0.04).unwrap();
    m.frame_timed(40, &[], 0.04).unwrap();
    m.frame_timed(80, &[], 0.04).unwrap();
    assert_eq!(m.gekisou_ranges()[0].state, S_PLAYING);

    let just = |note_id, time_ms| JudgedNote { note_id, judgement: 6, judgement_time_ms: time_ms };
    m.frame_timed(120, &[just(1, 100)], 0.04).unwrap();
    m.frame_timed(160, &[just(2, 140)], 0.04).unwrap();
    m.frame_timed(200, &[just(3, 180)], 0.04).unwrap();
    assert_eq!(m.gekisou_ranges()[0].just_count, 3);

    m.rows = std::sync::Arc::from(vec![EffectRow {
        id: 1,
        effect_type: 13002,
        effect_value: 10,
        max_effect_value: 0,
        effect_limit_count: 0,
        targets: Ok(vec![]),
        applier: super::applier_plan::ApplierPlan::compile(13002, true),
    }]);
    let key = StateKey::Live { row_id: 1, member: 0, index: 0 };
    let mut st = EffectState {
        state: EXECUTE_FRAME,
        execute_ms: 205,
        cumulative_unit: 2,
        cumulative_max: 0,
        ..Default::default()
    };
    assert!(m.apply_gekisou(0, &mut st, 0, key).unwrap());
    m.frame_timed(216, &[], 0.04).unwrap();
    // cum_base 1, 2, 3 -> steps 0, 1, 1 -> just 1, 12, 23 (C#:1083).
    assert_eq!(m.gekisou_ranges()[0].just_count, 23);

    m.frame_timed(220, &[], 0.04).unwrap();
    st = EffectState { state: END_FRAME, finish_ms: 220, cumulative_unit: 2, cumulative_max: 0, ..Default::default() };
    assert!(m.apply_gekisou(0, &mut st, 0, key).unwrap());
    m.frame_timed(224, &[], 0.04).unwrap();
    // Prior entries (times 100/140/180 < 220, seq 0..2 <= end_seq 2) still apply on the disable-triggered full recount.
    assert_eq!(m.gekisou_ranges()[0].just_count, 23);

    // A note judged after disable with chart time == finish_ms (220) has seq 3 > end_seq 2 -> rule skipped.
    m.frame_timed(240, &[just(4, 220)], 0.04).unwrap();
    assert_eq!(m.gekisou_ranges()[0].just_count, 24);
    m.frame_timed(320, &[just(5, 300)], 0.04).unwrap();
    assert_eq!(m.gekisou_ranges()[0].just_count, 25);
}

#[test]
fn pre_start_target_judgements_queue_until_range_start_but_update_last_times() {
    // Native UpdateStateJudgementCount calls AddJudgementHistory (state <= 2 queues to _pendingJudgementPerRange and
    // returns, GekisouController.cs:393 0x59b2880), then updates LastCombo/LastJustJudgedNoteTimeMs immediately
    // (0x59b1480/0x59b14f0). ConsumePendingJudgements (0x59b0794) runs at Controller.Update start (0x59b0428) for
    // state >= 3 and assigns Sequence = _judgementSequence++ at consumption time.
    let mut c = Controller::new(
        vec![(0, 2000, M_COMBO)],
        [(1, 1000), (2, 1010)].into_iter(),
        &Master::default(),
        100,
        100,
        0,
        0,
    )
    .unwrap();
    c.states[0].state = S_STANDBY;
    let mut random = LiveRandom::new(0);
    let mut handle = NoHandle;
    let mut env = Env { random: &mut random, handle: &mut handle };

    // Early judgements of target notes (tn > t) before the fever starts.
    c.update(950, &[(1, 1, 1000, 6), (2, 1, 1010, 5)], &[], 0, &mut env).unwrap();
    assert_eq!(
        (c.states[0].combo, c.states[0].just),
        (0, 0),
        "pre-start judgements must not enter history/recount yet"
    );
    assert_eq!(c.states[0].last_combo_ms, 1010, "LastComboJudgedNoteTimeMs updates immediately pre-start");
    assert_eq!(c.states[0].last_just_ms, 1000, "LastJustJudgedNoteTimeMs updates immediately pre-start");

    c.update(960, &[], &[], 0, &mut env).unwrap();
    assert_eq!((c.states[0].combo, c.states[0].just), (0, 0), "still Standby: pending judgements stay queued");

    c.states[0].state = S_START;
    c.update(1005, &[], &[], 0, &mut env).unwrap();
    assert_eq!((c.states[0].combo, c.states[0].just), (2, 1), "consumed once state >= RangeStartFrame");
}

fn ask_combo_at_least(c: &Controller, threshold: i64) -> (bool, i64, Option<i32>) {
    let mut life = LifeController::new(1000, Default::default(), 4000).unwrap();
    let mut random = LiveRandom::new(0);
    let mut checker = Checker::ComboAtLeast { threshold, override_ms: None };
    let mut ctx = CheckCtx {
        prev_confirmed_rank: None,
        life: &mut life,
        random: &mut random,
        frame_time: 1100,
        current_combo: 0,
        judged: &[],
        events: &[],
        live_effects: &[],
        gk: Some(GkView { ctrl: c, prev_lots: &[], prev_lot_ms: 0 }),
    };
    let (ok, hits) = checker.check(&mut ctx).unwrap();
    (ok, hits, checker.override_time())
}

#[test]
fn combo_at_least_override_uses_first_reaching_note_of_last_update_plus_one() {
    // GekisouComboCountGreaterEqualChecker.Check (0x59cb9b8 N) calls TryGetComboReachedNoteTimeMsInLastUpdate
    // (GekisouRangeState.cs:91-113, 0x59b76b0 N) on the history slice appended during the last Controller.Update:
    // if the trailing run of ComboAfter >= threshold crossed inside that slice (ComboBefore[first] < threshold),
    // OverrideTimeMs = firstReachedTimeMs + 1; otherwise it falls back to LastComboJudgedNoteTimeMs (no +1).
    let mut c = Controller::new(
        vec![(0, 2000, M_COMBO)],
        [(1, 990), (2, 1000), (3, 1020)].into_iter(),
        &Master::default(),
        100,
        100,
        0,
        0,
    )
    .unwrap();
    c.states[0].state = S_PLAYING;
    c.current_playing_index = 0;
    let mut random = LiveRandom::new(0);
    let mut handle = NoHandle;
    let mut env = Env { random: &mut random, handle: &mut handle };

    // One update judges two notes: combo 0 -> 1 (at 990) -> 2 (at 1000), last_combo_ms = 1000.
    // Native picks the note that crossed the threshold inside this update (+1 ms, possibly next score frame),
    // not the last combo note's chart time.
    c.update(1000, &[(1, 1, 990, 5), (2, 1, 1000, 5)], &[], 0, &mut env).unwrap();
    assert_eq!(c.states[0].combo, 2);
    assert_eq!(ask_combo_at_least(&c, 1), (true, 1, Some(991)));
    assert_eq!(ask_combo_at_least(&c, 2), (true, 1, Some(1001)));

    // Empty new update slice -> lists cleared and not refilled -> fallback to last_combo_ms without +1.
    c.update(1010, &[], &[], 0, &mut env).unwrap();
    assert_eq!(ask_combo_at_least(&c, 2), (true, 1, Some(1000)));

    // Partial resume recount with only one new history entry at 1020 crossing 2 -> 3: OverrideTimeMs = 1021.
    c.update(1020, &[(3, 1, 1020, 5)], &[], 0, &mut env).unwrap();
    assert_eq!(c.states[0].combo, 3);
    assert_eq!(ask_combo_at_least(&c, 3), (true, 1, Some(1021)));
    assert_eq!(ask_combo_at_least(&c, 0), (false, 0, None));
}

fn ask_lot_result(c: Option<&Controller>, target: i64) -> (bool, i64, Option<i32>) {
    let mut life = LifeController::new(1000, Default::default(), 4000).unwrap();
    let mut random = LiveRandom::new(0);
    let mut checker = Checker::LuckLotResult { target, override_ms: None, frame_execute_count: 1 };
    let gk = c.map(|ctrl| GkView { ctrl, prev_lots: &[3, 1, 3], prev_lot_ms: 800 });
    let mut ctx = CheckCtx {
        prev_confirmed_rank: None,
        life: &mut life,
        random: &mut random,
        frame_time: 900,
        current_combo: 0,
        judged: &[],
        events: &[],
        live_effects: &[],
        gk,
    };
    let (ok, hits) = checker.check(&mut ctx).unwrap();
    (ok, hits, checker.override_time())
}

#[test]
fn luck_lot_result_requires_playing_luck_range_at_current_playing_index() {
    // GekisouLuckLotResultChecker.Check (0x59cd390 N) calls IsLuckRangePlaying (0x59cd584 N, C#:36-53) before
    // reading GetPrevFrameLuckLotResultList: idx >= 0, GetGekisouMissionType(idx) == Luck(2), and state in
    // {RangeStartFrame(3), Playing(4)} only; otherwise hitCount = 0 and IsOverrideTimeMs = false.
    let mut c =
        Controller::new(vec![(0, 2000, M_LUCK)], std::iter::empty(), &Master::default(), 100, 100, 0, 0).unwrap();
    c.current_playing_index = 0;
    for st in [S_START, S_PLAYING] {
        c.states[0].state = st;
        assert_eq!(ask_lot_result(Some(&c), 3), (true, 2, Some(800)), "positive control in state {st}");
    }
    for st in [S_STANDBY, S_END, S_DELAY, S_COMPLETE, S_FINISH] {
        c.states[0].state = st;
        assert_eq!(
            ask_lot_result(Some(&c), 3),
            (false, 0, None),
            "must not hit outside S_START/S_PLAYING (state {st})"
        );
    }

    c.states[0].state = S_PLAYING;
    c.ranges[0].mission = M_COMBO;
    assert_eq!(ask_lot_result(Some(&c), 3), (false, 0, None), "current playing range is not Luck");

    c.ranges[0].mission = M_LUCK;
    c.current_playing_index = -1;
    assert_eq!(ask_lot_result(Some(&c), 3), (false, 0, None), "no current playing range");
    assert_eq!(ask_lot_result(None, 3), (false, 0, None), "no Gekisou state");
}

#[test]
fn range_complete_s_end_falls_back_to_current_playing_range_and_luck_frame_execute_count() {
    let mut c =
        Controller::new(vec![(0, 2000, M_LUCK)], std::iter::empty(), &Master::default(), 100, 100, 0, 0).unwrap();
    c.current_playing_index = 0;
    c.states[0].state = S_PLAYING;
    let mut life = LifeController::new(1000, Default::default(), 4000).unwrap();
    let mut random = LiveRandom::new(0);
    let mut lot = Checker::LuckLotResult { target: 3, override_ms: None, frame_execute_count: 1 };
    let mut ctx = CheckCtx {
        prev_confirmed_rank: None,
        life: &mut life,
        random: &mut random,
        frame_time: 900,
        current_combo: 0,
        judged: &[],
        events: &[],
        live_effects: &[],
        gk: Some(GkView { ctrl: &c, prev_lots: &[3, 1, 3], prev_lot_ms: 800 }),
    };
    assert_eq!(lot.check(&mut ctx).unwrap(), (true, 2));
    assert_eq!(lot.frame_execute_count(), 2);
    lot.reset(&mut ctx).unwrap();
    assert_eq!(lot.frame_execute_count(), 1);

    let mut rc = Checker::RangeComplete { detect_state: S_END, override_ms: None };
    // Non-S_END current playing range with empty state_updates -> false.
    ctx.gk = Some(GkView { ctrl: &c, prev_lots: &[], prev_lot_ms: 0 });
    assert_eq!(rc.check(&mut ctx).unwrap(), (false, 0));
    assert_eq!(rc.override_time(), None);

    // S_END current playing range with empty state_updates -> true, override_ms = end_ms + 1.
    c.states[0].state = S_END;
    let mut ctx = CheckCtx {
        prev_confirmed_rank: None,
        life: &mut life,
        random: &mut random,
        frame_time: 900,
        current_combo: 0,
        judged: &[],
        events: &[],
        live_effects: &[],
        gk: Some(GkView { ctrl: &c, prev_lots: &[], prev_lot_ms: 0 }),
    };
    assert_eq!(rc.check(&mut ctx).unwrap(), (true, 1));
    assert_eq!(rc.override_time(), Some(2001));

    // No current playing range -> false.
    c.current_playing_index = -1;
    let mut ctx = CheckCtx {
        prev_confirmed_rank: None,
        life: &mut life,
        random: &mut random,
        frame_time: 900,
        current_combo: 0,
        judged: &[],
        events: &[],
        live_effects: &[],
        gk: Some(GkView { ctrl: &c, prev_lots: &[], prev_lot_ms: 0 }),
    };
    assert_eq!(rc.check(&mut ctx).unwrap(), (false, 0));
    assert_eq!(rc.override_time(), None);
}

#[test]
fn condition_4013_play_target_band_music_and_composite_frame_execute_count() {
    let tables = serde_json::json!({
        "MasterSkillCondition": [
            {"_id": 1, "_conditionType": 4013, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [10]},
            {"_id": 2, "_conditionType": 4013, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [11]},
            {"_id": 3, "_conditionType": 4013, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [12]}
        ],
        "MasterSkillTarget": [
            {"_id": 10, "_skillTargetType": 1, "_bandID": 2},
            {"_id": 11, "_skillTargetType": 1, "_bandID": 5},
            {"_id": 12, "_skillTargetType": 1, "_bandID": 0}
        ]
    });
    let texts: Vec<(String, String)> = tables
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::json!({"_allData": v}).to_string()))
        .collect();
    let master =
        Master::from_json_tables(|name| texts.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())).unwrap();

    let mut life = LifeController::new(1000, Default::default(), 4000).unwrap();
    let mut random = LiveRandom::new(0);
    let bands = crate::live::full::MusicBandIds::try_from_slice(&[1, 2]).unwrap();
    let f = Factory::with_music_band_ids(&master, &[], 1000, 0, 1, bands);
    let mut ctx = CheckCtx {
        prev_confirmed_rank: None,
        life: &mut life,
        random: &mut random,
        frame_time: 100,
        current_combo: 0,
        judged: &[],
        events: &[],
        live_effects: &[],
        gk: None,
    };
    assert_eq!(f.one(1, 0).unwrap().unwrap().check(&mut ctx).unwrap(), (true, 1));
    assert_eq!(f.one(2, 0).unwrap().unwrap().check(&mut ctx).unwrap(), (false, 0));
    assert_eq!(f.one(3, 0).unwrap().unwrap().check(&mut ctx).unwrap(), (false, 0));

    let empty = Factory::with_music_band_ids(&master, &[], 1000, 0, 1, crate::live::full::MusicBandIds::EMPTY);
    assert_eq!(empty.one(1, 0).unwrap().unwrap().check(&mut ctx).unwrap(), (false, 0));

    let mut c =
        Controller::new(vec![(0, 2000, M_LUCK)], std::iter::empty(), &Master::default(), 100, 100, 0, 0).unwrap();
    c.current_playing_index = 0;
    c.states[0].state = S_PLAYING;
    ctx.gk = Some(GkView { ctrl: &c, prev_lots: &[3, 1, 3, 3], prev_lot_ms: 500 });
    let mut and = Checker::And {
        items: vec![
            Checker::Fixed(true),
            Checker::LuckLotResult { target: 3, override_ms: None, frame_execute_count: 1 },
        ],
        resettable: vec![false, false],
        override_ms: None,
        override_end_ms: None,
        frame_execute_count: 1,
    };
    assert_eq!(and.check(&mut ctx).unwrap(), (true, 3));
    assert_eq!(and.frame_execute_count(), 3);
    and.reset(&mut ctx).unwrap();
    assert_eq!(and.frame_execute_count(), 1);
    let mut or = Checker::Or {
        items: vec![
            Checker::Fixed(false),
            Checker::LuckLotResult { target: 3, override_ms: None, frame_execute_count: 1 },
        ],
        override_ms: None,
        override_end_ms: None,
        frame_execute_count: 1,
    };
    assert_eq!(or.check(&mut ctx).unwrap(), (true, 3));
    assert_eq!(or.frame_execute_count(), 3);

    // Overflow (> 8 distinct positive band ids) returns Error::Capacity; non-positive ids and dupes are ignored.
    let dedup = crate::live::full::MusicBandIds::try_from_slice(&[0, -1, 2, 2, 3]).unwrap();
    assert_eq!(dedup.as_slice(), &[2, 3]);
    assert!(matches!(
        crate::live::full::MusicBandIds::try_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9]),
        Err(crate::Error::Capacity(_))
    ));
    let base_music = crate::master::LiveMusicRow { band_ids: vec![2, 4], ..Default::default() };
    let reg = crate::master::ArenaLeagueRegulationRow { live_music_type: 3, ..Default::default() };
    let arena_song = crate::cards::SongView::from_arena_regulation(&base_music, &reg);
    assert_eq!(arena_song.music_type, 3);
    assert_eq!(arena_song.band_ids, vec![2, 4]);
}

#[test]
fn live_model_wires_check_release_on_execute_only_for_gekisou_types_4_and_5() {
    use crate::live::full::{GekisouSetup, LiveModel, LiveNote, LiveParams, Performer};
    let tables = serde_json::json!({
        "MasterLiveSettings": [
            {"_id": 1, "_key": "note_score_adjustment_factor", "_value": "3"},
            {"_id": 2, "_key": "note_score_life_onus_factor", "_value": "0.5"},
            {"_id": 3, "_key": "life_base", "_value": "1000"},
            {"_id": 4, "_key": "life_denger", "_value": "300"},
            {"_id": 5, "_key": "gekisou_luck_gauge_max", "_value": "100"},
            {"_id": 6, "_key": "gekisou_luck_gauge_max_rush", "_value": "100"},
            {"_id": 7, "_key": "gekisou_luck_rush_score_bonus_percent", "_value": "10"}
        ],
        "MasterLiveNoteParameter": [{"_id": 1, "_noteOperateType": 1, "_scorePercent": 100}],
        "MasterLiveJudgementParameter": [{"_id": 1, "_noteSimulateJudgement": 5, "_scorePercent": 100, "_damage": 0}],
        "MasterLiveJudgementTiming": [{"_id": 1, "_noteJudgementType": 1, "_noteSimulateJudgement": 5, "_afterMs": 0}],
        "MasterSkillTarget": [{"_id": 1, "_skillTargetType": 5, "_gekisouMissionType": 1}],
        "MasterSkillCondition": [
            {"_id": 1, "_conditionType": 7010, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [1]},
            {"_id": 2, "_conditionType": 8000, "_conditionValues": [], "_isPositive": false, "_conditionTargetIDs": []}
        ],
        "MasterSkillConditionSet": [
            {"_id": 1, "_group": 1, "_conditionIds": [1]},
            {"_id": 2, "_group": 2, "_conditionIds": [2]}
        ],
        "MasterSupportSkill": [{"_id": 10}],
        "MasterSupportSkillEffect": [{
            "_id": 101, "_supportSkillID": 10, "_level": 1, "_skillTriggerType": 1,
            "_skillTriggerConditionGroup": 1, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 2,
            "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 5.0,
            "_effectValue": 10000, "_maxEffectValue": 0, "_effectLimitCount": 0,
            "_skillCumulativeConditionID": 0, "_effectExecuteLimitCount": 0,
            "_effectExecuteLimitResetConditionGroup": 0
        }],
        "MasterGekisouSkill": [{"_id": 20, "_gekisouMissionType": 1}],
        "MasterGekisouSupportSkill": [{"_id": 30, "_gekisouMissionType": 1}],
        "MasterGekisouSupportSkillEffect": [{
            "_id": 301, "_gekisouSupportSkillID": 30, "_level": 1, "_skillTriggerType": 1,
            "_skillTriggerConditionGroup": 1, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 2,
            "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 5.0,
            "_effectValue": 10000, "_maxEffectValue": 0, "_effectLimitCount": 0,
            "_skillCumulativeConditionID": 0, "_effectExecuteLimitCount": 0,
            "_effectExecuteLimitResetConditionGroup": 0
        }]
    });
    let texts: Vec<(String, String)> = tables
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::json!({"_allData": v}).to_string()))
        .collect();
    let master =
        Master::from_json_tables(|name| texts.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())).unwrap();
    let notes = vec![LiveNote { note_id: 1, note_operate_type: 1, judgement_type: 1, time_ms: 80 }];
    let params = LiveParams {
        skill_target_music_type: 0,
        music_band_ids: Default::default(),
        total_power: 1000,
        music_level: 10,
        converted_note_count: 1,
        music_length_ms: 2000,
        score_music_length_ms: None,
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: vec![(50, 500)], missions: vec![1, 1, 1] };

    // Support (SkillType 3) skips CheckReleaseOnExecute: stays active into EXECUTING and covers the note at 80.
    let sup_deck = [Performer { support_skills: vec![(10, 1)], ..Default::default() }];
    let mut sup = LiveModel::new_gekisou(&master, &sup_deck, &notes, &[], params, &setup).unwrap();
    sup.frame_timed(60, &[], 0.04).unwrap();
    assert_eq!(sup.cond[0].updater.updaters[8].state.state, crate::live::full::engine::EXECUTE_FRAME);
    assert_eq!(sup.cond[0].updater.updaters[8].state.released_on_execute, None);
    sup.frame_timed(100, &[], 0.04).unwrap();
    assert_eq!(sup.cond[0].updater.updaters[8].state.state, crate::live::full::engine::EXECUTING);

    // GekisouSupport (SkillType 5) runs CheckReleaseOnExecute: ends on frame 100 with finish_ms = max(60, 50) = 60.
    let gk_deck =
        [Performer { gekisou_skill: Some((20, 1)), gekisou_support_skills: vec![(30, 1)], ..Default::default() }];
    let mut gk = LiveModel::new_gekisou(&master, &gk_deck, &notes, &[], params, &setup).unwrap();
    gk.frame_timed(60, &[], 0.04).unwrap();
    let gk_skill = gk.cond.iter().find(|c| !c.updater.updaters.is_empty()).expect("gekisou support effect");
    assert_eq!(gk_skill.updater.updaters[8].state.state, crate::live::full::engine::EXECUTE_FRAME);
    assert_eq!(gk_skill.updater.updaters[8].state.released_on_execute, Some(60));
    gk.frame_timed(100, &[], 0.04).unwrap();
    let gk_skill = gk.cond.iter().find(|c| !c.updater.updaters.is_empty()).expect("gekisou support effect");
    assert_eq!(gk_skill.updater.updaters[8].state.state, crate::live::full::engine::END_FRAME);
    assert_eq!(gk_skill.updater.updaters[8].state.finish_ms, 60);
}
