//! Exact 1.3.1 event-PT parking options for a recommended team.
//!
//! Computes reachable `(rank, points, scoreMin, scoreMax, boosts, cpCost, cpGain)` plays for a team's
//! event-point bonus using client 1.3.1's 64-bit saturated `apply_event_bonus`, exact `battle_required_score`,
//! and `resolve_skip_score_rank`.

use std::collections::BTreeMap;

use ournotes_sim::bonus::{event_member, event_snap};
use ournotes_sim::cards::Roster;
use ournotes_sim::event::{
    self, EventMember, EventSnap, apply_event_bonus, battle_required_score, boost_bonus, challenge_live_event_point,
    challenge_point_bonus, event_effects, music_score_challenge_point, music_score_event_point, rank_rows_of_group,
    resolve_skip_score_rank, total_effect_10000_deck,
};
use ournotes_sim::master::Master;
use ournotes_sim::pool::Pool;
use ournotes_sim::scenario::MultiplayerScorePolicy;
use serde::Serialize;

/// One reachable event-PT parking play option.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParkingPlay {
    pub rank: i64,
    pub points: i32,
    pub score_min: i64,
    pub score_max: i64,
    pub boosts: i64,
    pub cp_cost: i64,
    pub cp_gain: i64,
}

/// Reachable event-PT parking plays for the active consumption and optionally all boost levels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamParking {
    pub plays: Vec<ParkingPlay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_boost_plays: Option<Vec<ParkingPlay>>,
}

/// Parameters for computing a team's reachable event-PT parking plays.
#[derive(Clone, Debug)]
pub struct ParkingQuery {
    pub event_id: i64,
    pub live_music_id: i64,
    pub is_skip: bool,
    pub is_challenge: bool,
    pub consumption: i64,
    pub bonus_10000: i32,
    pub score_min: i64,
    pub score_max: i64,
    pub multiplayer: Option<MultiplayerScorePolicy>,
    pub skip_score_rank: Option<i64>,
    pub extra_event_point: i32,
    pub gekisou_ranking: Option<i32>,
}

/// Computes the deck's 10000-scale event bonus (`EVENT_POINT`, `EVENT_ITEM`, or `PARAMETER_ALL`) for `event_id`.
pub fn team_event_bonus_10000(
    master: &Master,
    roster: &Roster,
    event_id: i64,
    members: &[i64; 5],
    snaps: &[Option<i64>; 5],
    bonus_type: i64,
) -> Option<i32> {
    let pool = Pool::new(master, roster).ok()?;
    let mut ev_members: Vec<EventMember> = Vec::with_capacity(5);
    for &mid in members {
        let idx = pool.member_index(mid)?;
        ev_members.push(event_member(master, &pool.members[idx]));
    }
    let mut ev_snaps: Vec<Option<EventSnap>> = Vec::with_capacity(5);
    for &sid in snaps {
        ev_snaps.push(match sid {
            None => None,
            Some(id) => Some(event_snap(&pool.snaps[pool.snap_index(id)?])),
        });
    }
    let member_refs: Vec<Option<&EventMember>> = ev_members.iter().map(Some).collect();
    let snap_refs: Vec<Option<&EventSnap>> = ev_snaps.iter().map(|s| s.as_ref()).collect();
    let effects = vec![event_effects(master, event_id)];
    total_effect_10000_deck(&effects, &member_refs, Some(&snap_refs), bonus_type).ok()
}

