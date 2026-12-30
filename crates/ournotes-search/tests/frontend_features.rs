//! End-to-end integration tests for all MoeNotes frontend capabilities in `ournotes-deck` (1.3.1-only).

#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::{Rng, Synth, extend_table, replace_table, set_column, synth_snaps};
use ournotes_search::engine::{self, evaluate_growth, recommend_account, recommend_account_with_seed};
use ournotes_search::recommendation::Status;
use ournotes_search::search::Completion;
use ournotes_search::types::{Execution, Limits, Metric, RecommendationRequest, Scene, Strategy};
use ournotes_sim::cards::Roster;
use ournotes_sim::data::DeckData;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SEED: u64 = 20_261_211;
const SCORE_A: i64 = 1004;
const SCORE_B: i64 = 1104;
const EVENT_ID: i64 = 7;

fn columns_and_rows(s: &Synth) -> Value {
    let mut master: serde_json::Map<_, _> = s
        .tables
        .iter()
        .map(|(name, rows)| {
            let objects = rows.as_array().expect("synthetic table is an array");
            let columns: Vec<_> = objects
                .iter()
                .flat_map(|r| r.as_object().unwrap().keys().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let data_rows: Vec<Vec<Value>> = objects
                .iter()
                .map(|r| columns.iter().map(|key| r.get(key).cloned().unwrap_or(Value::Null)).collect())
                .collect();
            (name.clone(), json!({"columns":columns,"rows":data_rows}))
        })
        .collect();
    common::every_table(&mut master);
    json!(master)
}

/// Build a rich 1.3.1 synthetic dataset with 7 members (2 bands, COMBO/LUCK/JUST/ALL missions,
/// opening COMBO bonus 12000, JUST window 13001, conversion 12006, cumulative 2001),
/// 6 snaps (including 4004 JUST window), 2 songs, active event, challenge/try/arena tables.
fn rich_fixture() -> (DeckData, Value, Roster) {
    let members = 7i64;
    let snaps = 6i64;
    let characters = 7i64;
    let mut s = synth_snaps(&mut Rng::new(SEED), members, snaps, &[1, 3, 6, 10, 11]);

    // Characters 1..=6 in band 1, character 7 in band 2.
    replace_table(
        &mut s,
        "MasterCharacter",
        Value::Array((1..=characters).map(|id| json!({"_id": id, "_bandID": if id <= 6 { 1 } else { 2 }})).collect()),
    );
    replace_table(&mut s, "MasterBand", json!([{"_id": 1}, {"_id": 2}]));
    set_column(&mut s, "MasterCharacterRank", &mut |row| {
        row["_exp"] = json!((row["_rank"].as_i64().unwrap() - 1) * 100);
    });
    replace_table(&mut s, "MasterVip", json!([{"_id": 1, "_vipRank": 1}, {"_id": 3, "_vipRank": 3}]));
    replace_table(
        &mut s,
        "MasterMemberCardLevelLimit",
        Value::Array(
            (1..=5)
                .flat_map(|rarity| {
                    (1..=5).map(move |awake| {
                        json!({"_id": rarity * 10 + awake, "_rarity": rarity, "_awakeCount": awake, "_limitLevel": 20 + awake * 10})
                    })
                })
                .collect(),
        ),
    );
    // Ensure member & snap level tables cover 1..=70 so growth upgrades always resolve cleanly.
    for tbl in ["MasterMemberCardLevel", "MasterSupportCardLevel"] {
        let groups: Vec<i64> = s
            .tables
            .iter()
            .find(|(n, _)| n == tbl)
            .unwrap()
            .1
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["_group"].as_i64().unwrap())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut rows = Vec::new();
        let mut rid = 1i64;
        for g in groups {
            for lv in 1..=70i64 {
                let rate = 2000 + lv * 100;
                rows.push(json!({
                    "_id": rid, "_group": g, "_level": lv, "_exp": (lv - 1) * 100,
                    "_performanceRate": rate, "_technicRate": rate, "_visualRate": rate
                }));
                rid += 1;
            }
        }
        replace_table(&mut s, tbl, Value::Array(rows));
    }
    // Member card ranks 1..=5 and snap ranks 1..=5.
    replace_table(
        &mut s,
        "MasterMemberCardRank",
        Value::Array(
            (1..=5i64)
                .map(|rank| {
                    json!({
                        "_id": rank, "_group": 1, "_rank": rank,
                        "_performanceRate": rank * 200, "_technicRate": rank * 200, "_visualRate": rank * 200,
                        "_leaderSkillLevel": rank, "_musicTypeBonusRate": 500, "_musicTagBonusRate": 500
                    })
                })
                .collect(),
        ),
    );
    replace_table(
        &mut s,
        "MasterSupportCardRank",
        Value::Array(
            (1..=5i64)
                .map(|rank| {
                    json!({
                        "_id": rank, "_group": 1, "_rank": rank, "_limitLevel": 20 + rank * 10,
                        "_cardTypeLinkBonusRate": 500,
                        "_supportSkill01Level": 1, "_supportSkill02Level": 1,
                        "_gekisouSupportSkill01Level": 1, "_gekisouSupportSkill02Level": 1
                    })
                })
                .collect(),
        ),
    );
    replace_table(
        &mut s,
        "MasterMemberCardAwake",
        Value::Array(
            (1..=3i64)
                .map(|aw| {
                    json!({
                        "_id": aw, "_group": 1, "_awakeCount": aw,
                        "_performanceRate": aw * 400, "_technicRate": aw * 400, "_visualRate": aw * 400
                    })
                })
                .collect(),
        ),
    );

    // Custom Gekisou skills:
    // 1: COMBO mission (1) with opening COMBO bonus 12000 (+200% = +2 per note)
    // 2: LUCK mission (2)
    // 3: JUST mission (3) with 13001 JUST window expansion (+5000 = +4ms on base factor 8)
    // 4: ALL mission (4) -> counts toward COMBO, LUCK, AND JUST!
    // 5: COMBO mission (1) with 12006 Great -> Perfect conversion
    replace_table(
        &mut s,
        "MasterGekisouSkill",
        json!([
            {"_id": 1, "_skillCategories": [1], "_gekisouMissionType": 1},
            {"_id": 2, "_skillCategories": [1], "_gekisouMissionType": 2},
            {"_id": 3, "_skillCategories": [1], "_gekisouMissionType": 3},
            {"_id": 4, "_skillCategories": [1], "_gekisouMissionType": 4},
            {"_id": 5, "_skillCategories": [1], "_gekisouMissionType": 1}
        ]),
    );
    extend_table(
        &mut s,
        "MasterSkillTarget",
        vec![
            json!({"_id": 55, "_skillTargetType": 0, "_gekisouMissionType": 1}),
            json!({"_id": 57, "_skillTargetType": 0, "_gekisouMissionType": 3}),
            json!({"_id": 60, "_skillTargetType": 0, "_judgement": 6}),
            json!({"_id": 61, "_skillTargetType": 0, "_judgement": 4}),
            json!({"_id": 62, "_skillTargetType": 0, "_judgement": 5}),
        ],
    );
    extend_table(
        &mut s,
        "MasterSkillCondition",
        vec![
            json!({"_id": 9001, "_conditionType": 7010, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [55]}),
            json!({"_id": 9002, "_conditionType": 7010, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [57]}),
            json!({"_id": 9003, "_conditionType": 7001, "_conditionValues": [], "_isPositive": true, "_conditionTargetIDs": [57]}),
        ],
    );
    extend_table(
        &mut s,
        "MasterSkillConditionSet",
        vec![
            json!({"_id": 9101, "_group": 9101, "_conditionIds": [9001]}),
            json!({"_id": 9102, "_group": 9102, "_conditionIds": [9002]}),
            json!({"_id": 9103, "_group": 9103, "_conditionIds": [9003]}),
        ],
    );
    replace_table(
        &mut s,
        "MasterGekisouSkillEffect",
        json!([
            // Skill 1: opening COMBO bonus 12000 (+2 combo per note, real 1.3.1 integer scale)
            {"_id": 1, "_gekisouSkillID": 1, "_level": 1, "_skillTriggerType": 2,
             "_skillTriggerConditionGroup": 9101, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
             "_skillTargetIDs": [], "_skillEffectType": 12000, "_activationTimeSecond": 0.0,
             "_effectValue": 2, "_maxEffectValue": 0, "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
             "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0},
            // Skill 2: LUCK base score up
            {"_id": 2, "_gekisouSkillID": 2, "_level": 1, "_skillTriggerType": 1,
             "_skillTriggerConditionGroup": 53, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
             "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 0.5,
             "_effectValue": 800, "_maxEffectValue": 0, "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
             "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0},
            // Skill 3: JUST count bonus 13000 (+1 JUST count per note, real 1.3.1 integer scale)
            {"_id": 3, "_gekisouSkillID": 3, "_level": 1, "_skillTriggerType": 2,
             "_skillTriggerConditionGroup": 9102, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
             "_skillTargetIDs": [], "_skillEffectType": 13000, "_activationTimeSecond": 0.0,
             "_effectValue": 1, "_maxEffectValue": 0, "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
             "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0},
            // Skill 4: ALL mission score up
            {"_id": 4, "_gekisouSkillID": 4, "_level": 1, "_skillTriggerType": 1,
             "_skillTriggerConditionGroup": 53, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
             "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 0.5,
             "_effectValue": 700, "_maxEffectValue": 0, "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
             "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0},
            // Skill 5: Great -> Perfect judgement conversion 12006
            {"_id": 5, "_gekisouSkillID": 5, "_level": 1, "_skillTriggerType": 1,
             "_skillTriggerConditionGroup": 53, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
             "_skillTargetIDs": [61, 62], "_skillEffectType": 12006, "_activationTimeSecond": 1.0,
             "_effectValue": 5, "_maxEffectValue": 0, "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
             "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0}
        ]),
    );

    // Gekisou support skill 101: real 1.3.1 4004 JUST window +200% (adds +4ms on base 2ms -> 6ms for 2.0s)
    replace_table(
        &mut s,
        "MasterGekisouSupportSkill",
        json!([{"_id": 101, "_skillCategories": [], "_gekisouMissionType": 3}]),
    );
    replace_table(
        &mut s,
        "MasterGekisouSupportSkillEffect",
        json!([{
            "_id": 101, "_gekisouSupportSkillID": 101, "_level": 1, "_skillTriggerType": 1,
            "_skillTriggerConditionGroup": 9102, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0,
            "_skillTargetIDs": [60], "_skillEffectType": 4004, "_activationTimeSecond": 2.0,
            "_effectValue": 20000, "_maxEffectValue": 0, "_effectLimitCount": 0, "_skillCumulativeConditionID": 0,
            "_effectExecuteLimitCount": 0, "_effectExecuteLimitResetConditionGroup": 0
        }]),
    );

    // Cumulative live skill 10 (effect 2001, unit 1 note, max 5) so cumulativeTiming / OrderTiming produces steps.
    extend_table(
        &mut s,
        "MasterSkillCumulativeCondition",
        vec![json!({
            "_id": 500, "_skillCumulativeConditionType": 2000, "_conditionValues": [1],
            "_conditionTargetIDs": [], "_maxCumulativeCount": 5
        })],
    );
    extend_table(&mut s, "MasterLiveSkill", vec![json!({"_id": 10, "_skillCategories": [1]})]);
    extend_table(
        &mut s,
        "MasterLiveSkillEffect",
        (1..=5i64)
            .map(|lv| {
                json!({
                    "_id": 900 + lv, "_liveSkillID": 10, "_level": lv,
                    "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 0, "_skillTargetIDs": [],
                    "_skillEffectType": 2001, "_activationTimeSecond": 0.35,
                    "_effectValue": 300 + lv * 100, "_maxEffectValue": 3000, "_effectLimitCount": 0,
                    "_skillCumulativeConditionID": 500, "_effectExecuteLimitCount": 0,
                    "_effectExecuteLimitResetConditionGroup": 0
                })
            })
            .collect(),
    );

    set_column(&mut s, "MasterMemberCard", &mut |r| {
        let id = r["_id"].as_i64().unwrap();
        r["_characterID"] = json!(id);
        r["_cardType"] = json!((id - 1) % 5 + 1);
        r["_memberCardAwakeGroup"] = json!(1);
        r["_memberCardRankGroup"] = json!(1);
        r["_liveSkillID"] = json!(if id == 1 { 10 } else { (id - 1) % 3 + 1 });
        r["_leaderSkillID"] = json!(4);
        r["_gekisouSkillID"] = json!(match id {
            1 => 1, // COMBO + opening combo bonus 12000
            2 => 2, // LUCK
            3 => 3, // JUST + 13001 widening
            4 => 4, // ALL (counts for COMBO, LUCK, AND JUST!)
            5 => 5, // COMBO + 12006 Great conversion
            6 => 1, // COMBO + opening combo bonus 12000
            _ => 2, // Band 2 member (id 7)
        });
    });

    set_column(&mut s, "MasterSupportCard", &mut |r| {
        let id = r["_id"].as_i64().unwrap();
        r["_characterIDs"] = json!([id]);
        r["_supportCardRankGroup"] = json!(1);
        r["_supportSkillId01"] = json!(if id % 2 == 1 { 3 } else { 9 });
        r["_supportSkillId02"] = json!(if id % 2 == 1 { 1 } else { 6 });
        r["_gekisouSupportSkillId01"] = json!(if id == 6 { 101 } else { 0 });
        r["_gekisouSupportSkillId02"] = json!(0);
    });

    // Two songs:
    // Song 10: band 1, type 1, missions [1 (COMBO), 3 (JUST), 1 (COMBO)]
    // Song 11: band 1, type 2, missions [2 (LUCK), 1 (COMBO), 3 (JUST)]
    replace_table(
        &mut s,
        "MasterLiveMusic",
        json!([
            {"_id": 10, "_bandID": 1, "_musicType": 1, "_bestMusicTagIDs": [1], "_expertID": SCORE_A,
             "_liveScoreRankGroup": 1, "_gekisouMission1": 1, "_gekisouMission2": 3, "_gekisouMission3": 1},
            {"_id": 11, "_bandID": 1, "_musicType": 2, "_bestMusicTagIDs": [1], "_expertID": SCORE_B,
             "_liveScoreRankGroup": 1, "_gekisouMission1": 2, "_gekisouMission2": 1, "_gekisouMission3": 3}
        ]),
    );
    replace_table(
        &mut s,
        "MasterLiveMusicScore",
        json!([
            {"_id": SCORE_A, "_musicScoreLevel": 24, "_fullComboCount": 14},
            {"_id": SCORE_B, "_musicScoreLevel": 25, "_fullComboCount": 14}
        ]),
    );
    replace_table(
        &mut s,
        "MasterChallengeMusic",
        json!([
            {"_id": 70, "_eventId": EVENT_ID, "_liveMusicId": 10, "_musicType": 1, "_bestMusicTagIDs": [1]},
            {"_id": 71, "_eventId": EVENT_ID, "_liveMusicId": 11, "_musicType": 2, "_bestMusicTagIDs": [1]}
        ]),
    );
    replace_table(
        &mut s,
        "MasterTryMusic",
        json!([
            {"_id": 90, "_eventId": EVENT_ID, "_liveMusicId": 10, "_liveMusicType": 1},
            {"_id": 91, "_eventId": EVENT_ID, "_liveMusicId": 11, "_liveMusicType": 2}
        ]),
    );
    replace_table(
        &mut s,
        "MasterArenaLeagueRegulation",
        json!([{
            "_id": 80, "_leagueId": 1, "_liveMusicType": 99,
            "_gekisouMission1": 1, "_gekisouMission2": 3, "_gekisouMission3": 1
        }]),
    );
    replace_table(
        &mut s,
        "MasterLiveJudgementTiming",
        json!([
            {"_id": 1, "_assistLevel": 0, "_judgementPriority": 1, "_noteJudgementType": 1, "_noteSimulateJudgement": 6, "_beforeMs": 2, "_afterMs": 2},
            {"_id": 2, "_assistLevel": 0, "_judgementPriority": 2, "_noteJudgementType": 1, "_noteSimulateJudgement": 5, "_beforeMs": 50, "_afterMs": 50},
            {"_id": 3, "_assistLevel": 0, "_judgementPriority": 3, "_noteJudgementType": 1, "_noteSimulateJudgement": 4, "_beforeMs": 83, "_afterMs": 83},
            {"_id": 4, "_assistLevel": 0, "_judgementPriority": 4, "_noteJudgementType": 1, "_noteSimulateJudgement": 3, "_beforeMs": 100, "_afterMs": 100},
            {"_id": 5, "_assistLevel": 0, "_judgementPriority": 5, "_noteJudgementType": 1, "_noteSimulateJudgement": 2, "_beforeMs": 125, "_afterMs": 125},
            {"_id": 6, "_assistLevel": 0, "_judgementPriority": 6, "_noteJudgementType": 1, "_noteSimulateJudgement": 1, "_beforeMs": 130, "_afterMs": 130}
        ]),
    );
    extend_table(
        &mut s,
        "MasterLiveSettings",
        vec![
            json!({"_id": 30, "_key": "gekisou_luck_gauge_max", "_value": "40"}),
            json!({"_id": 31, "_key": "gekisou_luck_gauge_max_rush", "_value": "20"}),
            json!({"_id": 32, "_key": "gekisou_luck_rush_score_bonus_percent", "_value": "10"}),
            json!({"_id": 33, "_key": "gekisou_just_timing_skill_base_factor", "_value": "8"}),
        ],
    );
    extend_table(
        &mut s,
        "MasterLiveComboScoreBonus",
        (1..=4)
            .map(|i| json!({"_id": 100 + i, "_comboBonusType": 1, "_requiredComboCount": i, "_bonusFactor": 0.02}))
            .collect(),
    );
    // Distinct bonuses per rank 1..=5 so rank 1 > rank 2 > rank 3 > rank 4 > rank 5!
    replace_table(
        &mut s,
        "MasterLiveGekisouRankingScoreBonus",
        Value::Array(
            (1..=3i64)
                .flat_map(|pattern| {
                    (1..=3i64).flat_map(move |count| {
                        (1..=5i64).map(move |rank| {
                            json!({
                                "_id": pattern * 100 + count * 10 + rank,
                                "_missionPattern": pattern,
                                "_count": count,
                                "_rank": rank,
                                "_scoreBonusPercent": (6 - rank) * 5
                            })
                        })
                    })
                })
                .collect(),
        ),
    );
    replace_table(
        &mut s,
        "MasterLiveGekisouLuckBasePoint",
        Value::Array(
            (3..=6)
                .map(|j| json!({"_id": j, "_noteCategory": 0, "_noteSimulateJudgement": j, "_weight": 1, "_basePoint": 10}))
                .collect(),
        ),
    );
    replace_table(
        &mut s,
        "MasterLiveGekisouLuckBonusLot",
        Value::Array(
            (0..5)
                .flat_map(|kind| {
                    (0..4).map(move |res| {
                        json!({"_id": kind * 10 + res + 1, "_chanceLotType": kind, "_lotResult": res, "_weight": ([5, 4, 2, 1][res as usize])})
                    })
                })
                .collect(),
        ),
    );
    replace_table(
        &mut s,
        "MasterEvent",
        json!([{
            "_id": EVENT_ID, "_liveEventPointGroup": 1, "_challengeLiveEventPointGroup": 2,
            "_liveEventRewardGroup": 37, "_challengeLiveEventRewardGroup": 41
        }]),
    );
    replace_table(
        &mut s,
        "MasterEventEffect",
        Value::Array(
            (0..=2)
                .map(|kind| {
                    json!({
                        "_id": kind + 1, "_eventId": EVENT_ID, "_eventBonusType": kind,
                        "_resourceTypeConstraint": 2,
                        "_rank1EffectValue": 1000, "_rank2EffectValue": 1000, "_rank3EffectValue": 1000,
                        "_rank4EffectValue": 1000, "_rank5EffectValue": 1000
                    })
                })
                .collect(),
        ),
    );
    replace_table(
        &mut s,
        "MasterLiveScoreRank",
        Value::Array(
            [0, 100_000, 200_000, 300_000]
                .iter()
                .enumerate()
                .map(|(i, score)| {
                    json!({"_id": i + 1, "_group": 1, "_liveScoreRank": i + 2, "_requiredScore": score, "_battleLiveRequiredScore": score * 2})
                })
                .collect(),
        ),
    );
    for (table, group, base) in [
        ("MasterLiveEventPoint", 1, 100),
        ("MasterChallengeLiveEventPoint", 2, 300),
        ("MasterLiveChallengePoint", 1, 5),
    ] {
        replace_table(
            &mut s,
            table,
            Value::Array(
                (2..=5)
                    .map(|rank| json!({"_id": rank, "_group": group, "_scoreRank": rank, "_value": base + (rank - 2) * 50}))
                    .collect(),
            ),
        );
    }
    replace_table(
        &mut s,
        "MasterLiveMusicBoostBonus",
        json!([
            {"_id": 1, "_consumedLiveBoostCount": 0, "_liveMusicRewardRate": 1, "_playerExpRate": 1, "_memberCardExpRate": 1, "_friendshipExpRate": 1, "_eventPointRate": 1},
            {"_id": 2, "_consumedLiveBoostCount": 1, "_liveMusicRewardRate": 2, "_playerExpRate": 2, "_memberCardExpRate": 2, "_friendshipExpRate": 2, "_eventPointRate": 5},
            {"_id": 3, "_consumedLiveBoostCount": 3, "_liveMusicRewardRate": 3, "_playerExpRate": 3, "_memberCardExpRate": 3, "_friendshipExpRate": 3, "_eventPointRate": 15}
        ]),
    );
    replace_table(
        &mut s,
        "MasterChallengeMusicBoostBonus",
        json!([{"_id": 1, "_consumedChallengePointCount": 200, "_liveMusicRewardRate": 2, "_playerExpRate": 2, "_memberCardExpRate": 2, "_friendshipExpRate": 2, "_eventPointRate": 2}]),
    );
    for (table, count, group) in [("MasterLiveEventReward", 3, 37), ("MasterChallengeLiveEventReward", 4, 41)] {
        replace_table(
            &mut s,
            table,
            Value::Array(
                (0..=7)
                    .map(|rank| {
                        json!({
                            "_id": rank + 3, "_group": 1, "_eventGroup": group, "_scoreRank": rank,
                            "_resourceType": 11, "_resourceId": 9, "_resourceCount": count, "_probability": 10000
                        })
                    })
                    .collect(),
            ),
        );
    }

    // Notice charts are intentionally listed in UNSORTED order (`SCORE_B` before `SCORE_A`) AND `SCORE_B` omits `asset`
    // to verify overlay chart hydration compatibility!
    // Notes include boundary notes right outside skill event [250..600] (e.g. 220 and 630) for timing tests!
    let note_times = vec![100, 170, 220, 260, 310, 380, 480, 560, 630, 720, 820, 920, 1020, 1120];
    let doc = json!({
        "format": "nnnotes.deck-data/1",
        "provenance": {"synthetic": true, "region": "jp"},
        "master": columns_and_rows(&s),
        "charts": [
            {
                "scoreId": SCORE_B,
                "notes": {"id": (1..=14).collect::<Vec<_>>(), "op": vec![1; 14], "judgementType": vec![1; 14], "timeMs": note_times},
                "skillEvents": {"timeMs": [50, 250, 500, 750, 1000]},
                "fevers": {"startMs": [150, 450, 850], "endMs": [400, 800, 1150]}
            },
            {
                "scoreId": SCORE_A,
                "asset": {"key": "SYNTHETIC-A", "sha256": "0000000000000000000000000000000000000000000000000000000000000000"},
                "notes": {"id": (1..=14).collect::<Vec<_>>(), "op": vec![1; 14], "judgementType": vec![1; 14], "timeMs": [100, 170, 220, 260, 310, 380, 480, 560, 630, 720, 820, 920, 1020, 1120]},
                "skillEvents": {"timeMs": [50, 250, 500, 750, 1000]},
                "fevers": {"startMs": [150, 450, 850], "endMs": [400, 800, 1150]}
            }
        ]
    });
    let data = DeckData::from_json(&doc.to_string()).expect("valid deck data");
    let account = json!({
        "format": "ournotes.account/1",
        "datasetId": data.sha256,
        "server": "jp",
        "revision": "frontend-test",
        "coverage": {
            "_player._memberCards": "complete", "_player._supportCards": "complete",
            "_player._characters": "complete", "_player._bandItems": "complete",
            "_player._memory._musicGroups": "complete", "_player._memory._members": "complete",
            "_player._memory._supports": "complete"
        },
        "assumptions": [],
        "declared": {"_vip": {"_rank": 1}},
        "account": {"_player": {
            "_memberCards": (1..=members).map(|id| json!({
                "_masterId": id, "_exp": 900, "_awakeCount": 1, "_rank": 1,
                "_liveSkillLevel": 1, "_performanceSkillLevel": 1
            })).collect::<Vec<_>>(),
            "_supportCards": (1..=snaps).map(|id| json!({
                "_masterId": id, "_exp": 900, "_rank": 1
            })).collect::<Vec<_>>(),
            "_characters": [],
            "_bandItems": [],
            "_memory": {"_musicGroups": [], "_members": [], "_supports": []}
        }}
    });
    let roster = Roster {
        player: ournotes_sim::cards::Player {
            character_ranks: (1..=characters).map(|c| (c, 1)).collect(),
            vip_rank: 1,
            events: vec![EVENT_ID],
            ..Default::default()
        },
        members: (1..=members)
            .map(|id| ournotes_sim::cards::OwnedMember {
                id,
                level: Some(10),
                exp: None,
                awake: 1,
                rank: 1,
                live_skill_level: 1,
                gekisou_skill_level: 1,
            })
            .collect(),
        snaps: (1..=snaps)
            .map(|id| ournotes_sim::cards::OwnedSnap { id, level: Some(10), exp: None, rank: 1 })
            .collect(),
    };
    (data, account, roster)
}

#[test]
fn constraints_exhaustive_matches_branch_and_bound() {
    let (data, _account, roster) = rich_fixture();
    // Compare completed Top-K results: the default deadline can leave different partial frontiers.
    let limits = Limits { time_limit_ms: None, ..Default::default() };

    // Test 1: includeSnaps + bindings (paired & explicit unbound) + band_id on Power & FreeLive.
    for (exec, scene) in [
        (Execution::Power { music_id: Some(10), event_parameter: false }, None),
        (
            Execution::Live {
                score_id: SCORE_A,
                gekisou: false,
                play: ournotes_search::types::PlayPolicy::TheoreticalBest,
            },
            Some(Scene::Free { music_id: 10 }),
        ),
        (
            Execution::Live {
                score_id: SCORE_A,
                gekisou: true,
                play: ournotes_search::types::PlayPolicy::TheoreticalBest,
            },
            Some(Scene::Mission { music_id: 10 }),
        ),
    ] {
        let metric = if matches!(exec, Execution::Power { .. }) { Metric::Power } else { Metric::Score };
        let mut base = RecommendationRequest {
            format: ournotes_search::types::REQUEST_FORMAT.into(),
            execution: exec,
            scenario: scene,
            context: None,
            metric,
            aggregation: ournotes_search::types::Aggregation::Expected,
            goal: None,
            constraints: ournotes_search::search::Constraints {
                leader: Some(1),
                include_members: vec![2],
                include_snaps: vec![5],
                bindings: vec![(1, Some(3)), (2, None)],
                band_id: Some(1),
                min_mission_members: [0, 0, 0],
                min_combo_bonus: None,
                ..Default::default()
            },
            k: 3,
            strategy: Strategy::Exhaustive,
            limits: limits.clone(),
            network_confirmations: None,
            simulation: Default::default(),
            initial_decks: Vec::new(),
            song_rules: None,
        };
        let exh = engine::recommend(&data, &roster, &base).unwrap();
        base.strategy = Strategy::BranchAndBound;
        let bnb = engine::recommend(&data, &roster, &base).unwrap();
        assert_eq!(
            (exh.completion, bnb.completion),
            (Completion::Complete, Completion::Complete),
            "{:?}: exhaustive {:?} ({:.0}ms), branch-and-bound {:?} ({:.0}ms)",
            base.execution,
            exh.exit_reason,
            exh.elapsed_ms,
            bnb.exit_reason,
            bnb.elapsed_ms,
        );
        assert_eq!(exh.results.len(), bnb.results.len());
        assert!(!exh.results.is_empty());
        for (a, b) in exh.results.iter().zip(bnb.results.iter()) {
            assert_eq!(a.power, b.power);
            assert_eq!(a.expected_score, b.expected_score);
            // Verify constraints hold on every returned team!
            assert_eq!(b.members[2], 1, "leader fixed to 1");
            assert_eq!(b.snaps[2], Some(3), "binding (1, Some(3))");
            let pos2 = b.members.iter().position(|&m| m == 2).expect("member 2 included");
            assert_eq!(b.snaps[pos2], None, "binding (2, None)");
            assert!(b.snaps.contains(&Some(5)), "snap 5 included");
            assert!(!b.members.contains(&7), "band 2 member 7 excluded by band_id=1");
        }
        assert_eq!(exh.results, bnb.results, "{:?}", base.execution);
    }

    // Test 2: minMissionMembers (including ALL=4 counting for COMBO, LUCK, AND JUST) + minComboBonus.
    let mut gek_req = RecommendationRequest {
        format: ournotes_search::types::REQUEST_FORMAT.into(),
        execution: Execution::Live {
            score_id: SCORE_A,
            gekisou: true,
            play: ournotes_search::types::PlayPolicy::TheoreticalBest,
        },
        scenario: Some(Scene::Mission { music_id: 10 }),
        context: None,
        metric: Metric::Score,
        aggregation: ournotes_search::types::Aggregation::Expected,
        goal: None,
        constraints: ournotes_search::search::Constraints {
            leader: None,
            min_mission_members: [2, 1, 2], // Needs 2 JUST -> member 3 (JUST) + member 4 (ALL)!
            min_combo_bonus: Some(5),       // Base 1 + member 1 (+2) + member 6 (+2) = 5!
            band_id: Some(1),
            ..Default::default()
        },
        k: 3,
        strategy: Strategy::Exhaustive,
        limits,
        network_confirmations: None,
        simulation: Default::default(),
        initial_decks: Vec::new(),
        song_rules: None,
    };
    let exh = engine::recommend(&data, &roster, &gek_req).unwrap();
    gek_req.strategy = Strategy::BranchAndBound;
    let bnb = engine::recommend(&data, &roster, &gek_req).unwrap();
    assert_eq!(
        (exh.completion, bnb.completion),
        (Completion::Complete, Completion::Complete),
        "mission constraints: exhaustive {:?} ({:.0}ms), branch-and-bound {:?} ({:.0}ms)",
        exh.exit_reason,
        exh.elapsed_ms,
        bnb.exit_reason,
        bnb.elapsed_ms,
    );
    assert!(!exh.results.is_empty());
    assert_eq!(exh.results.len(), bnb.results.len());
    for (a, b) in exh.results.iter().zip(bnb.results.iter()) {
        assert_eq!(a.expected_score, b.expected_score);
        assert!(b.members.contains(&1) && b.members.contains(&6), "minComboBonus=5 requires members 1 and 6");
        assert!(b.members.contains(&3) && b.members.contains(&4), "min JUST=2 requires member 3 (JUST) and 4 (ALL)");
    }
    assert_eq!(exh.results, bnb.results, "mission constraints");
}

#[test]
fn gekisou_ranks_and_range_ranks() {
    let (data, account, _) = rich_fixture();
    let score_for = |goal: Value| {
        let req = json!({
            "format": "ournotes-deck.recommendation-request/2",
            "goal": goal,
            "k": 1,
            "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
            "limits": {"timeLimitMs": null}
        });
        let ans = recommend_account(&data, &account.to_string(), &req.to_string(), None);
        assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
        ans.result.unwrap().teams[0].value.as_ref().unwrap().score
    };
    let s1 = score_for(json!({"kind": "battleLive", "musicId": 10, "difficulty": "expert", "rank": 1}));
    let s3 = score_for(json!({"kind": "battleLive", "musicId": 10, "difficulty": "expert", "rank": 3}));
    let s5 = score_for(json!({"kind": "battleLive", "musicId": 10, "difficulty": "expert", "rank": 5}));
    let s_mix = score_for(json!({"kind": "battleLive", "musicId": 10, "difficulty": "expert", "ranks": [1, 3, 5]}));
    assert!(s1 > s3 && s3 > s5, "expected rank1 ({s1}) > rank3 ({s3}) > rank5 ({s5})");
    assert!(s1 > s_mix && s_mix > s5, "expected mixed ranks [1,3,5] ({s_mix}) strictly between rank1 and rank5");
}

#[test]
fn room_modes_manual_event_effects_and_parking() {
    let (data, account, _) = rich_fixture();
    // 1) Custom manualEvent + eventEffects giving +100% (10000) to every member -> +500% team bonus!
    let req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "freeLive", "musicId": 10, "difficulty": "expert"},
        "metric": {"kind": "eventPoints", "eventId": EVENT_ID, "consumption": 1},
        "eventContext": {"rewardProjection": true, "resultClock": {"kind": "played", "liveStartJstTicks": null, "serverNowJstTicks": 1000}},
        "room": {"mode": "battle", "players": 5, "othersAverageScore": 250000},
        "manualEvent": true,
        "eventEffects": [{
            "resourceType": 2, "characterId": 0, "bandId": 0, "cardType": 0, "tagId": 0,
            "memberCardId": 0, "supportCardId": 0, "bonusType": 0,
            "perRank": [10000, 10000, 10000, 10000, 10000]
        }],
        "k": 1,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans = recommend_account(&data, &account.to_string(), &req.to_string(), None);
    assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
    let team = &ans.result.as_ref().unwrap().teams[0];
    assert_eq!(team.bonus_percent, Some(500.0), "5 members * +100% custom bonus");
    let parking = team.parking.as_ref().expect("parking computed on eventPoints goal");
    assert!(!parking.plays.is_empty());
    assert!(parking.all_boost_plays.as_ref().is_some_and(|v| v.len() >= parking.plays.len()));

    // 2) room.mode = "solo" on battleLive succeeds cleanly.
    let solo_battle = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "battleLive", "musicId": 10, "difficulty": "expert", "rank": 1},
        "metric": {"kind": "eventPoints", "eventId": EVENT_ID, "consumption": 1},
        "eventContext": {"rewardProjection": true, "resultClock": {"kind": "played", "liveStartJstTicks": null, "serverNowJstTicks": 1000}},
        "room": {"mode": "solo", "players": 5, "othersAverageScore": null},
        "manualEvent": true,
        "k": 1,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans2 = recommend_account(&data, &account.to_string(), &solo_battle.to_string(), None);
    assert_eq!(ans2.status, Status::Ok, "{:?}", ans2.errors);
}

#[test]
fn song_rules_arena_custom_and_cross_song_resume() {
    let (data, account, _) = rich_fixture();
    // 1) songRules override on freeLive.
    let sr_req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "freeLive", "musicId": 10, "difficulty": "expert", "songRules": {"musicType": 99, "missions": [0, 0, 0]}},
        "k": 1,
        "constraints": {"leader": 1, "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let sr_ans = recommend_account(&data, &account.to_string(), &sr_req.to_string(), None);
    assert_eq!(sr_ans.status, Status::Ok, "{:?}", sr_ans.errors);

    // 2) Cross-song individual search (`musicIds: [10, 11]`) + continuation resume (`seedJson`).
    let cross_req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "freeLive", "musicIds": [10, 11], "difficulty": "expert"},
        "k": 3,
        "constraints": {"leader": 1, "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let cross_ans = recommend_account(&data, &account.to_string(), &cross_req.to_string(), None);
    assert_eq!(cross_ans.status, Status::Ok, "{:?}", cross_ans.errors);
    let res = cross_ans.result.as_ref().unwrap();
    let cov = res.coverage.expect("coverage present on cross-song");
    assert_eq!(cov.total, 2);
    assert_eq!(cov.covered, 2);
    assert_eq!(cov.proven, 2);
    assert!(res.optimality.proven);
    assert!(res.teams.iter().all(|t| t.song.is_some()));
    let seed_json = serde_json::to_string(&cross_ans).unwrap();
    let resumed =
        recommend_account_with_seed(&data, &account.to_string(), &cross_req.to_string(), None, Some(&seed_json));
    assert_eq!(resumed.status, Status::Ok);
    assert_eq!(
        resumed.result.as_ref().unwrap().teams[0].value.as_ref().unwrap().score,
        res.teams[0].value.as_ref().unwrap().score
    );

    // 3) Arena custom rule with bandId=1 rejects band-2 member 7.
    let arena_req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "arenaLive",
            "arena": {"bandId": 1, "musicType": 99, "missions": [1, 3, 1], "mode": "shared"},
            "songs": [{"musicId": 10, "difficulty": "expert"}, {"musicId": 11, "difficulty": "expert"}]
        },
        "k": 2,
        "constraints": {"leader": 1, "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let arena_ans = recommend_account(&data, &account.to_string(), &arena_req.to_string(), None);
    assert_eq!(arena_ans.status, Status::Ok, "{:?}", arena_ans.errors);
    let arena_res = arena_ans.result.as_ref().unwrap();
    assert!(arena_res.optimality.proven, "small shared domain proves optimality");
    let top = &arena_res.teams[0];
    assert!(!top.layout.members.contains(&7), "band 2 member 7 excluded in band 1 arena");
    let agg = top.aggregate.as_ref().expect("shared arena produces TeamAggregate");
    assert_eq!(agg.kind, "mean");
    assert_eq!(agg.songs.len(), 2);
    let expected_mean = (agg.songs[0].mean + agg.songs[1].mean) / 2.0;
    assert_eq!(top.value.as_ref().unwrap().score, expected_mean.floor() as i64);
}

#[test]
fn team_growth_evaluation_reports_valid_gains() {
    let (data, account, _) = rich_fixture();
    let req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "freeLive", "musicId": 10, "difficulty": "expert"},
        "k": 1,
        "limits": {"timeLimitMs": null}
    });
    // team.members[0] = 1 is leader!
    let team = json!({
        "members": [1, 2, 3, 4, 5],
        "snaps": [1, 2, 3, 4, 5],
        "song": {"musicId": 10, "difficulty": "expert"}
    });
    let raw = evaluate_growth(&data, &account.to_string(), &req.to_string(), &team.to_string());
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(report["format"], "moenotes.deck-growth/1");
    assert_eq!(report["status"], "ok", "{raw}");
    assert_eq!(report["metricKind"], "score");
    assert!(report["baseline"]["power"].as_i64().unwrap() > 0);
    let scenarios = report["scenarios"].as_array().unwrap();
    assert!(!scenarios.is_empty());
    // Must include full upgrade scenarios with strictly positive primary & power gain!
    assert!(scenarios.iter().any(|s| s["action"] == "full" && s["primaryGain"].as_f64().unwrap() > 0.0));
    assert!(scenarios.iter().any(|s| s["kind"] == "member" && s["action"] == "level"));
    assert!(scenarios.iter().any(|s| s["kind"] == "snap" && s["action"] == "rank"));
    assert_eq!(report["cards"].as_array().unwrap().len(), 10);
}

