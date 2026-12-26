//! Client 1.3.1 completion snapshots can exceed a rank-weighted sum of final note scores.
//! Expected scores below come from the declared native timing/arithmetic, independently of search traversal.

#[path = "../../ournotes-sim/tests/common/mod.rs"]
mod common;

use common::Synth;
use ournotes_search::{
    auxiliary, engine,
    search::Completion,
    types::{Optimality, RecommendationRequest},
};
use ournotes_sim::{
    cards::{OwnedMember, Roster},
    data::{DataChart, DeckData},
    live::skip::ChartNote,
};

use serde_json::json;

const MEMBERS: [i64; 5] = [2, 3, 1, 4, 5];
const FRAMES: [i32; 10] = [0, 100, 240, 320, 450, 600, 750, 900, 1000, 1100];
const EXPLICIT_CLOCKS: &str = "explicit duration/delta clocks require exhaustive fallback";
const INEXACT_CLOCK: &str = "play frames beyond exact binary32 milliseconds require exhaustive fallback";

fn fixture(
    times: &[i32],
    frames: &[i32],
    judged: &[[i32; 4]],
    power: i64,
) -> (DeckData, Roster, RecommendationRequest) {
    let tables = json!({
        "MasterParameter": [
            {"_id": "music_type_base_bonus_rate", "_value": "0"},
            {"_id": "music_tag_base_bonus_rate", "_value": "0"},
            {"_id": "type_link_base_bonus_rate", "_value": "0"}
        ],
        "MasterCharacter": (1..=5).map(|id| json!({"_id": id, "_bandID": 1})).collect::<Vec<_>>(),
        "MasterMemberCardLevel": [{"_id": 1, "_group": 1, "_level": 1,
            "_performanceRate": 10000, "_technicRate": 10000, "_visualRate": 10000}],
        "MasterMemberCardAwake": [{"_id": 1, "_group": 1, "_awakeCount": 1}],
        "MasterMemberCardRank": [{"_id": 1, "_group": 1, "_rank": 1}],
        "MasterMemberCard": (1..=5).map(|id| json!({
            "_id": id, "_characterID": id, "_cardType": 1, "_rarity": 1,
            "_performancePowerMax": power / 5, "_technicPowerMax": 0, "_visualPowerMax": 0,
            "_memberCardLevelGroup": 1, "_memberCardAwakeGroup": 1, "_memberCardRankGroup": 1
        })).collect::<Vec<_>>(),
        "MasterLiveMusic": [{"_id": 10, "_expertID": 1004, "_musicType": 1,
            "_gekisouMission1": 3, "_gekisouMission2": 3, "_gekisouMission3": 3}],
        "MasterLiveMusicScore": [{"_id": 1004, "_musicScoreLevel": 5, "_fullComboCount": times.len()}],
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
            {"_id": 3, "_noteSimulateJudgement": 3, "_scorePercent": 100, "_damage": 0},
            {"_id": 4, "_noteSimulateJudgement": 4, "_scorePercent": 80, "_damage": 0},
            {"_id": 5, "_noteSimulateJudgement": 5, "_scorePercent": 100, "_damage": 0},
            {"_id": 6, "_noteSimulateJudgement": 6, "_scorePercent": 110, "_damage": 0}
        ],
        "MasterLiveComboScoreBonus": [
            {"_id": 1, "_comboBonusType": 0, "_requiredComboCount": 2, "_bonusFactor": 1.0},
            {"_id": 2, "_comboBonusType": 1, "_requiredComboCount": 0, "_bonusFactor": 0.0}
        ],
        "MasterSkillEffectSetting": [{"_id": 1, "_skillEffectType": 2000, "_phase": 2}],
        "MasterLiveGekisouRankingScoreBonus": (1..=3).map(|count| json!({
            "_id": count, "_missionPattern": 1, "_count": count, "_rank": 1, "_scoreBonusPercent": 100
        })).collect::<Vec<_>>()
    });
    let synth = Synth { tables: tables.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect() };
    let data = DeckData {
        provenance: json!({"synthetic": true, "source": "frozen_rank_bounds"}),
        sha256: None,
        master: synth.master(),
        charts: vec![DataChart {
            score_id: 1004,
            asset_key: String::new(),
            asset_sha256: String::new(),
            notes: times
                .iter()
                .enumerate()
                .map(|(i, &time_ms)| ChartNote { id: i as i32 + 1, time_ms, note_type: 1 })
                .collect(),
            judgement_types: vec![1; times.len()],
            skill_event_ms: vec![],
            fevers: vec![(100, 300)],
        }],
    };
    let roster = Roster {
        members: (1..=5)
            .map(|id| OwnedMember {
                id,
                level: Some(1),
                exp: None,
                awake: 1,
                rank: 1,
                live_skill_level: 1,
                gekisou_skill_level: 1,
            })
            .collect(),
        ..Default::default()
    };
    let request = serde_json::from_value(json!({
        "format": "ournotes-deck.search-request/1",
        "execution": {"kind": "live", "scoreId": 1004, "gekisou": true,
            "play": {"kind": "stream", "stream": {"frames": frames, "judged": judged, "deltaTimes": vec![1.0; frames.len()]}}},
        "scenario": {"kind": "battle", "musicId": 10}, "metric": {"kind": "score"},
        "k": 1, "constraints": {"leader": 1}, "strategy": {"kind": "branchAndBound"},
        "limits": {"timeLimitMs": null, "maxCandidates": null, "cacheEntries": 32},
        "networkConfirmations": [{"frame": 8, "range": 0, "rank": 1, "percent": 100}],
        "simulation": {"musicLengthMs": 2000}
    })).unwrap();
    (data, roster, request)
}

