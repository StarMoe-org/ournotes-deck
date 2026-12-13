//! Current-catalog ordinary support bounds, compared with complete physical traversal.
#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::{Rng, Synth, extend_table, replace_table, roster, set_column, synth_snaps};
use ournotes_search::search::Completion;
use ournotes_search::{
    engine,
    types::{Optimality, RecommendationRequest, Strategy},
};
use ournotes_sim::{
    cards::Roster,
    data::{DataChart, DeckData},
    live::skip::ChartNote,
};
use serde_json::json;

fn fixture(snaps: i64) -> Synth {
    let mut s = synth_snaps(&mut Rng::new(13172), 5, snaps, &[3]);
    set_column(&mut s, "MasterMemberCard", &mut |r| {
        r["_characterID"] = r["_id"].clone();
        r["_leaderSkillID"] = json!(4);
        r["_liveSkillID"] = json!(1);
    });
    set_column(&mut s, "MasterSupportCard", &mut |r| {
        r["_supportSkillId01"] = r["_id"].clone();
        r["_supportSkillId02"] = json!(0);
    });
    for table in ["MasterLiveSkillEffect", "MasterSupportSkillEffect"] {
        replace_table(&mut s, table, json!([]));
    }
    extend_table(&mut s, "MasterSkillEffectSetting", vec![json!({"_id":2001,"_skillEffectType":2001,"_phase":2})]);
    extend_table(
        &mut s,
        "MasterSkillCondition",
        vec![
            json!({"_id":424,"_conditionType":1020,"_conditionValues":[],"_isPositive":true,"_conditionTargetIDs":[43]}),
            json!({"_id":425,"_conditionType":1020,"_conditionValues":[],"_isPositive":false,"_conditionTargetIDs":[43]}),
            json!({"_id":426,"_conditionType":5022,"_conditionValues":[],"_isPositive":true,"_conditionTargetIDs":[]}),
        ],
    );
    extend_table(
        &mut s,
        "MasterSkillConditionSet",
        vec![
            json!({"_id":424,"_group":424,"_conditionIds":[424]}),
            json!({"_id":425,"_group":425,"_conditionIds":[425]}),
            json!({"_id":426,"_group":426,"_conditionIds":[426]}),
        ],
    );
    extend_table(
        &mut s,
        "MasterSkillCumulativeCondition",
        vec![
            json!({"_id":72,"_skillCumulativeConditionType":1000,"_conditionValues":[4],"_conditionTargetIDs":[12,13],"_maxCumulativeCount":6}),
            json!({"_id":73,"_skillCumulativeConditionType":1000,"_conditionValues":[2],"_conditionTargetIDs":[12,13],"_maxCumulativeCount":12}),
        ],
    );
    s
}

fn support(id: i64, effect: i64, trigger: i64, cumulative: i64, value: i64, cap: i64) -> serde_json::Value {
    json!({"_id":id,"_supportSkillID":id,"_level":1,"_skillTriggerType":1,
        "_skillTriggerConditionGroup":trigger,"_skillConditionGroup":0,"_skillReleaseConditionGroup":0,
        "_skillTargetIDs":[],"_skillEffectType":effect,"_activationTimeSecond":0.35,
        "_effectValue":value,"_maxEffectValue":cap,"_effectLimitCount":0,"_skillCumulativeConditionID":cumulative,
        "_effectExecuteLimitCount":0,"_effectExecuteLimitResetConditionGroup":0})
}