#[test]
fn gekisou_just_window_and_coverage_filtering() {
    let (data, account, _) = rich_fixture();
    // Base JUST window is 2ms; Snap 6 has real 1.3.1 Gekisou support skill 4004 (+200% = +4ms -> 6ms for 2.0s).
    let req_6ms = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "battleLive",
            "musicId": 10,
            "difficulty": "expert",
            "minJustWindowMs": 6
        },
        "k": 2,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "excludeSnaps": [1, 2]},
        "limits": {"timeLimitMs": null}
    });
    let ans = recommend_account(&data, &account.to_string(), &req_6ms.to_string(), None);
    assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
    let res = ans.result.as_ref().unwrap();
    assert!(!res.teams.is_empty(), "snap 6 widens JUST to 6ms >= 6ms");
    for t in &res.teams {
        assert!(t.layout.snaps.contains(&Some(6)), "only teams equipping snap 6 satisfy >= 6ms");
        let jw = t.just_window.as_ref().expect("justWindow attached");
        assert!(jw.meets_target);
        assert!(jw.before_ms >= 6 && jw.after_ms >= 6, "got {jw:?}");
        let cov = jw.coverage.as_ref().expect("coverage attached on JUST range");
        assert_eq!(cov.ranges.len(), 1);
        assert!(cov.ranges[0].minimum_coverage >= 1.0 - 1e-9);
    }

    // Partial coverage policy (`justWindow`) also passes with snap 6!
    let req_partial = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "battleLive",
            "musicId": 10,
            "difficulty": "expert",
            "justWindow": {"minimumMs": 6, "minCoverage": 0.5, "minDurationMs": 100, "minContinuousMs": 100}
        },
        "k": 1,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "excludeSnaps": [1, 2]},
        "limits": {"timeLimitMs": null}
    });
    let ans_partial = recommend_account(&data, &account.to_string(), &req_partial.to_string(), None);
    assert_eq!(ans_partial.status, Status::Ok, "{:?}", ans_partial.errors);
    assert!(!ans_partial.result.as_ref().unwrap().teams.is_empty());

    // Infeasible 50ms threshold -> empty proven result.
    let req_50ms = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "battleLive", "musicId": 10, "difficulty": "expert", "minJustWindowMs": 50},
        "k": 1,
        "constraints": {"leader": 1, "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans_inf = recommend_account(&data, &account.to_string(), &req_50ms.to_string(), None);
    assert_eq!(ans_inf.status, Status::Ok);
    assert!(ans_inf.result.as_ref().unwrap().teams.is_empty());
    assert!(ans_inf.result.as_ref().unwrap().optimality.proven);
}