fn default_bound_clocks(request: &mut RecommendationRequest, time_ms: i32) {
    use ournotes_search::types::{Execution, PlayPolicy};
    let Execution::Live { play: PlayPolicy::Stream { stream }, .. } = &mut request.execution else {
        panic!("stream fixture");
    };
    // The range ends at frame 3. One update enters Delay, then 30 default 1/60 s updates reach Complete.
    // Hold the chart clock while that stopwatch advances; later judgements and expiry stay after the freeze.
    // The old frame 4 moves to 34, when the range completes.
    const INSERT_AT: usize = 4;
    const HOLD_FRAMES: usize = 30;
    stream.frames.splice(INSERT_AT..INSERT_AT, std::iter::repeat_n(time_ms, HOLD_FRAMES));
    for judgement in &mut stream.judged {
        if judgement[0] >= INSERT_AT as i32 {
            judgement[0] += HOLD_FRAMES as i32;
        }
    }
    for confirmation in request.network_confirmations.iter_mut().flatten() {
        if confirmation.frame >= INSERT_AT {
            confirmation.frame += HOLD_FRAMES;
        }
    }
    stream.delta_times = None;
    request.simulation = Default::default();
}

fn assert_exact_and_bound_policy(
    data: &DeckData,
    roster: &Roster,
    request: &RecommendationRequest,
    power: i32,
    expected: i32,
    compiled: bool,
    fallback: &str,
) {
    let fixed = auxiliary::evaluate_fixed(data, roster, request, MEMBERS, [None; 5]).unwrap();
    assert_eq!(fixed.completion, Completion::Complete);
    let deck = &fixed.results[0];
    assert_eq!(deck.power, power);
    assert_eq!(deck.order_outcomes.len(), 120);
    assert!(
        deck.order_outcomes.iter().all(|&(_, score, payoff)| score == expected && payoff == i128::from(expected)),
        "{:?}",
        deck.order_outcomes
    );
    assert_eq!(deck.expected_payoff.as_ref().unwrap().numerator, (i128::from(expected) * 120).to_string());
    assert_eq!(deck.expected_payoff.as_ref().unwrap().denominator, "120");
    let bounded = engine::recommend(data, roster, request).unwrap();
    assert_eq!(bounded.completion, Completion::Complete);
    assert_eq!(bounded.optimality, Optimality::Proven);
    assert_eq!(bounded.telemetry.environment.bounds.compiled, compiled, "{:?}", bounded.telemetry.environment.bounds);
    if !compiled {
        assert!(
            bounded.telemetry.environment.bounds.fallback.as_deref().is_some_and(|reason| reason.contains(fallback)),
            "{:?}",
            bounded.telemetry.environment.bounds
        );
    }
    assert_eq!(bounded.results, fixed.results);
}