fn inputs(
    s: &Synth,
    note_times: Vec<i32>,
    frames: Vec<i32>,
    judged: Vec<[i32; 4]>,
) -> (DeckData, Roster, RecommendationRequest) {
    let master = s.master();
    let mut owned = roster(&mut Rng::new(13173), &master);
    for m in &mut owned.members {
        m.live_skill_level = 1;
    }
    for snap in &mut owned.snaps {
        snap.rank = 1;
    }
    let data = DeckData {
        provenance: json!({"synthetic":true}),
        sha256: None,
        master,
        charts: vec![DataChart {
            score_id: 1004,
            asset_key: String::new(),
            asset_sha256: String::new(),
            judgement_types: vec![1; note_times.len()],
            notes: note_times
                .iter()
                .enumerate()
                .map(|(i, &time_ms)| ChartNote { id: i as i32 + 1, time_ms, note_type: 1 })
                .collect(),
            skill_event_ms: vec![0, 40, 80, 120, 160],
            fevers: vec![],
        }],
    };
    let request = serde_json::from_value(json!({
        "format":"ournotes-deck.search-request/1",
        "execution":{"kind":"live","scoreId":1004,"gekisou":false,"play":{"kind":"stream","stream":{"frames":frames,"judged":judged}}},
        "scenario":{"kind":"free","musicId":10},"metric":{"kind":"score"},
        "k":100,"constraints":{"leader":1},"strategy":{"kind":"branchAndBound"},
        "limits":{"timeLimitMs":null,"maxCandidates":null,"cacheEntries":32}
    })).unwrap();
    (data, owned, request)
}

fn regular(s: &Synth) -> (DeckData, Roster, RecommendationRequest) {
    let times: Vec<i32> = (1..=12).map(|i| 20 * i).collect();
    let judged =
        times.iter().enumerate().map(|(i, &t)| [t / 20, i as i32 + 1, if i % 3 == 0 { 6 } else { 5 }, t]).collect();
    inputs(s, times, (0..=800).step_by(20).collect(), judged)
}

fn compare(data: &DeckData, roster: &Roster, request: &RecommendationRequest, compiled: bool) {
    let mut exhaustive = request.clone();
    exhaustive.strategy = Strategy::Exhaustive;
    let oracle = engine::recommend(data, roster, &exhaustive).unwrap();
    assert_eq!(oracle.completion, Completion::Complete);
    for k in [1, 3, request.k] {
        let mut request = request.clone();
        request.k = k;
        let actual = engine::recommend(data, roster, &request).unwrap();
        assert_eq!(actual.completion, Completion::Complete);
        assert_eq!(actual.optimality, Optimality::Proven);
        assert_eq!(actual.telemetry.environment.bounds.compiled, compiled, "{:?}", actual.telemetry.environment.bounds);
        assert_eq!(actual.results, oracle.results.iter().take(k).cloned().collect::<Vec<_>>());
    }
    #[cfg(feature = "search-diagnostics")]
    if compiled {
        let built = ournotes_search::handler::build_card_pool(data, roster, request).unwrap();
        for deck in &oracle.results {
            let audit =
                ournotes_search::search::diagnostics::audit_order_caps(&built, deck.members, deck.snaps).unwrap();
            assert_eq!(audit["orders"], 120);
            assert_eq!(audit["violations"], 0, "{audit}");
        }
    }
}

#[test]
fn judgement_1020_without_values_compiles_and_preserves_both_condition_polarities() {
    let mut s = fixture(1);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 3003, 424, 0, 0, 0)]));
    let (data, roster, request) = regular(&s);
    compare(&data, &roster, &request, true);
    let mut s = fixture(1);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 2000, 425, 0, 1000, 0)]));
    let (data, roster, request) = regular(&s);
    compare(&data, &roster, &request, true);
}

#[test]
fn ordinary_2001_uses_current_catalog_units_caps_and_all_120_orders() {
    for (cumulative, cap) in [(72, 12000), (73, 24000)] {
        let mut s = fixture(1);
        replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 2001, 53, cumulative, 2000, cap)]));
        let (data, roster, request) = regular(&s);
        compare(&data, &roster, &request, true);
    }
}

fn release_skill(s: &mut Synth, act: f64, release: i64) {
    replace_table(
        s,
        "MasterLiveSkillEffect",
        json!([{
            "_id":56,"_liveSkillID":1,"_level":1,"_skillConditionGroup":0,"_skillTargetIDs":[],
            "_skillEffectType":2000,"_activationTimeSecond":act,"_effectValue":10000,
            "_skillReleaseConditionGroup":release,"_effectLimitCount":0,"_skillCumulativeConditionID":0
        }]),
    );
}

#[test]
fn release_1020_keeps_the_present_checker_when_no_reachable_note_matches() {
    for act in [0.0, 0.001] {
        let mut s = fixture(0);
        release_skill(&mut s, act, 424);
        let (data, roster, request) = inputs(&s, vec![400], vec![0, 400], vec![[1, 1, 5, 400]]);
        compare(&data, &roster, &request, true);
    }
}

