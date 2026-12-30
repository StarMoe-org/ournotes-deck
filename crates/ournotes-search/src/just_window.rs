//! Gekisou JUST judgement window evaluation and constraint filtering.
//!
//! Uses `ournotes-sim`'s native `RawJudgementRuntime` (`13001`, `4004`, `4000..=4003`)
//! driven by `MasterLiveJudgementTiming` (`assist_level == 0`) and
//! `MasterLiveSettings["gekisou_just_timing_skill_base_factor"]`.

use crate::domain::CandidateDomain;
use crate::recommendation::parse::JustWindowConstraint;
use crate::recommendation::{JustWindowCoverage, JustWindowRangeStats, TeamJustWindow};
use crate::search::expectation::{FiniteSeedContext, PhysicalDeck};
use crate::search::uniform;
use ournotes_sim::Error;
use ournotes_sim::live::full::{LiveModel, RawJudgedNote, RawJudgementRuntime};
use ournotes_sim::live::raw::{NoteResult, TimingUnit};
use ournotes_sim::live::raw_windows::TimingSet;
use ournotes_sim::master::Master;
use ournotes_sim::pool::Pool;
use std::collections::{BTreeMap, HashSet};

const JUST_JUDGEMENT: i32 = 6;
const MISSION_JUST: i64 = 3;

/// Base `(before_ms, after_ms)` for normal-tap JUST judgement (`assist_level == 0`, `judgement == 6`).
pub(crate) fn base_just_window(master: &Master) -> (i64, i64) {
    if let Some(row) = master
        .live_judgement_timings
        .iter()
        .find(|r| r.assist_level == 0 && r.note_judgement_type == 1 && r.note_simulate_judgement == 6)
    {
        return (row.before_ms, row.after_ms);
    }
    if let Some(row) =
        master.live_judgement_timings.iter().find(|r| r.assist_level == 0 && r.note_simulate_judgement == 6)
    {
        return (row.before_ms, row.after_ms);
    }
    (2, 2)
}

/// Base expansion factor (ms) read by effect 13001 (`gekisou_just_timing_skill_base_factor`).
pub(crate) fn just_base_expansion_ms(master: &Master) -> i32 {
    master
        .live_settings
        .iter()
        .find(|r| r.key == "gekisou_just_timing_skill_base_factor")
        .and_then(|r| r.value.trim().parse::<i32>().ok())
        .unwrap_or(8)
}

/// Build `assist_level == 0` `TimingSet`s from `MasterLiveJudgementTiming` for `RawJudgementRuntime`.
fn build_timing_sets(master: &Master) -> Vec<TimingSet> {
    let mut by_type: BTreeMap<i32, Vec<(i64, TimingUnit)>> = BTreeMap::new();
    for row in master.live_judgement_timings.iter().filter(|r| r.assist_level == 0) {
        let unit = TimingUnit::new(row.note_simulate_judgement as i32, row.before_ms as i32, row.after_ms as i32);
        by_type.entry(row.note_judgement_type as i32).or_default().push((row.judgement_priority, unit));
    }
    if by_type.is_empty() {
        by_type.insert(
            1,
            vec![
                (1, TimingUnit::new(6, 2, 2)),
                (2, TimingUnit::new(5, 50, 50)),
                (3, TimingUnit::new(4, 83, 83)),
                (4, TimingUnit::new(3, 100, 100)),
                (5, TimingUnit::new(2, 125, 125)),
                (6, TimingUnit::new(1, 130, 130)),
            ],
        );
    }
    by_type
        .into_iter()
        .map(|(jtype, mut units)| {
            units.sort_by_key(|(prio, _)| *prio);
            TimingSet { judgement_type: jtype, units: units.into_iter().map(|(_, u)| u).collect() }
        })
        .collect()
}

/// Read current JUST `(before_ms, after_ms)` from the runtime's primary timing set (preferring `judgement_type == 1`).
fn current_just_window(runtime: &RawJudgementRuntime) -> (i64, i64) {
    let sets = runtime.effective_timings();
    let preferred = sets.iter().find(|s| s.judgement_type == 1).or_else(|| sets.first());
    if let Some(set) = preferred
        && let Some(u) = set.units.iter().find(|u| u.judgement == JUST_JUDGEMENT)
    {
        return (i64::from(u.before_ms), i64::from(u.after_ms));
    }
    (2, 2)
}