#[cfg(feature = "search-diagnostics")]
fn assert_fine_and_path_caps(data: &DeckData, roster: &Roster, request: &RecommendationRequest, expected: i32) {
    use ournotes_search::{handler, search::diagnostics};
    let built = handler::build_card_pool(data, roster, request).unwrap();
    let audit = diagnostics::audit_order_caps(&built, MEMBERS, [None; 5]).unwrap();
    let path = diagnostics::path_bounds(&built, MEMBERS, [None; 5]).unwrap();
    let bound =
        diagnostics::describe_bound(&built, MEMBERS, [None; 5], [0, 1, 2, 3, 4]).unwrap().expect("compiled bound");
    eprintln!("expected={expected}; audit={audit}; bound={bound}; path={path}");
    assert_eq!(audit["orders"], 120);
    assert_eq!(audit["violations"], 0, "{audit}");
    let fine = bound["finePayoffUpper"].as_str().expect("fine bound must compile").parse::<i128>().unwrap();
    assert!(fine >= i128::from(expected), "fine={fine} < {expected}");
    let mut scratch = diagnostics::PrefixAuditScratch::default();
    for depth in 1..=5 {
        let (cap, _) = diagnostics::prefix_upper(&built, MEMBERS, [None; 5], depth, &mut scratch)
            .unwrap()
            .expect("compiled path bound");
        assert!(cap >= i128::from(expected) * 120, "depth {depth}: {cap} < {expected} * 120");
    }
    let leaf = &path["depths"][5];
    assert!(leaf["fineOrderSum"].as_str().unwrap().parse::<i128>().unwrap() >= i128::from(expected) * 120, "{path}");
    assert!(leaf["attribution"][0]["fine"].is_object(), "fine path must be present: {path}");
}

#[test]
fn frozen_rank_bonus_before_a_late_combo_break_keeps_compiled_bounds() {
    for packet_frame in [0, 6, 8] {
        let (data, roster, mut request) = fixture(
            &[40, 80, 160, 240],
            &FRAMES,
            &[[1, 1, 5, 40], [1, 2, 5, 80], [2, 4, 5, 240], [6, 3, 1, 160]],
            10_000,
        );
        request.network_confirmations.as_mut().unwrap()[0].frame = packet_frame;
        assert_exact_and_bound_policy(&data, &roster, &request, 10_000, 50_000, false, EXPLICIT_CLOCKS);
        default_bound_clocks(&mut request, 320);
        assert_exact_and_bound_policy(&data, &roster, &request, 10_000, 50_000, true, "");
        #[cfg(feature = "search-diagnostics")]
        assert_fine_and_path_caps(&data, &roster, &request, 50_000);
    }
}

