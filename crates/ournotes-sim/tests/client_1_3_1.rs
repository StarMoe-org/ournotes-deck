//! Client 1.3.1 (versionCode 115) regression tests and real-masterdata end-to-end verification.

use std::path::Path;

use ournotes_sim::calc::{BonusData, MUSIC_TYPE_ALL, PowerCalculator, SlotMember, SlotMusic, support_level_percent};
use ournotes_sim::event::{
    EventPointRequest, EventResultRoute, LocalEvent, RANK_A, RANK_S, TryMissionMusicTarget, apply_event_bonus,
    compute_event_point_gain, preview_client_event_points, resolve_skip_score_rank, try_mission_matches_music,
    try_mission_matches_music_type,
};
use ournotes_sim::live::full::{
    GekisouSetup, JudgedNote, LiveModel, LiveNote, LiveParams, LivePlay, Performer, PlayFrame, luck_exact_score,
    luck_joint_score, luck_rush_dp_certified, luck_rush_samples, luck_skills,
};
use ournotes_sim::master::{Master, TABLES};
use ournotes_sim::power::CardPower;
use ournotes_sim::scenario::Scenario;
use serde_json::json;

fn master_from(tables: serde_json::Value) -> Master {
    let texts: Vec<_> =
        tables.as_object().unwrap().iter().map(|(k, v)| (k.clone(), json!({"_allData": v}).to_string())).collect();
    Master::from_json_tables(|n| texts.iter().find(|(k, _)| k == n).map(|(_, t)| t.as_str())).unwrap()
}

#[test]
fn card_power_to_floor_and_support_percent_use_exact_1_3_1_arithmetic() {
    // 1.3.1 CardPower.ToFloor uses exact 64-bit integer floor division (div_euclid by 10000),
    // and points getters use double (`floor((double)bp / 10000.0)`), preserving 2^24 + 1 without binary32 rounding.
    let p = CardPower::bp(16_777_217 * 10_000 + 9999, 16_777_219 * 10_000 + 1, 16_777_221 * 10_000);
    assert_eq!(p.to_floor(), CardPower::points(16_777_217, 16_777_219, 16_777_221));
    assert_eq!(p.performance_points(), 16_777_217);
    assert_eq!(p.technique_points(), 16_777_219);
    assert_eq!(p.visual_points(), 16_777_221);

    // Negative BP floors toward -infinity in both ToFloor and double points getters.
    let neg = CardPower::bp(-1, -10_000, -10_001);
    assert_eq!(neg.to_floor(), CardPower::points(-1, -1, -2));
    assert_eq!((neg.performance_points(), neg.technique_points(), neg.visual_points()), (-1, -1, -2));

    // 1.3.1 MasterSupportCardLevelExtensions.CalcPower uses 64-bit integer division `(long)rate * max / 10000`.
    let sup = support_level_percent([10_000, 16_777_217, 3333], [12_345, 10_000, 10_000]);
    assert_eq!(sup, CardPower::bp(12_345, 16_777_217, 3333));
}

#[test]
fn apply_event_bonus_uses_64bit_and_saturates_with_flat_extra() {
    assert_eq!(apply_event_bonus(50_000, 100_000, 5, 0), 2_750_000);
    // 1.3.1 saturates at i32::MAX instead of wrapping 32-bit products negative.
    assert_eq!(apply_event_bonus(i64::from(i32::MAX), 0, 2, 0), i32::MAX);
    assert_eq!(apply_event_bonus(i64::from(i32::MAX), 10_000, 1, 500), i32::MAX);
    // Flat post-bonus Try + Gekisou ranking PT (`ComputeEventPointGain`).
    assert_eq!(compute_event_point_gain(500, 15_000, 3, 120, 300), 500 * 25_000 * 3 / 10_000 + 420);
}