fn effect_widens_just(master: &Master, effect_type: i64, target_ids: &[i64]) -> bool {
    match effect_type {
        13001 | 4000 => true,
        4001 | 4002 | 4004 => {
            if target_ids.is_empty() {
                effect_type == 4004
            } else {
                target_ids.iter().any(|&tid| {
                    master.skill_target(tid).is_some_and(|t| match effect_type {
                        4001 => t.judgement == 6,
                        4002 | 4004 => t.judgement == 0 || t.judgement <= 6,
                        _ => false,
                    })
                })
            }
        }
        4003 => target_ids.iter().any(|&tid| master.skill_target(tid).is_some_and(|t| t.judgement >= 6)),
        _ => false,
    }
}

/// Whether a member card holds any live or Gekisou skill effect that widens the JUST window.
pub(crate) fn member_widens_just(pool: &Pool<'_>, member_idx: usize) -> bool {
    let m = &pool.members[member_idx];
    let live_widens = m.live_skill_id != 0
        && pool.master.live_skill_effects.iter().any(|r| {
            r.live_skill_id == m.live_skill_id
                && r.level == m.live_skill_level
                && effect_widens_just(pool.master, r.skill_effect_type, &r.skill_target_ids)
        });
    let gek_widens = m.gekisou_skill_id != 0
        && pool.master.gekisou_skill_effects.iter().any(|r| {
            r.skill_id == m.gekisou_skill_id
                && r.level == m.gekisou_skill_level
                && effect_widens_just(pool.master, r.skill_effect_type, &r.skill_target_ids)
        });
    live_widens || gek_widens
}

/// Whether a Snap holds any support or Gekisou support skill effect that widens the JUST window.
pub(crate) fn snap_widens_just(pool: &Pool<'_>, snap_idx: usize) -> bool {
    let s = &pool.snaps[snap_idx];
    if let Ok(skills) = s.support_skills() {
        for (sid, lv) in skills {
            if pool.master.support_skill_effects.iter().any(|r| {
                r.support_skill_id == sid
                    && r.level == lv
                    && effect_widens_just(pool.master, r.skill_effect_type, &r.skill_target_ids)
            }) {
                return true;
            }
        }
    }
    if let Ok(skills) = s.gekisou_support_skills() {
        for (sid, lv) in skills {
            if pool.master.gekisou_support_skill_effects.iter().any(|r| {
                r.skill_id == sid
                    && r.level == lv
                    && effect_widens_just(pool.master, r.skill_effect_type, &r.skill_target_ids)
            }) {
                return true;
            }
        }
    }
    false
}

/// Whether any member or snap in `domain` has any JUST-widening skill.
pub(crate) fn domain_has_just_widener(pool: &Pool<'_>, domain: &CandidateDomain) -> bool {
    domain.members().iter().any(|&m| member_widens_just(pool, m))
        || domain.snaps().iter().any(|&s| snap_widens_just(pool, s))
}

/// Whether the deck's JUST window can vary across the 120 performance orders (e.g. a live skill widens JUST or
/// adjusts skill duration). When false, all 120 orders yield identical JUST windows and 1 order suffices.
fn deck_just_depends_on_order(master: &Master, ctx: &FiniteSeedContext) -> bool {
    ctx.performers.iter().any(|p| {
        if let Some((sid, lv)) = p.live_skill {
            master.live_skill_effects.iter().any(|r| {
                r.live_skill_id == sid
                    && r.level == lv
                    && (effect_widens_just(master, r.skill_effect_type, &r.skill_target_ids)
                        || r.skill_effect_type == 15000)
            })
        } else {
            false
        }
    })
}