#[test]
fn frozen_rank_bonus_after_release_delays_skill_expiry_keeps_compiled_bounds() {
    let (mut data, roster, mut request) = fixture(&[240, 280], &FRAMES, &[[3, 2, 5, 280], [4, 1, 3, 240]], 5000);
    for row in &mut data.master.combo_score_bonuses {
        row.bonus_factor = 0.0;
    }
    let extra = Synth { tables: vec![
        ("MasterSkillTarget".into(), json!([{"_id": 1, "_skillTargetType": 4, "_judgement": 3}])),
        ("MasterSkillCondition".into(), json!([
            {"_id": 1, "_conditionType": 1030, "_conditionValues": [1], "_conditionTargetIDs": [1], "_isPositive": true},
            {"_id": 2, "_conditionType": 8000, "_conditionValues": [], "_conditionTargetIDs": [], "_isPositive": true}
        ])),
        ("MasterSkillConditionSet".into(), json!([
            {"_id": 1, "_group": 1, "_conditionIds": [1]},
            {"_id": 2, "_group": 2, "_conditionIds": [2]}
        ])),
        ("MasterGekisouSkill".into(), json!([{"_id": 1, "_gekisouMissionType": 3}])),
        ("MasterGekisouSkillEffect".into(), json!([{
            "_id": 1, "_gekisouSkillID": 1, "_level": 1, "_skillTriggerType": 1,
            "_skillTriggerConditionGroup": 1, "_skillConditionGroup": 0, "_skillReleaseConditionGroup": 2,
            "_skillTargetIDs": [], "_skillEffectType": 2000, "_activationTimeSecond": 0.001,
            "_effectValue": 10000, "_maxEffectValue": 0, "_effectLimitCount": 0,
            "_skillCumulativeConditionID": 0, "_effectExecuteLimitCount": 1,
            "_effectExecuteLimitResetConditionGroup": 0
        }])),
    ] }.master();
    data.master.skill_targets = extra.skill_targets;
    data.master.skill_conditions = extra.skill_conditions;
    data.master.skill_condition_sets = extra.skill_condition_sets;
    data.master.gekisou_skills = extra.gekisou_skills;
    data.master.gekisou_skill_effects = extra.gekisou_skill_effects;
    // Exactly one Gekisou skill moves through all five performance positions in the order audit.
    data.master.member_cards[0].gekisou_skill_id = 1;
    data.master.reindex().unwrap();
    assert_exact_and_bound_policy(&data, &roster, &request, 5000, 70_000, false, EXPLICIT_CLOCKS);
    default_bound_clocks(&mut request, 320);
    assert_exact_and_bound_policy(&data, &roster, &request, 5000, 70_000, true, "");
    #[cfg(feature = "search-diagnostics")]
    assert_fine_and_path_caps(&data, &roster, &request, 70_000);
}

#[test]
fn frozen_rank_bonus_at_the_binary32_duration_boundary_falls_back_instead_of_compiling_an_unsafe_bound() {
    const END: i32 = 16_777_216;
    let frames = [0, 40, 100, END, END, END + 1, END + 2, END + 4, END + 24];
    let (mut data, roster, mut request) = fixture(&[END], &frames, &[[3, 1, 5, END]], 10_000);
    data.master.live_settings.iter_mut().find(|r| r.key == "note_score_adjustment_factor").unwrap().value = "1".into();
    for row in &mut data.master.combo_score_bonuses {
        row.bonus_factor = 0.0;
    }
    let extra = Synth {
        tables: vec![
            ("MasterLiveSkill".into(), json!([{"_id": 1}])),
            (
                "MasterLiveSkillEffect".into(),
                json!([{
                    "_id": 1, "_liveSkillID": 1, "_level": 1, "_skillEffectType": 2000,
                    "_effectValue": 10000, "_activationTimeSecond": 16777.216
                }]),
            ),
        ],
    }
    .master();
    data.master.live_skills = extra.live_skills;
    data.master.live_skill_effects = extra.live_skill_effects;
    for member in &mut data.master.member_cards {
        member.live_skill_id = 1;
    }
    data.master.reindex().unwrap();
    data.charts[0].skill_event_ms = vec![0];
    data.charts[0].fevers = vec![(100, END)];
    request.network_confirmations.as_mut().unwrap()[0].frame = 7;
    request.simulation.music_length_ms = Some(17_000_000);
    assert_exact_and_bound_policy(&data, &roster, &request, 10_000, 30_000, false, EXPLICIT_CLOCKS);
    default_bound_clocks(&mut request, END + 1);
    let ournotes_search::types::Execution::Live { play: ournotes_search::types::PlayPolicy::Stream { stream }, .. } =
        &mut request.execution
    else {
        unreachable!()
    };
    stream.frames[34] = END + 1;
    // f32(END + 1) equals f32(END), so the native expiry is first observed at END + 2, after the range froze.
    // Ungated, the modelled finish 2^24 bounded the frozen bonus by the final note score: a fine cap of 20,001
    // against the exact 30,000, for all 120 orders.
    assert_exact_and_bound_policy(&data, &roster, &request, 10_000, 30_000, false, INEXACT_CLOCK);
}