#[test]
fn release_1020_accepts_first_processing_frame_judgements() {
    let mut s = fixture(0);
    release_skill(&mut s, 0.0, 424);
    let times = vec![20, 40, 60, 80, 100, 120, 140, 160, 180, 200, 220, 240];
    let judged =
        times.iter().enumerate().map(|(i, &t)| [t / 20, i as i32 + 1, if i % 3 == 0 { 3 } else { 5 }, t]).collect();
    let (data, roster, request) = inputs(&s, times, (0..=800).step_by(20).collect(), judged);
    compare(&data, &roster, &request, true);
}

#[test]
fn release_1020_rejects_monotone_chart_times_delayed_past_previous_frame() {
    let mut s = fixture(0);
    release_skill(&mut s, 0.0, 424);
    // The Good's chart time is earlier than the events at 40..160,
    // but it is released at frame 400. Sorted chart times alone do not
    // prevent subtracting the factor before its own start.
    let (data, roster, request) =
        inputs(&s, vec![20, 400], vec![0, 40, 80, 120, 160, 200, 400], vec![[6, 1, 3, 20], [6, 2, 5, 400]]);
    compare(&data, &roster, &request, false);
}

#[test]
fn release_1020_uses_whole_pool_conversion_reach_for_timestamp_certificate() {
    let mut s = fixture(1);
    release_skill(&mut s, 0.0, 424);
    let mut conversion = support(1, 12006, 53, 0, 3, 0);
    conversion["_skillTargetIDs"] = json!([12]);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([conversion]));
    let (data, roster, request) =
        inputs(&s, vec![20, 400], vec![0, 40, 80, 120, 160, 200, 400], vec![[6, 1, 5, 20], [6, 2, 5, 400]]);
    compare(&data, &roster, &request, false);
}

#[test]
fn support_1020_release_with_an_earlier_note_time_falls_back() {
    let mut s = fixture(1);
    let mut row = support(1, 2000, 53, 0, 1000, 0);
    row["_skillReleaseConditionGroup"] = json!(424);
    row["_activationTimeSecond"] = json!(10.0);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([row]));
    let (mut data, roster, request) = inputs(&s, vec![30], vec![0, 40, 80, 120], vec![[3, 1, 3, 30]]);
    data.charts[0].skill_event_ms = vec![40, 40, 40, 40, 40];
    compare(&data, &roster, &request, false);
}

#[test]
fn mutually_exclusive_live_rows_with_different_releases_keep_both_windows() {
    let mut s = fixture(0);
    replace_table(
        &mut s,
        "MasterLiveSkillEffect",
        json!([
            {"_id":1,"_liveSkillID":1,"_level":1,"_skillConditionGroup":425,"_skillReleaseConditionGroup":0,
             "_skillTargetIDs":[],"_skillEffectType":2000,"_activationTimeSecond":0.06,"_effectValue":1000},
            {"_id":2,"_liveSkillID":1,"_level":1,"_skillConditionGroup":424,"_skillReleaseConditionGroup":424,
             "_skillTargetIDs":[],"_skillEffectType":2000,"_activationTimeSecond":0.06,"_effectValue":1000}
        ]),
    );
    let times = vec![20, 85, 90];
    let judged = vec![[1, 1, 3, 20], [3, 2, 4, 85], [3, 3, 3, 90]];
    let (mut data, roster, request) = inputs(&s, times, vec![0, 40, 80, 120, 160, 200], judged);
    data.charts[0].skill_event_ms = vec![20];
    compare(&data, &roster, &request, true);
}

#[test]
fn release_1020_validates_targets_without_requiring_a_numeric_value() {
    let mut s = fixture(0);
    release_skill(&mut s, 0.0, 424);
    set_column(&mut s, "MasterSkillCondition", &mut |r| {
        if r["_id"] == 424 {
            r["_conditionTargetIDs"] = json!([999999]);
        }
    });
    let (data, roster, request) = regular(&s);
    let error = engine::recommend(&data, &roster, &request).unwrap_err().to_string();
    assert!(error.contains("unknown skill target 999999"), "{error}");
}

