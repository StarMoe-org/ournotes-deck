//! Finite-root LUCK sampling solver (`goal.luckSamples > 0` and `luckGreatConversions` fallback).
//!
//! When a Gekisou live contains a LUCK range and either:
//! - the caller explicitly requests `goal.luckSamples > 0`, or
//! - the play contains Great judgements that a held judgement-conversion skill can convert
//!   (where exact lottery DP cannot certify),
//!
//! this module evaluates candidate formations across all 120 performance orders and deterministic
//! fixed root seeds `0..root_seeds` using `ournotes-sim`'s exact `LiveModel`, and performs
//! warm-started local search (or full enumeration on small domains).

use crate::clock::Instant;
use crate::domain::CandidateDomain;
use crate::just_window::{deck_meets_just_constraint, evaluate_built_just_window};
use crate::recommendation::multi_song::{canonical_layout_from_ids, enumerate_small_domain};
use crate::recommendation::parse::Parsed;
use crate::recommendation::results::memory;
use crate::recommendation::{
    AnswerResult, BestOrder, ContinuationTeam, Layout, ORDERS, OptimalityReport, OrderPoint, Orders, Pair,
    PayoffValue, RewardSamplingReport, Team, TeamLevel, TeamValue, filter_valid_seeds, order_index, order_of_index,
};
use crate::search::expectation::{self, PhysicalDeck};
use crate::search::reward::payoff_of;
use crate::search::uniform;
use crate::types::{
    Aggregation, Execution, FractionInterval, MAX_K, MaximumModel, Metric, PlayPolicy,
    RecommendationRequest, Strategy,
};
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
struct SampledDeckEval {
    key: CanonicalKey,
    layout: Layout,
    power: i32,
    mean_score: f64,
    primary_payoff: f64,
    lower_payoff: f64,
    upper_payoff: f64,
    order_scores: Vec<i64>,
    order_payoffs: Vec<i64>,
    best_order_idx: usize,
    level_means: Option<Vec<f64>>,
    term_means: Option<Vec<Vec<Option<f64>>>>,
}

fn compare_sampled_desc(a: &SampledDeckEval, b: &SampledDeckEval, metric: &Metric) -> Ordering {
    if matches!(metric, Metric::Combined { .. })
        && let (Some(la), Some(lb)) = (&a.level_means, &b.level_means)
    {
        for (va, vb) in la.iter().zip(lb.iter()) {
            let c = vb.total_cmp(va);
            if c != Ordering::Equal {
                return c;
            }
        }
    }
    b.primary_payoff
        .total_cmp(&a.primary_payoff)
        .then_with(|| b.mean_score.total_cmp(&a.mean_score))
        .then_with(|| b.power.cmp(&a.power))
        .then_with(|| a.key.cmp(&b.key))
}

/// Check if a built problem needs finite-root LUCK sampling (either explicitly requested or due to
/// Great judgement conversions on a LUCK song).
pub(crate) fn needs_luck_sampling(
    built: &crate::handler::BuiltProblem<'_>,
    requested_samples: u32,
) -> Result<Option<usize>, Error> {
    let lottery = crate::search::physical::certified_engine::lottery_mode(
        &built.pool,
        &built.context.request,
        &built.context.plan.domain,
    )?;
    if lottery != crate::search::physical::certified_engine::LotteryMode::Certified {
        return Ok(None);
    }
    if requested_samples > 0 {
        return Ok(Some((requested_samples as usize).clamp(1, 256)));
    }
    if crate::search::physical::certified_engine::converts_great(
        &built.pool,
        &built.context.request.objective,
        &built.context.plan.domain,
    )? {
        return Ok(Some(4));
    }
    Ok(None)
}