#[test]
fn arena_just_window_filters_before_ranking_and_on_resume() {
    let (data, mut account, _) = rich_fixture();
    let snaps = &mut account["account"]["_player"]["_supportCards"];
    snaps[4]["_rank"] = json!(5);
    snaps[4]["_exp"] = json!(6900);
    snaps[5]["_exp"] = json!(0);
    let account = account.to_string();
    for (mode, objective, count) in [
        ("shared", "score", 1),
        ("shared", "score", 2),
        ("shared", "sections", 1),
        ("shared", "sections", 2),
        ("individual", "sections", 1),
    ] {
        let songs: Vec<_> =
            [10, 11].into_iter().take(count).map(|id| json!({"musicId": id, "difficulty": "expert"})).collect();
        let mut req = json!({
            "format": "ournotes-deck.recommendation-request/2",
            "goal": {
                "kind": "arenaLive",
                "arena": {
                    "bandId": 1, "musicType": 99, "missions": [1, 3, 1],
                    "mode": mode, "objective": objective, "maxBaseLoss": 0
                },
                "songs": songs,
                "minJustWindowMs": 2
            },
            "k": 1,
            "constraints": {
                "leader": 1, "includeMembers": [1, 2, 3, 4, 5],
                "bindings": [[1, 1], [2, 2], [3, 3], [4, 4]]
            },
            "limits": {"timeLimitMs": null}
        });
        let base = recommend_account(&data, &account, &req.to_string(), None);
        assert_eq!(base.status, Status::Ok, "{req}: {:?}", base.errors);
        let best = &base.result.as_ref().unwrap().teams[0];
        assert!(best.layout.snaps.contains(&Some(5)), "{req}: {:?}", best.layout);
        let seed = serde_json::to_string(&base).unwrap();
        req["goal"]["minJustWindowMs"] = json!(6);
        let valid = recommend_account_with_seed(&data, &account, &req.to_string(), None, Some(&seed));
        assert_eq!(valid.status, Status::Ok, "{req}: {:?}", valid.errors);
        let result = valid.result.unwrap();
        assert_eq!(result.teams.len(), 1, "{req}");
        let team = &result.teams[0];
        assert!(team.layout.snaps.contains(&Some(6)), "{req}: {:?}", team.layout);
        assert!(team.just_window.as_ref().unwrap().meets_target);
        if mode == "shared" {
            let coverage = result.coverage.unwrap();
            assert_eq!((coverage.covered, coverage.total), (count, count));
            assert_eq!(team.aggregate.as_ref().unwrap().songs.len(), count);
        }
        if objective == "sections" {
            assert!(team.section_performance.is_some());
        } else {
            assert!(team.value.as_ref().unwrap().score < best.value.as_ref().unwrap().score);
        }
        req["goal"]["minJustWindowMs"] = json!(7);
        let impossible = recommend_account_with_seed(&data, &account, &req.to_string(), None, Some(&seed));
        assert_eq!(impossible.status, Status::Ok, "{req}: {:?}", impossible.errors);
        assert!(impossible.result.unwrap().teams.is_empty(), "{req}");
        assert!(impossible.continuation.is_none());
        req["goal"].as_object_mut().unwrap().remove("minJustWindowMs");
        req["goal"]["justWindow"] = json!({"minimumMs": 6, "minCoverage": 0.5});
        let partial = recommend_account(&data, &account, &req.to_string(), None);
        assert_eq!(partial.status, Status::Ok, "{req}: {:?}", partial.errors);
        let partial = partial.result.unwrap();
        assert_eq!(partial.teams.len(), 1, "{req}");
        assert!(partial.teams[0].layout.snaps.contains(&Some(6)), "{req}");
    }
}