fn stream_of(request: &mut RecommendationRequest) -> &mut ournotes_sim::live::model::JudgementStream {
    let ournotes_search::types::Execution::Live {
        play: ournotes_search::types::PlayPolicy::Stream { stream },
        ..
    } = &mut request.execution
    else {
        panic!("stream fixture");
    };
    stream
}

fn set_chart_and_stream(
    data: &mut DeckData,
    request: &mut RecommendationRequest,
    times: &[i32],
    fevers: &[(i32, i32)],
    frame_times: &[i32],
    judged: &[[i32; 4]],
) {
    data.charts[0].notes = times
        .iter()
        .enumerate()
        .map(|(i, &time_ms)| ChartNote { id: i as i32 + 1, time_ms, note_type: 1 })
        .collect();
    data.charts[0].judgement_types = vec![1; times.len()];
    data.charts[0].fevers = fevers.to_vec();
    let stream = stream_of(request);
    stream.frames = frame_times.to_vec();
    stream.judged = judged.to_vec();
    stream.delta_times = None;
    request.simulation = Default::default();
    request.limits.time_limit_ms = None;
}

/// Runs an external-ranking `LiveModel` on the exact `stream` frames and delta times, returning the model after
/// play and the per-play-frame range `state` vectors right after each `frame_timed` call.
fn run_external_probe(
    master: &ournotes_sim::master::Master,
    times: &[i32],
    fevers: &[(i32, i32)],
    request: &RecommendationRequest,
    confs: &[ournotes_sim::replay::RankConfirmation],
) -> (ournotes_sim::live::full::LiveModel, Vec<Vec<u8>>) {
    use ournotes_sim::live::full::{GekisouSetup, LiveModel, LiveNote, LiveParams, Performer};
    let ournotes_search::types::Execution::Live {
        play: ournotes_search::types::PlayPolicy::Stream { stream },
        ..
    } = &request.execution
    else {
        panic!("stream fixture");
    };
    let live_notes: Vec<LiveNote> = times
        .iter()
        .enumerate()
        .map(|(i, &time_ms)| LiveNote {
            note_id: i as i32 + 1,
            time_ms,
            note_operate_type: 1,
            judgement_type: 1,
        })
        .collect();
    let last_note = times.iter().copied().max().unwrap_or(600);
    let params = LiveParams {
        total_power: 10_000,
        music_level: 5,
        converted_note_count: times.len() as i32,
        music_length_ms: last_note + 1000,
        score_music_length_ms: None,
        skill_target_music_type: 1,
        assist_factor: 1.0,
    };
    let setup = GekisouSetup { fevers: fevers.to_vec(), missions: vec![3, 3, 3] };
    let mut m =
        LiveModel::new_gekisou_external(master, &[Performer::default()], &live_notes, &[], params, &setup).unwrap();
    m.set_rank_confirmation_timeline(confs).unwrap();
    let play = stream.to_live_play().unwrap();
    let dts = stream.delta_times().unwrap();
    let mut states_per_frame = Vec::with_capacity(play.frames.len());
    for (i, f) in play.frames.iter().enumerate() {
        m.frame_timed(f.time_ms, &f.judged, dts[i]).unwrap();
        states_per_frame.push(m.gekisou_ranges().iter().map(|r| r.state).collect());
    }
    (m, states_per_frame)
}

fn judgements_on_or_after(times: &[i32], frame_times: &[i32]) -> Vec<[i32; 4]> {
    times
        .iter()
        .enumerate()
        .map(|(i, &nt)| {
            let fi = frame_times.partition_point(|&t| t < nt).min(frame_times.len() - 1);
            [fi as i32, i as i32 + 1, 5, frame_times[fi]]
        })
        .collect()
}

fn mk_conf(
    master: &ournotes_sim::master::Master,
    frame: usize,
    range: usize,
    rank: i32,
) -> ournotes_sim::replay::RankConfirmation {
    // Must match validation.rs: missions of the fixture music [3,3,3], percent = factors[range][rank - 1].
    let factors = ournotes_sim::live::full::gekisou_rank_factors(master, &[3, 3, 3]).unwrap();
    ournotes_sim::replay::RankConfirmation { frame, range, rank, percent: factors[range][(rank - 1) as usize] }
}

