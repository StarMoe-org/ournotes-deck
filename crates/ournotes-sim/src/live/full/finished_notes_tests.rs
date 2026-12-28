//! FinishedAllNoteUpdate parity: score calculation time clamp and combo evaluation at int.MaxValue.
use super::*;
use serde_json::json;

fn model(note_times: &[i32], score_length: i32, music_length: i32) -> LiveModel {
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
        "MasterLiveJudgementParameter":[{"_id":1,"_noteSimulateJudgement":5,"_scorePercent":100,"_damage":0}],
        "MasterLiveJudgementTiming":[{"_id":1,"_noteJudgementType":1,"_noteSimulateJudgement":5,"_afterMs":100}],
        "MasterLiveGekisouLuckBasePoint":[{"_id":1,"_noteCategory":0,"_noteSimulateJudgement":5,"_weight":1,"_basePoint":0}],
        "MasterLiveGekisouLuckBonusLot":lots,
        "MasterSkillEffectSetting":[],
        "MasterLiveSkillEffect":[],
        "MasterGekisouSkill":[],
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
    let deck = [Performer::default()];
    let notes: Vec<_> = note_times
        .iter()
        .enumerate()
        .map(|(i, &time_ms)| LiveNote { note_id: i as i32 + 1, time_ms, note_operate_type: 1, judgement_type: 1 })
        .collect();
    let params = LiveParams {
        total_power: 1000,
        music_level: 20,
        converted_note_count: note_times.len() as i32,
        music_length_ms: music_length,
        score_music_length_ms: Some(score_length),
        skill_target_music_type: 0,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    LiveModel::new(&master, &deck, &notes, &[], params).unwrap()
}

fn hit(note_id: i32, time_ms: i32) -> JudgedNote {
    JudgedNote { note_id, judgement: 5, judgement_time_ms: time_ms }
}

#[test]
fn combo_eval_uses_int_max_only_once_all_notes_done() {
    // Native FTLiveSimulator.Update evaluates _comboParameter from GetTimingCombo at
    // GetComboEvaluationTimeMs(FinishedAllNoteUpdate, t) = int.MaxValue when FinishedAllNoteUpdate, else t;
    // GetTimingCombo is strict (< evaluation time). Group 1 report verified 0x70d3624-0x70d3638 csel to 0x7fffffff.
    let mut m = model(&[200, 240, 280], 2000, 2000);
    m.frame_timed(200, &[hit(1, 200)], 0.0).unwrap();
    assert_eq!(m.current_combo(), 0, "not all notes Done: strict < t excludes the note at t");
    m.frame_timed(240, &[hit(2, 240)], 0.0).unwrap();
    assert_eq!(m.current_combo(), 1, "not all notes Done: counts combo entries with time < 240");
    m.frame_timed(280, &[hit(3, 280)], 0.0).unwrap();
    assert_eq!(m.current_combo(), 3, "last note Done: FinishedAllNoteUpdate evaluates combo at int.MaxValue");

    // Next frame keeps current_combo (no double counting via simulator_previous_combo).
    m.frame_timed(300, &[], 0.0).unwrap();
    assert_eq!(m.current_combo(), 3);

    // Early last-note judgement before its chart time also counts all Done notes immediately.
    let mut early = model(&[200, 240, 280], 2000, 2000);
    early.frame_timed(200, &[hit(1, 200)], 0.0).unwrap();
    early.frame_timed(240, &[hit(2, 240)], 0.0).unwrap();
    early.frame_timed(270, &[hit(3, 280)], 0.0).unwrap();
    assert_eq!(early.current_combo(), 3);
}

#[test]
fn score_time_clamps_to_calculation_end_once_all_notes_done() {
    // LiveExecutor.GetScoreCalculateTimeMs: FinishedAllNoteUpdate ? max(t, CalculationEndTimeMs) : t
    // (LiveExecutor.cs:693-696; 0x59a59dc-0x59a59e8 and RecalculateScore 0x59a76c4-0x59a76d0).
    // Last note chart time 1000 -> CalculationEndTimeMs = score_length = 2000.
    let mut m = model(&[100, 1000], 2000, 3000);
    m.frame_timed(100, &[hit(1, 100)], 0.0).unwrap();
    let after_first = m.score();
    assert!(after_first > 0);
    // Judge last note (score frame get_frame(1000)=25) on play tick t=960 (get_frame(960)=24 < 25).
    m.frame_timed(960, &[hit(2, 1000)], 0.0).unwrap();

    // Reference full score once executed past CalculationEndTimeMs.
    let mut settled = model(&[100, 1000], 2000, 3000);
    settled.frame_timed(100, &[hit(1, 100)], 0.0).unwrap();
    settled.frame_timed(960, &[hit(2, 1000)], 0.0).unwrap();
    settled.frame(2000, &[]).unwrap();
    let full = settled.score();
    assert!(full > after_first);

    assert_eq!(m.score(), full, "FinishedAllNoteUpdate frame must calculate up to CalculationEndTimeMs");
    assert_eq!(m.frame_score(), full, "frame score at end of FinishedAllNoteUpdate frame includes executed note");
}
