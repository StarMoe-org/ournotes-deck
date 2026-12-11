//! Team growth / upgrade-gain evaluation (`moenotes.deck-growth/1`).
//!
//! Evaluates a fixed 5-member team (leader first in `team.members[0]`) against a recommendation
//! request and measures the exact metric, score, and power gain from upgrading each member
//! (level, awake, rank, live/gekisou skill, full cap) and each equipped Snap (level, rank, full cap).

use crate::clock::Instant;
use crate::recommendation::multi_song::build_target_search_request;
use crate::recommendation::parse::{Issues, Parsed, parse_request};
use crate::recommendation::results::{exact, status_of};
use crate::recommendation::wire::RequestWire;
use crate::recommendation::{GoalKind, ORDERS, SongRef, Status};
use crate::types::{Aggregation, Metric, RecommendedDeck};
use ournotes_sim::Error;
use ournotes_sim::account::AccountInput;
use ournotes_sim::cards::Roster;
use ournotes_sim::data::DeckData;
use ournotes_sim::master::Master;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Ordering;

pub const GROWTH_FORMAT: &str = "moenotes.deck-growth/1";

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrowthTeamInput {
    members: Vec<i64>,
    snaps: Vec<Option<i64>>,
    #[serde(default)]
    song: Option<SongRef>,
    #[serde(default)]
    aggregate_songs: Option<Vec<SongRef>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrowthMetricSnapshot {
    pub primary: f64,
    pub score: Option<f64>,
    pub power: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lex_vector: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orders: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrowthScenario {
    pub slot: usize,
    pub kind: &'static str,
    pub card_id: i64,
    pub action: &'static str,
    pub target: &'static str,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub after: GrowthMetricSnapshot,
    pub primary_gain: f64,
    pub score_gain: f64,
    pub power_gain: i32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrowthCardState {
    pub slot: usize,
    pub kind: &'static str,
    pub card_id: i64,
    pub status: &'static str,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrowthReport {
    pub format: &'static str,
    pub status: &'static str,
    pub metric_kind: String,
    pub baseline: Option<GrowthMetricSnapshot>,
    pub scenarios: Vec<GrowthScenario>,
    pub cards: Vec<GrowthCardState>,
    pub elapsed_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn error_report(status: &'static str, metric_kind: String, start: Instant, message: Option<String>) -> String {
    let report = GrowthReport {
        format: GROWTH_FORMAT,
        status,
        metric_kind,
        baseline: None,
        scenarios: Vec::new(),
        cards: Vec::new(),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        message,
    };
    serde_json::to_string(&report).unwrap_or_else(|_| {
        r#"{"format":"moenotes.deck-growth/1","status":"invalid","metricKind":"power","baseline":null,"scenarios":[],"cards":[],"elapsedMs":0}"#.into()
    })
}

fn fraction_f64(f: &crate::types::Fraction) -> Option<f64> {
    let (n, d) = exact(f).ok()?;
    Some(n as f64 / d as f64)
}

fn read_metric_snapshot(parsed: &Parsed, deck: &RecommendedDeck) -> GrowthMetricSnapshot {
    let max_agg = parsed.search.aggregation == Aggregation::Maximum && parsed.kind.live();
    let power = deck.power;
    let score = if parsed.kind == GoalKind::Power {
        None
    } else if parsed.kind == GoalKind::Skip {
        deck.expected_score.as_ref().and_then(fraction_f64)
    } else if max_agg {
        deck.best_order
            .as_ref()
            .map(|b| f64::from(b.score))
            .or_else(|| deck.score_interval.as_ref().map(|iv| iv.lower_f64()))
    } else {
        deck.expected_score
            .as_ref()
            .and_then(fraction_f64)
            .or_else(|| deck.score_interval.as_ref().map(|iv| iv.lower_f64()))
    };

    let mut lex_vector = None;
    let mut orders_denom = None;

    let primary = match &parsed.search.metric {
        Metric::Power => f64::from(power),
        Metric::Score => score.unwrap_or(0.0),
        Metric::Combined { .. } => {
            if let Some(levels) = &deck.level_payoffs {
                // Convert each level fraction to a common denominator so compare_lex stays exact.
                let parsed_fracs: Vec<(i128, u128)> =
                    levels.iter().filter_map(|f| exact(f).ok()).collect();
                if !parsed_fracs.is_empty() {
                    let common = parsed_fracs.iter().map(|&(_, d)| d).max().unwrap_or(1);
                    let vec: Vec<String> = parsed_fracs
                        .iter()
                        .map(|&(n, d)| {
                            if d == common {
                                n.to_string()
                            } else {
                                let scaled = n.saturating_mul((common / d.max(1)) as i128);
                                scaled.to_string()
                            }
                        })
                        .collect();
                    lex_vector = Some(vec);
                    orders_denom = u64::try_from(common).ok().or(Some(ORDERS as u64));
                    parsed_fracs[0].0 as f64 / parsed_fracs[0].1 as f64
                } else {
                    deck.objective_value
                        .as_ref()
                        .or(deck.expected_payoff.as_ref())
                        .and_then(fraction_f64)
                        .unwrap_or(0.0)
                }
            } else {
                deck.objective_value
                    .as_ref()
                    .or(deck.expected_payoff.as_ref())
                    .and_then(fraction_f64)
                    .or_else(|| deck.payoff_interval.as_ref().map(|iv| iv.lower_f64()))
                    .unwrap_or(0.0)
            }
        }
        _ => {
            if max_agg {
                deck.objective_value
                    .as_ref()
                    .and_then(fraction_f64)
                    .or_else(|| deck.payoff_interval.as_ref().map(|iv| iv.lower_f64()))
                    .unwrap_or(0.0)
            } else {
                deck.expected_payoff
                    .as_ref()
                    .and_then(fraction_f64)
                    .or_else(|| deck.payoff_interval.as_ref().map(|iv| iv.lower_f64()))
                    .unwrap_or(0.0)
            }
        }
    };

    GrowthMetricSnapshot { primary, score, power, lex_vector, orders: orders_denom }
}

fn compare_lex(a: &GrowthMetricSnapshot, b: &GrowthMetricSnapshot) -> Ordering {
    let (Some(la), Some(lb), Some(oa), Some(ob)) = (&a.lex_vector, &b.lex_vector, a.orders, b.orders) else {
        return Ordering::Equal;
    };
    let oa = i128::from(oa);
    let ob = i128::from(ob);
    for (sa, sb) in la.iter().zip(lb.iter()) {
        if let (Ok(na), Ok(nb)) = (sa.parse::<i128>(), sb.parse::<i128>())
            && let (Some(lhs), Some(rhs)) = (na.checked_mul(ob), nb.checked_mul(oa))
            && lhs != rhs
        {
            return lhs.cmp(&rhs);
        }
    }
    Ordering::Equal
}

fn eval_fixed_roster(
    data: &DeckData,
    roster: &Roster,
    parsed: &Parsed,
    phys_members: [i64; 5],
    phys_snaps: [Option<i64>; 5],
) -> Result<GrowthMetricSnapshot, Error> {
    if parsed.targets.len() > 1 {
        let mut sum_score = 0.0f64;
        let mut sum_power = 0i64;
        for target in &parsed.targets {
            let req = build_target_search_request(data, parsed, target, None, Vec::new())?;
            let out = crate::auxiliary::evaluate_fixed(data, roster, &req, phys_members, phys_snaps)?;
            let deck = out
                .results
                .first()
                .ok_or_else(|| Error::Domain("growth evaluation returned no deck".into()))?;
            let snap = read_metric_snapshot(parsed, deck);
            sum_score += snap.score.unwrap_or(snap.primary);
            sum_power += i64::from(snap.power);
        }
        let n = parsed.targets.len() as f64;
        let mean = sum_score / n;
        return Ok(GrowthMetricSnapshot {
            primary: mean,
            score: Some(mean),
            power: (sum_power / parsed.targets.len() as i64) as i32,
            lex_vector: None,
            orders: None,
        });
    }
    let out = crate::auxiliary::evaluate_fixed(data, roster, &parsed.search, phys_members, phys_snaps)?;
    let deck = out
        .results
        .first()
        .ok_or_else(|| Error::Domain("growth evaluation returned no deck".into()))?;
    Ok(read_metric_snapshot(parsed, deck))
}

/// Pin a request JSON object to the fixed team's song(s) and cleared exclusion/threshold constraints.
fn pin_request_json(
    master: &Master,
    raw_req: &Value,
    team: &GrowthTeamInput,
) -> Result<(RequestWire, String), String> {
    let mut val = raw_req.clone();
    let obj = val.as_object_mut().ok_or_else(|| "request must be a JSON object".to_string())?;
    let goal_kind = obj
        .get("goal")
        .and_then(|g| g.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("power")
        .to_string();
    let metric_kind = obj
        .get("metric")
        .and_then(|m| m.get("kind"))
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| if goal_kind == "power" { "power".into() } else { "score".into() });
    let goal = obj
        .get_mut("goal")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "request.goal must be an object".to_string())?;

    goal.remove("musicIds");
    goal.remove("challengeMusicIds");
    goal.remove("tryMusicIds");
    goal.remove("multiSong");
    goal.remove("minComboBonus");
    goal.remove("minJustWindowMs");
    goal.remove("justWindow");
    if let Some(arena) = goal.get_mut("arena").and_then(Value::as_object_mut)
        && arena.get("objective").and_then(Value::as_str) == Some("sections")
    {
        arena.remove("objective");
        arena.remove("maxBaseLoss");
    }

    if let Some(agg_songs) = team.aggregate_songs.as_ref().filter(|v| !v.is_empty())
        && goal_kind != "power"
    {
        if goal_kind == "arenaLive" && goal.get("arena").is_some() {
            if let Some(arena) = goal.get_mut("arena").and_then(Value::as_object_mut) {
                arena.insert("mode".into(), json!("shared"));
            }
            goal.insert("songs".into(), json!(agg_songs));
            goal.remove("musicId");
            goal.remove("difficulty");
        } else if agg_songs.len() == 1 {
            goal.insert("musicId".into(), json!(agg_songs[0].music_id));
            goal.insert("difficulty".into(), json!(agg_songs[0].difficulty));
        } else {
            goal.insert("multiSong".into(), json!("mean"));
            goal.insert("difficulty".into(), json!(agg_songs[0].difficulty));
            if goal_kind == "challengeLive" {
                let cids: Vec<i64> = agg_songs
                    .iter()
                    .filter_map(|s| master.challenge_musics.iter().find(|r| r.live_music_id == s.music_id).map(|r| r.id))
                    .collect();
                goal.insert("challengeMusicIds".into(), json!(cids));
                goal.remove("challengeMusicId");
            } else if goal_kind == "tryLive" {
                let tids: Vec<i64> = agg_songs
                    .iter()
                    .filter_map(|s| master.try_musics.iter().find(|r| r.live_music_id == s.music_id).map(|r| r.id))
                    .collect();
                goal.insert("tryMusicIds".into(), json!(tids));
                goal.remove("tryMusicId");
            } else {
                let mids: Vec<i64> = agg_songs.iter().map(|s| s.music_id).collect();
                goal.insert("musicIds".into(), json!(mids));
                goal.remove("musicId");
            }
        }
    } else if let Some(song) = &team.song
        && goal_kind != "power"
    {
        if goal_kind == "arenaLive" && goal.get("arena").is_some() {
            if let Some(arena) = goal.get_mut("arena").and_then(Value::as_object_mut) {
                arena.insert("mode".into(), json!("individual"));
            }
            goal.remove("songs");
            goal.insert("musicId".into(), json!(song.music_id));
            goal.insert("difficulty".into(), json!(song.difficulty));
        } else if goal_kind == "challengeLive"
            || (goal_kind == "skip" && goal.contains_key("challengeMusicId"))
        {
            if let Some(row) = master.challenge_musics.iter().find(|r| r.live_music_id == song.music_id) {
                goal.insert("challengeMusicId".into(), json!(row.id));
            }
            goal.insert("difficulty".into(), json!(song.difficulty));
        } else if goal_kind == "tryLive" || (goal_kind == "skip" && goal.contains_key("tryMusicId")) {
            if let Some(row) = master.try_musics.iter().find(|r| r.live_music_id == song.music_id) {
                goal.insert("tryMusicId".into(), json!(row.id));
            }
            goal.insert("difficulty".into(), json!(song.difficulty));
        } else {
            goal.insert("musicId".into(), json!(song.music_id));
            goal.insert("difficulty".into(), json!(song.difficulty));
        }
    }

    let bindings: Vec<Value> = team
        .members
        .iter()
        .zip(team.snaps.iter())
        .map(|(&m, &s)| json!([m, s]))
        .collect();
    let include_snaps: Vec<i64> = team.snaps.iter().filter_map(|&s| s).collect();
    obj.insert(
        "constraints".into(),
        json!({
            "leader": team.members[0],
            "includeMembers": team.members,
            "includeSnaps": include_snaps,
            "excludeMembers": [],
            "excludeSnaps": [],
            "noSnaps": include_snaps.is_empty(),
            "bindings": bindings,
        }),
    );
    obj.insert("k".into(), json!(1));
    obj.insert("limits".into(), json!({ "timeLimitMs": null }));

    let wire = serde_json::from_value::<RequestWire>(val).map_err(|e| e.to_string())?;
    Ok((wire, metric_kind))
}

fn max_member_level_in_group(master: &Master, group: i64) -> i64 {
    master.member_card_levels.iter().filter(|r| r.group == group).map(|r| r.level).max().unwrap_or(1)
}

fn max_snap_level_in_group(master: &Master, group: i64) -> i64 {
    master.support_card_levels.iter().filter(|r| r.group == group).map(|r| r.level).max().unwrap_or(1)
}

/// Evaluate all single-step, cap, and full-upgrade growth scenarios for a fixed team.
///
/// `team_json` expects `{ members: [leader, m1, m2, m3, m4], snaps: [s0, s1, s2, s3, s4], song?, aggregateSongs? }`.
/// Returns a JSON string in `moenotes.deck-growth/1` format.
pub fn evaluate_growth(data: &DeckData, account_json: &str, request_json: &str, team_json: &str) -> String {
    let start = Instant::now();
    let raw_req: Value = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return error_report("invalid", "power".into(), start, Some(format!("request: {e}"))),
    };
    let team: GrowthTeamInput = match serde_json::from_str(team_json) {
        Ok(t) => t,
        Err(e) => return error_report("invalid", "power".into(), start, Some(format!("team: {e}"))),
    };
    if team.members.len() != 5
        || team.snaps.len() != 5
        || team.members.iter().any(|&id| id <= 0)
        || team.snaps.iter().any(|s| s.is_some_and(|id| id <= 0))
    {
        return error_report("invalid", "power".into(), start, Some("team requires 5 members and 5 snap slots".into()));
    }

    let (wire, metric_kind) = match pin_request_json(&data.master, &raw_req, &team) {
        Ok(ok) => ok,
        Err(msg) => return error_report("invalid", "power".into(), start, Some(msg)),
    };
    let account = match AccountInput::from_json(account_json) {
        Ok(a) => a,
        Err(e) => return error_report("invalid", metric_kind, start, Some(e.to_string())),
    };
    let mut issues = Issues(Vec::new());
    let parsed = parse_request(data, wire, &mut issues);
    let Some(parsed) = parsed else {
        let msg = issues.0.first().map(|i| i.message.clone());
        return error_report("invalid", metric_kind, start, msg);
    };
    let resolution = account.resolve(data, crate::account::goal_of(&parsed.search.execution), &parsed.exclusions);
    let mut all_errors = issues.0;
    all_errors.extend(resolution.errors);
    let status = status_of(&resolution.missing, &all_errors);
    let Some(resolved) = resolution.resolved else {
        let st = match status {
            Status::Incomplete => "incomplete",
            _ => "invalid",
        };
        let msg = all_errors.first().or_else(|| resolution.missing.first()).map(|i| i.message.clone());
        return error_report(st, metric_kind, start, msg);
    };
    if status != Status::Ok {
        let st = if status == Status::Incomplete { "incomplete" } else { "invalid" };
        let msg = all_errors.first().map(|i| i.message.clone());
        return error_report(st, metric_kind, start, msg);
    }

    // Apply custom eventEffects override if present.
    let owned_data;
    let effective_data: &DeckData = if let Some((ev_id, rows)) = parsed.custom_event_effects.clone() {
        owned_data = DeckData {
            provenance: data.provenance.clone(),
            sha256: data.sha256.clone(),
            master: data.master.with_replaced_event_effects(ev_id, rows),
            charts: data.charts.clone(),
        };
        &owned_data
    } else {
        data
    };

    let base_roster = resolved.roster();
    // Verify all team members & snaps exist in the resolved roster.
    for &mid in &team.members {
        if !base_roster.members.iter().any(|m| m.id == mid) {
            return error_report("invalid", metric_kind, start, Some(format!("member card {mid} not in account")));
        }
    }
    for sid in team.snaps.iter().flatten() {
        if !base_roster.snaps.iter().any(|s| s.id == *sid) {
            return error_report("invalid", metric_kind, start, Some(format!("snap {sid} not in account")));
        }
    }

    // Physical layout: team.members[0] is leader -> slot 2!
    let phys_members = [team.members[1], team.members[2], team.members[0], team.members[3], team.members[4]];
    let phys_snaps = [team.snaps[1], team.snaps[2], team.snaps[0], team.snaps[3], team.snaps[4]];

    let baseline = match eval_fixed_roster(effective_data, base_roster, &parsed, phys_members, phys_snaps) {
        Ok(snap) => snap,
        Err(e) => return error_report("invalid", metric_kind, start, Some(e.to_string())),
    };

    let master = &effective_data.master;
    let power_or_skip = matches!(parsed.kind, GoalKind::Power | GoalKind::Skip);
    let gekisou_goal = parsed.kind.gekisou();
    let mut scenarios: Vec<GrowthScenario> = Vec::new();
    let mut cards: Vec<GrowthCardState> = Vec::new();

    let mut push_scenario = |slot: usize,
                             kind: &'static str,
                             card_id: i64,
                             action: &'static str,
                             target: &'static str,
                             from: Option<i64>,
                             to: Option<i64>,
                             mutated: &Roster| {
        if let Ok(after) = eval_fixed_roster(effective_data, mutated, &parsed, phys_members, phys_snaps) {
            let primary_gain = after.primary - baseline.primary;
            let score_gain = after.score.unwrap_or(0.0) - baseline.score.unwrap_or(0.0);
            let power_gain = after.power - baseline.power;
            scenarios.push(GrowthScenario {
                slot,
                kind,
                card_id,
                action,
                target,
                from,
                to,
                after,
                primary_gain,
                score_gain,
                power_gain,
            });
        }
    };

    for slot in 0..5 {
        let mid = team.members[slot];
        if let Some(m_idx) = base_roster.members.iter().position(|m| m.id == mid)
            && let Some(m_row) = master.member_card(mid)
        {
            let owned = &base_roster.members[m_idx];
            let cur_level = owned
                .level
                .or_else(|| master.member_level_by_exp(m_row.level_group, owned.exp.unwrap_or(0)).map(|r| r.level))
                .unwrap_or(1);
            let cur_awake = owned.awake;
            let cur_rank = owned.rank;
            let cur_live_lv = owned.live_skill_level;
            let cur_gek_lv = owned.gekisou_skill_level;

            let max_awake = master
                .member_card_awakes
                .iter()
                .filter(|r| r.group == m_row.awake_group)
                .map(|r| r.awake_count)
                .max()
                .unwrap_or(cur_awake.max(1));
            let max_rank = master
                .member_card_ranks
                .iter()
                .filter(|r| r.group == m_row.rank_group)
                .map(|r| r.rank)
                .max()
                .unwrap_or(cur_rank.max(1));
            let group_level_max = max_member_level_in_group(master, m_row.level_group);
            let level_limit_for = |awake_stage: i64| -> i64 {
                master
                    .member_card_level_limits
                    .iter()
                    .find(|r| r.rarity == m_row.rarity && r.awake_count == awake_stage)
                    .map(|r| r.limit_level)
                    .unwrap_or(90)
                    .min(group_level_max)
            };
            let max_level = level_limit_for(max_awake);
            let max_live_skill = master
                .live_skill_effects
                .iter()
                .filter(|r| r.live_skill_id == m_row.live_skill_id)
                .map(|r| r.level)
                .max()
                .unwrap_or(cur_live_lv.max(1));
            let max_gek_skill = master
                .gekisou_skill_effects
                .iter()
                .filter(|r| r.skill_id == m_row.gekisou_skill_id)
                .map(|r| r.level)
                .max()
                .unwrap_or(cur_gek_lv.max(1));

            let current_level_cap = level_limit_for(cur_awake);
            if cur_level < current_level_cap {
                let mut r1 = base_roster.clone();
                r1.members[m_idx].level = Some(cur_level + 1);
                r1.members[m_idx].exp = None;
                push_scenario(slot, "member", mid, "level", "step", Some(cur_level), Some(cur_level + 1), &r1);
                if cur_level + 1 < current_level_cap {
                    let mut rc = base_roster.clone();
                    rc.members[m_idx].level = Some(current_level_cap);
                    rc.members[m_idx].exp = None;
                    push_scenario(
                        slot,
                        "member",
                        mid,
                        "levelCap",
                        "cap",
                        Some(cur_level),
                        Some(current_level_cap),
                        &rc,
                    );
                }
            }
            if cur_awake < max_awake {
                let mut r1 = base_roster.clone();
                r1.members[m_idx].awake = cur_awake + 1;
                push_scenario(slot, "member", mid, "awake", "step", Some(cur_awake), Some(cur_awake + 1), &r1);
                if cur_awake + 1 < max_awake {
                    let mut rc = base_roster.clone();
                    rc.members[m_idx].awake = max_awake;
                    push_scenario(slot, "member", mid, "awakeCap", "cap", Some(cur_awake), Some(max_awake), &rc);
                }
            }
            if cur_rank < max_rank {
                let mut r1 = base_roster.clone();
                r1.members[m_idx].rank = cur_rank + 1;
                push_scenario(slot, "member", mid, "rank", "step", Some(cur_rank), Some(cur_rank + 1), &r1);
                if cur_rank + 1 < max_rank {
                    let mut rc = base_roster.clone();
                    rc.members[m_idx].rank = max_rank;
                    push_scenario(slot, "member", mid, "rankCap", "cap", Some(cur_rank), Some(max_rank), &rc);
                }
            }
            if !power_or_skip && !gekisou_goal && cur_live_lv < max_live_skill {
                let mut r1 = base_roster.clone();
                r1.members[m_idx].live_skill_level = cur_live_lv + 1;
                push_scenario(
                    slot,
                    "member",
                    mid,
                    "liveSkillLevel",
                    "step",
                    Some(cur_live_lv),
                    Some(cur_live_lv + 1),
                    &r1,
                );
                if cur_live_lv + 1 < max_live_skill {
                    let mut rc = base_roster.clone();
                    rc.members[m_idx].live_skill_level = max_live_skill;
                    push_scenario(
                        slot,
                        "member",
                        mid,
                        "liveSkillCap",
                        "cap",
                        Some(cur_live_lv),
                        Some(max_live_skill),
                        &rc,
                    );
                }
            }
            if !power_or_skip && gekisou_goal && cur_gek_lv < max_gek_skill {
                let mut r1 = base_roster.clone();
                r1.members[m_idx].gekisou_skill_level = cur_gek_lv + 1;
                push_scenario(
                    slot,
                    "member",
                    mid,
                    "gekisouSkillLevel",
                    "step",
                    Some(cur_gek_lv),
                    Some(cur_gek_lv + 1),
                    &r1,
                );
                if cur_gek_lv + 1 < max_gek_skill {
                    let mut rc = base_roster.clone();
                    rc.members[m_idx].gekisou_skill_level = max_gek_skill;
                    push_scenario(
                        slot,
                        "member",
                        mid,
                        "gekisouSkillCap",
                        "cap",
                        Some(cur_gek_lv),
                        Some(max_gek_skill),
                        &rc,
                    );
                }
            }

            let already_full = cur_awake >= max_awake
                && cur_level >= max_level
                && cur_rank >= max_rank
                && (power_or_skip
                    || if gekisou_goal { cur_gek_lv >= max_gek_skill } else { cur_live_lv >= max_live_skill });
            if !already_full {
                let mut rf = base_roster.clone();
                rf.members[m_idx].awake = max_awake;
                rf.members[m_idx].level = Some(max_level);
                rf.members[m_idx].exp = None;
                rf.members[m_idx].rank = max_rank;
                if !power_or_skip && !gekisou_goal {
                    rf.members[m_idx].live_skill_level = max_live_skill;
                }
                if !power_or_skip && gekisou_goal {
                    rf.members[m_idx].gekisou_skill_level = max_gek_skill;
                }
                push_scenario(slot, "member", mid, "full", "full", None, None, &rf);
            }
            cards.push(GrowthCardState {
                slot,
                kind: "member",
                card_id: mid,
                status: if already_full { "atCap" } else { "upgradable" },
            });
        }

        if let Some(sid) = team.snaps[slot]
            && let Some(s_idx) = base_roster.snaps.iter().position(|s| s.id == sid)
            && let Some(s_row) = master.support_card(sid)
        {
            let owned = &base_roster.snaps[s_idx];
            let cur_level = owned
                .level
                .or_else(|| master.support_level_by_exp(s_row.level_group, owned.exp.unwrap_or(0)).map(|r| r.level))
                .unwrap_or(1);
            let cur_rank = owned.rank;
            let group_level_max = max_snap_level_in_group(master, s_row.level_group);
            let max_rank = master
                .support_card_ranks
                .iter()
                .filter(|r| r.group == s_row.rank_group)
                .map(|r| r.rank)
                .max()
                .unwrap_or(cur_rank.max(1));
            let snap_cap_for = |rank_stage: i64| -> i64 {
                master
                    .support_card_ranks
                    .iter()
                    .find(|r| r.group == s_row.rank_group && r.rank == rank_stage)
                    .map(|r| r.limit_level)
                    .unwrap_or(90)
                    .min(group_level_max)
            };
            let max_level = snap_cap_for(max_rank);
            let cur_cap = snap_cap_for(cur_rank);

            if cur_level < cur_cap {
                let mut r1 = base_roster.clone();
                r1.snaps[s_idx].level = Some(cur_level + 1);
                r1.snaps[s_idx].exp = None;
                push_scenario(slot, "snap", sid, "level", "step", Some(cur_level), Some(cur_level + 1), &r1);
                if cur_level + 1 < cur_cap {
                    let mut rc = base_roster.clone();
                    rc.snaps[s_idx].level = Some(cur_cap);
                    rc.snaps[s_idx].exp = None;
                    push_scenario(slot, "snap", sid, "levelCap", "cap", Some(cur_level), Some(cur_cap), &rc);
                }
            }
            if cur_rank < max_rank {
                let mut r1 = base_roster.clone();
                r1.snaps[s_idx].rank = cur_rank + 1;
                push_scenario(slot, "snap", sid, "rank", "step", Some(cur_rank), Some(cur_rank + 1), &r1);
                if cur_rank + 1 < max_rank {
                    let mut rc = base_roster.clone();
                    rc.snaps[s_idx].rank = max_rank;
                    push_scenario(slot, "snap", sid, "rankCap", "cap", Some(cur_rank), Some(max_rank), &rc);
                }
            }
            let already_full = cur_rank >= max_rank && cur_level >= max_level;
            if !already_full {
                let mut rf = base_roster.clone();
                rf.snaps[s_idx].rank = max_rank;
                rf.snaps[s_idx].level = Some(max_level);
                rf.snaps[s_idx].exp = None;
                push_scenario(slot, "snap", sid, "full", "full", None, None, &rf);
            }
            cards.push(GrowthCardState {
                slot,
                kind: "snap",
                card_id: sid,
                status: if already_full { "atCap" } else { "upgradable" },
            });
        }
    }

    let is_combined = matches!(parsed.search.metric, Metric::Combined { .. });
    scenarios.sort_by(|a, b| {
        if is_combined {
            let lex = compare_lex(&b.after, &a.after);
            if lex != Ordering::Equal {
                return lex;
            }
        }
        b.primary_gain
            .total_cmp(&a.primary_gain)
            .then_with(|| b.score_gain.total_cmp(&a.score_gain))
            .then_with(|| b.power_gain.cmp(&a.power_gain))
            .then_with(|| a.slot.cmp(&b.slot))
    });

    let report = GrowthReport {
        format: GROWTH_FORMAT,
        status: "ok",
        metric_kind,
        baseline: Some(baseline),
        scenarios,
        cards,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        message: None,
    };
    serde_json::to_string(&report).unwrap_or_else(|e| error_report("invalid", "power".into(), start, Some(e.to_string())))
}
