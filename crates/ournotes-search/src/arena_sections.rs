//! Arena section-priority / range-victory search (`goal.arena.objective == "sections"`).
//!
//! Optimizes head-to-head Gekisou range win probability against the reference max-score Arena
//! formation while respecting `maxBaseLoss` (`base_mean >= reference_base_mean * (1 - max_base_loss)`).
//! Supports both single-song Arena and shared multi-song Arena (`arena.mode == "shared"`).

use crate::clock::Instant;
use crate::just_window::evaluate_built_just_window;
use crate::recommendation::multi_song::{
    build_target_search_request, canonical_layout_from_ids, enumerate_small_domain, run_shared_mean,
};
use crate::recommendation::parse::{MultiSongMode, Parsed, SongTarget};
use crate::recommendation::results::{continuation_of, memory, result_of};
use crate::recommendation::{
    ANSWER_FORMAT, Answer, AnswerProgress, AnswerResult, ContinuationTeam, CoverageReport, Layout, ORDERS,
    OptimalityReport, Pair, RewardSamplingReport, SectionPerformance, Status, Team, TeamAggregate, TeamSongScore,
    TeamValue, filter_valid_seeds,
};
use crate::search::expectation::{self, PhysicalDeck};
use crate::search::physical::ProgressHook;
use crate::search::uniform;
use crate::types::{Aggregation, MAX_K, RecommendationOutcome, Strategy};
use ournotes_sim::Error;
use ournotes_sim::cards::Roster;
use ournotes_sim::data::DeckData;
use ournotes_sim::live::random::LiveRandom;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::time::Duration;

type CanonicalKey = (Pair, [Pair; 4]);

#[derive(Clone)]
struct SongSectionData {
    power: i32,
    base_mean: f64,
    total_min: f64,
    total_median: f64,
    total_max: f64,
    total_mean: f64,
    /// Per range `0..3`: metric values across the 120 orders (averaged over `root_seeds`).
    order_metrics: [Vec<f64>; 3],
    mean_metrics: [f64; 3],
    rank1_bonus_mean: [f64; 3],
    rank2_bonus_mean: [f64; 3],
}

#[derive(Clone)]
struct TeamSectionProfile {
    key: CanonicalKey,
    layout: Layout,
    power: i32,
    base_mean: f64,
    songs: Vec<SongSectionData>,
}

#[derive(Clone)]
struct RankedSectionCandidate {
    just_window: Option<crate::recommendation::TeamJustWindow>,
    profile: TeamSectionProfile,
    perf: SectionPerformance,
    win_avg: f64,
}

fn deadline_reached(start: Instant, limit_ms: Option<u64>) -> bool {
    limit_ms.is_some_and(|ms| start.elapsed() >= Duration::from_millis(ms))
}