#[test]
fn music_type_all_99_applies_music_type_bonus_to_every_attribute() {
    let m = master_from(json!({
        "MasterParameter": [
            {"_id": "music_type_base_bonus_rate", "_type": "Int32", "_value": "1000"},
            {"_id": "music_tag_base_bonus_rate", "_type": "Int32", "_value": "500"},
            {"_id": "type_link_base_bonus_rate", "_type": "Int32", "_value": "500"}
        ],
        "MasterMemberCardRank": [
            {"_id": 1, "_group": 1, "_rank": 1, "_musicTypeBonusRate": 200, "_musicTagBonusRate": 0}
        ]
    }));
    let calc = PowerCalculator::from_master(&m).unwrap();
    let song_all = SlotMusic { music_type: MUSIC_TYPE_ALL, best_music_tag_ids: None };
    let song_one = SlotMusic { music_type: 1, best_music_tag_ids: None };
    for attr in 1..=5 {
        let member = SlotMember {
            power: CardPower::points(1000, 2000, 3000),
            character_rank: 0,
            character_total_rank: 0,
            card_type: attr,
            music_type: attr,
            best_music_tag_ids: None,
            rank_group: 1,
            rank: 1,
        };
        let sp_all = calc.slot_power(Some(&member), None, Some(&song_all), Some(&BonusData::default())).unwrap();
        // 1000 + 200 = 1200 bp = 12% music-type bonus applied to every attribute 1..=5 when song is All (99).
        assert_eq!(sp_all.music_type, CardPower::points(120, 240, 360), "attr={attr}");
        let sp_one = calc.slot_power(Some(&member), None, Some(&song_one), Some(&BonusData::default())).unwrap();
        if attr == 1 {
            assert_eq!(sp_one.music_type, CardPower::points(120, 240, 360));
        } else {
            assert_eq!(sp_one.music_type, CardPower::EMPTY);
        }
    }
}

#[test]
fn resolve_skip_score_rank_supports_explicit_rank_override_and_master_fallback() {
    let m = master_from(json!({
        "MasterParameter": [{"_id": "live_skip_result_score_rank", "_type": "String", "_value": "A"}]
    }));
    assert_eq!(resolve_skip_score_rank(&m, None).unwrap().rank, RANK_A);
    assert_eq!(resolve_skip_score_rank(&m, Some(0)).unwrap().rank, RANK_A);
    let s = resolve_skip_score_rank(&m, Some(RANK_S)).unwrap();
    assert_eq!((s.rank, s.parsed), (RANK_S, true));
    // Unrecognized nonzero server rank falls back to NONE (`rank = 0, parsed = false`) per 1.3.1 ResolveSkipScoreRank.
    let bad = resolve_skip_score_rank(&m, Some(99)).unwrap();
    assert_eq!((bad.rank, bad.parsed), (0, false));
}

#[test]
fn try_played_adds_flat_extra_only_to_matching_event_and_matches_missions() {
    let m = master_from(json!({
        "MasterEvent": [
            {"_id": 8, "_eventType": 2, "_liveEventPointGroup": 1},
            {"_id": 9, "_eventType": 1, "_liveEventPointGroup": 1}
        ],
        "MasterLiveEventPoint": [{"_id": 1, "_group": 1, "_scoreRank": 6, "_value": 500}],
        "MasterLiveChallengePoint": [{"_id": 1, "_scoreRank": 6, "_value": 20}],
        "MasterLiveMusicBoostBonus": [{"_id": 1, "_consumedLiveBoostCount": 1, "_eventPointRate": 5}]
    }));
    let req = EventPointRequest {
        route: EventResultRoute::TryPlayed { event_id: 8 },
        holding_event_ids: vec![8, 9],
        consumed_count: 1,
        local_events: vec![
            LocalEvent { event_id: 8, ..Default::default() },
            LocalEvent { event_id: 9, ..Default::default() },
        ],
        extra_event_point: 350,
    };
    let preview = preview_client_event_points(&m, &req, &[None; 5], Some(&[None; 5]), RANK_S).unwrap();
    assert_eq!(preview.points_for(8), 500 * 5 + 350);
    assert_eq!(preview.points_for(9), 500 * 5);
    assert_eq!(preview.challenge_points_for(8), 20 * 5);
    assert_eq!(preview.challenge_points_for(9), 20 * 5);

    // TryMissionMusicCondition.MatchesMusicType semantics (1.3.1):
    assert!(try_mission_matches_music_type(0, 2));
    assert!(!try_mission_matches_music_type(MUSIC_TYPE_ALL, 2));
    assert!(!try_mission_matches_music_type(MUSIC_TYPE_ALL, MUSIC_TYPE_ALL));
    assert!(try_mission_matches_music_type(2, MUSIC_TYPE_ALL));
    assert!(try_mission_matches_music_type(2, 2));
    assert!(!try_mission_matches_music_type(2, 3));

    let mission = ournotes_sim::master::TryMissionRow {
        id: 1,
        event_id: 8,
        band_id: 3,
        live_music_type: 2,
        is_try_music_only: true,
        use_music_difficulty: true,
        music_difficulty: 3,
        music_level: 20,
        ..Default::default()
    };
    let ok_target = TryMissionMusicTarget {
        band_ids: &[3],
        music_type: MUSIC_TYPE_ALL,
        is_try_music: true,
        difficulty: 4,
        music_level: 25,
    };
    assert!(try_mission_matches_music(&mission, &ok_target));
    assert!(!try_mission_matches_music(&mission, &TryMissionMusicTarget { is_try_music: false, ..ok_target.clone() }));
    assert!(!try_mission_matches_music(&mission, &TryMissionMusicTarget { difficulty: 2, ..ok_target.clone() }));
    assert!(!try_mission_matches_music(&mission, &TryMissionMusicTarget { music_level: 19, ..ok_target }));
}