fn eval_deck_sampled(
    built: &crate::handler::BuiltProblem<'_>,
    metric: &Metric,
    aggregation: Aggregation,
    root_seeds: &[u32],
    members: [i64; 5],
    snaps: [Option<i64>; 5],
) -> Result<SampledDeckEval, Error> {
    let (key, layout) = canonical_layout_from_ids(members, snaps);
    let deck = built.pool.deck(layout.members, layout.snaps, [0, 1, 2, 3, 4])?;
    let physical = PhysicalDeck { members: deck.members, snaps: deck.snaps };
    let ctx = expectation::context(&built.pool, &physical, &built.context.request.objective)?;
    let power = ctx.params.total_power;
    let event_input = built.context.context_input.event_payoff.as_ref();
    let effective_metric = built.context.plan.metric.as_ref().unwrap_or(metric);

    let all_orders = uniform::all_orders();
    let orders_vec: Vec<Vec<usize>> = all_orders.iter().map(|o| o.to_vec()).collect();
    let ordered = ctx.into_ordered();
    let r = root_seeds.len().max(1);
    let mut ord_score_sums = [0.0f64; ORDERS];
    let mut ord_payoff_sums = [0.0f64; ORDERS];
    let mut seed_score_sums = vec![0.0f64; r];
    let mut seed_payoff_sums = vec![0.0f64; r];

    let combined_levels = match metric {
        Metric::Combined { levels } => Some(levels),
        _ => None,
    };
    let mut order_level_sums: Option<Vec<Vec<f64>>> =
        combined_levels.map(|ls| vec![vec![0.0; ls.len()]; ORDERS]);
    let mut order_term_sums: Option<Vec<Vec<Vec<f64>>>> = combined_levels
        .map(|ls| vec![ls.iter().map(|l| vec![0.0; l.terms.len()]).collect(); ORDERS]);

    for (si, &seed) in root_seeds.iter().enumerate() {
        ordered.simulate_orders(built.pool.master, &orders_vec, LiveRandom::new(seed as i32), |idx, model| {
            let ord_idx = order_index(&all_orders[idx]);
            let score = model.score();
            let final_life = Some(model.current_life());
            let payoff = payoff_of(
                &built.pool,
                &built.context.request,
                effective_metric,
                event_input,
                &physical,
                score,
                power,
                final_life,
            )? as f64;
            ord_score_sums[ord_idx] += f64::from(score);
            ord_payoff_sums[ord_idx] += payoff;
            seed_score_sums[si] += f64::from(score);
            seed_payoff_sums[si] += payoff;

            if let Some(levels) = combined_levels {
                for (li, level) in levels.iter().enumerate() {
                    let mut lvl_val = 0.0f64;
                    for (ti, term) in level.terms.iter().enumerate() {
                        let tv = payoff_of(
                            &built.pool,
                            &built.context.request,
                            &term.metric,
                            event_input,
                            &physical,
                            score,
                            power,
                            final_life,
                        )? as f64;
                        lvl_val += tv * (term.weight as f64);
                        order_term_sums.as_mut().unwrap()[ord_idx][li][ti] += tv;
                    }
                    order_level_sums.as_mut().unwrap()[ord_idx][li] += lvl_val;
                }
            }
            Ok(())
        })?;
    }
    let mut order_scores_f64 = vec![0.0f64; ORDERS];
    let mut order_payoffs_f64 = vec![0.0f64; ORDERS];
    for ord_idx in 0..ORDERS {
        order_scores_f64[ord_idx] = ord_score_sums[ord_idx] / r as f64;
        order_payoffs_f64[ord_idx] = ord_payoff_sums[ord_idx] / r as f64;
    }

    let order_scores: Vec<i64> = order_scores_f64.iter().map(|&v| v.round() as i64).collect();
    let order_payoffs: Vec<i64> = order_payoffs_f64.iter().map(|&v| v.round() as i64).collect();
    let best_order_idx = (0..ORDERS)
        .max_by(|&i, &j| {
            order_payoffs_f64[i]
                .total_cmp(&order_payoffs_f64[j])
                .then_with(|| order_scores_f64[i].total_cmp(&order_scores_f64[j]))
                .then_with(|| j.cmp(&i))
        })
        .unwrap_or(0);

    let (mean_score, primary_payoff, lower_payoff, upper_payoff, level_means, term_means) =
        if aggregation == Aggregation::Maximum {
            let best_s = order_scores_f64[best_order_idx];
            let best_p = order_payoffs_f64[best_order_idx];
            let lm = order_level_sums
                .as_ref()
                .map(|ls| ls[best_order_idx].iter().map(|&v| v / r as f64).collect());
            let tm = order_term_sums.as_ref().map(|ts| {
                ts[best_order_idx]
                    .iter()
                    .map(|row| row.iter().map(|&v| Some(v / r as f64)).collect())
                    .collect()
            });
            (best_s, best_p, best_p, best_p, lm, tm)
        } else {
            let mean_s = order_scores_f64.iter().sum::<f64>() / ORDERS as f64;
            let mean_p = order_payoffs_f64.iter().sum::<f64>() / ORDERS as f64;
            let seed_means: Vec<f64> = seed_payoff_sums.iter().map(|&s| s / ORDERS as f64).collect();
            let lo = seed_means.iter().copied().fold(mean_p, f64::min);
            let hi = seed_means.iter().copied().fold(mean_p, f64::max);
            let lm = order_level_sums.as_ref().map(|ls| {
                let n_lvls = ls[0].len();
                (0..n_lvls)
                    .map(|li| ls.iter().map(|row| row[li]).sum::<f64>() / (ORDERS * r) as f64)
                    .collect()
            });
            let tm = order_term_sums.as_ref().map(|ts| {
                let n_lvls = ts[0].len();
                (0..n_lvls)
                    .map(|li| {
                        let n_terms = ts[0][li].len();
                        (0..n_terms)
                            .map(|ti| Some(ts.iter().map(|o| o[li][ti]).sum::<f64>() / (ORDERS * r) as f64))
                            .collect()
                    })
                    .collect()
            });
            (mean_s, mean_p, lo, hi, lm, tm)
        };

    Ok(SampledDeckEval {
        key,
        layout,
        power,
        mean_score,
        primary_payoff,
        lower_payoff,
        upper_payoff,
        order_scores,
        order_payoffs,
        best_order_idx,
        level_means,
        term_means,
    })
}