fn eval_song_section(
    built: &crate::handler::BuiltProblem<'_>,
    members: [i64; 5],
    snaps: [Option<i64>; 5],
    root_seeds: &[u32],
    start: Instant,
    limit_ms: Option<u64>,
) -> Result<Option<SongSectionData>, Error> {
    let deck = built.pool.deck(members, snaps, [0, 1, 2, 3, 4])?;
    let physical = PhysicalDeck { members: deck.members, snaps: deck.snaps };
    let ctx = expectation::context(&built.pool, &physical, &built.context.request.objective)?;
    let power = ctx.params.total_power;
    let missions: [i64; 3] = ctx
        .gekisou
        .as_ref()
        .map(|g| {
            [
                g.missions.first().copied().unwrap_or(0),
                g.missions.get(1).copied().unwrap_or(0),
                g.missions.get(2).copied().unwrap_or(0),
            ]
        })
        .unwrap_or([0, 0, 0]);
    let rank_factors =
        ournotes_sim::live::full::gekisou_rank_factors(built.pool.master, &missions).unwrap_or([[0; 5]; 3]);
    let has_luck = missions.contains(&2);
    let seeds: &[u32] = if has_luck && !root_seeds.is_empty() { root_seeds } else { &[0] };
    let n_seeds = seeds.len() as f64;

    let all_orders = uniform::all_orders();
    let orders_vec: Vec<Vec<usize>> = all_orders.iter().map(|o| o.to_vec()).collect();
    let ordered = ctx.into_ordered();
    let mut ord_base = [0.0f64; ORDERS];
    let mut ord_total = [0.0f64; ORDERS];
    let mut ord_m = [[0.0f64; ORDERS]; 3];
    let mut ord_r1 = [[0.0f64; ORDERS]; 3];
    let mut ord_r2 = [[0.0f64; ORDERS]; 3];

    for &seed in seeds {
        if deadline_reached(start, limit_ms) {
            return Ok(None);
        }
        ordered.simulate_orders(built.pool.master, &orders_vec, LiveRandom::new(seed as i32), |idx, model| {
            let ord_idx = uniform::order_index(&all_orders[idx]);
            let total_score = model.score();
            // `rank_bonus_score()` only counts fixed scores replayed after a rewind, not the bonuses actually
            // added to the score; subtract the confirmed bonuses instead to recover the base score.
            let applied_bonus: i64 = model.gekisou_rank_bonuses().iter().map(|b| i64::from(b.2)).sum();
            let base_score = i64::from(total_score) - applied_bonus;
            ord_base[ord_idx] += base_score as f64;
            ord_total[ord_idx] += f64::from(total_score);
            let ranges = model.gekisou_ranges();
            for r in 0..3 {
                if let Some(rg) = ranges.get(r) {
                    let mv = match rg.mission {
                        1 => rg.combo,
                        2 => rg.luck_points,
                        _ => rg.just_count,
                    };
                    ord_m[r][ord_idx] += f64::from(mv);
                    let rscore = i64::from(rg.end_score.wrapping_sub(rg.start_score));
                    ord_r1[r][ord_idx] += (rscore * rank_factors[r][0] / 100) as f64;
                    ord_r2[r][ord_idx] += (rscore * rank_factors[r][1] / 100) as f64;
                }
            }
            Ok(())
        })?;
    }

    let mut base_sum = 0.0f64;
    let mut total_scores = Vec::with_capacity(ORDERS);
    let mut order_metrics: [Vec<f64>; 3] =
        [Vec::with_capacity(ORDERS), Vec::with_capacity(ORDERS), Vec::with_capacity(ORDERS)];
    let mut r1_sum = [0.0f64; 3];
    let mut r2_sum = [0.0f64; 3];
    for ord_idx in 0..ORDERS {
        base_sum += ord_base[ord_idx] / n_seeds;
        total_scores.push(ord_total[ord_idx] / n_seeds);
        for r in 0..3 {
            order_metrics[r].push(ord_m[r][ord_idx] / n_seeds);
            r1_sum[r] += ord_r1[r][ord_idx] / n_seeds;
            r2_sum[r] += ord_r2[r][ord_idx] / n_seeds;
        }
    }

    total_scores.sort_by(f64::total_cmp);
    let total_mean = total_scores.iter().sum::<f64>() / ORDERS as f64;
    let total_min = total_scores[0];
    let total_median = (total_scores[59] + total_scores[60]) * 0.5;
    let total_max = total_scores[119];
    let mut mean_metrics = [0.0f64; 3];
    let mut rank1_bonus_mean = [0.0f64; 3];
    let mut rank2_bonus_mean = [0.0f64; 3];
    for r in 0..3 {
        mean_metrics[r] = order_metrics[r].iter().sum::<f64>() / ORDERS as f64;
        rank1_bonus_mean[r] = r1_sum[r] / ORDERS as f64;
        rank2_bonus_mean[r] = r2_sum[r] / ORDERS as f64;
    }

    Ok(Some(SongSectionData {
        power,
        base_mean: base_sum / ORDERS as f64,
        total_min,
        total_median,
        total_max,
        total_mean,
        order_metrics,
        mean_metrics,
        rank1_bonus_mean,
        rank2_bonus_mean,
    }))
}