#[test]
fn arena_shared_just_duration_must_hold_for_each_song() {
    let (data, account, _) = rich_fixture();
    let account = account.to_string();
    for objective in ["score", "sections"] {
        for (ids, eligible) in [(vec![10], true), (vec![11], false), (vec![10, 11], false), (vec![11, 10], false)] {
            let songs: Vec<_> = ids.iter().map(|id| json!({"musicId":id,"difficulty":"expert"})).collect();
            let req = json!({
                "format": "ournotes-deck.recommendation-request/2",
                "goal": {
                    "kind": "arenaLive",
                    "arena": {"bandId":1,"musicType":99,"missions":[1,0,0],"mode":"shared","objective":objective},
                    "songs": songs,
                    "justWindow": {"minimumMs":6,"minDurationMs":320}
                },
                "k": 1,
                "constraints": {"leader":1,"includeMembers":[1,2,3,4,5],"bindings":[[1,1],[2,2],[3,3],[4,4],[5,6]]},
                "limits": {"timeLimitMs":null}
            });
            let answer = recommend_account(&data, &account, &req.to_string(), None);
            assert_eq!(answer.status, Status::Ok, "{req}: {:?}", answer.errors);
            let result = answer.result.unwrap();
            assert!(result.optimality.proven, "{req}");
            assert_eq!(result.teams.len(), usize::from(eligible), "{req}");
        }
    }
}