#[test]
fn gekisou_7020_sustained_and_7013_release_end_at_range_end_plus_one() {
    // 1.3.1 Gekisou timing:
    // - 7020 sustained ends on S_END with OverrideEndTimeMs = end_ms + 1.
    // - 7013 release fires on S_END with OverrideTimeMs = end_ms + 1.
    // A note at t == end_ms (500) MUST receive the buff; a note at t == end_ms + 1 (501) MUST NOT.
    let m = master_from(json!({
        "MasterLiveSettings": [
            {"_id": 1, "_key": "note_score_adjustment_factor", "_value": "1"},
            {"_id": 2, "_key": "note_score_life_onus_factor", "_value": "1"},
            {"_id": 3, "_key": "life_base", "_value": "1000"},
            {"_id": 4, "_key": "life_denger", "_value": "300"},
            {"_id": 5, "_key": "gekisou_luck_gauge_max", "_value": "100"},
            {"_id": 6, "_key": "gekisou_luck_gauge_max_rush", "_value": "50"},
            {"_id": 7, "_key": "gekisou_luck_rush_score_bonus_percent", "_value": "10"}
        ],
        "MasterLiveNoteParameter": [{"_id": 1, "_noteOperateType": 1, "_scorePercent": 100}],
        "MasterLiveJudgementParameter": [{"_id": 1, "_noteSimulateJudgement": 5, "_scorePercent": 100, "_damage": 0}],
        "MasterSkillEffectSetting": [{"_id": 1, "_skillEffectType": 2000, "_phase": 1}],
        "MasterSkillTarget": [{"_id": 1, "_skillTargetType": 5, "_gekisouMissionType": 1}],
        "MasterSkillCondition": [
            {"_id": 1, "_conditionType": 7020, "_isPositive": true, "_conditionTargetIDs": [1]},
            {"_id": 2, "_conditionType": 7010, "_isPositive": true, "_conditionTargetIDs": [1]},
            {"_id": 3, "_conditionType": 7013, "_isPositive": true, "_conditionTargetIDs": []}
        ],
        "MasterSkillConditionSet": [
            {"_id": 1, "_group": 1, "_conditionIds": [1]},
            {"_id": 2, "_group": 2, "_conditionIds": [2]},
            {"_id": 3, "_group": 3, "_conditionIds": [3]}
        ],
        "MasterGekisouSkill": [
            {"_id": 1, "_gekisouMissionType": 1},
            {"_id": 2, "_gekisouMissionType": 1}
        ],
        "MasterGekisouSkillEffect": [
            {
                "_id": 1, "_gekisouSkillID": 1, "_level": 1, "_skillTriggerType": 2,
                "_skillTriggerConditionGroup": 1, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
                "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 0.0,
                "_effectValue": 10000, "_maxEffectValue": 0, "_effectLimitCount": 0,
                "_skillCumulativeConditionID": 0, "_effectExecuteLimitCount": 0,
                "_effectExecuteLimitResetConditionGroup": 0
            },
            {
                "_id": 2, "_gekisouSkillID": 2, "_level": 1, "_skillTriggerType": 1,
                "_skillTriggerConditionGroup": 2, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 3,
                "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 10.0,
                "_effectValue": 10000, "_maxEffectValue": 0, "_effectLimitCount": 0,
                "_skillCumulativeConditionID": 0, "_effectExecuteLimitCount": 0,
                "_effectExecuteLimitResetConditionGroup": 0
            }
        ]
    }));
    let notes = [
        LiveNote { note_id: 1, time_ms: 500, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 2, time_ms: 501, note_operate_type: 1, judgement_type: 1 },
    ];
    let params = LiveParams {
        total_power: 10_000,
        music_level: 1,
        converted_note_count: 2,
        music_length_ms: 2000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: vec![(100, 500)], missions: vec![1, 1, 1] };
    let run = |skill_id: Option<i64>| {
        let deck = [Performer { gekisou_skill: skill_id.map(|id| (id, 1)), ..Default::default() }];
        let mut lm = LiveModel::new_gekisou(&m, &deck, &notes, &[], params, &setup).unwrap();
        let mut at_500 = 0;
        for &(t, judged) in &[
            (0, &[][..]),
            (100, &[][..]),
            (200, &[][..]),
            (500, &[JudgedNote { note_id: 1, judgement: 5, judgement_time_ms: 500 }][..]),
            (520, &[JudgedNote { note_id: 2, judgement: 5, judgement_time_ms: 501 }][..]),
            (1000, &[][..]),
        ] {
            lm.frame_timed(t, judged, 0.1).unwrap();
            if t == 500 {
                at_500 = lm.score();
            }
        }
        (at_500, lm.score() - at_500)
    };
    let (base_500, base_501) = run(None);
    assert!(base_500 > 0 && base_501 > 0);
    for skill in [1, 2] {
        let (s500, s501) = run(Some(skill));
        assert_eq!(s500, base_500 * 2, "skill {skill} must stay active at note t == end_ms (500)");
        assert_eq!(s501, base_501, "skill {skill} must end at end_ms + 1 (501), before note at 501");
    }
}