fn assert_bnb_and_exhaustive_agree(
    data: &DeckData,
    roster: &Roster,
    request: &RecommendationRequest,
) -> (bool, Option<String>) {
    let mut bnb_req = request.clone();
    bnb_req.strategy = ournotes_search::types::Strategy::BranchAndBound;
    let mut exh_req = request.clone();
    exh_req.strategy = ournotes_search::types::Strategy::Exhaustive;
    let bnb = engine::recommend(data, roster, &bnb_req).unwrap();
    let exh = engine::recommend(data, roster, &exh_req).unwrap();
    assert_eq!(bnb.completion, Completion::Complete);
    assert_eq!(exh.completion, Completion::Complete);
    assert_eq!(bnb.optimality, Optimality::Proven, "BnB must be proven here");
    assert_eq!(exh.optimality, Optimality::Proven, "Exhaustive must be proven here");

    // Score multiset over all 120 exact order scores of every returned team (order-insensitive).
    let mut b_scores: Vec<i32> = bnb.results.iter().flat_map(|d| d.order_outcomes.iter().map(|o| o.1)).collect();
    let mut e_scores: Vec<i32> = exh.results.iter().flat_map(|d| d.order_outcomes.iter().map(|o| o.1)).collect();
    b_scores.sort_unstable();
    e_scores.sort_unstable();
    assert_eq!(b_scores, e_scores, "BnB vs exhaustive exact order score multiset mismatch");
    assert_eq!(bnb.results, exh.results, "BnB vs exhaustive full results mismatch");

    #[cfg(feature = "search-diagnostics")]
    if bnb.telemetry.environment.bounds.compiled {
        use ournotes_search::{handler, search::diagnostics};
        let built = handler::build_card_pool(data, roster, &bnb_req).unwrap();
        let audit = diagnostics::audit_order_caps(&built, MEMBERS, [None; 5]).unwrap();
        assert_eq!(audit["violations"], 0, "compiled order cap violations: {audit}");
    }

    (bnb.telemetry.environment.bounds.compiled, bnb.telemetry.environment.bounds.fallback.clone())
}

#[test]
fn p1_same_frame_double_completion_early_and_zero_percent_confirmations_compile() {
    let times: Vec<i32> = (0..20).map(|i| 40 + i * 40).collect();
    let frame_times: Vec<i32> = (0..100).map(|i| i * 32).collect();
    let judged = judgements_on_or_after(&times, &frame_times);
    let mut chosen = None;
    for e0 in [280, 300, 320, 340] {
        let mut found_one = false;
        for delta in (0..=120).step_by(3) {
            let cand = [(100, e0), (100, e0 + delta)];
            // Two fixed bonuses sharing one 40ms score bucket make native Dictionary.Add throw (G1 section 2.4);
            // keep candidates that complete on the same play frame while ending in distinct score buckets.
            if ournotes_sim::live::score::get_frame(cand[0].1) == ournotes_sim::live::score::get_frame(cand[1].1) {
                continue;
            }
            let (mut data, _roster, mut request) = fixture(&times, &frame_times, &judged, 10_000);
            set_chart_and_stream(&mut data, &mut request, &times, &cand, &frame_times, &judged);
            let (_m, states) = run_external_probe(&data.master, &times, &cand, &request, &[]);
            if states.iter().any(|s| s.iter().filter(|&&st| st == 7).count() >= 2) {
                chosen = Some(cand);
                found_one = true;
                break;
            }
        }
        if found_one {
            break;
        }
    }
    let fevers = chosen.expect("a candidate fever pair completes on the same play frame");

    // (rank for range 0, rank for range 1): rank 1 has master percent 100, rank 2 has default percent 0.
    for (r0, r1) in [(1, 1), (2, 2), (2, 1)] {
        let (mut data, roster, mut request) = fixture(&times, &frame_times, &judged, 10_000);
        set_chart_and_stream(&mut data, &mut request, &times, &fevers, &frame_times, &judged);
        let confs = [mk_conf(&data.master, 0, 0, r0), mk_conf(&data.master, 0, 1, r1)];
        if r0 == 2 {
            assert_eq!(confs[0].percent, 0);
        }
        if r1 == 2 {
            assert_eq!(confs[1].percent, 0);
        }
        request.network_confirmations = Some(confs.to_vec());
        let (compiled, fallback) = assert_bnb_and_exhaustive_agree(&data, &roster, &request);
        assert!(compiled, "same-frame early confirmations must compile (ranks {r0}/{r1}), fallback={fallback:?}");
    }
}