#[test]
fn luck_sampling_and_luck_great_conversions() {
    let (data, account, _) = rich_fixture();
    // Song 11 has mission 1 = LUCK (2).
    // 1) Explicit luckSamples = 4.
    let req_sampled = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {"kind": "battleLive", "musicId": 11, "difficulty": "expert", "luckSamples": 4},
        "k": 2,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans = recommend_account(&data, &account.to_string(), &req_sampled.to_string(), None);
    assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
    let res = ans.result.as_ref().unwrap();
    assert_eq!(res.exit_reason, Some("sampled"));
    let rs = res.reward_sampling.as_ref().expect("rewardSampling populated");
    assert_eq!(rs.kind, "fixedRoots");
    assert_eq!(rs.root_seeds, vec![0, 1, 2, 3]);
    assert!(!res.optimality.proven);
    assert_eq!(res.teams[0].rank_certified, Some(false));

    // 2) Automatic luckGreatConversions fallback (greatFraction=0.25 + member 5 has 12006 Great->Perfect conversion!).
    let req_conv = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "battleLive",
            "musicId": 11,
            "difficulty": "expert",
            "accuracy": {"greatFraction": 0.25, "justFraction": 1.0}
        },
        "k": 1,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans_conv = recommend_account(&data, &account.to_string(), &req_conv.to_string(), None);
    assert_eq!(ans_conv.status, Status::Ok, "luckGreatConversions must succeed via sampling: {:?}", ans_conv.errors);
    assert_eq!(ans_conv.result.as_ref().unwrap().exit_reason, Some("sampled"));
}