#[test]
fn sustained_2001_updates_cumulative_count_dynamically_in_1_3_1() {
    // 1.3.1 UpdateCumulativeOnly: sustained trigger_type == 2 with effect 2001 updates its cumulative score-up
    // factor as judgements accumulate instead of remaining frozen at its initial count.
    let m = master_from(json!({
        "MasterLiveSettings": [
            {"_id": 1, "_key": "note_score_adjustment_factor", "_value": "1"},
            {"_id": 2, "_key": "note_score_life_onus_factor", "_value": "1"},
            {"_id": 3, "_key": "life_base", "_value": "1000"},
            {"_id": 4, "_key": "life_denger", "_value": "300"}
        ],
        "MasterLiveNoteParameter": [{"_id": 1, "_noteOperateType": 1, "_scorePercent": 100}],
        "MasterLiveJudgementParameter": [{"_id": 1, "_noteSimulateJudgement": 5, "_scorePercent": 100, "_damage": 0}],
        "MasterSkillEffectSetting": [{"_id": 1, "_skillEffectType": 2001, "_phase": 1}],
        "MasterSkillTarget": [{"_id": 1, "_skillTargetType": 4, "_judgement": 5}],
        "MasterSkillCondition": [{"_id": 1, "_conditionType": 2001, "_conditionValues": [1], "_isPositive": true}],
        "MasterSkillConditionSet": [{"_id": 1, "_group": 1, "_conditionIds": [1]}],
        "MasterSkillCumulativeCondition": [{
            "_id": 1, "_skillCumulativeConditionType": 1000, "_conditionValues": [1],
            "_conditionTargetIDs": [1], "_maxCumulativeCount": 10
        }],
        "MasterSupportSkillEffect": [{
            "_id": 1, "_supportSkillID": 1, "_level": 1, "_skillTriggerType": 2,
            "_skillTriggerConditionGroup": 1, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
            "_skillTargetIDs": [], "_skillEffectType": 2001, "_activationTimeSecond": 0.0,
            "_effectValue": 5000, "_maxEffectValue": 50000, "_effectLimitCount": 0,
            "_skillCumulativeConditionID": 1, "_effectExecuteLimitCount": 0,
            "_effectExecuteLimitResetConditionGroup": 0
        }]
    }));
    let notes = [
        LiveNote { note_id: 1, time_ms: 100, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 2, time_ms: 200, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 3, time_ms: 300, note_operate_type: 1, judgement_type: 1 },
    ];
    let params = LiveParams {
        total_power: 10_000,
        music_level: 1,
        converted_note_count: 3,
        music_length_ms: 1000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        assist_factor: 1.0,
    };
    let base_deck = [Performer::default()];
    let mut base_lm = LiveModel::new(&m, &base_deck, &notes, &[], params).unwrap();
    let buff_deck = [Performer { support_skills: vec![(1, 1)], ..Default::default() }];
    let mut buff_lm = LiveModel::new(&m, &buff_deck, &notes, &[], params).unwrap();
    for (i, t) in [(0, 40), (1, 100), (2, 200), (3, 300)] {
        let judged: Vec<JudgedNote> = if i > 0 {
            vec![JudgedNote { note_id: i, judgement: 5, judgement_time_ms: t }]
        } else {
            vec![]
        };
        base_lm.frame(t, &judged).unwrap();
        buff_lm.frame(t, &judged).unwrap();
    }
    // Sustained 2001 activated at t=40 with count=0, then updated dynamically as notes 1..3 were judged.
    let s_base = base_lm.score();
    let s_buff = buff_lm.score();
    assert!(s_buff > s_base, "sustained 2001 must grow dynamically: buff={s_buff} base={s_base}");
}