#[test]
fn p1_visible_cross_range_fixed_bonus_falls_back_and_matches_exhaustive() {
    let times = [40, 80, 160, 240, 480, 560];
    let frame_times: Vec<i32> = (0..100).map(|i| i * 16).collect();
    let judged = judgements_on_or_after(&times, &frame_times);
    let fevers = [(100, 300), (100, 640)];
    let (mut data, roster, mut request) = fixture(&times, &frame_times, &judged, 10_000);
    set_chart_and_stream(&mut data, &mut request, &times, &fevers, &frame_times, &judged);
    request.network_confirmations = Some(vec![mk_conf(&data.master, 0, 0, 1), mk_conf(&data.master, 0, 1, 1)]);
    let (compiled, fallback) = assert_bnb_and_exhaustive_agree(&data, &roster, &request);
    assert!(!compiled, "visible cross-range fixed bonus must take the conservative fallback");
    assert!(
        fallback.as_deref().is_some_and(|r| r.contains("visible inside another range")),
        "unexpected fallback reason: {fallback:?}"
    );
}

#[test]
fn p6_dense_post_range_notes_and_late_packet_match_exhaustive() {
    let times: Vec<i32> = (0..323).map(|i| 40 + i * 20).collect();
    let mut frame_times: Vec<i32> = (0..440).map(|i| i * 16).collect();
    let judged = judgements_on_or_after(&times, &frame_times);
    let fevers = [(160, 320)];
    let (mut data, roster, mut request) = fixture(&times, &frame_times, &judged, 10_000);
    set_chart_and_stream(&mut data, &mut request, &times, &fevers, &frame_times, &judged);
    let (_m, states) = run_external_probe(&data.master, &times, &fevers, &request, &[]);
    let complete_frame0 = states.iter().position(|s| s[0] == 7).expect("range 0 completes");
    let packet_frame = complete_frame0 + 200;
    if packet_frame + 20 >= frame_times.len() {
        let last = *frame_times.last().unwrap();
        frame_times.extend((1..80).map(|k| last + k * 16));
        set_chart_and_stream(&mut data, &mut request, &times, &fevers, &frame_times, &judged);
    }
    assert!(packet_frame < frame_times.len());
    assert!(frame_times[packet_frame] - frame_times[complete_frame0] >= 200);
    request.network_confirmations = Some(vec![mk_conf(&data.master, packet_frame, 0, 1)]);
    let (compiled, fallback) = assert_bnb_and_exhaustive_agree(&data, &roster, &request);
    assert!(compiled, "single range with late packet should use compiled bounds, fallback={fallback:?}");

    // Also run with explicit `deltaTimes` (non-compiled fallback must still match exhaustive).
    let stream = stream_of(&mut request);
    let n_frames = stream.frames.len();
    stream.delta_times = Some(vec![0.016f32; n_frames]);
    assert_bnb_and_exhaustive_agree(&data, &roster, &request);
}