fn eval_team_section_profile(
    builts: &[crate::handler::BuiltProblem<'_>],
    members: [i64; 5],
    snaps: [Option<i64>; 5],
    root_seeds: &[u32],
    start: Instant,
    limit_ms: Option<u64>,
) -> Result<Option<TeamSectionProfile>, Error> {
    let (key, layout) = canonical_layout_from_ids(members, snaps);
    let mut songs = Vec::with_capacity(builts.len());
    let mut sum_base = 0.0f64;
    let mut sum_power = 0i64;
    for built in builts {
        if deadline_reached(start, limit_ms) {
            return Ok(None);
        }
        let Some(s) = eval_song_section(built, layout.members, layout.snaps, root_seeds, start, limit_ms)? else {
            return Ok(None);
        };
        sum_base += s.base_mean;
        sum_power += i64::from(s.power);
        songs.push(s);
    }
    let n = builts.len().max(1) as f64;
    Ok(Some(TeamSectionProfile {
        key,
        layout,
        power: (sum_power / builts.len().max(1) as i64) as i32,
        base_mean: sum_base / n,
        songs,
    }))
}

/// Exact head-to-head win probability (win = 1.0, tie = 0.5, loss = 0.0) across all 120×120 order pairs.
fn pairwise_win_prob(cand: &[f64], reference: &[f64]) -> f64 {
    if cand.is_empty() || reference.is_empty() {
        return 0.5;
    }
    let mut a = cand.to_vec();
    let mut b = reference.to_vec();
    a.sort_by(f64::total_cmp);
    b.sort_by(f64::total_cmp);
    let mut wins = 0.0f64;
    let mut j_lt = 0usize;
    let mut j_le = 0usize;
    for &x in &a {
        while j_lt < b.len() && b[j_lt] < x - 1e-9 {
            j_lt += 1;
        }
        while j_le < b.len() && b[j_le] <= x + 1e-9 {
            j_le += 1;
        }
        wins += j_lt as f64 + 0.5 * (j_le - j_lt) as f64;
    }
    wins / (a.len() * b.len()) as f64
}

fn evaluate_against_reference(
    cand: &TeamSectionProfile,
    reference: &TeamSectionProfile,
    max_base_loss: f64,
    sampled: bool,
) -> SectionPerformance {
    let n = cand.songs.len().max(1) as f64;
    let mut range_probs = [0.0f64; 3];
    let mut cand_metrics = [0.0f64; 3];
    let mut ref_metrics = [0.0f64; 3];
    let mut bonus_sum = 0.0f64;
    let mut all_win_sum = 0.0f64;

    for (cs, rs) in cand.songs.iter().zip(reference.songs.iter()) {
        let mut song_p = [0.0f64; 3];
        for r in 0..3 {
            song_p[r] = pairwise_win_prob(&cs.order_metrics[r], &rs.order_metrics[r]);
            range_probs[r] += song_p[r];
            cand_metrics[r] += cs.mean_metrics[r];
            ref_metrics[r] += rs.mean_metrics[r];
            bonus_sum += song_p[r] * cs.rank1_bonus_mean[r] + (1.0 - song_p[r]) * cs.rank2_bonus_mean[r];
        }
        // Exact all-3-range simultaneous win probability over 120×120 order pairs.
        let mut all_w = 0.0f64;
        for oc in 0..ORDERS {
            let c0 = cs.order_metrics[0][oc];
            let c1 = cs.order_metrics[1][oc];
            let c2 = cs.order_metrics[2][oc];
            for or in 0..ORDERS {
                let w0 = if c0 > rs.order_metrics[0][or] + 1e-9 {
                    1.0
                } else if (c0 - rs.order_metrics[0][or]).abs() <= 1e-9 {
                    0.5
                } else {
                    0.0
                };
                if w0 == 0.0 {
                    continue;
                }
                let w1 = if c1 > rs.order_metrics[1][or] + 1e-9 {
                    1.0
                } else if (c1 - rs.order_metrics[1][or]).abs() <= 1e-9 {
                    0.5
                } else {
                    0.0
                };
                if w1 == 0.0 {
                    continue;
                }
                let w2 = if c2 > rs.order_metrics[2][or] + 1e-9 {
                    1.0
                } else if (c2 - rs.order_metrics[2][or]).abs() <= 1e-9 {
                    0.5
                } else {
                    0.0
                };
                all_w += w0 * w1 * w2;
            }
        }
        all_win_sum += all_w / (ORDERS * ORDERS) as f64;
    }

    for r in 0..3 {
        range_probs[r] /= n;
        cand_metrics[r] /= n;
        ref_metrics[r] /= n;
    }
    let bonus_mean = bonus_sum / n;
    let total_mean = cand.base_mean + bonus_mean;
    SectionPerformance {
        versus: true,
        sampled,
        ranges: range_probs,
        base_mean: cand.base_mean,
        reference_base_mean: reference.base_mean,
        bonus_mean,
        total_mean,
        max_base_loss,
        all_win: Some(all_win_sum / n),
        metrics: Some(cand_metrics),
        baseline_metrics: Some(ref_metrics),
    }
}

fn compare_section_desc(a: &RankedSectionCandidate, b: &RankedSectionCandidate) -> Ordering {
    b.win_avg
        .total_cmp(&a.win_avg)
        .then_with(|| b.perf.all_win.unwrap_or(0.0).total_cmp(&a.perf.all_win.unwrap_or(0.0)))
        .then_with(|| b.perf.total_mean.total_cmp(&a.perf.total_mean))
        .then_with(|| b.perf.base_mean.total_cmp(&a.perf.base_mean))
        .then_with(|| b.profile.power.cmp(&a.profile.power))
        .then_with(|| a.profile.key.cmp(&b.profile.key))
}

#[allow(clippy::too_many_arguments)]
fn section_candidate_to_team(
    cand: &RankedSectionCandidate,
    rank: usize,
    targets: &[SongTarget],
    shared: bool,
    builts: &[crate::handler::BuiltProblem<'_>],
    parsed: &Parsed,
    proven: bool,
    lightweight: bool,
) -> Team {
    let aggregate = shared.then(|| TeamAggregate {
        kind: "mean",
        songs: cand
            .profile
            .songs
            .iter()
            .zip(targets.iter())
            .map(|(s, t)| TeamSongScore {
                song: t.song_ref.clone(),
                power: s.power,
                mean: s.total_mean,
                min: s.total_min,
                median: s.total_median,
                max: s.total_max,
                section_metrics: Some(s.mean_metrics),
            })
            .collect(),
    });
    let just_window = cand.just_window.clone().or_else(|| {
        (!shared && !lightweight)
            .then(|| {
                builts.first().and_then(|b| {
                    evaluate_built_just_window(
                        b,
                        cand.profile.layout.members,
                        cand.profile.layout.snaps,
                        parsed.just_window_constraint,
                    )
                    .ok()
                })
            })
            .flatten()
    });
    Team {
        rank,
        song: None,
        aggregate,
        leader: cand.profile.key.0,
        others: cand.profile.key.1,
        power: cand.profile.power,
        value: Some(TeamValue {
            score: cand.perf.total_mean.floor() as i64,
            exact: None,
            interval: None,
            payoff: None,
        }),
        bonus_percent: None,
        orders: None,
        best_order: None,
        layout: cand.profile.layout.clone(),
        rank_certified: Some(proven),
        event_rewards: None,
        levels: None,
        parking: None,
        just_window,
        section_performance: Some(cand.perf.clone()),
        timing: None,
        gekiso_guide: None,
    }
}

/// An empty answer for a run whose time limit expired before any candidate could be evaluated.
fn empty_time_limit_result(
    parsed: &Parsed,
    scope: &Value,
    total: usize,
    shared: bool,
    sampled: bool,
    root_seeds: &[u32],
    start: Instant,
) -> AnswerResult {
    let mut account = scope.clone();
    account["goal"] = json!(parsed.kind.name());
    AnswerResult {
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        aggregation: Aggregation::Expected,
        maximum_model: None,
        phase: "done",
        exit_reason: Some("timeLimit"),
        coverage: shared.then_some(CoverageReport { covered: 0, total, proven: 0 }),
        reward_sampling: sampled
            .then_some(RewardSamplingReport { kind: "fixedRoots", root_seeds: root_seeds.to_vec() }),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        optimality: OptimalityReport {
            proven: false,
            lower_bound: None,
            upper_bound: None,
            best_gap: None,
            kth_gap: None,
            fraction: None,
        },
        teams: Vec::new(),
        account,
        telemetry: json!({ "arenaSections": { "songs": total, "evaluated": 0 }, "memory": memory() }),
    }
}

/// Emit a `final: false` progress answer when `interval` has passed since `last_report` and a candidate exists.
#[allow(clippy::too_many_arguments)]
fn report_sections_progress(
    progress: &mut Option<AnswerProgress<'_>>,
    last_report: &mut Instant,
    ranked: &[RankedSectionCandidate],
    parsed: &Parsed,
    shared: bool,
    builts: &[crate::handler::BuiltProblem<'_>],
    scope: &Value,
    dataset_id: &Option<String>,
    total: usize,
    evaluated: usize,
    root_seeds: &[u32],
    sampled: bool,
    reference_base_mean: f64,
    max_base_loss: f64,
    start: Instant,
) {
    let Some(AnswerProgress { interval, report }) = progress.as_mut() else {
        return;
    };
    if ranked.is_empty() || last_report.elapsed() < *interval {
        return;
    }
    *last_report = Instant::now();
    let teams: Vec<Team> = ranked
        .iter()
        .enumerate()
        .map(|(i, c)| section_candidate_to_team(c, i + 1, &parsed.targets, shared, builts, parsed, false, true))
        .collect();
    let lower_bound = teams.first().and_then(|t| t.value.as_ref().map(|v| json!(v.score)));
    let mut account = scope.clone();
    account["goal"] = json!(parsed.kind.name());
    let res = AnswerResult {
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        aggregation: Aggregation::Expected,
        maximum_model: None,
        phase: "search",
        exit_reason: None,
        coverage: shared.then_some(CoverageReport { covered: total, total, proven: 0 }),
        reward_sampling: sampled
            .then_some(RewardSamplingReport { kind: "fixedRoots", root_seeds: root_seeds.to_vec() }),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        optimality: OptimalityReport {
            proven: false,
            lower_bound,
            upper_bound: None,
            best_gap: None,
            kth_gap: None,
            fraction: None,
        },
        teams,
        account,
        telemetry: json!({
            "arenaSections": {
                "songs": total,
                "evaluated": evaluated,
                "referenceBaseMean": reference_base_mean,
                "maxBaseLoss": max_base_loss,
            },
            "memory": memory(),
        }),
    };
    let continuation = continuation_of(&res.teams);
    report(&Answer {
        format: ANSWER_FORMAT,
        dataset_id: dataset_id.clone(),
        is_final: false,
        status: Status::Ok,
        missing: Vec::new(),
        errors: Vec::new(),
        result: Some(res),
        continuation,
    });
}

/// Run Arena section-priority search (`goal.arena.objective == "sections"`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_arena_sections(
    data: &DeckData,
    roster: &Roster,
    parsed: &Parsed,
    raw_seeds: &[ContinuationTeam],
    scope: &Value,
    dataset_id: Option<String>,
    mut progress: Option<AnswerProgress<'_>>,
    start: Instant,
) -> Result<AnswerResult, Error> {
    let cfg = parsed
        .arena_sections
        .ok_or_else(|| Error::Input("arena section search requires arena.objective=sections".into()))?;
    let total = parsed.targets.len();
    if total == 0 {
        return Err(Error::Input("arena section search requires at least one song".into()));
    }
    let shared = parsed.multi_song_mode == Some(MultiSongMode::Mean) || total > 1;
    let total_limit_ms = parsed.search.limits.time_limit_ms;
    let expired = || deadline_reached(start, total_limit_ms);

    // Build reusable per-song problems.
    let mut builts = Vec::with_capacity(total);
    let mut any_luck = false;
    for target in &parsed.targets {
        let mut req = build_target_search_request(data, parsed, target, None, Vec::new())?;
        req.k = 1;
        req.strategy = Strategy::Exhaustive;
        let built = crate::handler::build_card_pool(data, roster, &req)?;
        if built
            .context
            .request
            .objective
            .context()
            .is_some_and(|c| c.gekisou.missions.iter().take(c.gekisou.fevers.len()).any(|&m| m == 2))
        {
            any_luck = true;
        }
        builts.push(built);
    }

    let sample_count = if parsed.luck_samples > 0 {
        (parsed.luck_samples as usize).clamp(1, 256)
    } else if any_luck {
        4
    } else {
        0
    };
    let root_seeds: Vec<u32> = if sample_count > 0 { (0..sample_count as u32).collect() } else { Vec::new() };
    let sampled = sample_count > 0 && any_luck;

    let pool = &builts[0].pool;
    let domain = builts[0].domain();
    if !domain.is_feasible() {
        let mut account = scope.clone();
        account["goal"] = json!(parsed.kind.name());
        return Ok(AnswerResult {
            goal: parsed.goal.clone(),
            metric: parsed.metric.clone(),
            aggregation: Aggregation::Expected,
            maximum_model: None,
            phase: "done",
            exit_reason: Some("complete"),
            coverage: shared.then_some(CoverageReport { covered: total, total, proven: total }),
            reward_sampling: sampled.then_some(RewardSamplingReport { kind: "fixedRoots", root_seeds }),
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            optimality: OptimalityReport {
                proven: !sampled,
                lower_bound: None,
                upper_bound: None,
                best_gap: (!sampled).then_some(0.0),
                kth_gap: (!sampled).then_some(0.0),
                fraction: Some(1.0),
            },
            teams: Vec::new(),
            account,
            telemetry: json!({ "arenaSections": { "songs": total, "evaluated": 0 }, "memory": memory() }),
        });
    }

    // Step 1: Find the reference max-score team (using up to 35% of the budget).
    let ref_budget_ms = total_limit_ms.map(|ms| ((ms * 35) / 100).max(50).min(ms));
    let mut ref_parsed_search = parsed.search.clone();
    ref_parsed_search.limits.time_limit_ms = ref_budget_ms;
    ref_parsed_search.k = parsed.k.clamp(8, MAX_K);

    let mut proposal_decks: Vec<([i64; 5], [Option<i64>; 5])> = Vec::new();
    let mut ref_window = None;
    let ref_team_layout: Option<Layout> = if shared || parsed.just_window_constraint.is_some() {
        let ref_parsed = Parsed {
            kind: parsed.kind,
            goal: parsed.goal.clone(),
            metric: parsed.metric.clone(),
            exclusions: parsed.exclusions.clone(),
            k: ref_parsed_search.k,
            search: ref_parsed_search.clone(),
            custom_event_effects: None,
            manual_event: parsed.manual_event,
            bonus_event_id: parsed.bonus_event_id,
            bonus_type: parsed.bonus_type,
            parking_active: false,
            parking_event_id: None,
            targets: parsed.targets.clone(),
            multi_song_mode: Some(MultiSongMode::Mean),
            arena_sections: None,
            just_window_constraint: parsed.just_window_constraint,
            luck_samples: parsed.luck_samples,
            play_options: parsed.play_options,
            raw_play_accuracy: parsed.raw_play_accuracy,
            raw_miss_every: parsed.raw_miss_every,
            range_ranks: parsed.range_ranks,
        };
        let ref_progress = progress.as_mut().map(|p| AnswerProgress { interval: p.interval, report: &mut *p.report });
        let res =
            run_shared_mean(data, roster, &ref_parsed, raw_seeds, scope, dataset_id.clone(), ref_progress, start)?;
        if res.teams.is_empty() && parsed.just_window_constraint.is_some() {
            let mut empty = empty_time_limit_result(parsed, scope, total, shared, sampled, &root_seeds, start);
            empty.exit_reason = res.exit_reason;
            if res.optimality.proven && !sampled {
                empty.optimality = res.optimality;
                empty.coverage = shared.then_some(CoverageReport { covered: total, total, proven: total });
            }
            return Ok(empty);
        }
        ref_window = res.teams.first().and_then(|t| t.just_window.clone());
        for t in &res.teams {
            proposal_decks.push((t.layout.members, t.layout.snaps));
        }
        res.teams.first().map(|t| t.layout.clone())
    } else {
        let initial = filter_valid_seeds(data, roster, &ref_parsed_search.constraints, raw_seeds, None);
        ref_parsed_search.initial_decks = initial;
        let out = if let Some(AnswerProgress { interval, report }) = progress.as_mut() {
            let report = &mut **report;
            let mut forward = |out: RecommendationOutcome| {
                if let Ok(result) = result_of(&out, parsed, Some((data, roster)), scope, start, false) {
                    let continuation = continuation_of(&result.teams);
                    report(&Answer {
                        format: ANSWER_FORMAT,
                        dataset_id: dataset_id.clone(),
                        is_final: false,
                        status: Status::Ok,
                        missing: Vec::new(),
                        errors: Vec::new(),
                        result: Some(result),
                        continuation,
                    });
                }
            };
            let hook = ProgressHook { interval: *interval, report: &mut forward };
            crate::engine::recommend_hooked_started(data, roster, &ref_parsed_search, Some(hook), start)?
        } else {
            crate::engine::recommend_hooked_started(data, roster, &ref_parsed_search, None, start)?
        };
        let res = result_of(&out, parsed, Some((data, roster)), scope, start, false)?;
        for t in &res.teams {
            proposal_decks.push((t.layout.members, t.layout.snaps));
        }
        res.teams.first().map(|t| t.layout.clone())
    };

    let Some(ref_layout) = ref_team_layout else {
        if expired() {
            return Ok(empty_time_limit_result(parsed, scope, total, shared, sampled, &root_seeds, start));
        }
        return Err(Error::Domain("arena section search found no reference formation".into()));
    };
    if ref_window.is_none() {
        ref_window = crate::just_window::shared_window(&builts, &ref_layout, parsed.just_window_constraint)?;
    }
    let Some(ref_profile) =
        eval_team_section_profile(&builts, ref_layout.members, ref_layout.snaps, &root_seeds, start, total_limit_ms)?
    else {
        return Ok(empty_time_limit_result(parsed, scope, total, shared, sampled, &root_seeds, start));
    };
    let min_base_mean = ref_profile.base_mean * (1.0 - cfg.max_base_loss);

    let mut visited: HashSet<CanonicalKey> = HashSet::new();
    let mut ranked: Vec<RankedSectionCandidate> = Vec::new();
    let mut evaluated;
    let mut last_report = Instant::now();

    let consider = |members: [i64; 5],
                    snaps: [Option<i64>; 5],
                    visited: &mut HashSet<CanonicalKey>,
                    ranked: &mut Vec<RankedSectionCandidate>,
                    evaluated: &mut usize|
     -> Result<bool, Error> {
        if expired() {
            return Ok(false);
        }
        let Ok(deck) = pool.deck(members, snaps, [0, 1, 2, 3, 4]) else {
            return Ok(true);
        };
        let phys = PhysicalDeck { members: deck.members, snaps: deck.snaps };
        if !domain.check_deck(pool, &phys) {
            return Ok(true);
        }
        let (key, layout) = canonical_layout_from_ids(members, snaps);
        if !visited.insert(key) {
            return Ok(true);
        }
        let just_window = crate::just_window::shared_window(&builts, &layout, parsed.just_window_constraint)?;
        if just_window.as_ref().is_some_and(|w| !w.meets_target) {
            return Ok(true);
        }
        let Some(profile) =
            eval_team_section_profile(&builts, layout.members, layout.snaps, &root_seeds, start, total_limit_ms)?
        else {
            return Ok(false);
        };
        *evaluated += 1;
        if profile.base_mean + 1e-6 >= min_base_mean {
            let perf = evaluate_against_reference(&profile, &ref_profile, cfg.max_base_loss, sampled);
            let win_avg = (perf.ranges[0] + perf.ranges[1] + perf.ranges[2]) / 3.0;
            ranked.push(RankedSectionCandidate { profile, perf, win_avg, just_window });
            ranked.sort_by(compare_section_desc);
            ranked.truncate(parsed.k);
        }
        Ok(true)
    };
    let emit_progress = |progress: &mut Option<AnswerProgress<'_>>,
                         last_report: &mut Instant,
                         ranked: &[RankedSectionCandidate],
                         evaluated: usize| {
        report_sections_progress(
            progress,
            last_report,
            ranked,
            parsed,
            shared,
            &builts,
            scope,
            &dataset_id,
            total,
            evaluated,
            &root_seeds,
            sampled,
            ref_profile.base_mean,
            cfg.max_base_loss,
            start,
        );
    };

    // Always seed ranked with the already-evaluated reference team so we never simulate it twice.
    visited.insert(ref_profile.key);
    evaluated = 1;
    let ref_perf = evaluate_against_reference(&ref_profile, &ref_profile, cfg.max_base_loss, sampled);
    let ref_win_avg = (ref_perf.ranges[0] + ref_perf.ranges[1] + ref_perf.ranges[2]) / 3.0;
    ranked.push(RankedSectionCandidate {
        profile: ref_profile.clone(),
        perf: ref_perf,
        win_avg: ref_win_avg,
        just_window: ref_window,
    });
    emit_progress(&mut progress, &mut last_report, &ranked, evaluated);

    let mut proven = false;
    if let Some(all_decks) = enumerate_small_domain(pool, domain, 96) {
        let mut finished = true;
        for (m, s) in all_decks {
            if expired() {
                finished = false;
                break;
            }
            if !consider(m, s, &mut visited, &mut ranked, &mut evaluated)? {
                finished = false;
                break;
            }
            emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
        }
        proven = finished && !sampled;
    } else {
        // Add score proposals + continuation seeds.
        for (m, s) in proposal_decks {
            if expired() {
                break;
            }
            if !consider(m, s, &mut visited, &mut ranked, &mut evaluated)? {
                break;
            }
            emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
        }
        for seed in filter_valid_seeds(data, roster, &parsed.search.constraints, raw_seeds, None) {
            if expired() {
                break;
            }
            if !consider(seed.members, seed.snaps, &mut visited, &mut ranked, &mut evaluated)? {
                break;
            }
            emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
        }
        // Gather mission-focused proposals (e.g. requiring 1..=2 members for each active mission type).
        let active_missions: Vec<usize> = (0..3)
            .filter(|&m_idx| {
                builts.iter().any(|b| {
                    b.context
                        .request
                        .objective
                        .context()
                        .is_some_and(|c| c.gekisou.missions.contains(&(m_idx as i64 + 1)))
                })
            })
            .collect();
        for &m_idx in &active_missions {
            if expired() {
                break;
            }
            let mut m_req = parsed.search.clone();
            m_req.constraints.min_mission_members[m_idx] = m_req.constraints.min_mission_members[m_idx].max(2);
            m_req.k = 6;
            m_req.limits.time_limit_ms = match total_limit_ms {
                Some(ms) => {
                    let elapsed = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    Some((ms / 12).max(25).min(ms.saturating_sub(elapsed)))
                }
                None => Some(100),
            };
            if let Ok(out) = crate::engine::recommend_hooked(data, roster, &m_req, None) {
                for d in out.results {
                    if expired() {
                        break;
                    }
                    if !consider(d.members, d.snaps, &mut visited, &mut ranked, &mut evaluated)? {
                        break;
                    }
                    emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
                }
            }
        }
        // Local-search polish maximizing section win rates within the base_loss budget.
        let mut sorted_members: Vec<usize> = domain.members().to_vec();
        sorted_members.sort_by_key(|&i| {
            let m = &pool.members[i];
            let has_mission =
                m.gekisou_mission_type.is_some_and(|mt| active_missions.iter().any(|&idx| idx as i64 + 1 == mt));
            let total_p = m.power.performance.wrapping_add(m.power.technique).wrapping_add(m.power.visual);
            std::cmp::Reverse((has_mission, m.rarity, total_p))
        });
        let member_ids: Vec<i64> = sorted_members.into_iter().map(|i| pool.members[i].id).collect();
        let mut sorted_snaps: Vec<usize> = domain.snaps().to_vec();
        sorted_snaps.sort_by_key(|&i| {
            let s = &pool.snaps[i];
            let bonus = s
                .power_bonus_percent
                .performance
                .wrapping_add(s.power_bonus_percent.technique)
                .wrapping_add(s.power_bonus_percent.visual);
            std::cmp::Reverse((s.rarity, bonus))
        });
        let snap_ids: Vec<i64> = sorted_snaps.into_iter().map(|i| pool.snaps[i].id).collect();
        let mut improved = true;
        let mut rounds = 0usize;
        'polish: while improved && rounds < 3 && !expired() {
            improved = false;
            rounds += 1;
            let frontier: Vec<Layout> = ranked.iter().take(3).map(|r| r.profile.layout.clone()).collect();
            let prev_best = ranked.first().map(|r| r.win_avg).unwrap_or(-1.0);
            for base in frontier {
                if expired() {
                    break 'polish;
                }
                for slot in [0, 1, 3, 4] {
                    if expired() {
                        break 'polish;
                    }
                    let mut m = base.members;
                    let mut s = base.snaps;
                    m.swap(2, slot);
                    s.swap(2, slot);
                    if !consider(m, s, &mut visited, &mut ranked, &mut evaluated)? {
                        break 'polish;
                    }
                    emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
                }
                for i in 0..5 {
                    for j in (i + 1)..5 {
                        if expired() {
                            break 'polish;
                        }
                        if base.snaps[i] != base.snaps[j] {
                            let mut s = base.snaps;
                            s.swap(i, j);
                            if !consider(base.members, s, &mut visited, &mut ranked, &mut evaluated)? {
                                break 'polish;
                            }
                            emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
                        }
                    }
                }
                for slot in 0..5 {
                    for &sid in snap_ids.iter().take(16) {
                        if expired() {
                            break 'polish;
                        }
                        if !base.snaps.contains(&Some(sid)) {
                            let mut s = base.snaps;
                            s[slot] = Some(sid);
                            if !consider(base.members, s, &mut visited, &mut ranked, &mut evaluated)? {
                                break 'polish;
                            }
                            emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
                        }
                    }
                }
                for slot in 0..5 {
                    for &mid in member_ids.iter().take(24) {
                        if expired() {
                            break 'polish;
                        }
                        if !base.members.contains(&mid) {
                            let mut m = base.members;
                            m[slot] = mid;
                            if !consider(m, base.snaps, &mut visited, &mut ranked, &mut evaluated)? {
                                break 'polish;
                            }
                            emit_progress(&mut progress, &mut last_report, &ranked, evaluated);
                        }
                    }
                }
            }
            if ranked.first().map(|r| r.win_avg).unwrap_or(-1.0) > prev_best + 1e-9 {
                improved = true;
            }
        }
    }

    let final_teams: Vec<Team> = ranked
        .iter()
        .enumerate()
        .map(|(i, c)| section_candidate_to_team(c, i + 1, &parsed.targets, shared, &builts, parsed, proven, false))
        .collect();
    let lower_bound = final_teams.first().and_then(|t| t.value.as_ref().map(|v| json!(v.score)));
    let mut account = scope.clone();
    account["goal"] = json!(parsed.kind.name());
    Ok(AnswerResult {
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        aggregation: Aggregation::Expected,
        maximum_model: None,
        phase: "done",
        exit_reason: Some(if sampled {
            "sampled"
        } else if expired() {
            "timeLimit"
        } else {
            "complete"
        }),
        coverage: shared.then_some(CoverageReport { covered: total, total, proven: if proven { total } else { 0 } }),
        reward_sampling: sampled.then_some(RewardSamplingReport { kind: "fixedRoots", root_seeds }),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        optimality: OptimalityReport {
            proven,
            lower_bound,
            upper_bound: None,
            best_gap: proven.then_some(0.0),
            kth_gap: proven.then_some(0.0),
            fraction: proven.then_some(1.0),
        },
        teams: final_teams,
        account,
        telemetry: json!({
            "arenaSections": {
                "songs": total,
                "evaluated": evaluated,
                "referenceBaseMean": ref_profile.base_mean,
                "maxBaseLoss": cfg.max_base_loss,
            },
            "memory": memory(),
        }),
    })
}