#[test]
fn luck_dp_and_score_bounds_match_native_7021_s_end_boundary_cases() {
    // Verify 1.3.1 7021 S_END OverrideEndTimeMs = clamp_music(end_ms + 1, music_length_ms)
    // across all three boundary regimes:
    //   1) end_ms < frame_time (S_END at t=520, end_ms=500 -> probe ends at 501)
    //   2) end_ms == frame_time (S_END at t=500, end_ms=500 -> probe ends at 501)
    //   3) end_ms + 1 > music_length_ms (clamped to music_length_ms = 500)
    let m = master_from(json!({
        "MasterLiveSettings": [
            {"_id": 1, "_key": "note_score_adjustment_factor", "_value": "1"},
            {"_id": 2, "_key": "note_score_life_onus_factor", "_value": "1"},
            {"_id": 3, "_key": "life_base", "_value": "1000"},
            {"_id": 4, "_key": "life_denger", "_value": "300"},
            {"_id": 5, "_key": "gekisou_luck_gauge_max", "_value": "20"},
            {"_id": 6, "_key": "gekisou_luck_gauge_max_rush", "_value": "10"},
            {"_id": 7, "_key": "gekisou_luck_rush_score_bonus_percent", "_value": "20"}
        ],
        "MasterLiveNoteParameter": [{"_id": 1, "_noteOperateType": 1, "_scorePercent": 100}],
        "MasterLiveJudgementParameter": [{"_id": 1, "_noteSimulateJudgement": 5, "_scorePercent": 100, "_damage": 0}],
        "MasterSkillEffectSetting": [{"_id": 1, "_skillEffectType": 2000, "_phase": 1}],
        "MasterSkillCondition": [{"_id": 1, "_conditionType": 7021, "_isPositive": true}],
        "MasterSkillConditionSet": [{"_id": 1, "_group": 1, "_conditionIds": [1]}],
        "MasterGekisouSkill": [{"_id": 1, "_gekisouMissionType": 2}],
        "MasterGekisouSkillEffect": [{
            "_id": 1, "_gekisouSkillID": 1, "_level": 1, "_skillTriggerType": 2,
            "_skillTriggerConditionGroup": 1, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
            "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 0.0,
            "_effectValue": 10000, "_maxEffectValue": 0, "_effectLimitCount": 0,
            "_skillCumulativeConditionID": 0, "_effectExecuteLimitCount": 0,
            "_effectExecuteLimitResetConditionGroup": 0
        }],
        "MasterLiveGekisouLuckBasePoint": [
            {"_id": 1, "_noteCategory": 0, "_noteSimulateJudgement": 5, "_weight": 1, "_basePoint": 10}
        ],
        "MasterLiveGekisouLuckBonusLot": [
            {"_id": 1, "_chanceLotType": 0, "_lotResult": 0, "_weight": 1},
            {"_id": 2, "_chanceLotType": 0, "_lotResult": 1, "_weight": 1},
            {"_id": 3, "_chanceLotType": 0, "_lotResult": 2, "_weight": 1},
            {"_id": 4, "_chanceLotType": 0, "_lotResult": 3, "_weight": 1},
            {"_id": 5, "_chanceLotType": 1, "_lotResult": 2, "_weight": 1},
            {"_id": 6, "_chanceLotType": 1, "_lotResult": 3, "_weight": 1},
            {"_id": 7, "_chanceLotType": 2, "_lotResult": 2, "_weight": 1},
            {"_id": 8, "_chanceLotType": 2, "_lotResult": 3, "_weight": 1},
            {"_id": 9, "_chanceLotType": 3, "_lotResult": 2, "_weight": 1},
            {"_id": 10, "_chanceLotType": 3, "_lotResult": 3, "_weight": 1},
            {"_id": 11, "_chanceLotType": 4, "_lotResult": 2, "_weight": 1},
            {"_id": 12, "_chanceLotType": 4, "_lotResult": 3, "_weight": 1}
        ]
    }));

    let skills = luck_skills(&m).unwrap();
    let deck = [Performer { gekisou_skill: Some((1, 1)), ..Default::default() }];
    let setup = GekisouSetup { fevers: vec![(100, 500)], missions: vec![2, 1, 1] };
    for (name, end_frame_t, music_length_ms) in [
        ("end_before_frame", 520, 1200),
        ("end_at_frame", 500, 1200),
        ("clamped_to_music_length", 500, 500),
    ] {
        let notes = [
            LiveNote { note_id: 1, time_ms: 150, note_operate_type: 1, judgement_type: 1 },
            LiveNote { note_id: 2, time_ms: 250, note_operate_type: 1, judgement_type: 1 },
            LiveNote { note_id: 3, time_ms: 350, note_operate_type: 1, judgement_type: 1 },
            LiveNote { note_id: 4, time_ms: 500, note_operate_type: 1, judgement_type: 1 },
            LiveNote { note_id: 5, time_ms: 510, note_operate_type: 1, judgement_type: 1 },
        ];
        let params = LiveParams {
            total_power: 10_000,
            music_level: 1,
            converted_note_count: notes.len() as i32,
            music_length_ms,
            score_music_length_ms: Some(1200),
            skill_target_music_type: 1,
            assist_factor: 1.0,
        };
        let frame_times = [0, 100, 200, 300, 400, end_frame_t, 560, 800, 1100, 1400, 1700];
        let mut frames: Vec<PlayFrame> =
            frame_times.into_iter().map(|time_ms| PlayFrame { time_ms, judged: Vec::new() }).collect();
        for note in &notes {
            let slot = frames.iter_mut().find(|f| f.time_ms >= note.time_ms).unwrap();
            slot.judged.push(JudgedNote { note_id: note.note_id, judgement: 5, judgement_time_ms: note.time_ms });
        }
        let play = LivePlay { frames, base_seed: 0 };
        let dt = vec![1.0; play.frames.len()];
        let dp = luck_rush_dp_certified(&m, &skills, &notes, params, &setup, &play, &dt, &deck, None).unwrap();
        let exact =
            luck_exact_score(&m, &skills, &deck, &notes, &[], params, &setup, &play, &dt, None, None, false).unwrap();
        let joint =
            luck_joint_score(&m, &skills, &deck, &notes, &[], params, &setup, &play, &dt, None, &mut || false)
                .unwrap()
                .unwrap();

        let seeds: Vec<i32> = (1..=32).collect();
        let sampled = luck_rush_samples(&m, &skills, &notes, params, &setup, &play, &dt, &deck, None, &seeds).unwrap();
        assert!(!sampled.is_empty() && !dp.steps.is_empty());
        for &seed in &seeds {
            let mut lm = LiveModel::new_gekisou(&m, &deck, &notes, &[], params, &setup).unwrap();
            lm.set_seed(seed);
            for (f, &d) in play.frames.iter().zip(&dt) {
                lm.frame_timed(f.time_ms, &f.judged, d).unwrap();
            }
            let score = lm.score();
            assert!(
                exact.final_support.lower <= score && score <= exact.final_support.upper,
                "{name}: native score {score} outside exact support {:?}",
                exact.final_support
            );
            assert!(
                joint.final_support.lower <= score && score <= joint.final_support.upper,
                "{name}: native score {score} outside joint support {:?}",
                joint.final_support
            );
        }
        assert!(
            exact.final_mean.lower <= joint.final_mean.upper + 1e-6
                && joint.final_mean.lower <= exact.final_mean.upper + 1e-6,
            "{name}: exact {:?} vs joint {:?}",
            exact.final_mean,
            joint.final_mean
        );
    }
}