fn build_plays(master: &Master, q: &ParkingQuery, consumptions: &[i64]) -> Vec<ParkingPlay> {
    let Some(ev) = master.event(q.event_id) else {
        return Vec::new();
    };
    if q.score_min > q.score_max {
        return Vec::new();
    }
    if q.is_challenge && q.consumption <= 0 {
        return Vec::new();
    }
    let rate_for = |cost: i64| -> Option<i64> {
        if q.is_challenge {
            challenge_point_bonus(master, cost).ok().map(|r| r[4])
        } else {
            boost_bonus(master, cost).ok().map(|r| r[4])
        }
    };
    let base_pt = |rank: i64| -> i64 {
        if q.is_challenge {
            challenge_live_event_point(master, ev.challenge_live_event_point_group, rank).unwrap_or(0)
        } else {
            music_score_event_point(master, ev.live_event_point_group, rank).unwrap_or(0)
        }
    };
    let base_cp =
        |rank: i64| -> i64 { if q.is_challenge { 0 } else { music_score_challenge_point(master, rank).unwrap_or(0) } };

    if q.is_skip {
        let Ok(resolved) = resolve_skip_score_rank(master, q.skip_score_rank) else {
            return Vec::new();
        };
        let rank = resolved.rank;
        let pt_row = base_pt(rank);
        let cp_row = base_cp(rank);
        let fixed_score = q.score_min.max(0);
        let mut out = Vec::new();
        for &cost in consumptions {
            let Some(rate) = rate_for(cost) else { continue };
            let points = apply_event_bonus(pt_row, q.bonus_10000, rate, 0);
            if points > 0 {
                out.push(ParkingPlay {
                    rank,
                    points,
                    score_min: fixed_score,
                    score_max: fixed_score,
                    boosts: if q.is_challenge { 0 } else { cost },
                    cp_cost: if q.is_challenge { cost } else { 0 },
                    cp_gain: if q.is_challenge { 0 } else { cp_row.saturating_mul(rate) },
                });
            }
        }
        return out;
    }

    let Some(music) = master.live_music(q.live_music_id) else {
        return Vec::new();
    };
    let mut thresholds: BTreeMap<i64, i64> = BTreeMap::new();
    thresholds.insert(event::RANK_D, 0);
    for row in rank_rows_of_group(master, music.live_score_rank_group) {
        if row.live_score_rank <= event::RANK_D {
            continue;
        }
        let req = match &q.multiplayer {
            Some(policy) => {
                if row.battle_live_required_score <= 0 {
                    continue;
                }
                let room_req = i64::from(battle_required_score(row.battle_live_required_score, policy.players()));
                match *policy {
                    MultiplayerScorePolicy::SameScore { players } => {
                        let p = players.max(1);
                        (room_req.max(0) + p - 1) / p
                    }
                    MultiplayerScorePolicy::FixedOthersAverage { players, score } => {
                        (room_req - (players - 1) * i64::from(score)).max(0)
                    }
                }
            }
            None => row.required_score.max(0),
        };
        thresholds.entry(row.live_score_rank).and_modify(|v| *v = (*v).min(req)).or_insert(req);
    }

    let sorted: Vec<(i64, i64)> = thresholds.into_iter().collect();
    let floor_score = q.score_min.max(0);
    let ceil_score = q.score_max.max(floor_score);
    let mut out = Vec::new();
    for &cost in consumptions {
        let Some(rate) = rate_for(cost) else { continue };
        let ranking_point = if !q.is_challenge {
            match q.gekisou_ranking {
                Some(ranking) => {
                    match event::gekisou_ranking_event_point(master, q.event_id, ranking, q.bonus_10000, rate as i32) {
                        Ok(points) => points,
                        Err(_) => continue,
                    }
                }
                None => 0,
            }
        } else {
            0
        };
        for (idx, &(rank, required)) in sorted.iter().enumerate() {
            let next_req = sorted[idx + 1..].iter().map(|&(_, r)| r).min().unwrap_or(i64::from(i32::MAX) + 1);
            let min_s = floor_score.max(required);
            let max_s = ceil_score.min(next_req - 1);
            if min_s > max_s {
                continue;
            }
            let extra = if q.is_challenge { 0 } else { q.extra_event_point.wrapping_add(ranking_point) };
            let points = apply_event_bonus(base_pt(rank), q.bonus_10000, rate, extra);
            if points > 0 {
                out.push(ParkingPlay {
                    rank,
                    points,
                    score_min: min_s,
                    score_max: max_s,
                    boosts: if q.is_challenge { 0 } else { cost },
                    cp_cost: if q.is_challenge { cost } else { 0 },
                    cp_gain: if q.is_challenge { 0 } else { base_cp(rank).saturating_mul(rate) },
                });
            }
        }
    }
    out
}

/// Computes `TeamParking` (`plays` for the current consumption, plus `allBoostPlays` on non-Challenge routes).
pub fn compute_team_parking(master: &Master, q: &ParkingQuery) -> Option<TeamParking> {
    let active = build_plays(master, q, &[q.consumption]);
    let all_boosts = if !q.is_challenge {
        let mut costs: Vec<i64> = std::iter::once(0)
            .chain(std::iter::once(q.consumption))
            .chain(master.live_music_boost_bonuses.iter().map(|r| r.consumed_count))
            .filter(|&c| c >= 0)
            .collect();
        costs.sort_unstable();
        costs.dedup();
        Some(build_plays(master, q, &costs))
    } else {
        None
    };
    let all_len = all_boosts.as_ref().map_or(0, Vec::len);
    if active.is_empty() && all_len == 0 {
        return None;
    }
    let plays = if active.is_empty() { all_boosts.clone().unwrap_or_default() } else { active };
    let all_boost_plays = all_boosts.filter(|all| all.len() > plays.len());
    Some(TeamParking { plays, all_boost_plays })
}
