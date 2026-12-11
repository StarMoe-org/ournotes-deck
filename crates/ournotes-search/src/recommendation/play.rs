//! Explicit complete play declarations, pattern plays, and extended accuracy/frame-rate/timing play objects.

use super::{Accuracy, DeckData, Error, GoalKind, Issues, JudgementStream, JustRule, PlayPolicy, Value};
use ournotes_sim::live::model::{SUPPORTED_FRAME_RATES, THEORETICAL_FPS};
use ournotes_sim::scenario::{Scenario, SongRulesOverride};
use serde_json::json;

/// Cumulative-skill delivery timing target (`"best"` or `"worst"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CumulativeTimingMode {
    Best,
    Worst,
}

/// Extra play options extracted from `goal.play`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlayOptions {
    pub(crate) frame_rate: i64,
    pub(crate) cumulative_timing: Option<CumulativeTimingMode>,
}

impl Default for PlayOptions {
    fn default() -> Self {
        Self { frame_rate: THEORETICAL_FPS, cumulative_timing: None }
    }
}

#[derive(Clone, Copy, Debug)]
struct Pattern {
    accuracy: Accuracy,
    miss_every: u64,
    options: PlayOptions,
}

fn parse_frame_rate(raw: &Value, kind: GoalKind, issues: &mut Issues) -> Option<i64> {
    let Some(val) = raw.get("frameRate") else {
        return Some(THEORETICAL_FPS);
    };
    let Some(fps) = val.as_i64() else {
        issues.add("goal.play.frameRate", "input", "frameRate must be one of 30, 60, 90, 120");
        return None;
    };
    if !SUPPORTED_FRAME_RATES.contains(&fps) {
        issues.add("goal.play.frameRate", "input", format!("frameRate {fps} is not one of 30, 60, 90, 120"));
        return None;
    }
    if !kind.live() {
        issues.add("goal.play.frameRate", "input", "frameRate applies only to played lives");
        return None;
    }
    Some(fps)
}

fn parse_cumulative_timing(raw: &Value, kind: GoalKind, issues: &mut Issues) -> Option<Option<CumulativeTimingMode>> {
    let Some(val) = raw.get("cumulativeTiming") else {
        return Some(None);
    };
    match val.as_str() {
        Some("best") => {
            if kind.gekisou() || !kind.live() {
                issues.add("goal.play.cumulativeTiming", "input", "cumulativeTiming applies only to non-Gekisou lives");
                return None;
            }
            Some(Some(CumulativeTimingMode::Best))
        }
        Some("worst") => {
            if kind.gekisou() || !kind.live() {
                issues.add("goal.play.cumulativeTiming", "input", "cumulativeTiming applies only to non-Gekisou lives");
                return None;
            }
            Some(Some(CumulativeTimingMode::Worst))
        }
        _ => {
            issues.add("goal.play.cumulativeTiming", "input", "cumulativeTiming must be best or worst");
            None
        }
    }
}

fn parse_lower_shares(raw: &Value, kind: GoalKind, great: f64, issues: &mut Issues) -> Option<(f64, f64, f64)> {
    let mut read = |field: &str| -> Option<f64> {
        let Some(v) = raw.get(field) else {
            return Some(0.0);
        };
        let path = format!("goal.play.{field}");
        match v.as_f64() {
            Some(f) => super::fraction(issues, &path, f),
            None => {
                issues.add(path, "input", "fraction must be numeric in [0, 1]");
                None
            }
        }
    };
    let good = read("goodFraction");
    let bad = read("badFraction");
    let miss = read("missFraction");
    let (Some(good), Some(bad), Some(miss)) = (good, bad, miss) else {
        return None;
    };
    if kind.gekisou() && (good > 0.0 || bad > 0.0 || miss > 0.0) {
        issues.add("goal.play", "input", "goodFraction, badFraction and missFraction apply only when Gekisou is off");
        return None;
    }
    if great + good + bad + miss > 1.0 + 1e-9 {
        issues.add("goal.play", "input", "greatFraction + goodFraction + badFraction + missFraction must not exceed 1");
        return None;
    }
    Some((good, bad, miss))
}