#[test]
fn arena_sections_priority_search() {
    let (data, account, _) = rich_fixture();
    let req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "arenaLive",
            "arena": {
                "bandId": 1,
                "musicType": 1,
                "missions": [1, 3, 1],
                "mode": "individual",
                "objective": "sections",
                "maxBaseLoss": 0.15
            },
            "musicId": 10,
            "difficulty": "expert"
        },
        "k": 2,
        "constraints": {"leader": 1, "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans = recommend_account(&data, &account.to_string(), &req.to_string(), None);
    assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
    let res = ans.result.as_ref().unwrap();
    assert!(!res.teams.is_empty());
    let sp = res.teams[0].section_performance.as_ref().expect("sectionPerformance attached");
    assert!(sp.versus);
    assert!((sp.max_base_loss - 0.15).abs() < 1e-9);
    assert!(sp.base_mean + 1e-6 >= sp.reference_base_mean * (1.0 - sp.max_base_loss));
    assert!(sp.ranges.iter().all(|&p| (0.0..=1.0).contains(&p)));
    assert!(sp.all_win.is_some());
    assert!(sp.metrics.is_some());
    assert!(sp.baseline_metrics.is_some());

    // Base score excludes the rank bonus: compare with the same team's rank-1 and rank-5 expected scores.
    let layout = res.teams[0].layout.clone();
    let mut score_req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "arenaLive",
            "arena": {
                "bandId": 1,
                "musicType": 1,
                "missions": [1, 3, 1],
                "mode": "individual",
                "objective": "score"
            },
            "musicId": 10,
            "difficulty": "expert",
            "rank": 1
        },
        "k": 1,
        "constraints": {
            "leader": layout.members[2],
            "includeMembers": layout.members.iter().copied().filter(|&m| m != layout.members[2]).collect::<Vec<_>>(),
            "noSnaps": true
        },
        "limits": {"timeLimitMs": null}
    });
    let expected_score = |req: &Value| -> f64 {
        let ans = recommend_account(&data, &account.to_string(), &req.to_string(), None);
        assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
        let value = ans.result.as_ref().unwrap().teams[0].value.as_ref().unwrap();
        let fraction = value.exact.as_ref().expect("exact expected score");
        fraction.numerator.parse::<f64>().unwrap() / fraction.denominator.parse::<f64>().unwrap()
    };
    let rank1 = expected_score(&score_req);
    score_req["goal"]["rank"] = json!(5);
    let rank5 = expected_score(&score_req);
    // Fixture percentages are 25/20/15/10/5 for ranks 1..5: base = rank5 - (rank1 - rank5) / 4.
    let expected_base = rank5 - (rank1 - rank5) / 4.0;
    assert!(
        (sp.base_mean - expected_base).abs() < 10.0,
        "base_mean {} should exclude the rank bonus (expected {expected_base})",
        sp.base_mean
    );
    assert!((sp.total_mean - (sp.base_mean + sp.bonus_mean)).abs() < 1e-6);

    // Declared placements do not describe the section objective: they are normalized away.
    let mut placed = req.clone();
    placed["goal"]["rank"] = json!(4);
    placed["goal"]["ranks"] = json!([4, 2, 1]);
    let placed_ans = recommend_account(&data, &account.to_string(), &placed.to_string(), None);
    assert_eq!(placed_ans.status, Status::Ok, "{:?}", placed_ans.errors);
    let placed_res = placed_ans.result.as_ref().unwrap();
    assert_eq!(placed_res.goal["rank"], json!(1));
    assert!(placed_res.goal.get("ranks").is_none());
    assert_eq!(serde_json::to_value(&placed_res.teams).unwrap(), serde_json::to_value(&res.teams).unwrap());

    // Ignored placements are not validated either: out-of-range declared ranks still normalize to 1.
    let mut out_of_range = req.clone();
    out_of_range["goal"]["rank"] = json!(9);
    out_of_range["goal"]["ranks"] = json!([9, 0, 6]);
    let out_of_range_ans = recommend_account(&data, &account.to_string(), &out_of_range.to_string(), None);
    assert_eq!(out_of_range_ans.status, Status::Ok, "{:?}", out_of_range_ans.errors);
    assert_eq!(out_of_range_ans.result.as_ref().unwrap().goal["rank"], json!(1));

    // Progress reports are whole partial answers and carry the section breakdown.
    let mut reports = Vec::new();
    let mut collect = |answer: &engine::Answer| reports.push(serde_json::to_value(answer).unwrap());
    let progressed = engine::recommend_account(
        &data,
        &account.to_string(),
        &req.to_string(),
        Some(engine::AnswerProgress { interval: std::time::Duration::ZERO, report: &mut collect }),
    );
    assert!(!reports.is_empty());
    let mut section_reports = 0;
    for report in &reports {
        assert_eq!(report["format"], "ournotes-deck.account-recommendation/1");
        assert_eq!(report["datasetId"], json!(data.sha256));
        assert_eq!(report["final"], false);
        assert_eq!(report["result"]["optimality"]["proven"], false);
        if report["result"]["teams"]
            .as_array()
            .and_then(|teams| teams.first())
            .and_then(|team| team.get("sectionPerformance"))
            .is_some_and(Value::is_object)
        {
            section_reports += 1;
        }
    }
    assert!(section_reports > 0);
    assert_eq!(
        serde_json::to_value(&progressed.result.as_ref().unwrap().teams).unwrap(),
        serde_json::to_value(&res.teams).unwrap()
    );
}