fn sampled_to_team(
    eval: &SampledDeckEval,
    rank: usize,
    parsed: &Parsed,
    data: &DeckData,
    roster: &Roster,
    built: &crate::handler::BuiltProblem<'_>,
) -> Team {
    let score_metric = matches!(parsed.search.metric, Metric::Score);
    let maximum = parsed.search.aggregation == Aggregation::Maximum;
    let members_of = |i: usize| order_of_index(i).map(|s| eval.layout.members[s]);
    let mut by_score: Vec<usize> = (0..ORDERS).collect();
    by_score.sort_by_key(|&i| (eval.order_scores[i], i));
    let max_idx = (0..ORDERS).max_by_key(|&i| (eval.order_scores[i], std::cmp::Reverse(i))).unwrap_or(0);
    let orders = Orders {
        count: ORDERS,
        min: OrderPoint { score: eval.order_scores[by_score[0]], order: members_of(by_score[0]) },
        median: OrderPoint { score: eval.order_scores[by_score[ORDERS / 2 - 1]], order: members_of(by_score[ORDERS / 2 - 1]) },
        max: OrderPoint { score: eval.order_scores[max_idx], order: members_of(max_idx) },
        best: BestOrder {
            score: eval.order_scores[eval.best_order_idx],
            payoff: (!score_metric).then_some(eval.order_payoffs[eval.best_order_idx]),
            order: members_of(eval.best_order_idx),
        },
        values: eval.order_scores.clone(),
        payoff_values: (!score_metric).then(|| eval.order_payoffs.clone()),
    };
    let best_order = maximum.then(|| BestOrder {
        score: eval.order_scores[eval.best_order_idx],
        payoff: (!score_metric).then_some(eval.order_payoffs[eval.best_order_idx]),
        order: members_of(eval.best_order_idx),
    });
    let payoff = if score_metric {
        None
    } else {
        let primary_val = eval
            .level_means
            .as_ref()
            .and_then(|ls| ls.first().copied())
            .unwrap_or(eval.primary_payoff);
        Some(PayoffValue {
            score: primary_val,
            exact: None,
            interval: FractionInterval::from_f64(
                eval.lower_payoff.min(primary_val),
                eval.upper_payoff.max(primary_val),
            )
            .ok(),
        })
    };
    let levels = match (&eval.level_means, &eval.term_means) {
        (Some(ls), Some(ts)) => Some(
            ls.iter()
                .zip(ts.iter())
                .map(|(&lv, terms)| TeamLevel {
                    value: PayoffValue { score: lv, exact: None, interval: None },
                    terms: terms
                        .iter()
                        .map(|t| t.map(|v| PayoffValue { score: v, exact: None, interval: None }))
                        .collect(),
                })
                .collect(),
        ),
        _ => None,
    };
    let bonus_percent = match (parsed.bonus_event_id, parsed.bonus_type) {
        (Some(ev_id), Some(btype)) => crate::parking::team_event_bonus_10000(
            &data.master,
            roster,
            ev_id,
            &eval.layout.members,
            &eval.layout.snaps,
            btype,
        )
        .map(|bp| f64::from(bp) / 100.0),
        _ => None,
    };
    let just_window =
        evaluate_built_just_window(built, eval.layout.members, eval.layout.snaps, parsed.just_window_constraint).ok();

    Team {
        rank,
        song: None,
        aggregate: None,
        leader: eval.key.0,
        others: eval.key.1,
        power: eval.power,
        value: Some(TeamValue {
            score: eval.mean_score.floor() as i64,
            exact: None,
            interval: None,
            payoff,
        }),
        bonus_percent,
        orders: Some(orders),
        best_order,
        layout: eval.layout.clone(),
        rank_certified: Some(false),
        event_rewards: None,
        levels,
        parking: None,
        just_window,
        section_performance: None,
        timing: None,
        gekiso_guide: None,
    }
}