impl Pattern {
    fn parse(raw: &Value, kind: GoalKind, issues: &mut Issues) -> Option<Self> {
        let start = issues.0.len();
        for field in raw.as_object()?.keys() {
            if !matches!(
                field.as_str(),
                "kind"
                    | "greatFraction"
                    | "goodFraction"
                    | "badFraction"
                    | "missFraction"
                    | "justFraction"
                    | "missEvery"
                    | "frameRate"
                    | "cumulativeTiming"
            ) {
                issues.add(format!("goal.play.{field}"), "input", "field does not apply to pattern play");
            }
        }
        let mut share = |field: &str| {
            let path = format!("goal.play.{field}");
            match raw.get(field).and_then(Value::as_f64) {
                Some(value) => super::fraction(issues, &path, value),
                None => {
                    issues.add(path, "input", "pattern play requires an explicit numeric fraction in [0, 1]");
                    None
                }
            }
        };
        let great = share("greatFraction");
        let just = share("justFraction");
        if !kind.gekisou() && just.is_some_and(|value| value != 0.0) {
            issues.add("goal.play.justFraction", "input", "Gekisou off requires justFraction 0");
        }
        let miss_every = raw.get("missEvery").and_then(Value::as_u64);
        if miss_every.is_none() {
            issues.add(
                "goal.play.missEvery",
                "input",
                "pattern play requires an explicit nonnegative integer; 0 declares no Miss",
            );
        }
        let lower = great.and_then(|g| parse_lower_shares(raw, kind, g, issues));
        let frame_rate = parse_frame_rate(raw, kind, issues);
        let cumulative_timing = parse_cumulative_timing(raw, kind, issues);
        if issues.0.len() != start {
            return None;
        }
        let (good_fraction, bad_fraction, miss_fraction) = lower?;
        Some(Self {
            accuracy: Accuracy {
                great_fraction: great?,
                good_fraction,
                bad_fraction,
                miss_fraction,
                just_fraction: just?,
            },
            miss_every: miss_every?,
            options: PlayOptions { frame_rate: frame_rate?, cumulative_timing: cumulative_timing? },
        })
    }

    fn parse_accuracy_play(raw: &Value, kind: GoalKind, issues: &mut Issues) -> Option<Self> {
        let start = issues.0.len();
        for field in raw.as_object()?.keys() {
            if !matches!(
                field.as_str(),
                "greatFraction"
                    | "goodFraction"
                    | "badFraction"
                    | "missFraction"
                    | "justFraction"
                    | "frameRate"
                    | "cumulativeTiming"
            ) {
                issues.add(format!("goal.play.{field}"), "input", "field does not apply to accuracy play");
            }
        }
        let great = match raw.get("greatFraction") {
            None => Some(0.0),
            Some(v) => match v.as_f64() {
                Some(f) => super::fraction(issues, "goal.play.greatFraction", f),
                None => {
                    issues.add("goal.play.greatFraction", "input", "fraction must be numeric in [0, 1]");
                    None
                }
            },
        };
        let default_just = if kind.gekisou() { 1.0 } else { 0.0 };
        let just = match raw.get("justFraction") {
            None => Some(default_just),
            Some(v) => match v.as_f64() {
                Some(f) => super::fraction(issues, "goal.play.justFraction", f),
                None => {
                    issues.add("goal.play.justFraction", "input", "fraction must be numeric in [0, 1]");
                    None
                }
            },
        };
        if !kind.gekisou() && just.is_some_and(|v| v != 0.0) {
            issues.add("goal.play.justFraction", "input", "Gekisou off requires justFraction 0");
        }
        let lower = great.and_then(|g| parse_lower_shares(raw, kind, g, issues));
        let frame_rate = parse_frame_rate(raw, kind, issues);
        let cumulative_timing = parse_cumulative_timing(raw, kind, issues);
        if issues.0.len() != start {
            return None;
        }
        let (good_fraction, bad_fraction, miss_fraction) = lower?;
        Some(Self {
            accuracy: Accuracy {
                great_fraction: great?,
                good_fraction,
                bad_fraction,
                miss_fraction,
                just_fraction: just?,
            },
            miss_every: 0,
            options: PlayOptions { frame_rate: frame_rate?, cumulative_timing: cumulative_timing? },
        })
    }