#[test]
fn arena_sections_shared_reports_progress() {
    let (data, account, _) = rich_fixture();
    let req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "arenaLive",
            "arena": {
                "bandId": 1,
                "musicType": 99,
                "missions": [1, 3, 1],
                "mode": "shared",
                "objective": "sections",
                "maxBaseLoss": 0.15
            },
            "songs": [
                {"musicId": 10, "difficulty": "expert"},
                {"musicId": 11, "difficulty": "expert"}
            ]
        },
        "k": 2,
        "constraints": {"leader": 1, "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let mut reports = Vec::new();
    let mut collect = |answer: &engine::Answer| reports.push(serde_json::to_value(answer).unwrap());
    let ans = engine::recommend_account(
        &data,
        &account.to_string(),
        &req.to_string(),
        Some(engine::AnswerProgress { interval: std::time::Duration::ZERO, report: &mut collect }),
    );
    assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
    assert!(!reports.is_empty());
    let mut section_reports = 0;
    for report in &reports {
        assert_eq!(report["format"], "ournotes-deck.account-recommendation/1");
        assert_eq!(report["final"], false);
        if report["result"]["teams"]
            .as_array()
            .and_then(|teams| teams.first())
            .and_then(|team| team.get("sectionPerformance"))
            .is_some_and(Value::is_object)
        {
            section_reports += 1;
        }
    }
    assert!(section_reports > 0);
    let res = ans.result.as_ref().unwrap();
    assert!(!res.teams.is_empty());
    assert!(res.teams[0].section_performance.is_some());
}

