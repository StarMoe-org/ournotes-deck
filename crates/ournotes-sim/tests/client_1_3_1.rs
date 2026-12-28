//! Client 1.3.1 (versionCode 115) regression tests and real-masterdata end-to-end verification.

use std::path::Path;

use ournotes_sim::calc::{BonusData, MUSIC_TYPE_ALL, PowerCalculator, SlotMember, SlotMusic, support_level_percent};
use ournotes_sim::cards::{MemberView, OwnedMember, Player};
use ournotes_sim::event::{
    EventPointRequest, EventResultRoute, LocalEvent, RANK_A, RANK_S, TryMissionMusicTarget, apply_event_bonus,
    compute_event_point_gain, gekisou_ranking_event_point, gekisou_ranking_event_point_count,
    gekisou_ranking_event_point_value, preview_client_event_points, resolve_skip_score_rank, try_mission_matches_music,
    try_mission_matches_music_type,
};
use ournotes_sim::live::full::{
    GekisouSetup, JudgedNote, LiveModel, LiveNote, LiveParams, LivePlay, OrderedLive, Performer, PlayFrame,
    luck_exact_orders, luck_exact_score, luck_joint_score, luck_rush_dp_certified, luck_rush_samples,
    luck_score_bounds_with_ranking, luck_skills,
};
use ournotes_sim::live::random::LiveRandom;
use ournotes_sim::master::{Master, OPTIONAL_TABLES, TABLES};
use ournotes_sim::power::CardPower;
use ournotes_sim::replay::RankConfirmation;
use ournotes_sim::scenario::{Scenario, validate_mission_live_deck};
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
        music_band_ids: Default::default(),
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
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let base_deck = [Performer::default()];
    let mut base_lm = LiveModel::new(&m, &base_deck, &notes, &[], params).unwrap();
    let buff_deck = [Performer { support_skills: vec![(1, 1)], ..Default::default() }];
    let mut buff_lm = LiveModel::new(&m, &buff_deck, &notes, &[], params).unwrap();
    for (i, t) in [(0, 40), (1, 100), (2, 200), (3, 300)] {
        let judged: Vec<JudgedNote> =
            if i > 0 { vec![JudgedNote { note_id: i, judgement: 5, judgement_time_ms: t }] } else { vec![] };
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
    for (name, end_frame_t, music_length_ms) in
        [("end_before_frame", 520, 1200), ("end_at_frame", 500, 1200), ("clamped_to_music_length", 500, 500)]
    {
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
            music_band_ids: Default::default(),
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
        let joint = luck_joint_score(&m, &skills, &deck, &notes, &[], params, &setup, &play, &dt, None, &mut || false)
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
    for &table in OPTIONAL_TABLES {
        let path = dir.join(format!("{table}.json"));
        if let Ok(text) = std::fs::read_to_string(&path) {
            raw.push((table, text));
        }
    }
    let master = Master::from_json_tables(|name| raw.iter().find(|(k, _)| *k == name).map(|(_, s)| s.as_str()))
        .expect("real 1.3.1 masterdata must load cleanly");

    assert_eq!(master.arena_league_regulations.len(), 330);
    assert_eq!(master.try_musics.len(), 3);
    assert_eq!(master.try_missions.len(), 56);
    assert_eq!(master.events.len(), 8);

    // Event 4 Challenge songs (rows 10..=13) override power music type with MUSIC_TYPE_ALL (99),
    // while in-live skill target music type keeps base MasterLiveMusic (GetRegulatedMusic for liveMode != ArenaLive).
    for id in 10..=13 {
        let resolved = Scenario::Challenge(id).resolve(&master).unwrap();
        assert_eq!(resolved.power_music.music_type, MUSIC_TYPE_ALL);
        assert_eq!(resolved.skill_target_music_type, master.live_music(resolved.live_music_id).unwrap().music_type);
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
        let resolved =
            Scenario::Arena { live_music_id: base_music_id, regulation_id: reg.id }.resolve(&master).unwrap();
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

fn minimal_live_tables() -> serde_json::Value {
    json!({
        "MasterLiveSettings": [
            {"_id": 1, "_key": "note_score_adjustment_factor", "_value": "4"},
            {"_id": 2, "_key": "note_score_life_onus_factor", "_value": "0.1"},
            {"_id": 3, "_key": "life_base", "_value": "1000"},
            {"_id": 4, "_key": "life_denger", "_value": "300"},
            {"_id": 5, "_key": "gekisou_combo_bonus_limit", "_value": "1"},
            {"_id": 6, "_key": "gekisou_mission_end_delay_sec", "_value": "0.1"},
            {"_id": 7, "_key": "gekisou_luck_gauge_max", "_value": "100"},
            {"_id": 8, "_key": "gekisou_luck_gauge_max_rush", "_value": "50"},
            {"_id": 9, "_key": "gekisou_luck_rush_score_bonus_percent", "_value": "10"}
        ],
        "MasterLiveNoteParameter": [{"_id": 1, "_noteOperateType": 1, "_scorePercent": 100}],
        "MasterLiveJudgementParameter": [
            {"_id": 1, "_noteSimulateJudgement": 1, "_scorePercent": 0, "_damage": 100},
            {"_id": 2, "_noteSimulateJudgement": 2, "_scorePercent": 10, "_damage": 50},
            {"_id": 3, "_noteSimulateJudgement": 3, "_scorePercent": 50, "_damage": 0},
            {"_id": 4, "_noteSimulateJudgement": 4, "_scorePercent": 80, "_damage": 0},
            {"_id": 5, "_noteSimulateJudgement": 5, "_scorePercent": 100, "_damage": 0},
            {"_id": 6, "_noteSimulateJudgement": 6, "_scorePercent": 110, "_damage": 0}
        ],
        "MasterLiveComboScoreBonus": [
            {"_id": 1, "_comboBonusType": 0, "_requiredComboCount": 0, "_bonusFactor": 0.0},
            {"_id": 2, "_comboBonusType": 1, "_requiredComboCount": 0, "_bonusFactor": 0.0}
        ],
        "MasterSkillEffectSetting": [
            {"_id": 1, "_skillEffectType": 2000, "_phase": 2},
            {"_id": 2, "_skillEffectType": 12000, "_phase": 2},
            {"_id": 3, "_skillEffectType": 15000, "_phase": 1}
        ],
        "MasterLiveGekisouRankingScoreBonus": [
            {"_id": 1, "_missionPattern": 1, "_count": 1, "_rank": 1, "_scoreBonusPercent": 100},
            {"_id": 2, "_missionPattern": 1, "_count": 2, "_rank": 1, "_scoreBonusPercent": 100},
            {"_id": 3, "_missionPattern": 1, "_count": 3, "_rank": 1, "_scoreBonusPercent": 100},
            {"_id": 4, "_missionPattern": 3, "_count": 1, "_rank": 1, "_scoreBonusPercent": 100},
            {"_id": 5, "_missionPattern": 3, "_count": 2, "_rank": 1, "_scoreBonusPercent": 100},
            {"_id": 6, "_missionPattern": 3, "_count": 3, "_rank": 1, "_scoreBonusPercent": 100}
        ]
    })
}

fn frozen_rank_combo_fixture() -> (Master, Vec<LiveNote>, LiveParams, GekisouSetup, LivePlay) {
    let mut tables = minimal_live_tables();
    tables["MasterLiveComboScoreBonus"] = json!([
        {"_id": 1, "_comboBonusType": 0, "_requiredComboCount": 2, "_bonusFactor": 1.0},
        {"_id": 2, "_comboBonusType": 1, "_requiredComboCount": 0, "_bonusFactor": 0.0}
    ]);
    let notes: Vec<_> = [40, 80, 160, 240]
        .into_iter()
        .enumerate()
        .map(|(i, time_ms)| LiveNote { note_id: i as i32 + 1, time_ms, note_operate_type: 1, judgement_type: 1 })
        .collect();
    let frames = [0, 100, 240, 320, 450, 600, 750, 900, 1000, 1100]
        .into_iter()
        .enumerate()
        .map(|(i, time_ms)| PlayFrame {
            time_ms,
            judged: match i {
                1 => vec![
                    JudgedNote { note_id: 1, judgement: 5, judgement_time_ms: 40 },
                    JudgedNote { note_id: 2, judgement: 5, judgement_time_ms: 80 },
                ],
                2 => vec![JudgedNote { note_id: 4, judgement: 5, judgement_time_ms: 240 }],
                6 => vec![JudgedNote { note_id: 3, judgement: 1, judgement_time_ms: 160 }],
                _ => vec![],
            },
        })
        .collect();
    let params = LiveParams {
        total_power: 10_000,
        music_level: 5,
        converted_note_count: 4,
        music_length_ms: 2000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: vec![(100, 300)], missions: vec![3; 3] };
    (master_from(tables), notes, params, setup, LivePlay { frames, base_seed: 0 })
}

#[test]
fn completed_rank_score_stays_frozen_after_a_late_combo_break() {
    let (master, notes, params, setup, play) = frozen_rank_combo_fixture();
    let mut model = LiveModel::new_gekisou_external(&master, &[], &notes, &[], params, &setup).unwrap();
    model.set_rank_confirmation_timeline(&[RankConfirmation { frame: 8, range: 0, rank: 1, percent: 100 }]).unwrap();
    let mut completed_at = None;
    for (index, frame) in play.frames.iter().enumerate() {
        model.frame_timed(frame.time_ms, &frame.judged, 1.0).unwrap();
        let range = model.gekisou_ranges()[0];
        if range.state == 7 {
            completed_at.get_or_insert(index);
            assert_eq!((range.start_score, range.end_score), (20_000, 40_000), "frame {index}");
            assert_eq!(range.end_score - range.start_score, 20_000, "frame {index}");
        }
        match index {
            2 | 5 => {
                assert_eq!(model.score(), 40_000);
                #[cfg(feature = "search-diagnostics")]
                assert_eq!(model.filed_scores().0.iter().find(|n| n.1 == 4).unwrap().2, 20_000);
            }
            6 | 7 => {
                assert_eq!(model.score(), 30_000, "late Miss must rescore note 4 from 20,000 to 10,000");
                #[cfg(feature = "search-diagnostics")]
                assert_eq!(model.filed_scores().0.iter().find(|n| n.1 == 4).unwrap().2, 10_000);
            }
            8 => {
                assert_eq!(model.gekisou_rank_bonuses(), &[(0, 1, 20_000, 100)]);
                assert_eq!(model.score(), 30_000, "AddFixedScore only sets the pending slot");
            }
            _ => {}
        }
    }
    assert_eq!(completed_at, Some(5));
    assert_eq!(model.rank_confirmation_applications(), &[(8, 0)]);
    assert_eq!(model.gekisou_rank_bonuses(), &[(0, 1, 20_000, 100)]);
    assert_eq!(model.score(), 50_000, "30,000 final note score + 20,000 frozen rank bonus");
    assert_eq!(model.rank_bonus_score(), 0, "filing a fixed score must not trigger a rewind");
    // Weighting only the final note scores would yield 30,000 + 10,000 = 40,000, below the actual result.
    assert_ne!(model.score(), 40_000);
}

#[test]
fn delayed_rank_packets_preserve_completion_snapshots_and_pending_fixed_timing() {
    let (master, notes, params, setup, play) = frozen_rank_combo_fixture();
    for packet_frame in [0, 6, 8] {
        let mut model = LiveModel::new_gekisou_external(&master, &[], &notes, &[], params, &setup).unwrap();
        model
            .set_rank_confirmation_timeline(&[RankConfirmation {
                frame: packet_frame,
                range: 0,
                rank: 1,
                percent: 100,
            }])
            .unwrap();
        let applied_at = packet_frame.max(5);
        for (index, frame) in play.frames.iter().enumerate() {
            model.frame_timed(frame.time_ms, &frame.judged, 1.0).unwrap();
            let base = if index == 0 {
                0
            } else if index == 1 {
                20_000
            } else if index < 6 {
                40_000
            } else {
                30_000
            };
            let filed = index > applied_at;
            assert_eq!(model.score(), base + if filed { 20_000 } else { 0 }, "packet={packet_frame}, frame={index}");
            if index >= 5 {
                let range = model.gekisou_ranges()[0];
                assert_eq!(
                    (range.start_score, range.end_score),
                    (20_000, 40_000),
                    "packet={packet_frame}, frame={index}"
                );
            }
        }
        assert_eq!(model.rank_confirmation_applications(), &[(applied_at, 0)]);
        assert_eq!(model.gekisou_rank_bonuses(), &[(0, 1, 20_000, 100)]);
        assert_eq!(model.score(), 50_000);
        assert_eq!(model.rank_bonus_score(), 0);
    }
}

#[test]
fn fixed_rank_scores_do_not_rewind_dense_late_judgements() {
    let master = master_from(minimal_live_tables());
    let notes: Vec<_> = [160, 161, 200, 201, 240, 241, 280, 281]
        .into_iter()
        .enumerate()
        .map(|(i, time_ms)| LiveNote { note_id: i as i32 + 1, time_ms, note_operate_type: 1, judgement_type: 1 })
        .collect();
    let params = LiveParams {
        total_power: 20_000,
        music_level: 5,
        converted_note_count: notes.len() as i32,
        music_length_ms: 2000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: vec![(100, 300)], missions: vec![3; 3] };
    for packet_frame in [5, 8] {
        let mut ranked = LiveModel::new_gekisou_external(&master, &[], &notes, &[], params, &setup).unwrap();
        let mut unranked = LiveModel::new_gekisou_external(&master, &[], &notes, &[], params, &setup).unwrap();
        ranked
            .set_rank_confirmation_timeline(&[RankConfirmation {
                frame: packet_frame,
                range: 0,
                rank: 1,
                percent: 100,
            }])
            .unwrap();
        for (index, time_ms) in [0, 100, 240, 320, 450, 600, 750, 900, 1000, 1100].into_iter().enumerate() {
            // Even IDs arrive first; the earlier notes in each 40 ms score frame arrive after Complete.
            let judged: Vec<_> = notes
                .iter()
                .filter(|n| (index == 3 && n.note_id % 2 == 0) || (index == 7 && n.note_id % 2 == 1))
                .map(|n| JudgedNote { note_id: n.note_id, judgement: 5, judgement_time_ms: n.time_ms })
                .collect();
            ranked.frame_timed(time_ms, &judged, 1.0).unwrap();
            unranked.frame_timed(time_ms, &judged, 1.0).unwrap();
            assert_eq!(ranked.score(), unranked.score() + if index > packet_frame { 40_000 } else { 0 });
            if index >= 5 {
                let range = ranked.gekisou_ranges()[0];
                assert_eq!((range.start_score, range.end_score), (0, 40_000));
            }
            #[cfg(feature = "search-diagnostics")]
            {
                let (ranked_notes, fixed) = ranked.filed_scores();
                assert_eq!(ranked_notes, unranked.filed_scores().0, "packet={packet_frame}, frame={index}");
                assert_eq!(fixed, if index > packet_frame { vec![(8, 40_000)] } else { vec![] });
            }
        }
        assert_eq!(ranked.gekisou_rank_bonuses(), &[(0, 1, 40_000, 100)]);
        assert_eq!(ranked.score(), 120_000);
        // Only the actual late-note rewind at frame 7 can replay the already filed fixed score.
        assert_eq!(ranked.rank_bonus_score(), if packet_frame == 5 { 40_000 } else { 0 });
    }
}

#[test]
fn completed_rank_score_stays_frozen_after_release_delays_skill_expiry() {
    let mut tables = minimal_live_tables();
    for row in tables["MasterLiveJudgementParameter"].as_array_mut().unwrap() {
        if row["_noteSimulateJudgement"] == 3 {
            row["_scorePercent"] = json!(100);
        }
    }
    tables["MasterSkillTarget"] = json!([{"_id": 1, "_skillTargetType": 4, "_judgement": 3}]);
    tables["MasterSkillCondition"] = json!([
        {"_id": 1, "_conditionType": 1030, "_conditionValues": [1], "_conditionTargetIDs": [1], "_isPositive": true},
        {"_id": 2, "_conditionType": 8000, "_conditionValues": [], "_conditionTargetIDs": [], "_isPositive": true}
    ]);
    tables["MasterSkillConditionSet"] = json!([
        {"_id": 1, "_group": 1, "_conditionIds": [1]},
        {"_id": 2, "_group": 2, "_conditionIds": [2]}
    ]);
    tables["MasterGekisouSkill"] = json!([{"_id": 1, "_gekisouMissionType": 3}]);
    tables["MasterGekisouSkillEffect"] = json!([{
        "_id": 1, "_gekisouSkillID": 1, "_level": 1, "_skillTriggerType": 1,
        "_skillTriggerConditionGroup": 1, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 2,
        "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 0.001,
        "_effectValue": 10000, "_maxEffectValue": 0, "_effectLimitCount": 0,
        "_skillCumulativeConditionID": 0, "_effectExecuteLimitCount": 1,
        "_effectExecuteLimitResetConditionGroup": 0
    }]);
    let master = master_from(tables);
    let deck = [Performer { gekisou_skill: Some((1, 1)), ..Default::default() }];
    let notes = [
        LiveNote { note_id: 1, time_ms: 240, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 2, time_ms: 280, note_operate_type: 1, judgement_type: 1 },
    ];
    let params = LiveParams {
        total_power: 5000,
        music_level: 5,
        converted_note_count: 2,
        music_length_ms: 2000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: vec![(100, 300)], missions: vec![3; 3] };
    let mut model = LiveModel::new_gekisou_external(&master, &deck, &notes, &[], params, &setup).unwrap();
    model.set_rank_confirmation_timeline(&[RankConfirmation { frame: 8, range: 0, rank: 1, percent: 100 }]).unwrap();
    let mut completed_at = None;
    for (index, time_ms) in [0, 100, 240, 320, 450, 600, 750, 900, 1000, 1100].into_iter().enumerate() {
        let judged = match index {
            3 => vec![JudgedNote { note_id: 2, judgement: 5, judgement_time_ms: 280 }],
            4 => vec![JudgedNote { note_id: 1, judgement: 3, judgement_time_ms: 240 }],
            _ => vec![],
        };
        model.frame_timed(time_ms, &judged, 1.0).unwrap();
        let range = model.gekisou_ranges()[0];
        if range.state == 7 {
            completed_at.get_or_insert(index);
            assert_eq!((range.start_score, range.end_score), (0, 40_000), "frame {index}");
        }
        match index {
            4 | 5 => assert_eq!(model.score(), 40_000, "release checker postpones expiry for the executing transition"),
            6..=8 => assert_eq!(model.score(), 30_000, "finish_ms=241 must remove the boost from note 2"),
            _ => {}
        }
        #[cfg(feature = "search-diagnostics")]
        if index == 5 || index == 6 {
            let (notes, _) = model.filed_scores();
            assert_eq!(notes.iter().find(|n| n.1 == 1).unwrap().2, 20_000);
            assert_eq!(notes.iter().find(|n| n.1 == 2).unwrap().2, if index == 5 { 20_000 } else { 10_000 });
        }
    }
    assert_eq!(completed_at, Some(5));
    assert_eq!(model.gekisou_rank_bonuses(), &[(0, 1, 40_000, 100)]);
    assert_eq!(
        model.score(),
        70_000,
        "30,000 final note score + 40,000 frozen bonus; final-note weighting gives 60,000"
    );
    assert_eq!(model.rank_confirmation_applications(), &[(8, 0)]);
    assert_eq!(model.rank_bonus_score(), 0, "the late packet must not replay the score frames");
}

#[test]
fn completed_rank_score_stays_frozen_at_the_binary32_duration_boundary() {
    const END: i32 = 16_777_216;
    let mut tables = minimal_live_tables();
    tables["MasterLiveSettings"][0]["_value"] = json!("1");
    tables["MasterLiveSkill"] = json!([{"_id": 1}]);
    tables["MasterLiveSkillEffect"] = json!([{
        "_id": 1, "_liveSkillID": 1, "_level": 1, "_skillEffectType": 2000,
        "_effectValue": 10000, "_activationTimeSecond": 16777.216
    }]);
    let master = master_from(tables);
    let deck = [Performer { live_skill: Some((1, 1)), ..Default::default() }];
    let notes = [LiveNote { note_id: 1, time_ms: END, note_operate_type: 1, judgement_type: 1 }];
    let params = LiveParams {
        total_power: 10_000,
        music_level: 5,
        converted_note_count: 1,
        music_length_ms: 17_000_000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: vec![(100, END)], missions: vec![3; 3] };
    let mut model = LiveModel::new_gekisou_external(&master, &deck, &notes, &[(0, 0)], params, &setup).unwrap();
    model.set_rank_confirmation_timeline(&[RankConfirmation { frame: 7, range: 0, rank: 1, percent: 100 }]).unwrap();
    let mut completed_at = None;
    for (index, time_ms) in [0, 40, 100, END, END, END + 1, END + 2, END + 4, END + 24].into_iter().enumerate() {
        let judged =
            if index == 3 { vec![JudgedNote { note_id: 1, judgement: 5, judgement_time_ms: END }] } else { vec![] };
        model.frame_timed(time_ms, &judged, 1.0).unwrap();
        let range = model.gekisou_ranges()[0];
        if range.state == 7 {
            completed_at.get_or_insert(index);
            assert_eq!((range.start_score, range.end_score), (0, 20_000), "frame {index}");
        }
        match index {
            3..=5 => assert_eq!(model.score(), 20_000, "f32(END + 1) equals f32(END), so expiry is still false"),
            6 | 7 => assert_eq!(model.score(), 10_000, "expiry files its end at END, removing the note's boost"),
            _ => {}
        }
    }
    assert_eq!(completed_at, Some(5));
    assert_eq!(model.gekisou_rank_bonuses(), &[(0, 1, 20_000, 100)]);
    assert_eq!(model.score(), 30_000, "10,000 final note score + 20,000 frozen rank bonus");
    assert_eq!(model.rank_bonus_score(), 0);
}

#[test]
fn multilive_completes_all_overlapping_ranges_and_recounts_retroactive_scores() {
    let mut t = minimal_live_tables();
    t["MasterLiveSkill"] = json!([{"_id": 1}]);
    // 100% note score-up triggered at skill event time 120 (lands retroactively in frame 120, inside range 0).
    t["MasterLiveSkillEffect"] = json!([{
        "_id": 1, "_liveSkillID": 1, "_level": 1,
        "_skillEffectType": 2000, "_effectValue": 10000, "_activationTimeSecond": 1.0
    }]);
    let m = master_from(t);
    let deck = [Performer { live_skill: Some((1, 1)), ..Default::default() }];
    let notes = [
        LiveNote { note_id: 1, time_ms: 80, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 2, time_ms: 160, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 3, time_ms: 280, note_operate_type: 1, judgement_type: 1 },
    ];
    // Event at t=120 fires on frame t=240 (retroactively re-scoring note 2 at t=160 AFTER fever start).
    let events = [(0, 120)];
    let params = LiveParams {
        total_power: 10_000,
        music_level: 1,
        converted_note_count: 3,
        music_length_ms: 1000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let frames = vec![
        PlayFrame { time_ms: 0, judged: vec![] },
        PlayFrame { time_ms: 100, judged: vec![JudgedNote { note_id: 1, judgement: 5, judgement_time_ms: 80 }] },
        PlayFrame { time_ms: 180, judged: vec![JudgedNote { note_id: 2, judgement: 5, judgement_time_ms: 160 }] },
        PlayFrame { time_ms: 240, judged: vec![] },
        PlayFrame { time_ms: 300, judged: vec![JudgedNote { note_id: 3, judgement: 5, judgement_time_ms: 280 }] },
        PlayFrame { time_ms: 450, judged: vec![] },
        PlayFrame { time_ms: 600, judged: vec![] },
        PlayFrame { time_ms: 750, judged: vec![] },
        PlayFrame { time_ms: 900, judged: vec![] },
        PlayFrame { time_ms: 1000, judged: vec![] },
    ];
    let dt = vec![1.0; frames.len()];
    let play = LivePlay { frames, base_seed: 0 };

    // Part A: Two overlapping ranges with distinct 40ms end_ms score frames completing on the SAME frame.
    // MultiLive (new_gekisou_external) queries BOTH without breaking and applies their bonuses 1 per frame;
    // Solo breaks after the first.
    let overlap = GekisouSetup { fevers: vec![(100, 260), (100, 300)], missions: vec![3, 3, 3] };
    let mut solo = LiveModel::new_gekisou(&m, &deck, &notes, &events, params, &overlap).unwrap();
    let mut multi = LiveModel::new_gekisou_external(&m, &deck, &notes, &events, params, &overlap).unwrap();
    let mut unranked = LiveModel::new_gekisou_external(&m, &deck, &notes, &events, params, &overlap).unwrap();
    multi.queue_gekisou_rank_confirmation(0, 1, 100).unwrap();
    multi.queue_gekisou_rank_confirmation(1, 1, 100).unwrap();
    solo.run_timed(&play, &dt).unwrap();
    multi.run_timed(&play, &dt).unwrap();
    unranked.run_timed(&play, &dt).unwrap();
    assert_eq!(solo.gekisou_rank_bonuses().len(), 1, "Solo breaks after first completion per frame");
    assert_eq!(multi.gekisou_rank_bonuses().len(), 2, "1.3.1 MultiLive queries every completing range");
    assert_eq!(
        (multi.gekisou_ranges()[0].start_score, multi.gekisou_ranges()[0].end_score),
        (solo.gekisou_ranges()[0].start_score, solo.gekisou_ranges()[0].end_score)
    );
    let bonus_sum: i32 = multi.gekisou_rank_bonuses().iter().map(|&(_, _, b, _)| b).sum();
    assert!(bonus_sum > 0);
    assert_eq!(multi.score(), unranked.score() + bonus_sum, "both MultiLive rank bonuses must reach final score");

    // Part B: Single range with late confirmation — verify LiveModel, ScoreProgram, luck_score_bounds,
    // and luck_exact_score all agree across powers under 1.3.1 completion-time timestamp queries.
    let single = GekisouSetup { fevers: vec![(100, 300)], missions: vec![3, 3, 3] };
    let confirmations = [RankConfirmation { frame: 8, range: 0, rank: 1, percent: 100 }];
    let mut base = LiveModel::new_gekisou_external(&m, &deck, &notes, &events, params, &single).unwrap();
    base.set_rank_confirmation_timeline(&confirmations).unwrap();
    let (program, terminal) = base.compile_score_program(&play, &dt, LiveRandom::new(0)).unwrap();
    let base_score = terminal.score();
    for power in [5_000, 10_000, 27_500] {
        let p = LiveParams { total_power: power, ..params };
        let mut fresh = LiveModel::new_gekisou_external(&m, &deck, &notes, &events, p, &single).unwrap();
        fresh.set_rank_confirmation_timeline(&confirmations).unwrap();
        let expected = fresh.run_timed(&play, &dt).unwrap();
        assert_eq!(program.evaluate(power), expected, "ScoreProgram mismatch at power={power}");
    }
    let bounds =
        luck_score_bounds_with_ranking(&m, &deck, &notes, &events, params, &single, &play, &dt, Some(&confirmations))
            .unwrap();
    assert!(bounds.final_mean.lower <= f64::from(base_score) && f64::from(base_score) <= bounds.final_mean.upper);
    let skills = luck_skills(&m).unwrap();
    let exact = luck_exact_score(
        &m,
        &skills,
        &deck,
        &notes,
        &events,
        params,
        &single,
        &play,
        &dt,
        Some(&confirmations),
        None,
        false,
    )
    .unwrap();
    assert_eq!(exact.final_support.lower, base_score);
    assert_eq!(exact.final_support.upper, base_score);
}

#[test]
fn condition_5022_runtime_override_expiry_extension_phase_and_orders() {
    let mut t = minimal_live_tables();
    t["MasterLiveSkill"] = json!([{"_id": 1}]);
    // Member's LiveSkill: phase 1 score-up (+100%) with 0.30s (300ms) activation time.
    // Putting it on phase 1 lets us test that phase 1 EndFrame is observed by phase 2 condition 5022.
    t["MasterSkillEffectSetting"] = json!([
        {"_id": 1, "_skillEffectType": 2000, "_phase": 2},
        {"_id": 2, "_skillEffectType": 2002, "_phase": 1},
        {"_id": 3, "_skillEffectType": 12000, "_phase": 2},
        {"_id": 4, "_skillEffectType": 15000, "_phase": 1}
    ]);
    t["MasterLiveSkillEffect"] = json!([{
        "_id": 1, "_liveSkillID": 1, "_level": 1,
        "_skillEffectType": 2002, "_effectValue": 0, "_activationTimeSecond": 0.3
    }]);
    t["MasterSkillCondition"] = json!([
        {"_id": 10, "_conditionType": 5022, "_conditionValues": [], "_conditionTargetIDs": [], "_isPositive": true},
        {"_id": 11, "_conditionType": 4010, "_conditionValues": [], "_conditionTargetIDs": [], "_isPositive": true}
    ]);
    t["MasterSkillConditionSet"] = json!([
        {"_id": 1, "_group": 10, "_conditionIds": [10]},
        {"_id": 2, "_group": 11, "_conditionIds": [11]}
    ]);
    // Support skill 1: SUSTAINED (skillTriggerType=2) on condition 5022, +100% note score-up (phase 2, act=0).
    // Active from Step A OverrideTimeMs (ev_ms = 120) while LiveSkill is executing, ends when LiveSkill expires!
    // Support skill 2: ONE_SHOT on 4010, effect 15000 (+200ms LiveSkill duration extension, phase 1).
    t["MasterSupportSkillEffect"] = json!([
        {
            "_id": 1, "_supportSkillID": 1, "_level": 1, "_skillTriggerType": 2,
            "_skillTriggerConditionGroup": 10, "_skillEffectType": 2000, "_effectValue": 10000, "_activationTimeSecond": 0.0
        },
        {
            "_id": 2, "_supportSkillID": 2, "_level": 1, "_skillTriggerType": 1,
            "_skillTriggerConditionGroup": 11, "_skillEffectType": 15000, "_effectValue": 200, "_activationTimeSecond": 0.0
        }
    ]);
    // Gekisou skill triggered by 5022 writing 12000 (for testing exact_orders refusal).
    t["MasterGekisouSkill"] = json!([{"_id": 9, "_gekisouMissionType": 1}]);
    t["MasterGekisouSkillEffect"] = json!([{
        "_id": 9, "_gekisouSkillID": 9, "_level": 1, "_skillTriggerType": 1,
        "_skillTriggerConditionGroup": 10, "_skillEffectType": 12000, "_effectValue": 5, "_activationTimeSecond": 0.5
    }]);
    let m = master_from(t);

    // Notes:
    // n1 at 120ms (event time < frame 150 -> only boosted if Step A sets OverrideTimeMs=120!)
    // n2 at 400ms (elapsed=280 <= 300 -> boosted via Step B active LiveSkill)
    // n3 at 460ms (elapsed=340 > 300 without ext -> NOT boosted; WITH +200ms ext, 340 <= 500 -> boosted!)
    // n4 at 660ms (elapsed=540 > 500 -> NOT boosted even with ext)
    let notes = [
        LiveNote { note_id: 1, time_ms: 120, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 2, time_ms: 400, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 3, time_ms: 460, note_operate_type: 1, judgement_type: 1 },
        LiveNote { note_id: 4, time_ms: 660, note_operate_type: 1, judgement_type: 1 },
    ];
    let events = [(0, 120)];
    let params = LiveParams {
        total_power: 10_000,
        music_level: 5,
        converted_note_count: 4,
        music_length_ms: 1000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        music_band_ids: Default::default(),
        assist_factor: 1.0,
    };
    let frames = vec![
        PlayFrame { time_ms: 0, judged: vec![] },
        PlayFrame { time_ms: 150, judged: vec![JudgedNote { note_id: 1, judgement: 5, judgement_time_ms: 120 }] },
        PlayFrame { time_ms: 400, judged: vec![JudgedNote { note_id: 2, judgement: 5, judgement_time_ms: 400 }] },
        PlayFrame { time_ms: 460, judged: vec![JudgedNote { note_id: 3, judgement: 5, judgement_time_ms: 460 }] },
        PlayFrame { time_ms: 660, judged: vec![JudgedNote { note_id: 4, judgement: 5, judgement_time_ms: 660 }] },
        PlayFrame { time_ms: 800, judged: vec![] },
        PlayFrame { time_ms: 900, judged: vec![] },
        PlayFrame { time_ms: 1000, judged: vec![] },
    ];
    let play = LivePlay { frames, base_seed: 0 };
    let dt = vec![1.0; play.frames.len()];

    let deck_none = [Performer { live_skill: Some((1, 1)), ..Default::default() }];
    let deck_5022 = [Performer { live_skill: Some((1, 1)), support_skills: vec![(1, 1)], ..Default::default() }];
    let deck_5022_ext =
        [Performer { live_skill: Some((1, 1)), support_skills: vec![(1, 1), (2, 1)], ..Default::default() }];

    let run_one = |deck: &[Performer]| {
        let mut lm = LiveModel::new(&m, deck, &notes, &events, params).unwrap();
        lm.run(&play).unwrap()
    };
    let s_none = run_one(&deck_none);
    let s_5022 = run_one(&deck_5022);
    let s_ext = run_one(&deck_5022_ext);
    // 10_000 * 4 / 4 = 10_000 per note.
    // s_none: 4 unboosted notes = 40_000
    // s_5022: n1 (Step A OverrideTimeMs=120!) + n2 (Step B active at 400ms) boosted, n3 ended in phase 1 at 460ms -> 60_000
    // s_ext:  n1 + n2 + n3 (extended to 620ms) boosted, n4 unboosted -> 70_000
    assert_eq!(s_none, 40_000);
    assert_eq!(s_5022, 60_000, "5022 must boost n1 via Step A OverrideTimeMs and n2 via Step B, and end at 460ms");
    assert_eq!(s_ext, 70_000, "15000 extension must extend 5022 Step B active window across n3");

    // OrderedLive position-move invariance: moving the 5022 member from slot 0 to slot 2 must match direct build.
    let mut five = vec![Performer::default(); 5];
    five[0] = deck_5022[0].clone();
    let events_slot2 = [(2, 120)];
    let ordered = OrderedLive {
        performers: five.clone(),
        notes: notes.to_vec(),
        events: events_slot2.to_vec(),
        params,
        gekisou: None,
        rank_confirmations: None,
        play: play.clone(),
        delta_times: dt.clone(),
        lottery_free: None,
    };
    let perm = vec![1, 2, 0, 3, 4]; // performer 0 placed at position 2
    let mut ord_score = None;
    ordered
        .simulate_orders(&m, std::slice::from_ref(&perm), LiveRandom::new(0), |_, lm| {
            ord_score = Some(lm.score());
            Ok(())
        })
        .unwrap();
    let direct_deck: Vec<_> = perm.iter().map(|&i| five[i].clone()).collect();
    let mut direct = LiveModel::new(&m, &direct_deck, &notes, &events_slot2, params).unwrap();
    assert_eq!(ord_score.unwrap(), direct.run(&play).unwrap());
    assert_eq!(ord_score.unwrap(), 60_000);

    // exact_orders refuses a Gekisou writer triggered by 5022 (position-dependent live skill).
    let mut gk_deck = vec![Performer::default(); 5];
    gk_deck[0] = Performer { live_skill: Some((1, 1)), gekisou_skill: Some((9, 1)), ..Default::default() };
    let gk_setup = GekisouSetup { fevers: vec![(100, 500)], missions: vec![1, 1, 1] };
    let skills = luck_skills(&m).unwrap();
    let out = luck_exact_orders(
        &m,
        &skills,
        &gk_deck,
        &notes,
        &events,
        params,
        &gk_setup,
        &play,
        &dt,
        None,
        &[[0, 1, 2, 3, 4]],
        None,
        false,
    )
    .unwrap();
    assert!(
        out.alone.as_deref().is_some_and(|s| s.contains("Gekisou state writer reads a live-skill activation")),
        "expected splicing refusal for 5022 Gekisou writer, got alone={:?}",
        out.alone
    );
}

#[test]
fn gekisou_ranking_event_point_uses_32bit_wrapping_and_bounds() {
    let m = master_from(json!({
        "MasterEvent": [
            {"_id": 10, "_eventType": 1, "_gekisouLiveRankingEventPointGroup": 7}
        ],
        "MasterGekisouLiveRankingEventPoint": [
            {"_id": 1, "_eventGroup": 7, "_ranking": 1, "_value": 500},
            {"_id": 2, "_eventGroup": 7, "_ranking": 2, "_value": 50000}
        ]
    }));
    assert_eq!(gekisou_ranking_event_point_value(&m, 7, 0), None);
    assert_eq!(gekisou_ranking_event_point_value(&m, 7, -1), None);
    assert_eq!(gekisou_ranking_event_point_value(&m, 7, 1), Some(500));
    assert_eq!(gekisou_ranking_event_point(&m, 10, 0, 15_000, 3).unwrap(), 0);
    assert_eq!(gekisou_ranking_event_point(&m, 10, 5, 15_000, 3).unwrap(), 0);
    assert!(gekisou_ranking_event_point(&m, 999, 1, 0, 1).is_err());

    // Normal range matches (bonus + 10000) * value * rate / 10000.
    assert_eq!(gekisou_ranking_event_point(&m, 10, 1, 15_000, 3).unwrap(), 3_750);

    // Overflow divergence from 64-bit ApplyEventBonus:
    // (10_000 + 10_000) * 50_000 * 5 = 5_000_000_000 -> wraps in i32 to 705_032_704 -> / 10_000 = 70_503.
    let wrapped = gekisou_ranking_event_point(&m, 10, 2, 10_000, 5).unwrap();
    let expected_wrapped = 20_000i32.wrapping_mul(50_000).wrapping_mul(5) / 10_000;
    assert_eq!(wrapped, expected_wrapped);
    assert_eq!(gekisou_ranking_event_point_count(50_000, 10_000, 5), 70_503);
    assert_ne!(wrapped, apply_event_bonus(50_000, 10_000, 5, 0));
}

#[test]
fn mission_live_stage_resolves_missions_keeps_music_type_and_validates_deck() {
    let m = master_from(json!({
        "MasterLiveMusic": [{
            "_id": 100, "_musicType": 2, "_liveScoreRankGroup": 1,
            "_gekisouMission1": 1, "_gekisouMission2": 2, "_gekisouMission3": 3
        }],
        "MasterMissionLiveStage": [
            {
                "_id": 501, "_missionLiveChapterId": 1, "_stage": 1, "_musicId": 100,
                "_characterIds": [1, 3], "_cardTypes": [1, 2],
                "_liveMusicType": 4, "_gekisouMission1": 3, "_gekisouMission2": 0, "_gekisouMission3": 1
            },
            {
                "_id": 502, "_missionLiveChapterId": 1, "_stage": 2, "_musicId": 100,
                "_characterIds": [], "_cardTypes": [],
                "_liveMusicType": 0, "_gekisouMission1": 0, "_gekisouMission2": 0, "_gekisouMission3": 0
            }
        ],
        "MasterCharacter": [
            {"_id": 1, "_bandID": 1}, {"_id": 2, "_bandID": 1}, {"_id": 3, "_bandID": 1},
            {"_id": 4, "_bandID": 1}, {"_id": 5, "_bandID": 1}
        ],
        "MasterMemberCardLevel": [{"_id": 1, "_group": 1, "_level": 1}],
        "MasterMemberCardAwake": [{"_id": 1, "_group": 1, "_awakeCount": 0}],
        "MasterMemberCardRank": [{"_id": 1, "_group": 1, "_rank": 1}],
        "MasterMemberCard": [
            {"_id": 1, "_characterID": 1, "_cardType": 1, "_memberCardLevelGroup": 1, "_memberCardAwakeGroup": 1, "_memberCardRankGroup": 1},
            {"_id": 2, "_characterID": 2, "_cardType": 2, "_memberCardLevelGroup": 1, "_memberCardAwakeGroup": 1, "_memberCardRankGroup": 1},
            {"_id": 3, "_characterID": 3, "_cardType": 1, "_memberCardLevelGroup": 1, "_memberCardAwakeGroup": 1, "_memberCardRankGroup": 1},
            {"_id": 4, "_characterID": 4, "_cardType": 2, "_memberCardLevelGroup": 1, "_memberCardAwakeGroup": 1, "_memberCardRankGroup": 1},
            {"_id": 5, "_characterID": 5, "_cardType": 1, "_memberCardLevelGroup": 1, "_memberCardAwakeGroup": 1, "_memberCardRankGroup": 1},
            {"_id": 6, "_characterID": 5, "_cardType": 3, "_memberCardLevelGroup": 1, "_memberCardAwakeGroup": 1, "_memberCardRankGroup": 1}
        ]
    }));
    let resolved = Scenario::MissionStage(501).resolve(&m).unwrap();
    assert_eq!(resolved.live_music_id, 100);
    // MissionLiveLiveMusicData.get_MusicType ignores stage._liveMusicType (4) and keeps base (2).
    assert_eq!(resolved.power_music.music_type, 2);
    assert_eq!(resolved.skill_target_music_type, 2);
    assert!(!resolved.calc_event_parameter);
    // Per App.Runtime/App.Utility/LiveMusicUtility.GetRegulatedMusic, MissionLive runs with
    // liveMode == SoloLive (0 != ArenaLive), so in-live Gekisou missions keep base MasterLiveMusic [1, 2, 3].
    assert_eq!(resolved.gekisou_missions, [1, 2, 3]);
    assert!(Scenario::MissionStage(999).resolve(&m).is_err());

    let player = Player::default();
    let mv = |id| {
        let owned: OwnedMember = serde_json::from_value(json!({"id": id, "level": 1, "awake": 0, "rank": 1})).unwrap();
        MemberView::resolve(&m, &player, &owned).unwrap()
    };
    let (m1, m2, m3, m4, m5, m6) = (mv(1), mv(2), mv(3), mv(4), mv(5), mv(6));
    let stage = m.mission_live_stage(501).unwrap();
    validate_mission_live_deck(stage, &[&m1, &m2, &m3, &m4, &m5]).unwrap();
    // Missing required character 3.
    assert!(validate_mission_live_deck(stage, &[&m1, &m2, &m4, &m5, &m5]).is_err());
    // Forbidden card type 3 on member 6.
    assert!(validate_mission_live_deck(stage, &[&m1, &m2, &m3, &m4, &m6]).is_err());
    // Unrestricted stage (empty character_ids and card_types) admits any 5-member deck.
    let open_stage = m.mission_live_stage(502).unwrap();
    validate_mission_live_deck(open_stage, &[&m1, &m2, &m4, &m5, &m6]).unwrap();
}