    fn expand(
        self,
        data: &DeckData,
        kind: GoalKind,
        scene: Scenario,
        song_rules: Option<SongRulesOverride>,
        score_id: i64,
    ) -> Result<JudgementStream, Error> {
        let chart = data.chart(score_id)?;
        let dc = data.data_chart(score_id).ok_or_else(|| Error::Input("chart is absent".into()))?;
        let rule = if kind.gekisou() {
            let mut ctx = ournotes_sim::scenario::ResolvedContext::resolve(
                &data.master,
                scene,
                Some(score_id),
                &dc.fevers,
                Vec::new(),
            )?;
            if let Some(rules) = song_rules {
                ctx.apply_song_rules(rules, true)?;
            }
            Some(JustRule::new(&data.master, &ctx.gekisou)?)
        } else {
            None
        };
        let (mut stream, _) = JudgementStream::with_accuracy_at_fps(
            &chart,
            &dc.judgement_types,
            rule.as_ref(),
            self.accuracy,
            self.options.frame_rate,
        )?;
        if self.miss_every > 0 {
            for (index, row) in stream.judged.iter_mut().enumerate() {
                if (index as u64 + 1).is_multiple_of(self.miss_every) {
                    row[2] = 1;
                }
            }
        }
        Ok(stream)
    }
}

