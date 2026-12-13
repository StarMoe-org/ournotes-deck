//! The page recommendation: an account (`ournotes.account/1`) and a request (`ournotes-deck.recommendation-request/2`)
//! in, one answer (`ournotes-deck.account-recommendation/1`) out. The request names a goal (a scene of the game, or
//! the deck power) and what to maximize; the answer ranks teams (a leader and four other members, each with a Snap)
//! by their value and reports every input problem with its JSON path. See `docs/recommendation.md`.
//!
//! A played live is valued by the mean over its 120 equally likely performance orders, or by its best order
//! (`aggregation`). Each goal and metric is
//! supported with a proof, supported without a guaranteed proof, or not supported yet ([`capabilities`]).

use crate::clock::Instant;
use crate::search::Constraints;
use crate::search::physical::ProgressHook;
use crate::types::{
    Aggregation, Execution, Fraction, FractionInterval, Limits, MAX_K, MAX_METRIC_LEVELS, MAX_METRIC_TERMS,
    MAX_TERM_WEIGHT, MaximumModel, Metric, MetricLevel, MetricTerm, Optimality, PlayPolicy, RecommendationOutcome,
    RecommendationRequest, RecommendedDeck, Scene, SimulationInput, Strategy,
};
use ournotes_sim::Error;
use ournotes_sim::account::{AccountInput, Exclusions, Issue};
use ournotes_sim::data::DeckData;
use ournotes_sim::event::{EventWindow, LocalEvent};
use ournotes_sim::live::model::{Accuracy, JudgementStream, JustRule};
use ournotes_sim::scenario::{
    ContextInput, EventPayoffInput, MultiplayerRankInput, MultiplayerResultPanelInput, MultiplayerScorePolicy,
    PowerSnapshotInput, ResultClockInput,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;

mod answer;
mod goals;
mod metrics;
pub(crate) mod multi_song;
pub(crate) mod parse;
pub(crate) mod play;
pub(crate) mod results;
pub(crate) mod wire;
pub use answer::{
    Answer, AnswerProgress, AnswerResult, BestOrder, Continuation, ContinuationTeam, CoverageReport, GekisoGuide,
    GekisoGuideAction, Interval, JustWindowCoverage, JustWindowRangeStats, Layout, OptimalityReport, OrderPoint,
    OrderTiming, Orders, Pair, PayoffValue, RewardSamplingReport, SectionPerformance, SongRef, Status, Team,
    TeamAggregate, TeamEventRewards, TeamJustWindow, TeamLevel, TeamSongScore, TeamValue, TimingStep, TimingWindow,
};
pub use goals::{GoalKind, Support, support};
use metrics::{combined_metric, metric_fields, simple_metric};
use parse::{Issues, Parsed, complete_stream, fraction, parse_request};
use results::{continuation_of, issue, result_of, status_of};
use wire::{MetricTermWire, MetricWire, RequestWire};

pub const REQUEST_FORMAT: &str = "ournotes-deck.recommendation-request/2";
pub const ANSWER_FORMAT: &str = "ournotes-deck.account-recommendation/1";
/// Teams returned when the request does not say.
pub const DEFAULT_K: usize = 5;
/// The performance orders of a played live: every order of the five members, equally likely.
pub const ORDERS: usize = 120;
// ---------------------------------------------------------------------------------------------------------------
// Request

/// Lexicographic index of a performance order among the 120 orders.
pub fn order_index(order: &[usize; 5]) -> usize {
    let mut index = 0;
    for i in 0..5 {
        index = index * (5 - i) + (i + 1..5).filter(|&j| order[j] < order[i]).count();
    }
    index
}

/// The performance order of a lexicographic index (inverse of [`order_index`]).
pub fn order_of_index(mut index: usize) -> [usize; 5] {
    let mut left = vec![0, 1, 2, 3, 4];
    let mut order = [0; 5];
    for (i, o) in order.iter_mut().enumerate() {
        let block = (1..5 - i).product::<usize>();
        *o = left.remove(index / block);
        index %= block;
    }
    order
}

// ---------------------------------------------------------------------------------------------------------------
// Answer

/// See [`crate::engine::recommend_account`].
pub(crate) fn recommend(
    data: &DeckData,
    account_json: &str,
    request_json: &str,
    progress: Option<AnswerProgress<'_>>,
) -> Answer {
    recommend_started_with_seed(data, account_json, request_json, progress, None, Instant::now())
}

/// See [`crate::engine::recommend_account_with_seed`].
pub(crate) fn recommend_with_seed(
    data: &DeckData,
    account_json: &str,
    request_json: &str,
    progress: Option<AnswerProgress<'_>>,
    seed_json: Option<&str>,
) -> Answer {
    recommend_started_with_seed(data, account_json, request_json, progress, seed_json, Instant::now())
}

#[cfg(test)]
fn recommend_started(
    data: &DeckData,
    account_json: &str,
    request_json: &str,
    progress: Option<AnswerProgress<'_>>,
    start: Instant,
) -> Answer {
    recommend_started_with_seed(data, account_json, request_json, progress, None, start)
}

/// Extract resumable seed teams from either an earlier answer JSON (`continuation.teams` or `result.teams[].layout`)
/// or a bare `{ "teams": [...] }` JSON object. Stale/malformed entries are skipped silently.
pub(crate) fn parse_seed_teams(seed_json: &str) -> Vec<ContinuationTeam> {
    let Ok(val) = serde_json::from_str::<Value>(seed_json) else {
        return Vec::new();
    };
    if let Some(arr) = val.pointer("/continuation/teams").and_then(Value::as_array) {
        let parsed: Vec<ContinuationTeam> =
            arr.iter().filter_map(|v| serde_json::from_value::<ContinuationTeam>(v.clone()).ok()).collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(arr) = val.pointer("/teams").and_then(Value::as_array) {
        let parsed: Vec<ContinuationTeam> =
            arr.iter().filter_map(|v| serde_json::from_value::<ContinuationTeam>(v.clone()).ok()).collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(arr) = val.pointer("/result/teams").and_then(Value::as_array) {
        let mut out = Vec::new();
        for item in arr {
            let Some(layout) = item.get("layout") else { continue };
            let Ok(members) = serde_json::from_value::<[i64; 5]>(layout.get("members").cloned().unwrap_or(Value::Null))
            else {
                continue;
            };
            let Ok(snaps) =
                serde_json::from_value::<[Option<i64>; 5]>(layout.get("snaps").cloned().unwrap_or(Value::Null))
            else {
                continue;
            };
            let song = item.get("song").and_then(|s| serde_json::from_value::<SongRef>(s.clone()).ok());
            out.push(ContinuationTeam { members, snaps, song });
        }
        return out;
    }
    Vec::new()
}

/// Filter seed teams to legal decks of the target domain (silently dropping stale/infeasible seeds).
pub(crate) fn filter_valid_seeds(
    data: &DeckData,
    roster: &ournotes_sim::cards::Roster,
    constraints: &Constraints,
    seeds: &[ContinuationTeam],
    song_filter: Option<&SongRef>,
) -> Vec<crate::types::DeckInput> {
    let Ok(pool) = ournotes_sim::pool::Pool::new(&data.master, roster) else {
        return Vec::new();
    };
    let Ok(domain) = crate::domain::CandidateDomain::build(&pool, constraints) else {
        return Vec::new();
    };
    if !domain.is_feasible() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for seed in seeds {
        if let Some(target_song) = song_filter
            && let Some(seed_song) = &seed.song
            && seed_song != target_song
        {
            continue;
        }
        if !seen.insert((seed.members, seed.snaps)) {
            continue;
        }
        let Ok(deck) = pool.deck(seed.members, seed.snaps, [0, 1, 2, 3, 4]) else {
            continue;
        };
        let physical = crate::search::expectation::PhysicalDeck { members: deck.members, snaps: deck.snaps };
        if domain.check_deck(&pool, &physical) {
            out.push(crate::types::DeckInput { members: seed.members, snaps: seed.snaps });
            if out.len() >= crate::types::MAX_INITIAL_DECKS {
                break;
            }
        }
    }
    out
}

/// Keep one origin through parsing, resolution, problem construction and search. A supplied origin is private to
/// this module; tests use it to represent elapsed request work without sleeping or exposing a clock override.
fn recommend_started_with_seed(
    data: &DeckData,
    account_json: &str,
    request_json: &str,
    progress: Option<AnswerProgress<'_>>,
    seed_json: Option<&str>,
    start: Instant,
) -> Answer {
    let mut answer = Answer {
        format: ANSWER_FORMAT,
        dataset_id: data.sha256.clone(),
        is_final: true,
        status: Status::Invalid,
        missing: Vec::new(),
        errors: Vec::new(),
        result: None,
        continuation: None,
    };
    let mut issues = Issues(Vec::new());
    let wire = serde_json::from_str::<RequestWire>(request_json)
        .map_err(|e| issues.add("request", "parse", e.to_string()))
        .ok();
    let account = AccountInput::from_json(account_json)
        .map_err(|e| issues.add("account", "parse", e.to_string().trim_start_matches("input: ").to_string()))
        .ok();
    let parsed = wire.and_then(|w| parse_request(data, w, &mut issues));
    // The account is resolved for the goal's facts whenever the goal is known.
    let resolved = match (&parsed, &account) {
        (Some(p), Some(account)) => {
            let resolution = account.resolve(data, crate::account::goal_of(&p.search.execution), &p.exclusions);
            answer.missing = resolution.missing;
            issues.0.extend(resolution.errors);
            resolution.resolved
        }
        _ => None,
    };
    answer.errors = issues.0;
    answer.status = status_of(&answer.missing, &answer.errors);
    let (Some(mut parsed), Some(resolved), Status::Ok) = (parsed, resolved, answer.status) else { return answer };

    // Apply custom manual-event effect table override on a cloned DeckData when requested.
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

    // Apply continuation seeds if supplied.
    let mut raw_seeds = seed_json.map(parse_seed_teams).unwrap_or_default();
    if let Some(Scene::MissionStage { stage_id }) = parsed.search.scenario.as_ref() {
        // Every frontend route consumes this same seed list. A previous stage's formation must not be submitted
        // as an incumbent of this stage; the complete search still covers every legal team.
        if let (Some(stage), Ok(pool)) = (
            effective_data.master.mission_live_stage(*stage_id),
            ournotes_sim::pool::Pool::new(&effective_data.master, resolved.roster()),
        ) {
            raw_seeds.retain(|seed| {
                pool.deck(seed.members, seed.snaps, [0, 1, 2, 3, 4]).is_ok_and(|deck| {
                    ournotes_sim::scenario::validate_mission_live_deck(stage, &deck.members.map(|m| &pool.members[m]))
                        .is_ok()
                })
            });
        } else {
            raw_seeds.clear();
        }
    }
    if !raw_seeds.is_empty() {
        let single_song = parsed.targets.first().map(|t| &t.song_ref);
        parsed.search.initial_decks = filter_valid_seeds(
            effective_data,
            resolved.roster(),
            &parsed.search.constraints,
            &raw_seeds,
            if parsed.targets.len() == 1 { single_song } else { None },
        );
    }

    let scope = resolved.scope();
    let dataset_id = answer.dataset_id.clone();
    let roster = resolved.roster();

    // Dispatch Arena section-priority search (`goal.arena.objective == "sections"`).
    if parsed.arena_sections.is_some() {
        match crate::arena_sections::run_arena_sections(
            effective_data,
            roster,
            &parsed,
            &raw_seeds,
            &scope,
            dataset_id,
            start,
        ) {
            Ok(result) => {
                answer.continuation = continuation_of(&result.teams);
                answer.result = Some(result);
            }
            Err(error) => {
                answer.errors.push(issue("request", error));
                answer.status = status_of(&answer.missing, &answer.errors);
            }
        }
        return answer;
    }

    // Dispatch cross-song individual and shared multi-song mean searches.
    if let Some(mode) = parsed.multi_song_mode {
        let multi_outcome = match mode {
            parse::MultiSongMode::Individual => multi_song::run_individual(
                effective_data,
                roster,
                &parsed,
                &raw_seeds,
                &scope,
                dataset_id,
                progress,
                start,
            ),
            parse::MultiSongMode::Mean => multi_song::run_shared_mean(
                effective_data,
                roster,
                &parsed,
                &raw_seeds,
                &scope,
                dataset_id,
                progress,
                start,
            ),
        };
        match multi_outcome {
            Ok(result) => {
                answer.continuation = continuation_of(&result.teams);
                answer.result = Some(result);
            }
            Err(error) => {
                answer.errors.push(issue("request", error));
                answer.status = status_of(&answer.missing, &answer.errors);
            }
        }
        return answer;
    }

    // Single-song / Power path: build the problem once so LUCK sampling, JUST filtering,
    // normal exact search, and post-search timing enrichment share the compiled problem.
    let cumulative_mode = parsed.play_options.cumulative_timing;
    let mut single_req = parsed.search.clone();
    if cumulative_mode.is_some() && !parsed.kind.gekisou() {
        // Widen internal Top-K slightly so candidates close to nominal best can win after cumulative timing shifts.
        single_req.k = parsed.k.clamp(12, MAX_K);
    }
    let built = match crate::handler::build_card_pool(effective_data, roster, &single_req) {
        Ok(b) => b,
        Err(error) => {
            answer.errors.push(issue("request", error));
            answer.status = status_of(&answer.missing, &answer.errors);
            return answer;
        }
    };

    // Route to finite-root LUCK sampling when explicitly requested or when LUCK great conversions apply.
    let luck_samples_needed = match crate::luck_sampling::needs_luck_sampling(&built, parsed.luck_samples) {
        Ok(n) => n,
        Err(error) => {
            answer.errors.push(issue("request", error));
            answer.status = status_of(&answer.missing, &answer.errors);
            return answer;
        }
    };
    if let Some(n) = luck_samples_needed {
        match crate::luck_sampling::run_sampled(effective_data, roster, &parsed, &built, &raw_seeds, n, &scope, start) {
            Ok(mut result) => {
                crate::timing::enrich_teams_timing(
                    &built,
                    &mut result.teams,
                    true,
                    parsed.play_options.frame_rate,
                    None,
                );
                answer.continuation = continuation_of(&result.teams);
                answer.result = Some(result);
            }
            Err(error) => {
                answer.errors.push(issue("request", error));
                answer.status = status_of(&answer.missing, &answer.errors);
            }
        }
        return answer;
    }

    // Route to JUST-window filtered search when the requested threshold exceeds the base JUST window.
    if let Some(jw_c) = parsed.just_window_constraint {
        let (base_b, base_a) = crate::just_window::base_just_window(&effective_data.master);
        if (base_b.min(base_a) as f64) + 1e-9 < jw_c.minimum_ms {
            match crate::just_window::run_filtered_search(
                effective_data,
                roster,
                &parsed,
                &built,
                jw_c,
                &raw_seeds,
                &scope,
                start,
            ) {
                Ok(mut result) => {
                    crate::timing::enrich_teams_timing(
                        &built,
                        &mut result.teams,
                        true,
                        parsed.play_options.frame_rate,
                        None,
                    );
                    answer.continuation = continuation_of(&result.teams);
                    answer.result = Some(result);
                }
                Err(error) => {
                    answer.errors.push(issue("request", error));
                    answer.status = status_of(&answer.missing, &answer.errors);
                }
            }
            return answer;
        }
    }

    let mut forward;
    let hook = match progress {
        Some(AnswerProgress { interval, report }) => {
            let parsed = &parsed;
            let scope = &scope;
            forward = move |out: RecommendationOutcome| {
                if let Ok(result) = result_of(&out, parsed, Some((effective_data, roster)), scope, start, false) {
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
            Some(ProgressHook { interval, report: &mut forward })
        }
        None => None,
    };
    let outcome = crate::search::dispatch::execute(&built, None, Some(start), hook)
        .and_then(|outcome| result_of(&outcome, &parsed, Some((effective_data, roster)), &scope, start, true));
    match outcome {
        Ok(mut result) => {
            if parsed.kind.live() {
                if parsed.kind.gekisou() {
                    let has_just_range = built
                        .context
                        .request
                        .objective
                        .context()
                        .is_some_and(|c| c.gekisou.missions.iter().take(c.gekisou.fevers.len()).any(|&m| m == 3));
                    if has_just_range || parsed.just_window_constraint.is_some() {
                        for team in &mut result.teams {
                            if team.just_window.is_none() {
                                team.just_window = crate::just_window::evaluate_built_just_window(
                                    &built,
                                    team.layout.members,
                                    team.layout.snaps,
                                    parsed.just_window_constraint,
                                )
                                .ok();
                            }
                        }
                    }
                }
                crate::timing::enrich_teams_timing(
                    &built,
                    &mut result.teams,
                    parsed.kind.gekisou(),
                    parsed.play_options.frame_rate,
                    cumulative_mode,
                );
                if cumulative_mode.is_some() {
                    result.teams.truncate(parsed.k);
                    for (i, t) in result.teams.iter_mut().enumerate() {
                        t.rank = i + 1;
                    }
                    if let Some(best) = result.teams.first().and_then(|t| t.value.as_ref()) {
                        result.optimality.lower_bound = Some(json!(best.score));
                    }
                }
            }
            answer.continuation = continuation_of(&result.teams);
            answer.result = Some(result);
        }
        Err(error) => {
            answer.errors.push(issue("request", error));
            answer.status = status_of(&answer.missing, &answer.errors);
        }
    }
    answer
}

/// What this solver computes, for a page to enable its controls. See `docs/recommendation.md`.
pub fn capabilities() -> Value {
    let goals: Vec<GoalKind> = GoalKind::ALL
        .into_iter()
        .filter(|k| k.metrics().iter().any(|m| support(*k, m) != Support::Unsupported))
        .collect();
    let mut metrics = serde_json::Map::new();
    let mut event_ids = serde_json::Map::new();
    for kind in &goals {
        metrics.insert(
            kind.name().into(),
            json!(kind.metrics().iter().filter(|m| support(*kind, m) != Support::Unsupported).collect::<Vec<_>>()),
        );
        event_ids.insert(kind.name().into(), kind.reads_event_ids());
    }
    let support_by_goal: std::collections::BTreeMap<_, _> = GoalKind::ALL
        .iter()
        .map(|kind| {
            let metrics: std::collections::BTreeMap<_, _> =
                kind.metrics().iter().map(|metric| (*metric, support(*kind, metric).name())).collect();
            (kind.name(), metrics)
        })
        .collect();
    let mut caps = json!({
        "requestFormat": REQUEST_FORMAT,
        "answerFormat": ANSWER_FORMAT,
        "accountFormat": ournotes_sim::account::FORMAT,
        "goals": goals.iter().map(|k| k.name()).collect::<Vec<_>>(),
        "metrics": metrics.clone(),
        "defaultAggregation": "expected",
        "aggregations": {"expected": metrics.clone(), "maximum": metrics},
        "aggregationLaw": {
            "expected": "mean over the 120 equally likely performance orders of the payoff at the order's expected score under the declared lottery law",
            "maximum": "maximum over the 120 performance orders of the payoff at the order's expected score over its random draws",
        },
        "aggregationTieBreak": {
            "expected": ["expectedPayoff", "power", "canonicalTeamKey"],
            "maximum": ["maximumPayoff", "power", "canonicalTeamKey"],
        },
        "maximumModel": MaximumModel::for_execution(true),
        "maximumBestOrder": "the first performance order, in lexicographic order, proved to attain the greatest value",
        "accuracy": {"great": true, "good": true, "bad": true, "miss": true, "just": true},
        "frameRates": ournotes_sim::live::model::SUPPORTED_FRAME_RATES,
        "play": {"completeStream":true,"field":"goal.play","mutuallyExclusiveWith":"goal.accuracy",
            "judgements":"NoteSimulateJudgement: 1 Miss, 2 Bad, 3 Good, 4 Great, 5 Perfect, 6 Just"},
        "patternPlay": {"field":"goal.play","kind":"pattern",
            "required":["greatFraction","justFraction","missEvery"],
            "goals":goals.iter().filter(|k| k.live()).map(|k| k.name()).collect::<Vec<_>>(),
            "fractions":{"minimum":0,"maximum":1,"justRequiresGekisou":true},
            "missEvery":{"minimum":0,"integer":true,"zero":"no Miss",
                "positive":"every Nth judged note, in native stream order (chart time, note id)"},
            "accuracyBeforeMisses":true,"completeStream":true,"survivalProbability":false},
        "scoreAndLife": {"requiresCompleteJudgementStream":true,"survivalProbability":false},
        "skip": {"musicIdOrChallengeMusicIdOrTryMusicId":true,"mutuallyExclusive":true,
            "challengeMetrics":["score","scoreAtLeast","cappedScore","eventPoints","eventItems"],
            "tryMetrics":["score","scoreAtLeast","cappedScore","eventPoints","challengePoints","eventItems"]},
        "ranks": [1, 2, 3, 4, 5],
        "rankConfirmation": "onCompletion",
        "rankAssumption": "player-declared rank 1..=5 per completed Battle/Arena range; native 1.3.1 completion timestamp range-score queries",
        "eventIds": event_ids,
        "luckMissions": true,
        "luckGreatConversions": true,
        "provenGoals": goals.iter().map(|k| k.name()).collect::<Vec<_>>(),
        "support": support_by_goal,
        "memoryBudgetBytes": null,
        "lottery": "certified expected scores; each order earns its payoff at its expected score, equal step and target payoffs rank by expected score, and only proved rank separation or equality certifies TopK",
        "accuracyLaw": "deterministic evenly spread Greats; Just share of remaining eligible notes",
        "tieBreak": ["expectedPayoff", "power", "canonicalTeamKey"],
        "challengePointPriorities": {
            "priorities": ["eventPointsFirst", "eventItemsFirst"],
            "objective": "lexicographicExpected", "primary": "challengePoints",
        },
        "combinedMetric": {
            "kind": "combined", "field": "metric.levels", "objective": "lexicographicWeightedExpectedSums",
            "termMetrics": "metrics", "weights": "integer",
            "maxLevels": MAX_METRIC_LEVELS, "maxTerms": MAX_METRIC_TERMS, "maxWeight": MAX_TERM_WEIGHT,
            "consumption": "metric.consumption",
        },
        "eventItemRewards": {
            "selection": "exactResultGrade", "eventGroupField": "eventGroup",
            "rowsPerGrade": 1, "probabilityMarker": 10000,
        },
        "eventRewardProjection": {
            "field": "eventContext.rewardProjection", "metrics": ["eventPoints", "challengePoints", "eventItems"],
            "balanceValidation": false, "cumulativeRewards": false,
        },
        "eventMusicRanking": {
            "goal": "challengeLive", "metric": "score", "key": "challengeMusicId",
            "record": "maximum solo score across difficulties",
            "optimization": "expected solo score for the selected challenge song and difficulty",
            "serverRankPrediction": false,
        },
    });
    let extra = json!({
        "gekisouRank": true,
        "gekisouRangeRanks": true,
        "rewardRoomModes": ["battle", "solo"],
        "manualEventBonuses": true,
        "songRules": true,
        "arenaRules": true,
        "arenaSections": true,
        "crossSong": true,
        "crossSongMean": true,
        "resume": true,
        "teamGrowth": true,
        "eventParking": true,
        "minMissionMembers": true,
        "minComboBonus": true,
        "minJustWindow": true,
        "justWindowCoverage": true,
        "luckSampling": true,
        "orderTiming": true,
        "optimalTimingGuide": true,
        "gekisoTimingGuide": true,
        "cumulativeTiming": true,
    });
    if let (Some(dst), Some(src)) = (caps.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    caps
}

#[cfg(test)]
#[path = "../tests/fixtures/request_budget.rs"]
mod request_budget;

#[cfg(test)]
#[path = "../tests/fixtures/account_bounds.rs"]
mod account_bounds;

#[cfg(test)]
mod tests;