/// Run finite-root LUCK sampling search for a single song.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_sampled(
    data: &DeckData,
    roster: &Roster,
    parsed: &Parsed,
    built: &crate::handler::BuiltProblem<'_>,
    raw_seeds: &[ContinuationTeam],
    sample_count: usize,
    scope: &Value,
    start: Instant,
) -> Result<AnswerResult, Error> {
    let root_seeds: Vec<u32> = (0..sample_count as u32).collect();
    let domain: &CandidateDomain = &built.context.plan.domain;
    let total_limit_ms = parsed.search.limits.time_limit_ms;
    let expired = || total_limit_ms.is_some_and(|ms| start.elapsed() >= Duration::from_millis(ms));

    if !domain.is_feasible() {
        let mut account = scope.clone();
        account["goal"] = json!(parsed.kind.name());
        return Ok(AnswerResult {
            goal: parsed.goal.clone(),
            metric: parsed.metric.clone(),
            aggregation: parsed.search.aggregation,
            maximum_model: (parsed.search.aggregation == Aggregation::Maximum)
                .then(|| MaximumModel::for_execution(parsed.kind.live())),
            phase: "done",
            exit_reason: Some("sampled"),
            coverage: None,
            reward_sampling: Some(RewardSamplingReport { kind: "fixedRoots", root_seeds }),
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
            telemetry: json!({ "luckSampling": { "rootSeeds": sample_count, "evaluated": 0 }, "memory": memory() }),
        });
    }

    let mut visited: HashSet<CanonicalKey> = HashSet::new();
    let mut top: Vec<SampledDeckEval> = Vec::new();
    let mut evaluated = 0usize;

    let try_deck = |members: [i64; 5],
                    snaps: [Option<i64>; 5],
                    visited: &mut HashSet<CanonicalKey>,
                    top: &mut Vec<SampledDeckEval>,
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
        if let Some(jw_c) = parsed.just_window_constraint
            && !deck_meets_just_constraint(built, layout.members, layout.snaps, jw_c)
        {
            return Ok(());
        }
        let eval = eval_deck_sampled(
            built,
            &parsed.search.metric,
            parsed.search.aggregation,
            &root_seeds,
            layout.members,
            layout.snaps,
        )?;
        *evaluated += 1;
        top.push(eval);
        top.sort_by(|a, b| compare_sampled_desc(a, b, &parsed.search.metric));
        top.truncate(parsed.k);
        Ok(())
    };

    if let Some(all_decks) = enumerate_small_domain(&built.pool, domain, 128) {
        for (m, s) in all_decks {
            if expired() {
                break;
            }
            try_deck(m, s, &mut visited, &mut top, &mut evaluated)?;
        }
    } else {
        // 1) Continuation seeds.
        let valid_seeds = filter_valid_seeds(data, roster, &parsed.search.constraints, raw_seeds, None);
        for seed in valid_seeds {
            if expired() {
                break;
            }
            try_deck(seed.members, seed.snaps, &mut visited, &mut top, &mut evaluated)?;
        }
        // 2) Power warm-start proposals under the same constraints.
        if !expired() {
            let mut power_req = RecommendationRequest {
                format: parsed.search.format.clone(),
                execution: Execution::Power {
                    music_id: parsed.targets.first().map(|t| t.song_ref.music_id),
                    event_parameter: false,
                },
                scenario: None,
                context: parsed.search.context.clone(),
                metric: Metric::Power,
                aggregation: Aggregation::Expected,
                goal: None,
                constraints: parsed.search.constraints.clone(),
                k: parsed.k.clamp(12, MAX_K),
                strategy: Strategy::BranchAndBound,
                limits: crate::types::Limits {
                    time_limit_ms: Some(total_limit_ms.map(|m| (m / 6).max(30)).unwrap_or(100)),
                    ..Default::default()
                },
                network_confirmations: None,
                simulation: Default::default(),
                initial_decks: Vec::new(),
                song_rules: None,
            };
            if let Ok(out) = crate::engine::recommend_hooked(data, roster, &power_req, None) {
                for d in out.results {
                    if expired() {
                        break;
                    }
                    try_deck(d.members, d.snaps, &mut visited, &mut top, &mut evaluated)?;
                }
            }
            // 3) Theoretical-best exact Gekisou proposals (no Great conversions -> certified solver works!).
            if !expired()
                && let Execution::Live { score_id, gekisou, .. } = &parsed.search.execution
            {
                let mut tb_req = parsed.search.clone();
                tb_req.execution = Execution::Live {
                    score_id: *score_id,
                    gekisou: *gekisou,
                    play: PlayPolicy::TheoreticalBest,
                };
                tb_req.k = parsed.k.clamp(8, MAX_K);
                tb_req.limits.time_limit_ms = Some(total_limit_ms.map(|m| (m / 4).max(50)).unwrap_or(200));
                if let Ok(out) = crate::engine::recommend_hooked(data, roster, &tb_req, None) {
                    for d in out.results {
                        if expired() {
                            break;
                        }
                        try_deck(d.members, d.snaps, &mut visited, &mut top, &mut evaluated)?;
                    }
                }
            }
            let _ = &mut power_req;
        }
        // 4) Local-search polish (leader rotation, snap swap/substitution, top-member substitution).
        let member_ids: Vec<i64> = domain.members().iter().map(|&i| built.pool.members[i].id).collect();
        let snap_ids: Vec<i64> = domain.snaps().iter().map(|&i| built.pool.snaps[i].id).collect();
        let mut improved = true;
        let mut rounds = 0usize;
        while improved && rounds < 3 && !expired() {
            improved = false;
            rounds += 1;
            let frontier: Vec<Layout> = top.iter().take(3).map(|e| e.layout.clone()).collect();
            let prev_best = top.first().map(|e| e.primary_payoff).unwrap_or(-1e30);
            for base in frontier {
                for slot in [0, 1, 3, 4] {
                    if expired() {
                        break;
                    }
                    let mut m = base.members;
                    let mut s = base.snaps;
                    m.swap(2, slot);
                    s.swap(2, slot);
                    try_deck(m, s, &mut visited, &mut top, &mut evaluated)?;
                }
                for i in 0..5 {
                    for j in (i + 1)..5 {
                        if expired() {
                            break;
                        }
                        if base.snaps[i] != base.snaps[j] {
                            let mut s = base.snaps;
                            s.swap(i, j);
                            try_deck(base.members, s, &mut visited, &mut top, &mut evaluated)?;
                        }
                    }
                }
                for slot in 0..5 {
                    for &sid in snap_ids.iter().take(16) {
                        if expired() {
                            break;
                        }
                        if !base.snaps.contains(&Some(sid)) {
                            let mut s = base.snaps;
                            s[slot] = Some(sid);
                            try_deck(base.members, s, &mut visited, &mut top, &mut evaluated)?;
                        }
                    }
                }
                for slot in 0..5 {
                    for &mid in member_ids.iter().take(20) {
                        if expired() {
                            break;
                        }
                        if !base.members.contains(&mid) {
                            let mut m = base.members;
                            m[slot] = mid;
                            try_deck(m, base.snaps, &mut visited, &mut top, &mut evaluated)?;
                        }
                    }
                }
            }
            if top.first().map(|e| e.primary_payoff).unwrap_or(-1e30) > prev_best + 1e-9 {
                improved = true;
            }
        }
    }

    let final_teams: Vec<Team> = top
        .iter()
        .enumerate()
        .map(|(i, e)| sampled_to_team(e, i + 1, parsed, data, roster, built))
        .collect();
    let lower_bound = final_teams.first().and_then(|t| {
        t.value.as_ref().map(|v| {
            if let Some(p) = &v.payoff {
                json!(p.score)
            } else {
                json!(v.score)
            }
        })
    });
    let mut account = scope.clone();
    account["goal"] = json!(parsed.kind.name());
    Ok(AnswerResult {
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        aggregation: parsed.search.aggregation,
        maximum_model: (parsed.search.aggregation == Aggregation::Maximum)
            .then(|| MaximumModel::for_execution(parsed.kind.live())),
        phase: "done",
        exit_reason: Some("sampled"),
        coverage: None,
        reward_sampling: Some(RewardSamplingReport { kind: "fixedRoots", root_seeds }),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        optimality: OptimalityReport {
            proven: false,
            lower_bound,
            upper_bound: None,
            best_gap: None,
            kth_gap: None,
            fraction: None,
        },
        teams: final_teams,
        account,
        telemetry: json!({
            "luckSampling": { "rootSeeds": sample_count, "evaluated": evaluated },
            "memory": memory(),
        }),
    })
}