pub(super) fn parse(
    data: &DeckData,
    kind: GoalKind,
    scene: Option<Scenario>,
    song_rules: Option<SongRulesOverride>,
    score_id: Option<i64>,
    raw: &Value,
    issues: &mut Issues,
) -> Option<(PlayPolicy, Value, PlayOptions)> {
    let (stream, mut echo, path, options) = match raw.get("kind") {
        Some(val) => match val.as_str() {
            Some("pattern") => {
                let pattern = Pattern::parse(raw, kind, issues)?;
                let stream = match pattern.expand(data, kind, scene?, song_rules, score_id?) {
                    Ok(stream) => stream,
                    Err(error) => {
                        issues.0.push(super::issue("goal.play", error));
                        return None;
                    }
                };
                let mut e = json!({
                    "kind": "pattern",
                    "greatFraction": pattern.accuracy.great_fraction,
                    "justFraction": pattern.accuracy.just_fraction,
                    "missEvery": pattern.miss_every,
                    "accuracyBeforeMisses": true,
                });
                if pattern.accuracy.good_fraction > 0.0 {
                    e["goodFraction"] = json!(pattern.accuracy.good_fraction);
                }
                if pattern.accuracy.bad_fraction > 0.0 {
                    e["badFraction"] = json!(pattern.accuracy.bad_fraction);
                }
                if pattern.accuracy.miss_fraction > 0.0 {
                    e["missFraction"] = json!(pattern.accuracy.miss_fraction);
                }
                if pattern.options.frame_rate != THEORETICAL_FPS {
                    e["frameRate"] = json!(pattern.options.frame_rate);
                }
                if let Some(mode) = pattern.options.cumulative_timing {
                    e["cumulativeTiming"] = json!(match mode {
                        CumulativeTimingMode::Best => "best",
                        CumulativeTimingMode::Worst => "worst",
                    });
                }
                (stream, e, "goal.play", pattern.options)
            }
            Some("stream") => {
                if raw.get("stream").is_none_or(Value::is_null) {
                    issues.add("goal.play.stream", "input", "explicit play requires a complete judgement stream");
                    return None;
                }
                match serde_json::from_value::<PlayPolicy>(raw.clone()) {
                    Ok(PlayPolicy::Stream { stream }) => {
                        (stream, json!({"kind":"stream"}), "goal.play.stream", PlayOptions::default())
                    }
                    Ok(_) => unreachable!("stream kind checked"),
                    Err(error) => {
                        issues.add("goal.play.stream", "input", error.to_string());
                        return None;
                    }
                }
            }
            _ => {
                issues.add("goal.play.kind", "input", "explicit play requires kind pattern or stream");
                return None;
            }
        },
        None => {
            if !raw.is_object() {
                issues.add("goal.play", "input", "goal.play must be a JSON object");
                return None;
            }
            let pattern = Pattern::parse_accuracy_play(raw, kind, issues)?;
            let stream = match pattern.expand(data, kind, scene?, song_rules, score_id?) {
                Ok(stream) => stream,
                Err(error) => {
                    issues.0.push(super::issue("goal.play", error));
                    return None;
                }
            };
            let mut e = json!({
                "greatFraction": pattern.accuracy.great_fraction,
                "justFraction": pattern.accuracy.just_fraction,
            });
            if pattern.accuracy.good_fraction > 0.0 {
                e["goodFraction"] = json!(pattern.accuracy.good_fraction);
            }
            if pattern.accuracy.bad_fraction > 0.0 {
                e["badFraction"] = json!(pattern.accuracy.bad_fraction);
            }
            if pattern.accuracy.miss_fraction > 0.0 {
                e["missFraction"] = json!(pattern.accuracy.miss_fraction);
            }
            if pattern.options.frame_rate != THEORETICAL_FPS {
                e["frameRate"] = json!(pattern.options.frame_rate);
            }
            if let Some(mode) = pattern.options.cumulative_timing {
                e["cumulativeTiming"] = json!(match mode {
                    CumulativeTimingMode::Best => "best",
                    CumulativeTimingMode::Worst => "worst",
                });
            }
            (stream, e, "goal.play", pattern.options)
        }
    };
    if let (Some(scene), Some(score_id)) = (scene, score_id)
        && let Err(error) = super::complete_stream(data, kind, scene, song_rules, score_id, &stream)
    {
        issues.0.push(super::issue(path, error));
        return None;
    }
    echo["complete"] = json!(true);
    echo["frames"] = json!(stream.frames.len());
    echo["judged"] = json!(stream.judged.len());
    for (name, grade) in [("misses", 1), ("bads", 2), ("goods", 3), ("greats", 4), ("perfects", 5), ("justs", 6)] {
        let count = stream.judged.iter().filter(|row| row[2] == grade).count();
        if count > 0 || matches!(name, "misses" | "greats" | "perfects" | "justs") {
            echo[name] = json!(count);
        }
    }
    echo["meaning"] =
        json!("declared complete play before skill conversion; terminal life is not survival probability");
    Some((PlayPolicy::Stream { stream }, echo, options))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ournotes_sim::data::DataChart;
    use ournotes_sim::live::skip::ChartNote;
    use ournotes_sim::master::Master;

    fn data() -> DeckData {
        let tables = json!({
            "MasterLiveSettings":[
                {"_id":1,"_key":"note_score_adjustment_factor","_value":"3"},
                {"_id":2,"_key":"note_score_life_onus_factor","_value":"0.5"}],
            "MasterLiveNoteParameter":[{"_id":1,"_noteOperateType":1,"_scorePercent":100}],
            "MasterLiveJudgementTiming":[{"_id":1,"_noteJudgementType":1,"_noteSimulateJudgement":6}],
            "MasterLiveMusic":[{"_id":10,"_expertID":1004,"_gekisouMission1":3,
                "_gekisouMission2":1,"_gekisouMission3":1}],
            "MasterLiveMusicScore":[{"_id":1004,"_level":20}],
            "MasterArenaLeagueRegulation":[{"_id":20,"_leagueId":1,"_gekisouMission1":3}],
            "MasterChallengeMusic":[{"_id":30,"_liveMusicId":10}],
            "MasterTryMusic":[{"_id":40,"_eventId":8,"_liveMusicId":10}]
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
        DeckData {
            provenance: Value::Null,
            sha256: None,
            master,
            charts: vec![DataChart {
                score_id: 1004,
                asset_key: String::new(),
                asset_sha256: String::new(),
                notes: vec![(4, 300, 1), (2, 200, 1), (1, 200, 1), (5, 500, 1), (3, 250, 1), (99, 10000, 0)]
                    .into_iter()
                    .map(|(id, time_ms, note_type)| ChartNote { id, time_ms, note_type })
                    .collect(),
                judgement_types: vec![1, 1, 1, 2, 1, 1],
                skill_event_ms: vec![14000],
                fevers: vec![(150, 16000)],
            }],
        }
    }

    fn pattern(great: f64, just: f64, miss_every: u64) -> Value {
        json!({"kind":"pattern","greatFraction":great,"justFraction":just,"missEvery":miss_every})
    }

    #[test]
    fn pattern_matches_native_accuracy_then_overrides_every_nth_judged_note() {
        let data = data();
        for (kind, scene, just) in [
            (GoalKind::FreeLive, Scenario::Free(10), 0.0),
            (GoalKind::ChallengeLive, Scenario::Challenge(30), 0.0),
            (GoalKind::TryLive, Scenario::Try(40), 0.0),
            (GoalKind::MissionLive, Scenario::Mission(10), 0.5),
            (GoalKind::BattleLive, Scenario::Battle(10), 0.5),
            (GoalKind::ArenaLive, Scenario::Arena { live_music_id: 10, regulation_id: 20 }, 0.5),
        ] {
            let chart = data.chart(1004).unwrap();
            let dc = data.data_chart(1004).unwrap();
            let rule = kind.gekisou().then(|| {
                JustRule::new(
                    &data.master,
                    &ournotes_sim::live::full::GekisouSetup { fevers: dc.fevers.clone(), missions: vec![3, 1, 1] },
                )
                .unwrap()
            });
            let (base, _) =
                JudgementStream::with_accuracy(&chart, &dc.judgement_types, rule.as_ref(), Accuracy::new(0.4, just))
                    .unwrap();
            assert_eq!(base.judged.iter().map(|row| row[1]).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
            for every in [0, 1, 2, 6, u64::MAX] {
                let mut issues = Issues(vec![]);
                let (policy, echo, _) =
                    parse(&data, kind, Some(scene), None, Some(1004), &pattern(0.4, just, every), &mut issues).unwrap();
                assert!(issues.0.is_empty(), "{:?}", issues.0);
                let PlayPolicy::Stream { stream } = policy else { panic!("expanded once to stream") };
                let mut expected = base.clone();
                for (index, row) in expected.judged.iter_mut().enumerate() {
                    if every != 0 && (index as u64 + 1).is_multiple_of(every) {
                        row[2] = 1;
                    }
                }
                assert_eq!(stream, expected);
                assert_eq!(echo["misses"].as_u64().unwrap(), 5u64.checked_div(every).unwrap_or(0));
                assert_eq!(echo["judged"], 5);
                assert!(echo["frames"].as_u64().unwrap() > 0);
                assert_eq!(echo["kind"], "pattern");
                assert_eq!(echo["missEvery"], every);
                assert!(echo.get("stream").is_none());
                assert!(stream.frames.last().unwrap() >= &14000);
                if kind.gekisou() {
                    assert!(stream.frames.last().unwrap() > &16000);
                }
            }
        }
    }

    #[test]
    fn pattern_requires_each_explicit_valid_field_and_rejects_unknown_fields() {
        for field in ["greatFraction", "justFraction", "missEvery"] {
            for value in [None, Some(Value::Null), Some(json!("0")), Some(json!(false)), Some(json!(-1))] {
                let mut raw = pattern(0.0, 0.0, 0);
                if let Some(value) = value {
                    raw[field] = value;
                } else {
                    raw.as_object_mut().unwrap().remove(field);
                }
                let mut issues = Issues(vec![]);
                assert!(Pattern::parse(&raw, GoalKind::FreeLive, &mut issues).is_none());
                assert!(issues.0.iter().any(|issue| issue.path == format!("goal.play.{field}")));
            }
        }
        for (field, value) in [
            ("greatFraction", json!(1.01)),
            ("justFraction", json!(1.01)),
            ("missEvery", json!(1.5)),
            ("missEvery", json!(1.0)),
            ("extra", json!(0)),
            ("stream", json!({})),
        ] {
            let mut raw = pattern(0.0, 0.0, 0);
            raw[field] = value;
            let mut issues = Issues(vec![]);
            assert!(Pattern::parse(&raw, GoalKind::FreeLive, &mut issues).is_none());
            assert!(issues.0.iter().any(|issue| issue.path == format!("goal.play.{field}")));
        }
        for fraction in [0.0, 1.0] {
            let mut issues = Issues(vec![]);
            assert!(Pattern::parse(&pattern(fraction, fraction, 0), GoalKind::MissionLive, &mut issues).is_some());
        }
        let mut issues = Issues(vec![]);
        assert!(Pattern::parse(&pattern(0.0, 1.0, 0), GoalKind::FreeLive, &mut issues).is_none());
        assert_eq!(issues.0[0].path, "goal.play.justFraction");
    }

    #[test]
    fn formal_request_accepts_pattern_life_and_preserves_stream_and_conflict_validation() {
        let data = data();
        let mut request = json!({"format":super::super::REQUEST_FORMAT,
            "goal":{"kind":"freeLive","musicId":10,"difficulty":"expert","play":pattern(0.4,0.0,2)},
            "metric":{"kind":"scoreAndLife","threshold":1,"minFinalLife":1}});
        let parse_request = |raw: Value| {
            let mut issues = Issues(vec![]);
            let parsed = super::super::parse_request(&data, serde_json::from_value(raw).unwrap(), &mut issues);
            (parsed, issues)
        };
        let (parsed, issues) = parse_request(request.clone());
        assert!(issues.0.is_empty(), "{:?}", issues.0);
        let parsed = parsed.unwrap();
        assert_eq!(parsed.goal["play"]["kind"], "pattern");
        assert_eq!(parsed.goal["play"]["misses"], 2);
        assert_eq!(parsed.goal["play"]["greatFraction"], 0.4);
        assert!(parsed.goal.get("accuracy").is_none());
        let crate::types::Execution::Live { play: PlayPolicy::Stream { stream }, .. } = parsed.search.execution else {
            panic!("stream expected")
        };
        request["goal"]["play"] = json!({"kind":"stream","stream":stream});
        let (parsed, issues) = parse_request(request.clone());
        assert!(issues.0.is_empty(), "{:?}", issues.0);
        assert_eq!(parsed.unwrap().goal["play"]["misses"], 2);
        request["goal"]["play"] = pattern(0.0, 0.0, 0);
        request["goal"]["accuracy"] = json!({"greatFraction":0.0,"justFraction":0.0});
        let (_, issues) = parse_request(request.clone());
        assert!(issues.0.iter().any(|issue| issue.path == "goal.accuracy"));
        request["goal"].as_object_mut().unwrap().remove("accuracy");
        request["goal"]["play"]["kind"] = json!("unknown");
        let (_, issues) = parse_request(request);
        assert!(issues.0.iter().any(|issue| issue.path == "goal.play.kind"));
        let caps = super::super::capabilities();
        assert_eq!(caps["patternPlay"]["accuracyBeforeMisses"], true);
        assert_eq!(caps["patternPlay"]["survivalProbability"], false);
    }
}