/// Evaluate exact steady and skill-covered JUST window statistics for a physical deck in a Gekisou live.
pub(crate) fn evaluate_team_just_window(
    master: &Master,
    ctx: &FiniteSeedContext,
    constraint: Option<JustWindowConstraint>,
) -> Result<TeamJustWindow, Error> {
    let (base_before, base_after) = base_just_window(master);
    let target_ms = constraint.map(|c| c.minimum_ms).unwrap_or(base_before.min(base_after) as f64);

    let Some(gekisou) = &ctx.gekisou else {
        let meets = constraint.is_none_or(|c| (base_before.min(base_after) as f64) + 1e-9 >= c.minimum_ms);
        return Ok(TeamJustWindow {
            before_ms: base_before,
            after_ms: base_after,
            meets_target: meets,
            coverage: None,
        });
    };

    // Identify JUST-mission ranges `(range_idx, start_ms, end_ms)`.
    let just_ranges: Vec<(usize, i32, i32)> = gekisou
        .fevers
        .iter()
        .enumerate()
        .filter_map(|(i, &(s, e))| (gekisou.missions.get(i).copied() == Some(MISSION_JUST)).then_some((i, s, e)))
        .collect();

    let timings = build_timing_sets(master);
    let base_exp = just_base_expansion_ms(master);

    // Note map for raw judgement construction.
    let note_by_id: BTreeMap<i32, ournotes_sim::live::full::LiveNote> =
        ctx.notes.iter().map(|&n| (n.note_id, n)).collect();
    let range_note_ids: Vec<HashSet<i32>> = just_ranges
        .iter()
        .map(|&(_, s, e)| ctx.notes.iter().filter(|n| n.time_ms >= s && n.time_ms <= e).map(|n| n.note_id).collect())
        .collect();

    let all_orders = uniform::all_orders();
    let orders_to_run: &[[usize; 5]] =
        if deck_just_depends_on_order(master, ctx) { &all_orders[..] } else { &all_orders[..1] };
    let n_plays = orders_to_run.len();

    let mut min_before_observed = i64::MAX;
    let mut min_after_observed = i64::MAX;

    struct RangeAccum {
        notes: usize,
        sum_covered_notes: f64,
        min_covered_notes: usize,
        duration_ms: f64,
        sum_covered_ms: f64,
        min_covered_ms: f64,
        sum_longest_ms: f64,
        min_longest_ms: f64,
        peak_ms: i64,
        min_peak_ms: i64,
    }
    let mut accums: Vec<RangeAccum> = just_ranges
        .iter()
        .enumerate()
        .map(|(ri, &(_, s, e))| RangeAccum {
            notes: range_note_ids[ri].len(),
            sum_covered_notes: 0.0,
            min_covered_notes: usize::MAX,
            duration_ms: (e - s).max(0) as f64,
            sum_covered_ms: 0.0,
            min_covered_ms: f64::INFINITY,
            sum_longest_ms: 0.0,
            min_longest_ms: f64::INFINITY,
            peak_ms: 0,
            min_peak_ms: i64::MAX,
        })
        .collect();

    for &order in orders_to_run {
        let performers = order.map(|slot| ctx.performers[slot].clone());
        let mut model = match &ctx.rank_confirmations {
            Some(_) => {
                LiveModel::new_gekisou_external(master, &performers, &ctx.notes, &ctx.events, ctx.params, gekisou)?
            }
            None => LiveModel::new_gekisou(master, &performers, &ctx.notes, &ctx.events, ctx.params, gekisou)?,
        };
        if let Some(confirmations) = &ctx.rank_confirmations {
            model.set_rank_confirmation_timeline(confirmations)?;
        }
        let runtime = RawJudgementRuntime::new(timings.clone(), base_exp, base_before as i32);
        model.enable_raw_runtime(runtime)?;
        model.set_seed(0);

        let mut covered_notes = vec![0usize; just_ranges.len()];
        let mut covered_ms = vec![0.0f64; just_ranges.len()];
        let mut cur_streak_ms = vec![0.0f64; just_ranges.len()];
        let mut longest_ms = vec![0.0f64; just_ranges.len()];
        let mut peak_ms = vec![0i64; just_ranges.len()];
        let mut prev_t: Option<i32> = None;

        for (frame, &dt) in ctx.play.frames.iter().zip(ctx.delta_times.iter()) {
            let raw_notes: Vec<RawJudgedNote> = frame
                .judged
                .iter()
                .filter_map(|j| {
                    let n = note_by_id.get(&j.note_id)?;
                    Some(RawJudgedNote {
                        note_id: j.note_id,
                        result: NoteResult {
                            origin: j.judgement,
                            judgement: j.judgement,
                            judgement_type: n.judgement_type,
                            timing: 0,
                            time_ms: j.judgement_time_ms,
                            origin_diff_ms: 0,
                            diff_ms: 0,
                        },
                        direction_mismatch: false,
                        is_easy_flick: false,
                    })
                })
                .collect();
            model.frame_raw_timed(frame.time_ms, &raw_notes, dt)?;

            let (cur_b, cur_a) = model.raw_runtime().map(current_just_window).unwrap_or((base_before, base_after));
            let cur_min = cur_b.min(cur_a);
            let frame_span = prev_t.map(|pt| (frame.time_ms - pt).max(0) as f64).unwrap_or(0.0);
            prev_t = Some(frame.time_ms);

            for (ri, &(_, s, e)) in just_ranges.iter().enumerate() {
                if frame.time_ms >= s && frame.time_ms <= e {
                    min_before_observed = min_before_observed.min(cur_b);
                    min_after_observed = min_after_observed.min(cur_a);
                    peak_ms[ri] = peak_ms[ri].max(cur_min);
                    if (cur_min as f64) + 1e-9 >= target_ms {
                        covered_ms[ri] += frame_span;
                        cur_streak_ms[ri] += frame_span;
                        if cur_streak_ms[ri] > longest_ms[ri] {
                            longest_ms[ri] = cur_streak_ms[ri];
                        }
                    } else {
                        cur_streak_ms[ri] = 0.0;
                    }
                }
                for j in &frame.judged {
                    if range_note_ids[ri].contains(&j.note_id) && (cur_min as f64) + 1e-9 >= target_ms {
                        covered_notes[ri] += 1;
                    }
                }
            }
        }

        for ri in 0..just_ranges.len() {
            let a = &mut accums[ri];
            let dur = a.duration_ms;
            let cov = covered_ms[ri].min(dur);
            let lng = longest_ms[ri].min(dur);
            a.sum_covered_notes += covered_notes[ri] as f64;
            a.min_covered_notes = a.min_covered_notes.min(covered_notes[ri]);
            a.sum_covered_ms += cov;
            a.min_covered_ms = a.min_covered_ms.min(cov);
            a.sum_longest_ms += lng;
            a.min_longest_ms = a.min_longest_ms.min(lng);
            a.peak_ms = a.peak_ms.max(peak_ms[ri]);
            a.min_peak_ms = a.min_peak_ms.min(peak_ms[ri]);
        }
    }

    let (eff_before, eff_after) = if min_before_observed == i64::MAX {
        (base_before, base_after)
    } else {
        (min_before_observed, min_after_observed)
    };

    let ranges_stats: Vec<JustWindowRangeStats> = accums
        .into_iter()
        .map(|a| {
            let cov_notes = a.sum_covered_notes / n_plays as f64;
            let min_cov_notes = if a.min_covered_notes == usize::MAX { 0 } else { a.min_covered_notes };
            let coverage = if a.notes > 0 { cov_notes / a.notes as f64 } else { 1.0 };
            let minimum_coverage = if a.notes > 0 { min_cov_notes as f64 / a.notes as f64 } else { 1.0 };
            let covered_ms = a.sum_covered_ms / n_plays as f64;
            let minimum_covered_ms = if a.min_covered_ms.is_finite() { a.min_covered_ms } else { 0.0 };
            let longest_ms = a.sum_longest_ms / n_plays as f64;
            let minimum_longest_ms = if a.min_longest_ms.is_finite() { a.min_longest_ms } else { 0.0 };
            let min_peak = if a.min_peak_ms == i64::MAX { eff_before.min(eff_after) } else { a.min_peak_ms };
            JustWindowRangeStats {
                notes: a.notes,
                covered_notes: cov_notes,
                minimum_covered_notes: min_cov_notes,
                coverage,
                minimum_coverage,
                duration_ms: a.duration_ms,
                covered_ms,
                minimum_covered_ms,
                longest_ms,
                minimum_longest_ms,
                peak_ms: a.peak_ms,
                minimum_peak_ms: min_peak,
            }
        })
        .collect();

    let meets_target = match constraint {
        None => true,
        Some(c) if !c.partial => {
            if ranges_stats.is_empty() {
                (eff_before.min(eff_after) as f64) + 1e-9 >= c.minimum_ms
            } else {
                (eff_before.min(eff_after) as f64) + 1e-9 >= c.minimum_ms
                    || ranges_stats.iter().all(|r| r.minimum_coverage >= 1.0 - 1e-9)
            }
        }
        Some(c) => {
            if ranges_stats.is_empty() {
                (eff_before.min(eff_after) as f64) + 1e-9 >= c.minimum_ms
            } else {
                ranges_stats.iter().all(|r| {
                    (c.min_coverage <= 0.0 || r.minimum_coverage + 1e-9 >= c.min_coverage)
                        && (c.min_duration_ms <= 0.0 || r.minimum_covered_ms + 1e-9 >= c.min_duration_ms)
                        && (c.min_continuous_ms <= 0.0 || r.minimum_longest_ms + 1e-9 >= c.min_continuous_ms)
                        && (c.min_coverage > 0.0
                            || c.min_duration_ms > 0.0
                            || c.min_continuous_ms > 0.0
                            || r.minimum_peak_ms as f64 + 1e-9 >= c.minimum_ms)
                })
            }
        }
    };

    let coverage =
        (!ranges_stats.is_empty()).then_some(JustWindowCoverage { target_ms, plays: n_plays, ranges: ranges_stats });

    Ok(TeamJustWindow { before_ms: eff_before, after_ms: eff_after, meets_target, coverage })
}

