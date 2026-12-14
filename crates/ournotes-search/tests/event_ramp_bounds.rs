#![cfg(feature = "search-diagnostics")]

//! Ordinary event-bound cumulative score ramps against the diagnostic exact simulator.
#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::{Rng, Synth, extend_table, replace_table, set_column};
use ournotes_search::{
    handler,
    search::diagnostics,
    types::{Execution, PlayPolicy, RecommendationRequest},
};
use ournotes_sim::{cards::Roster, data::DeckData};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MEMBERS: i64 = 5;
const SNAP: i64 = 1;
const NOTE_TIMES: [i32; 12] = [20, 40, 40, 60, 80, 100, 120, 140, 160, 180, 220, 260];
const JUDGEMENTS: [i32; 12] = [5, 4, 4, 5, 4, 5, 5, 4, 5, 4, 5, 5];

fn columns_and_rows(synth: &Synth) -> Value {
    let mut master: serde_json::Map<_, _> = synth
        .tables
        .iter()
        .map(|(name, rows)| {
            let rows = rows.as_array().expect("synthetic table rows");
            let columns: Vec<_> = rows
                .iter()
                .flat_map(|row| row.as_object().unwrap().keys().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let values: Vec<Vec<Value>> = rows
                .iter()
                .map(|row| columns.iter().map(|key| row.get(key).cloned().unwrap_or(Value::Null)).collect())
                .collect();
            (name.clone(), json!({"columns":columns,"rows":values}))
        })
        .collect();
    common::every_table(&mut master);
    json!(master)
}

fn stream(step_ms: i32, matching: bool) -> (Vec<i32>, Vec<Value>) {
    let frames: Vec<i32> = (0..=1000).step_by(step_ms as usize).collect();
    let judged = NOTE_TIMES
        .iter()
        .enumerate()
        .map(|(index, &time)| {
            let frame = (time + step_ms - 1) / step_ms;
            json!([frame, index + 1, if matching { JUDGEMENTS[index] } else { 6 }, time])
        })
        .collect();
    (frames, judged)
}

fn fixture(
    effect_type: i64,
    release: i64,
    step_ms: i32,
    act: f64,
    matching: bool,
) -> (DeckData, Roster, RecommendationRequest) {
    let mut synth = common::synth_snaps(&mut Rng::new(91_002), MEMBERS, SNAP, &[3]);
    set_column(&mut synth, "MasterMemberCard", &mut |row| {
        row["_characterID"] = row["_id"].clone();
        row["_cardType"] = json!(1);
        row["_leaderSkillID"] = json!(4);
        row["_liveSkillID"] = json!(0);
        row["_gekisouSkillID"] = json!(0);
    });
    set_column(&mut synth, "MasterSupportCard", &mut |row| {
        row["_characterIDs"] = json!([1]);
        row["_supportSkillId01"] = json!(1);
        row["_supportSkillId02"] = json!(2);
        row["_gekisouSupportSkillId01"] = json!(0);
        row["_gekisouSupportSkillId02"] = json!(0);
    });
    set_column(&mut synth, "MasterSupportCardRank", &mut |row| {
        row["_supportSkill01Level"] = json!(1);
        row["_supportSkill02Level"] = json!(1);
    });
    extend_table(
        &mut synth,
        "MasterSkillTarget",
        vec![
            json!({"_id":9101,"_skillTargetType":4,"_judgement":5}),
            json!({"_id":9102,"_skillTargetType":4,"_judgement":4}),
        ],
    );
    extend_table(
        &mut synth,
        "MasterSkillCondition",
        vec![json!({"_id":9110,"_conditionType":1020,"_conditionValues":[],
            "_isPositive":true,"_conditionTargetIDs":[9101]})],
    );
    extend_table(&mut synth, "MasterSkillConditionSet", vec![json!({"_id":9110,"_group":9110,"_conditionIds":[9110]})]);
    extend_table(&mut synth, "MasterSkillEffectSetting", vec![json!({"_id":9101,"_skillEffectType":2001,"_phase":2})]);
    extend_table(
        &mut synth,
        "MasterSkillCumulativeCondition",
        vec![json!({"_id":9120,"_skillCumulativeConditionType":1000,"_conditionValues":[2],
            "_conditionTargetIDs":[9101,9101,9102],"_maxCumulativeCount":4})],
    );
    let ramp = effect_type == 2001;
    let row_value = if ramp { 10_000 } else { 30_000 };
    replace_table(
        &mut synth,
        "MasterSupportSkillEffect",
        json!([
            {"_id":9130,"_supportSkillID":1,"_level":1,"_skillTriggerType":1,
             "_skillTriggerConditionGroup":53,"_skillConditionGroup":0,"_skillReleaseConditionGroup":release,
             "_skillTargetIDs":[],"_skillEffectType":effect_type,"_activationTimeSecond":act,
             "_effectValue":row_value,"_maxEffectValue":if ramp {30_000} else {0},"_effectLimitCount":0,
             "_skillCumulativeConditionID":if ramp {9120} else {0},"_effectExecuteLimitCount":0,
             "_effectExecuteLimitResetConditionGroup":0},
            {"_id":9131,"_supportSkillID":2,"_level":1,"_skillTriggerType":1,
             "_skillTriggerConditionGroup":53,"_skillConditionGroup":0,"_skillReleaseConditionGroup":0,
             "_skillTargetIDs":[9102],"_skillEffectType":12006,"_activationTimeSecond":0.3,
             "_effectValue":5,"_maxEffectValue":0,"_effectLimitCount":0,"_skillCumulativeConditionID":0,
             "_effectExecuteLimitCount":0,"_effectExecuteLimitResetConditionGroup":0}
        ]),
    );

    let (frames, judged) = stream(step_ms, matching);
    let data = DeckData::from_json(
        &json!({
            "format":"nnnotes.deck-data/1",
            "provenance":{"synthetic":true,"isOCRTruth":false,"source":"event-ramp-bounds test"},
            "master":columns_and_rows(&synth),
            "charts":[{"scoreId":1004,"asset":{"key":"event-ramp-bounds","sha256":"0000000000000000000000000000000000000000000000000000000000000000"},
                "notes":{"id":(1..=NOTE_TIMES.len()).collect::<Vec<_>>(),"op":vec![1;NOTE_TIMES.len()],
                    "judgementType":vec![1;NOTE_TIMES.len()],"timeMs":NOTE_TIMES},
                "skillEvents":{"timeMs":[0,200,400,600,800]},"fevers":{"startMs":[],"endMs":[]}}]
        })
        .to_string(),
    )
    .unwrap();
    let master = synth.master();
    let mut roster = common::roster(&mut Rng::new(91_003), &master);
    roster.snaps[0].rank = 1;
    let request: RecommendationRequest = serde_json::from_value(json!({
        "format":"ournotes-deck.search-request/1",
        "execution":{"kind":"live","scoreId":1004,"gekisou":false,
            "play":{"kind":"stream","stream":{"frames":frames,"judged":judged}}},
        "scenario":{"kind":"free","musicId":10},
        "context":{"powerSnapshot":{"eventIds":[],"capturedJstTicks":0},"resultClock":null,"eventPayoff":null},
        "metric":{"kind":"score"},"k":1,"constraints":{"leader":3},
        "strategy":{"kind":"branchAndBound"},"limits":{"timeLimitMs":null,"maxCandidates":null,"cacheEntries":0}
    }))
    .unwrap();
    (data, roster, request)
}

fn factor_total(row: &Value) -> f64 {
    row["boundTerms"]
        .as_array()
        .expect("diagnostic per-entry bound terms")
        .iter()
        .map(|entry| entry[4].as_f64().unwrap())
        .sum()
}

#[test]
fn off_frame_event_initial_factor_starts_at_processing_frame() {
    let (mut data, roster, mut request) = fixture(2001, 0, 40, 0.18, true);
    data.charts[0].skill_event_ms = vec![20; MEMBERS as usize];
    data.charts[0].notes[0].time_ms = 30;
    if let Execution::Live { play: PlayPolicy::Stream { stream }, .. } = &mut request.execution {
        stream.frames = (0..=1000).step_by(40).collect();
        stream.judged = NOTE_TIMES
            .iter()
            .enumerate()
            .map(|(index, &time)| {
                let time = if index == 0 { 30 } else { time };
                [(time + 39) / 40, index as i32 + 1, JUDGEMENTS[index], time]
            })
            .collect();
    } else {
        panic!("fixture must provide an explicit judgement stream");
    }
    let built = handler::build_card_pool(&data, &roster, &request).unwrap();
    let profile = diagnostics::slack_profile(&built, [1, 2, 3, 4, 5], [Some(1), None, None, None, None]).unwrap();
    assert!(!profile.is_empty());
    for row in profile {
        let actual = row["actualScore"].as_i64().expect("exact simulator score");
        let fine_upper = row["fineUpper"]
            .as_i64()
            .map(i128::from)
            .or_else(|| row["fineUpper"].as_str().and_then(|x| x.parse::<i128>().ok()))
            .expect("fine upper score");
        assert!(fine_upper >= i128::from(actual), "off-frame event underbound: {row}");
        let terms = row["boundTerms"].as_array().expect("diagnostic per-entry terms");
        let factor_at = |time| {
            terms
                .iter()
                .filter(|entry| entry[0].as_f64() == Some(time))
                .map(|entry| entry[4].as_f64().unwrap())
                .fold(0.0, f64::max)
        };
        assert!(factor_at(30.0) < factor_at(40.0), "initial 2001 factor must start at the processing frame: {row}");
    }
    let audit = diagnostics::audit_order_caps(&built, [1, 2, 3, 4, 5], [Some(1), None, None, None, None]).unwrap();
    assert_eq!(audit["orders"], 120);
    assert_eq!(audit["violations"], 0, "{audit}");
}

#[test]
fn event_bound_2001_has_tighter_entry_envelope_than_flat_peak() {
    let (data, roster, request) = fixture(2001, 0, 100, 0.18, true);
    let built = handler::build_card_pool(&data, &roster, &request).unwrap();
    let ramp = diagnostics::slack_profile(&built, [1, 2, 3, 4, 5], [Some(1), None, None, None, None]).unwrap();
    let (flat_data, flat_roster, flat_request) = fixture(2000, 0, 100, 0.18, true);
    let flat_built = handler::build_card_pool(&flat_data, &flat_roster, &flat_request).unwrap();
    let flat = diagnostics::slack_profile(&flat_built, [1, 2, 3, 4, 5], [Some(1), None, None, None, None]).unwrap();
    assert_eq!(ramp.len(), flat.len());
    assert!(!ramp.is_empty(), "diagnostics should include event executions");
    let mut reduced = false;
    for (ramped, peak) in ramp.iter().zip(&flat) {
        let ramp_factor = factor_total(ramped);
        let peak_factor = factor_total(peak);
        assert!(
            ramp_factor <= peak_factor,
            "2001 event ramp must not exceed its flat peak: ramp={ramp_factor} flat={peak_factor} order={}",
            ramped["order"]
        );
        reduced |= ramp_factor < peak_factor;
    }
    assert!(reduced, "at least one sampled order must tighten the event envelope");
}