#[test]
fn ordinary_2001_max_value_keeps_distinct_snap_classes() {
    let mut s = fixture(2);
    replace_table(
        &mut s,
        "MasterSupportSkillEffect",
        json!([support(1, 2001, 53, 73, 2000, 2000), support(2, 2001, 53, 73, 2000, 24000)]),
    );
    let (data, roster, request) = regular(&s);
    compare(&data, &roster, &request, true);
}

#[test]
fn ordinary_2001_rejects_native_i32_product_wrap_even_when_capped() {
    let mut s = fixture(1);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 2001, 53, 72, 400_000_000, 1)]));
    let (data, roster, request) = regular(&s);
    compare(&data, &roster, &request, false);
}

#[test]
fn ordinary_2001_rejects_cap_narrowing_before_equivalence_or_peak_bounds() {
    let mut s = fixture(1);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 2001, 53, 72, 2000, 4_294_967_297)]));
    let (data, roster, request) = regular(&s);
    compare(&data, &roster, &request, false);
}

#[test]
fn own_event_cumulative_keeps_a_finite_certificate_on_a_full_length_stream() {
    let mut s = fixture(1);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 2001, 53, 73, 2000, 24000)]));
    let frames: Vec<i32> = (0..=180_000).step_by(20).collect();
    let times = vec![20, 40, 60, 80, 100, 120, 140, 160, 180, 200, 220, 240, 179_980];
    let judged = times.iter().enumerate().map(|(i, &t)| [t / 20, i as i32 + 1, 5, t]).collect();
    let (data, roster, mut request) = inputs(&s, times, frames, judged);
    request.limits.time_limit_ms = Some(0);
    let result = engine::recommend(&data, &roster, &request).unwrap();
    assert!(result.telemetry.environment.bounds.compiled, "{:?}", result.telemetry.environment.bounds);
}

#[test]
fn quantized_45_ordinary_cumulative_keeps_per_frame_replacement_commands() {
    let mut s = fixture(1);
    replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 2001, 53, 73, 45, 45)]));
    let (data, roster, request) = regular(&s);
    compare(&data, &roster, &request, true);
}

#[test]
#[ignore = "requires OURNOTES_FROZEN_REAL and the local page-case corpus"]
fn frozen_full_catalog_bounds_compile_on_production_default_plays() {
    let root =
        std::path::PathBuf::from(std::env::var("OURNOTES_FROZEN_REAL").expect("frozen real workspace directory"));
    let data = DeckData::from_path(root.join("frozen-real-3d112f2d/deck-data.json")).unwrap();
    assert_eq!(data.master.member_cards.len(), 89);
    assert_eq!(data.master.support_cards.len(), 92);
    let account = std::fs::read_to_string(root.join("real-page-cases-1s/full89x92.account.json")).unwrap();
    for scene in ["free", "battle", "mission", "battle-m333"] {
        let text =
            std::fs::read_to_string(root.join(format!("real-page-cases-1s/full89x92-{scene}.request.json"))).unwrap();
        let mut request: serde_json::Value = serde_json::from_str(&text).unwrap();
        request["limits"]["timeLimitMs"] = json!(0);
        let answer = engine::recommend_account(&data, &account, &request.to_string(), None);
        let value = serde_json::to_value(answer).unwrap();
        assert_eq!(value["status"], "ok", "{scene}: {}", value["errors"]);
        let bounds = &value["result"]["telemetry"]["environment"]["bounds"];
        eprintln!("{scene}: {bounds}");
        assert_eq!(bounds["compiled"], true, "{scene}: {bounds}");
    }
}

#[test]
fn condition_5022_remains_available_between_own_events() {
    let mut s = fixture(1);
    replace_table(
        &mut s,
        "MasterLiveSkillEffect",
        json!([{
            "_id":1,"_liveSkillID":1,"_level":1,"_skillConditionGroup":0,"_skillTargetIDs":[],
            "_skillEffectType":2000,"_activationTimeSecond":0.5,"_effectValue":1000
        }]),
    );
    replace_table(&mut s, "MasterSupportSkillEffect", json!([support(1, 2000, 426, 0, 1000, 0)]));
    let (data, roster, request) = regular(&s);
    compare(&data, &roster, &request, true);
}