#[test]
fn arena_sections_respects_time_limit() {
    let (data, account, _) = rich_fixture();
    let req = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "arenaLive",
            "arena": {
                "bandId": 1,
                "musicType": 1,
                "missions": [1, 3, 1],
                "mode": "individual",
                "objective": "sections",
                "maxBaseLoss": 0.15
            },
            "musicId": 10,
            "difficulty": "expert"
        },
        "k": 2,
        "constraints": {"leader": 1, "noSnaps": true},
        "limits": {"timeLimitMs": 1}
    });
    let started = std::time::Instant::now();
    let ans = recommend_account(&data, &account.to_string(), &req.to_string(), None);
    assert_eq!(ans.status, Status::Ok, "{:?}", ans.errors);
    let res = ans.result.as_ref().unwrap();
    assert_eq!(res.exit_reason, Some("timeLimit"));
    assert!(res.teams.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn extended_accuracy_frame_rates_and_timing_guides() {
    let (data, account, _) = rich_fixture();
    // 1) Good/Bad/Miss fractions + 120 FPS + cumulativeTiming="best" on Maximum FreeLive.
    let req_best = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "aggregation": "maximum",
        "goal": {
            "kind": "freeLive",
            "musicId": 10,
            "difficulty": "expert",
            "play": {
                "greatFraction": 0.0,
                "goodFraction": 0.0,
                "badFraction": 0.0,
                "missFraction": 0.0,
                "frameRate": 120,
                "cumulativeTiming": "best"
            }
        },
        "k": 2,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans_best = recommend_account(&data, &account.to_string(), &req_best.to_string(), None);
    assert_eq!(ans_best.status, Status::Ok, "{:?}", ans_best.errors);
    let team_best = &ans_best.result.as_ref().unwrap().teams[0];
    let timing = team_best.timing.as_ref().expect("OrderTiming attached on normal live");
    assert!(timing.best >= timing.score);
    assert!(timing.worst.unwrap() <= timing.score);
    assert_eq!(team_best.value.as_ref().unwrap().score, timing.best);

    // 2) Lower judgements (good/bad/miss) accepted on freeLive.
    let req_lower = json!({
        "format": "ournotes-deck.recommendation-request/2",
        "goal": {
            "kind": "freeLive",
            "musicId": 10,
            "difficulty": "expert",
            "accuracy": {"greatFraction": 0.1, "goodFraction": 0.1, "badFraction": 0.05, "missFraction": 0.05, "justFraction": 0.0}
        },
        "k": 1,
        "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
        "limits": {"timeLimitMs": null}
    });
    let ans_lower = recommend_account(&data, &account.to_string(), &req_lower.to_string(), None);
    assert_eq!(ans_lower.status, Status::Ok, "{:?}", ans_lower.errors);
    assert!(
        ans_lower.result.as_ref().unwrap().teams[0].value.as_ref().unwrap().score < timing.score,
        "lower judgements must produce strictly lower score than All Perfect"
    );

    // 3) Frame rates 30 and 90 accepted.
    for fps in [30, 90] {
        let req_fps = json!({
            "format": "ournotes-deck.recommendation-request/2",
            "goal": {"kind": "battleLive", "musicId": 10, "difficulty": "expert", "play": {"frameRate": fps}},
            "k": 1,
            "constraints": {"leader": 1, "includeMembers": [1, 2, 3, 4, 5], "noSnaps": true},
            "limits": {"timeLimitMs": null}
        });
        let ans_fps = recommend_account(&data, &account.to_string(), &req_fps.to_string(), None);
        assert_eq!(ans_fps.status, Status::Ok, "fps {fps}: {:?}", ans_fps.errors);
    }
}