#[test]
fn real_1_3_1_masterdata_loads_and_resolves_all_new_tables() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../masterdata/1.3.1-115");
    if !dir.is_dir() {
        return;
    }
    let mut raw = Vec::new();
    for &table in TABLES {
        let path = dir.join(format!("{table}.json"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("missing {}: {e}", path.display()));
        raw.push((table, text));
    }
    let master = Master::from_json_tables(|name| raw.iter().find(|(k, _)| *k == name).map(|(_, s)| s.as_str()))
        .expect("real 1.3.1 masterdata must load cleanly");

    assert_eq!(master.arena_league_regulations.len(), 330);
    assert_eq!(master.try_musics.len(), 3);
    assert_eq!(master.try_missions.len(), 56);
    assert_eq!(master.events.len(), 8);

    // Event 4 Challenge songs (rows 10..=13) use MUSIC_TYPE_ALL (99).
    for id in 10..=13 {
        let resolved = Scenario::Challenge(id).resolve(&master).unwrap();
        assert_eq!(resolved.power_music.music_type, MUSIC_TYPE_ALL);
        assert_eq!(resolved.skill_target_music_type, MUSIC_TYPE_ALL);
        assert!(resolved.calc_event_parameter);
    }

    // Event 8 Try songs (rows 1..=3) resolve via Scenario::Try and match against all 56 Try missions.
    for row in &master.try_musics {
        let resolved = Scenario::Try(row.id).resolve(&master).unwrap();
        assert_eq!(resolved.live_music_id, row.live_music_id);
        assert!(resolved.calc_event_parameter);
        let base = master.live_music(row.live_music_id).unwrap();
        let target = TryMissionMusicTarget {
            band_ids: &base.band_ids,
            music_type: resolved.power_music.music_type,
            is_try_music: true,
            difficulty: 4,
            music_level: 25,
        };
        let matched = master.try_missions.iter().filter(|tm| try_mission_matches_music(tm, &target)).count();
        assert!(matched > 0, "Try song {} must match at least one Event 8 Try mission", row.id);
    }

    // All 330 Arena league regulations resolve cleanly against a real LiveMusic row.
    let base_music_id = master.live_musics[0].id;
    let mut all_type_regs = 0usize;
    for reg in &master.arena_league_regulations {
        let resolved = Scenario::Arena { live_music_id: base_music_id, regulation_id: reg.id }.resolve(&master).unwrap();
        assert!(!resolved.calc_event_parameter);
        if reg.live_music_type == MUSIC_TYPE_ALL {
            assert_eq!(resolved.power_music.music_type, MUSIC_TYPE_ALL);
            assert_eq!(resolved.skill_target_music_type, MUSIC_TYPE_ALL);
            all_type_regs += 1;
        }
    }
    assert!(all_type_regs > 0, "real 1.3.1 Arena regulations include MUSIC_TYPE_ALL (99)");

    // LUCK skill inspection succeeds on the entire real 1.3.1 skill catalog (including Gekisou 22-24 & Support 74-75).
    let _skills = luck_skills(&master).expect("real 1.3.1 skill catalog must classify cleanly");
    let luck_kinds = ournotes_sim::chartstats::kinds(&master);
    assert!(!luck_kinds.is_empty());
}