#[test]
fn p6_post_last_note_score_clock_extension_with_continuing_factors_matches_exhaustive() {
    let times: Vec<i32> = (0..14).map(|i| 40 + i * 40).collect();
    let frame_times: Vec<i32> = (0..126).map(|i| i * 16).collect();
    let judged = judgements_on_or_after(&times, &frame_times);
    let (mut data, roster, mut request) = fixture(&times, &frame_times, &judged, 10_000);
    set_chart_and_stream(&mut data, &mut request, &times, &[(100, 300)], &frame_times, &judged);

    // Live skill 2000 timer factors starting on skill events (some after the last note at 560 ms) and expiring
    // later while `finished_all_note_update` has pinned `score_t = max(t, music_length_ms)` above `t`.
    let extra = Synth {
        tables: vec![
            ("MasterLiveSkill".into(), json!([{"_id": 1}])),
            (
                "MasterLiveSkillEffect".into(),
                json!([
                    {"_id": 1, "_liveSkillID": 1, "_level": 1, "_skillEffectType": 2000,
                     "_effectValue": 10000, "_activationTimeSecond": 0.2},
                    {"_id": 2, "_liveSkillID": 1, "_level": 1, "_skillEffectType": 2000,
                     "_effectValue": 15000, "_activationTimeSecond": 0.45},
                    {"_id": 3, "_liveSkillID": 1, "_level": 1, "_skillEffectType": 2000,
                     "_effectValue": 8000, "_activationTimeSecond": 0.8}
                ]),
            ),
        ],
    }
    .master();
    data.master.live_skills = extra.live_skills;
    data.master.live_skill_effects = extra.live_skill_effects;
    for member in &mut data.master.member_cards {
        member.live_skill_id = 1;
    }
    data.master.reindex().unwrap();
    data.charts[0].skill_event_ms = vec![60, 180, 340, 620];
    request.network_confirmations = Some(vec![mk_conf(&data.master, 6, 0, 1)]);
    let (compiled, fallback) = assert_bnb_and_exhaustive_agree(&data, &roster, &request);
    assert!(compiled, "post-last-note score_t tail with timer factors should compile, fallback={fallback:?}");
}

#[test]
fn p7_overlapping_ranges_late_note_and_post_freeze_expiry_bounds_match_exhaustive() {
    // Overlapping ranges whose confirmations arrive after both complete (`applied >= c_i` -> overlap guard
    // passes and `nobreak`/`rv` envelopes compile), plus a note judged on a play frame after range 0's Complete
    // frame while its chart `time_ms` lies inside the range (`late` -> `nobreak`), plus a `2000` factor whose
    // duration sweeps across before/after freeze (backdated `finish_ms` recalculation).
    let fevers = [(100, 300), (100, 420)];
    for act in [0.12f64, 0.2, 0.3, 0.45] {
        let times: Vec<i32> = (0..28).map(|i| 80 + i * 24).collect();
        let frame_times: Vec<i32> = (0..220).map(|i| i * 16).collect();
        let mut judged = judgements_on_or_after(&times, &frame_times);
        let (mut data, roster, mut request) = fixture(&times, &frame_times, &judged, 10_000);
        set_chart_and_stream(&mut data, &mut request, &times, &fevers, &frame_times, &judged);
        let (_m, states) = run_external_probe(&data.master, &times, &fevers, &request, &[]);
        let max_complete = (0..fevers.len())
            .map(|r| states.iter().position(|s| s[r] == 7).unwrap())
            .max()
            .unwrap();
        if let Some(row) = judged.iter_mut().find(|r| r[1] == 1) {
            row[0] = (max_complete + 12) as i32;
            row[3] = frame_times[max_complete + 12];
        }
        set_chart_and_stream(&mut data, &mut request, &times, &fevers, &frame_times, &judged);
        request.network_confirmations = Some(vec![
            mk_conf(&data.master, max_complete + 4, 0, 1),
            mk_conf(&data.master, max_complete + 5, 1, 1),
        ]);

        let extra = Synth {
            tables: vec![
                ("MasterLiveSkill".into(), json!([{"_id": 1}])),
                (
                    "MasterLiveSkillEffect".into(),
                    json!([{
                        "_id": 1, "_liveSkillID": 1, "_level": 1, "_skillEffectType": 2000,
                        "_effectValue": 20000, "_activationTimeSecond": act
                    }]),
                ),
            ],
        }
        .master();
        data.master.live_skills = extra.live_skills;
        data.master.live_skill_effects = extra.live_skill_effects;
        for member in &mut data.master.member_cards {
            member.live_skill_id = 1;
        }
        data.master.reindex().unwrap();
        data.charts[0].skill_event_ms = vec![100];

        let (compiled, fallback) = assert_bnb_and_exhaustive_agree(&data, &roster, &request);
        assert!(compiled, "late confirmations on overlapping ranges must compile (act {act}), fallback={fallback:?}");
    }
}