/// Evaluate a candidate physical deck's JUST window directly from a `BuiltProblem` + `Pool`.
pub(crate) fn evaluate_built_just_window(
    built: &crate::handler::BuiltProblem<'_>,
    members: [i64; 5],
    snaps: [Option<i64>; 5],
    constraint: Option<JustWindowConstraint>,
) -> Result<TeamJustWindow, Error> {
    let deck = built.pool.deck(members, snaps, [0, 1, 2, 3, 4])?;
    let physical = PhysicalDeck { members: deck.members, snaps: deck.snaps };
    let ctx = crate::search::expectation::context(&built.pool, &physical, &built.context.request.objective)?;
    evaluate_team_just_window(built.pool.master, &ctx, constraint)
}

pub(crate) fn needs_filter(master: &Master, constraint: JustWindowConstraint) -> bool {
    let (before, after) = base_just_window(master);
    (before.min(after) as f64) + 1e-9 < constraint.minimum_ms
        || constraint.min_duration_ms > 0.0
        || constraint.min_continuous_ms > 0.0
}

pub(crate) fn shared_window(
    builts: &[crate::handler::BuiltProblem<'_>],
    layout: &crate::recommendation::Layout,
    constraint: Option<JustWindowConstraint>,
) -> Result<Option<TeamJustWindow>, Error> {
    let Some(constraint) = constraint else { return Ok(None) };
    let mut summary: Option<TeamJustWindow> = None;
    for built in builts {
        let window = evaluate_built_just_window(built, layout.members, layout.snaps, Some(constraint))?;
        if !window.meets_target {
            return Ok(Some(window));
        }
        if let Some(result) = &mut summary {
            result.before_ms = result.before_ms.min(window.before_ms);
            result.after_ms = result.after_ms.min(window.after_ms);
            if let Some(next) = window.coverage {
                if let Some(coverage) = &mut result.coverage {
                    coverage.plays += next.plays;
                    coverage.ranges.extend(next.ranges);
                } else {
                    result.coverage = Some(next);
                }
            }
        } else {
            summary = Some(window);
        }
    }
    Ok(summary)
}

/// Convenience check whether a physical deck satisfies `constraint` under `built`.
pub(crate) fn deck_meets_just_constraint(
    built: &crate::handler::BuiltProblem<'_>,
    members: [i64; 5],
    snaps: [Option<i64>; 5],
    constraint: JustWindowConstraint,
) -> bool {
    evaluate_built_just_window(built, members, snaps, Some(constraint)).map(|jw| jw.meets_target).unwrap_or(false)
}

/// Filtered single-song search when `justWindow` / `minJustWindowMs` exceeds the base JUST window.
///
/// Guarantees every returned team satisfies `constraint` (verified via `RawJudgementRuntime`).
/// On small domains (<= 192 legal canonical decks) enumerates all decks and proves optimality;
/// on larger domains warm-starts with widening-focused proposals and runs local search over `CandidateDomain`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_filtered_search(
    data: &ournotes_sim::data::DeckData,
    roster: &ournotes_sim::cards::Roster,
    parsed: &crate::recommendation::parse::Parsed,
    built: &crate::handler::BuiltProblem<'_>,
    constraint: JustWindowConstraint,
    raw_seeds: &[crate::recommendation::ContinuationTeam],
    scope: &serde_json::Value,
    start: crate::clock::Instant,
) -> Result<crate::recommendation::AnswerResult, Error> {
    use crate::recommendation::multi_song::{canonical_layout_from_ids, compare_teams_desc, enumerate_small_domain};
    use crate::recommendation::results::{memory, teams};
    use crate::recommendation::{AnswerResult, OptimalityReport, Pair, Team, filter_valid_seeds};
    use crate::types::{Aggregation, MAX_K, MaximumModel};
    use serde_json::json;
    use std::time::Duration;

    let domain = built.domain();
    let total_limit_ms = parsed.search.limits.time_limit_ms;
    let expired = || total_limit_ms.is_some_and(|ms| start.elapsed() >= Duration::from_millis(ms));

    let (before, after) = base_just_window(&data.master);
    if !domain.is_feasible()
        || ((before.min(after) as f64) + 1e-9 < constraint.minimum_ms && !domain_has_just_widener(&built.pool, domain))
    {
        let mut account = scope.clone();
        account["goal"] = json!(parsed.kind.name());
        return Ok(AnswerResult {
            goal: parsed.goal.clone(),
            metric: parsed.metric.clone(),
            aggregation: parsed.search.aggregation,
            maximum_model: (parsed.search.aggregation == Aggregation::Maximum)
                .then(|| MaximumModel::for_execution(parsed.kind.live())),
            phase: "done",
            exit_reason: Some("complete"),
            coverage: None,
            reward_sampling: None,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            optimality: OptimalityReport {
                proven: true,
                lower_bound: None,
                upper_bound: None,
                best_gap: Some(0.0),
                kth_gap: Some(0.0),
                fraction: Some(1.0),
            },
            teams: Vec::new(),
            account,
            telemetry: json!({ "justWindowFilter": { "evaluated": 0, "matched": 0 }, "memory": memory() }),
        });
    }

    let mut visited: HashSet<(Pair, [Pair; 4])> = HashSet::new();
    let mut matched: Vec<Team> = Vec::new();
    let mut evaluated = 0usize;

    let consider = |members: [i64; 5],
                    snaps: [Option<i64>; 5],
                    visited: &mut HashSet<(Pair, [Pair; 4])>,
                    matched: &mut Vec<Team>,
                    evaluated: &mut usize|
     -> Result<(), Error> {
        let Ok(deck) = built.pool.deck(members, snaps, [0, 1, 2, 3, 4]) else {
            return Ok(());
        };
        let phys = PhysicalDeck { members: deck.members, snaps: deck.snaps };
        if !domain.check_deck(&built.pool, &phys) {
            return Ok(());
        }
        let (key, layout) = canonical_layout_from_ids(members, snaps);
        if !visited.insert(key) {
            return Ok(());
        }
        *evaluated += 1;
        let jw = evaluate_built_just_window(built, layout.members, layout.snaps, Some(constraint))?;
        if !jw.meets_target {
            return Ok(());
        }
        let out = crate::auxiliary::evaluate_built(built, layout.members, layout.snaps)?;
        let mut ts = teams(&out, parsed, Some((data, roster)), true)?;
        if let Some(mut team) = ts.pop() {
            team.just_window = Some(jw);
            matched.push(team);
            matched.sort_by(|a, b| compare_teams_desc(a, b, &parsed.search.metric));
            matched.truncate(parsed.k);
            for (i, t) in matched.iter_mut().enumerate() {
                t.rank = i + 1;
            }
        }
        Ok(())
    };

    let mut proven = false;
    if let Some(all_decks) = enumerate_small_domain(&built.pool, domain, 192) {
        let mut finished = true;
        for (m, s) in all_decks {
            if expired() {
                finished = false;
                break;
            }
            consider(m, s, &mut visited, &mut matched, &mut evaluated)?;
        }
        proven = finished;
    } else {
        // 1) Continuation seeds.
        for seed in filter_valid_seeds(data, roster, &parsed.search.constraints, raw_seeds, None) {
            if expired() {
                break;
            }
            consider(seed.members, seed.snaps, &mut visited, &mut matched, &mut evaluated)?;
        }
        // 2) Unconstrained top proposals.
        if !expired() {
            let mut req = parsed.search.clone();
            req.k = parsed.k.clamp(12, MAX_K);
            req.limits.time_limit_ms = Some(total_limit_ms.map(|ms| (ms / 5).max(30)).unwrap_or(150));
            if let Ok(out) = crate::engine::recommend_hooked(data, roster, &req, None) {
                for d in out.results {
                    if expired() {
                        break;
                    }
                    consider(d.members, d.snaps, &mut visited, &mut matched, &mut evaluated)?;
                }
            }
        }
        // 3) Proposals requiring each JUST-widening member or snap.
        let widener_members: Vec<i64> = domain
            .members()
            .iter()
            .copied()
            .filter(|&m| member_widens_just(&built.pool, m))
            .map(|m| built.pool.members[m].id)
            .collect();
        let widener_snaps: Vec<i64> = domain
            .snaps()
            .iter()
            .copied()
            .filter(|&s| snap_widens_just(&built.pool, s))
            .map(|s| built.pool.snaps[s].id)
            .collect();

        for &mid in widener_members.iter().take(6) {
            if expired() {
                break;
            }
            let mut req = parsed.search.clone();
            if !req.constraints.include_members.contains(&mid) {
                req.constraints.include_members.push(mid);
            }
            req.k = 6;
            req.limits.time_limit_ms = Some(total_limit_ms.map(|ms| (ms / 16).max(20)).unwrap_or(80));
            if let Ok(out) = crate::engine::recommend_hooked(data, roster, &req, None) {
                for d in out.results {
                    if expired() {
                        break;
                    }
                    consider(d.members, d.snaps, &mut visited, &mut matched, &mut evaluated)?;
                }
            }
        }
        for &sid in widener_snaps.iter().take(6) {
            if expired() {
                break;
            }
            let mut req = parsed.search.clone();
            if !req.constraints.include_snaps.contains(&sid) {
                req.constraints.include_snaps.push(sid);
            }
            req.k = 6;
            req.limits.time_limit_ms = Some(total_limit_ms.map(|ms| (ms / 16).max(20)).unwrap_or(80));
            if let Ok(out) = crate::engine::recommend_hooked(data, roster, &req, None) {
                for d in out.results {
                    if expired() {
                        break;
                    }
                    consider(d.members, d.snaps, &mut visited, &mut matched, &mut evaluated)?;
                }
            }
        }
        // 4) Local search around matched teams (or swap wideners into best proposals).
        let member_ids: Vec<i64> = domain.members().iter().map(|&i| built.pool.members[i].id).collect();
        let snap_ids: Vec<i64> = domain.snaps().iter().map(|&i| built.pool.snaps[i].id).collect();
        let frontier: Vec<crate::recommendation::Layout> = matched.iter().take(3).map(|t| t.layout.clone()).collect();
        for base in frontier {
            for slot in [0, 1, 3, 4] {
                if expired() {
                    break;
                }
                let mut m = base.members;
                let mut s = base.snaps;
                m.swap(2, slot);
                s.swap(2, slot);
                consider(m, s, &mut visited, &mut matched, &mut evaluated)?;
            }
            for slot in 0..5 {
                for &sid in snap_ids.iter().take(16) {
                    if expired() {
                        break;
                    }
                    if !base.snaps.contains(&Some(sid)) {
                        let mut s = base.snaps;
                        s[slot] = Some(sid);
                        consider(base.members, s, &mut visited, &mut matched, &mut evaluated)?;
                    }
                }
                for &mid in member_ids.iter().take(20) {
                    if expired() {
                        break;
                    }
                    if !base.members.contains(&mid) {
                        let mut m = base.members;
                        m[slot] = mid;
                        consider(m, base.snaps, &mut visited, &mut matched, &mut evaluated)?;
                    }
                }
            }
        }
    }

    for team in &mut matched {
        team.rank_certified = Some(proven);
    }
    let lower_bound = matched.first().and_then(|t| t.value.as_ref().map(|v| json!(v.score)));
    let mut account = scope.clone();
    account["goal"] = json!(parsed.kind.name());
    Ok(AnswerResult {
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        aggregation: parsed.search.aggregation,
        maximum_model: (parsed.search.aggregation == Aggregation::Maximum)
            .then(|| MaximumModel::for_execution(parsed.kind.live())),
        phase: "done",
        exit_reason: Some(if proven {
            "complete"
        } else if expired() {
            "timeLimit"
        } else {
            "complete"
        }),
        coverage: None,
        reward_sampling: None,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        optimality: OptimalityReport {
            proven,
            lower_bound: lower_bound.clone(),
            upper_bound: proven.then_some(lower_bound).flatten(),
            best_gap: proven.then_some(0.0),
            kth_gap: proven.then_some(0.0),
            fraction: proven.then_some(1.0),
        },
        teams: matched,
        account,
        telemetry: json!({
            "justWindowFilter": { "evaluated": evaluated, "proven": proven },
            "memory": memory(),
        }),
    })
}
