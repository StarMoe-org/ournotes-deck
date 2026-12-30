//! Cross-song individual search (`musicIds` / `challengeMusicIds` / `tryMusicIds` / multi-song `arena.songs`)
//! and shared multi-song mean search (`multiSong: "mean"` / `arena.mode: "shared"`).

use super::parse::{MultiSongMode, Parsed, SongTarget, build_network_confirmations, build_play_for_song};
use super::results::{continuation_of, exact, exit_reason_label, maximum_valued, memory, result_of, teams};
use super::*;
use crate::search::expectation::PhysicalDeck;
use crate::types::{DeckInput, ExitReason};
use ournotes_sim::cards::Roster;
use ournotes_sim::pool::Pool;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

/// Build a single-song [`RecommendationRequest`] specialized to `target`.
pub(crate) fn build_target_search_request(
    data: &DeckData,
    parsed: &Parsed,
    target: &SongTarget,
    time_limit_ms: Option<u64>,
    initial_decks: Vec<DeckInput>,
) -> Result<RecommendationRequest, Error> {
    let mut req = parsed.search.clone();
    req.scenario = Some(target.scenario.clone());
    req.execution = match &parsed.search.execution {
        Execution::Skip { .. } => Execution::Skip { score_id: target.score_id },
        Execution::Live { gekisou, play, .. } => {
            let song_play = if let Some(acc) = parsed.raw_play_accuracy {
                build_play_for_song(
                    data,
                    parsed.kind,
                    target.scenario.scenario(),
                    parsed.search.song_rules,
                    target.score_id,
                    acc,
                    parsed.raw_miss_every,
                    parsed.play_options.frame_rate,
                )?
            } else {
                play.clone()
            };
            Execution::Live { score_id: target.score_id, gekisou: *gekisou, play: song_play }
        }
        Execution::Power { .. } => parsed.search.execution.clone(),
    };
    if let Some(rs) = parsed.range_ranks {
        req.network_confirmations = Some(build_network_confirmations(
            data,
            target.scenario.scenario(),
            parsed.search.song_rules,
            target.score_id,
            rs,
        )?);
    }
    req.limits.time_limit_ms = time_limit_ms;
    req.initial_decks = initial_decks;
    Ok(req)
}

/// Compare two fractions `a` and `b` exactly (`a.n * b.d` vs `b.n * a.d`), falling back to f64.
fn cmp_payoff(a: &PayoffValue, b: &PayoffValue) -> Ordering {
    if let (Some(fa), Some(fb)) = (&a.exact, &b.exact)
        && let (Ok((na, da)), Ok((nb, db))) = (exact(fa), exact(fb))
    {
        // Avoid overflow by checking i128 bounds; fallback to f64 only for extreme denominators.
        if let (Ok(dai), Ok(dbi)) = (i128::try_from(da), i128::try_from(db))
            && let (Some(lhs), Some(rhs)) = (na.checked_mul(dbi), nb.checked_mul(dai))
        {
            return lhs.cmp(&rhs);
        }
    }
    a.score.total_cmp(&b.score)
}

/// Compare two teams descending (best team first).
pub(crate) fn compare_teams_desc(a: &Team, b: &Team, metric: &Metric) -> Ordering {
    let primary = match metric {
        Metric::Power => b.power.cmp(&a.power),
        Metric::Combined { .. } => {
            let mut ord = Ordering::Equal;
            if let (Some(la), Some(lb)) = (&a.levels, &b.levels) {
                for (va, vb) in la.iter().zip(lb.iter()) {
                    let c = cmp_payoff(&vb.value, &va.value);
                    if c != Ordering::Equal {
                        ord = c;
                        break;
                    }
                }
            }
            ord
        }
        Metric::Score => match (&a.value, &b.value) {
            (Some(va), Some(vb)) => {
                if let (Some(fa), Some(fb)) = (&va.exact, &vb.exact)
                    && let (Ok((na, da)), Ok((nb, db))) = (exact(fa), exact(fb))
                    && let (Ok(dai), Ok(dbi)) = (i128::try_from(da), i128::try_from(db))
                    && let (Some(lhs), Some(rhs)) = (nb.checked_mul(dai), na.checked_mul(dbi))
                {
                    lhs.cmp(&rhs)
                } else {
                    vb.score.cmp(&va.score)
                }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
        _ => match (a.value.as_ref().and_then(|v| v.payoff.as_ref()), b.value.as_ref().and_then(|v| v.payoff.as_ref()))
        {
            (Some(pa), Some(pb)) => cmp_payoff(pb, pa).then_with(|| {
                let sa = a.value.as_ref().map_or(0, |v| v.score);
                let sb = b.value.as_ref().map_or(0, |v| v.score);
                sb.cmp(&sa)
            }),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
    };
    primary
        .then_with(|| b.power.cmp(&a.power))
        .then_with(|| (a.leader, a.others).cmp(&(b.leader, b.others)))
        .then_with(|| a.song.cmp(&b.song))
}

fn team_lower_bound_value(team: &Team, metric: &Metric) -> Option<Value> {
    match metric {
        Metric::Power => Some(json!(team.power)),
        Metric::Score => team.value.as_ref().map(|v| json!(v.score)),
        _ => team.value.as_ref().and_then(|v| {
            v.payoff.as_ref().map(|p| {
                if matches!(metric, Metric::ScoreAtLeast { .. } | Metric::ScoreAndLifeAtLeast { .. }) {
                    json!(p.score)
                } else {
                    json!(p.score.floor() as i64)
                }
            })
        }),
    }
}

/// Build a single-song view of `parsed` for `target` so parking / result formatting reads the right song.
fn parsed_for_target(parsed: &Parsed, target: &SongTarget, req: RecommendationRequest) -> Parsed {
    Parsed {
        kind: parsed.kind,
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        exclusions: parsed.exclusions.clone(),
        k: parsed.k,
        search: req,
        custom_event_effects: None,
        manual_event: parsed.manual_event,
        bonus_event_id: parsed.bonus_event_id,
        bonus_type: parsed.bonus_type,
        parking_active: parsed.parking_active,
        parking_event_id: parsed.parking_event_id,
        targets: vec![target.clone()],
        multi_song_mode: None,
        arena_sections: parsed.arena_sections,
        just_window_constraint: parsed.just_window_constraint,
        luck_samples: parsed.luck_samples,
        play_options: parsed.play_options,
        raw_play_accuracy: parsed.raw_play_accuracy,
        raw_miss_every: parsed.raw_miss_every,
        range_ranks: parsed.range_ranks,
    }
}

/// Execute a cross-song individual search across `parsed.targets`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_individual(
    data: &DeckData,
    roster: &Roster,
    parsed: &Parsed,
    raw_seeds: &[ContinuationTeam],
    scope: &Value,
    dataset_id: Option<String>,
    mut progress: Option<AnswerProgress<'_>>,
    start: Instant,
) -> Result<AnswerResult, Error> {
    // Prioritize targets whose song appears in continuation seeds first.
    let mut seed_priority: BTreeMap<&SongRef, usize> = BTreeMap::new();
    for (idx, seed) in raw_seeds.iter().enumerate() {
        if let Some(song) = &seed.song {
            seed_priority.entry(song).or_insert(idx);
        }
    }
    let mut order: Vec<usize> = (0..parsed.targets.len()).collect();
    order.sort_by_key(|&i| (seed_priority.get(&parsed.targets[i].song_ref).copied().unwrap_or(usize::MAX), i));

    let total = parsed.targets.len();
    let total_limit_ms = parsed.search.limits.time_limit_ms;
    let mut covered = 0usize;
    let mut proven_count = 0usize;
    let mut exit_reason = "complete";
    let mut global_teams: Vec<Team> = Vec::new();
    let mut last_report = Instant::now();

    for (pos, &target_idx) in order.iter().enumerate() {
        let target = &parsed.targets[target_idx];
        let per_song_limit = if let Some(limit_ms) = total_limit_ms {
            let elapsed = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
            if elapsed >= limit_ms {
                exit_reason = "timeLimit";
                break;
            }
            let remaining = limit_ms - elapsed;
            let songs_left = (total - pos) as u64;
            Some((remaining / songs_left.max(1)).max(1))
        } else {
            None
        };

        let initial_decks =
            filter_valid_seeds(data, roster, &parsed.search.constraints, raw_seeds, Some(&target.song_ref));
        let req = build_target_search_request(data, parsed, target, per_song_limit, initial_decks)?;
        let built = crate::handler::build_card_pool(data, roster, &req)?;
        let song_parsed = parsed_for_target(parsed, target, req);
        let (mut song_teams, song_proven, song_exit) =
            if let Some(n) = crate::luck_sampling::needs_luck_sampling(&built, parsed.luck_samples)? {
                let res = crate::luck_sampling::run_sampled(
                    data,
                    roster,
                    &song_parsed,
                    &built,
                    raw_seeds,
                    n,
                    scope,
                    Instant::now(),
                )?;
                (res.teams, false, "sampled")
            } else if let Some(jw_c) = parsed.just_window_constraint
                && (crate::just_window::base_just_window(&data.master)
                    .0
                    .min(crate::just_window::base_just_window(&data.master).1) as f64)
                    < jw_c.minimum_ms
            {
                let res = crate::just_window::run_filtered_search(
                    data,
                    roster,
                    &song_parsed,
                    &built,
                    jw_c,
                    raw_seeds,
                    scope,
                    Instant::now(),
                )?;
                (res.teams, res.optimality.proven, res.exit_reason.unwrap_or("complete"))
            } else {
                let outcome = crate::search::dispatch::execute(&built, None, Instant::now(), 0.0, None)?;
                let mut ts = teams(&outcome, &song_parsed, Some((data, roster)), true)?;
                if parsed.kind.live() {
                    if parsed.kind.gekisou() {
                        let has_just_range =
                            built.context.request.objective.context().is_some_and(|c| {
                                c.gekisou.missions.iter().take(c.gekisou.fevers.len()).any(|&m| m == 3)
                            });
                        if has_just_range || parsed.just_window_constraint.is_some() {
                            for t in &mut ts {
                                if t.just_window.is_none() {
                                    t.just_window = crate::just_window::evaluate_built_just_window(
                                        &built,
                                        t.layout.members,
                                        t.layout.snaps,
                                        parsed.just_window_constraint,
                                    )
                                    .ok();
                                }
                            }
                        }
                    }
                    crate::timing::enrich_teams_timing(
                        &built,
                        &mut ts,
                        parsed.kind.gekisou(),
                        parsed.play_options.frame_rate,
                        parsed.play_options.cumulative_timing,
                    );
                }
                (ts, outcome.optimality == Optimality::Proven, exit_reason_label(outcome.exit_reason))
            };
        for team in &mut song_teams {
            team.song = Some(target.song_ref.clone());
        }

        covered += 1;
        if song_proven {
            proven_count += 1;
        }
        if song_exit == "sampled" {
            exit_reason = "sampled";
        } else if song_exit == "timeLimit" && exit_reason == "complete" {
            exit_reason = "timeLimit";
        } else if song_exit == "candidateLimit" && exit_reason == "complete" {
            exit_reason = "candidateLimit";
        }

        // Merge into global Top-K (deduplicated by canonical team + song).
        for team in song_teams {
            if let Some(existing) = global_teams
                .iter_mut()
                .find(|t| t.leader == team.leader && t.others == team.others && t.song == team.song)
            {
                if compare_teams_desc(&team, existing, &parsed.search.metric) == Ordering::Less {
                    *existing = team;
                }
            } else {
                global_teams.push(team);
            }
        }
        global_teams.sort_by(|a, b| compare_teams_desc(a, b, &parsed.search.metric));
        global_teams.truncate(parsed.k);
        for (i, t) in global_teams.iter_mut().enumerate() {
            t.rank = i + 1;
        }

        if let Some(AnswerProgress { interval, report }) = progress.as_mut()
            && last_report.elapsed() >= *interval
        {
            last_report = Instant::now();
            let mut account = scope.clone();
            account["goal"] = json!(parsed.kind.name());
            let lower_bound = global_teams.first().and_then(|t| team_lower_bound_value(t, &parsed.search.metric));
            let res = AnswerResult {
                goal: parsed.goal.clone(),
                metric: parsed.metric.clone(),
                aggregation: parsed.search.aggregation,
                maximum_model: (parsed.search.aggregation == Aggregation::Maximum)
                    .then(|| MaximumModel::for_execution(parsed.kind.live())),
                phase: "search",
                exit_reason: None,
                coverage: Some(CoverageReport { covered, total, proven: proven_count }),
                reward_sampling: None,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                optimality: OptimalityReport {
                    proven: false,
                    lower_bound,
                    upper_bound: None,
                    best_gap: None,
                    kth_gap: None,
                    fraction: Some(covered as f64 / total.max(1) as f64),
                },
                teams: global_teams.clone(),
                account,
                telemetry: json!({
                    "crossSong": { "covered": covered, "total": total, "proven": proven_count },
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
    }

    let proven = covered == total && proven_count == total;
    let lower_bound = global_teams.first().and_then(|t| team_lower_bound_value(t, &parsed.search.metric));
    let mut account = scope.clone();
    account["goal"] = json!(parsed.kind.name());
    Ok(AnswerResult {
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        aggregation: parsed.search.aggregation,
        maximum_model: (parsed.search.aggregation == Aggregation::Maximum)
            .then(|| MaximumModel::for_execution(parsed.kind.live())),
        phase: "done",
        exit_reason: Some(if proven { "complete" } else { exit_reason }),
        coverage: Some(CoverageReport { covered, total, proven: proven_count }),
        reward_sampling: None,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        optimality: OptimalityReport {
            proven,
            lower_bound: lower_bound.clone(),
            upper_bound: proven.then_some(lower_bound).flatten(),
            best_gap: proven.then_some(0.0),
            kth_gap: proven.then_some(0.0),
            fraction: Some(covered as f64 / total.max(1) as f64),
        },
        teams: global_teams,
        account,
        telemetry: json!({
            "crossSong": { "covered": covered, "total": total, "proven": proven_count },
            "memory": memory(),
        }),
    })
}

/// Canonical team identity `(leader, sorted_others)` and physical layout `[m0, m1, leader, m3, m4]`.
type CanonicalKey = (Pair, [Pair; 4]);

/// A team's member and Snap ids in slot order.
type DeckIds = ([i64; 5], [Option<i64>; 5]);

#[derive(Clone)]
struct SharedEval {
    just_window: Option<TeamJustWindow>,
    key: CanonicalKey,
    layout: Layout,
    mean_score: f64,
    power: i32,
    songs: Vec<TeamSongScore>,
}

pub(crate) fn canonical_layout_from_ids(members: [i64; 5], snaps: [Option<i64>; 5]) -> (CanonicalKey, Layout) {
    let pair = |s: usize| Pair { member: members[s], snap: snaps[s] };
    let leader = pair(2);
    let mut others = [pair(0), pair(1), pair(3), pair(4)];
    others.sort();
    let layout = Layout {
        members: [others[0].member, others[1].member, leader.member, others[2].member, others[3].member],
        snaps: [others[0].snap, others[1].snap, leader.snap, others[2].snap, others[3].snap],
    };
    ((leader, others), layout)
}

fn eval_shared_song_fast(
    built: &crate::handler::BuiltProblem<'_>,
    members: [i64; 5],
    snaps: [Option<i64>; 5],
    orders_arr: &[[usize; 5]],
    orders_vec: &[Vec<usize>],
    splice_skills: &mut Option<std::sync::Arc<ournotes_sim::live::full::LuckSkills>>,
) -> Result<Option<(i32, f64, f64, f64, f64)>, Error> {
    let spec = &built.context.spec;
    let metric = built.context.plan.metric.as_ref().unwrap_or(&spec.metric);
    if !matches!(built.context.request.objective.inner(), crate::search::Objective::LiveScore { .. })
        || !matches!(metric, crate::types::Metric::Score)
        || spec.aggregation != crate::types::Aggregation::Expected
        || spec.network_confirmations.is_some()
        || spec.simulation.music_length_ms.is_some()
        || spec.simulation.score_music_length_ms.is_some()
        || spec.simulation.live_finished_from_frame.is_some()
    {
        return Ok(None);
    }
    let deck = built.pool.deck(members, snaps, [0, 1, 2, 3, 4])?;
    let physical = PhysicalDeck { members: deck.members, snaps: deck.snaps };
    let ctx = crate::search::expectation::context(&built.pool, &physical, &built.context.request.objective)?;
    if ctx.gekisou.as_ref().is_some_and(|g| g.missions.contains(&2)) {
        return Ok(None);
    }
    let power = ctx.params.total_power;
    let mut scores = if let Some(setup) = &ctx.gekisou {
        if splice_skills.is_none() {
            *splice_skills = Some(std::sync::Arc::new(ournotes_sim::live::full::luck_skills(built.pool.master)?));
        }
        let skills = splice_skills.as_ref().expect("initialized");
        match ournotes_sim::live::full::lottery_free_orders(
            built.pool.master,
            skills,
            &ctx.performers,
            &ctx.notes,
            &ctx.events,
            ctx.params,
            setup,
            &ctx.play,
            &ctx.delta_times,
            ctx.rank_confirmations.as_deref(),
            orders_arr,
        ) {
            Ok(scores) => scores,
            Err(Error::Unsupported(_) | Error::Capacity(_)) => {
                let ordered = ctx.into_ordered();
                let mut scores = vec![0i32; ORDERS];
                let mut saw_draw = false;
                ordered.simulate_orders(
                    built.pool.master,
                    orders_vec,
                    ournotes_sim::live::random::LiveRandom::new(0),
                    |idx, model| {
                        if model.draws() != 0 {
                            saw_draw = true;
                        }
                        scores[idx] = model.score();
                        Ok(())
                    },
                )?;
                if saw_draw {
                    return Ok(None);
                }
                scores
            }
            Err(err) => return Err(err),
        }
    } else {
        let ordered = ctx.into_ordered();
        let mut scores = vec![0i32; ORDERS];
        let mut saw_draw = false;
        ordered.simulate_orders(
            built.pool.master,
            orders_vec,
            ournotes_sim::live::random::LiveRandom::new(0),
            |idx, model| {
                if model.draws() != 0 {
                    saw_draw = true;
                }
                scores[idx] = model.score();
                Ok(())
            },
        )?;
        if saw_draw {
            return Ok(None);
        }
        scores
    };
    let mean = scores.iter().map(|&s| i64::from(s)).sum::<i64>() as f64 / ORDERS as f64;
    scores.sort_unstable();
    let min_s = f64::from(scores[0]);
    let median_s = (f64::from(scores[59]) + f64::from(scores[60])) * 0.5;
    let max_s = f64::from(scores[119]);
    Ok(Some((power, mean, min_s, median_s, max_s)))
}

#[allow(clippy::too_many_arguments)]
fn eval_shared_deck(
    builts: &[crate::handler::BuiltProblem<'_>],
    parsed: &Parsed,
    members: [i64; 5],
    snaps: [Option<i64>; 5],
    orders_arr: &[[usize; 5]],
    orders_vec: &[Vec<usize>],
    splice_skills: &mut Option<std::sync::Arc<ournotes_sim::live::full::LuckSkills>>,
) -> Result<Option<SharedEval>, Error> {
    let (key, layout) = canonical_layout_from_ids(members, snaps);
    let targets = &parsed.targets;
    let just_window = crate::just_window::shared_window(builts, &layout, parsed.just_window_constraint)?;
    if just_window.as_ref().is_some_and(|w| !w.meets_target) {
        return Ok(None);
    }
    let mut songs = Vec::with_capacity(targets.len());
    let mut sum_mean = 0.0f64;
    let mut sum_power = 0i64;
    for (built, target) in builts.iter().zip(targets.iter()) {
        if let Some((power, mean, min_s, median_s, max_s)) =
            eval_shared_song_fast(built, layout.members, layout.snaps, orders_arr, orders_vec, splice_skills)?
        {
            sum_mean += mean;
            sum_power += i64::from(power);
            songs.push(TeamSongScore {
                song: target.song_ref.clone(),
                power,
                mean,
                min: min_s,
                median: median_s,
                max: max_s,
                section_metrics: None,
            });
            continue;
        }
        let out = crate::auxiliary::evaluate_built(built, layout.members, layout.snaps)?;
        let deck = out
            .results
            .first()
            .ok_or_else(|| Error::Domain("shared multi-song fixed evaluation returned no deck".into()))?;
        let mean = if let Some(score) = &deck.expected_score {
            let (n, d) = exact(score)?;
            n as f64 / d as f64
        } else if let Some(iv) = &deck.score_interval {
            iv.lower_f64()
        } else {
            0.0
        };
        let (min_s, median_s, max_s) = if deck.order_outcomes.len() == ORDERS {
            let mut scores: Vec<f64> = deck.order_outcomes.iter().map(|o| f64::from(o.1)).collect();
            scores.sort_by(f64::total_cmp);
            (scores[0], (scores[59] + scores[60]) * 0.5, scores[119])
        } else {
            (mean, mean, mean)
        };
        sum_mean += mean;
        sum_power += i64::from(deck.power);
        songs.push(TeamSongScore {
            song: target.song_ref.clone(),
            power: deck.power,
            mean,
            min: min_s,
            median: median_s,
            max: max_s,
            section_metrics: None,
        });
    }
    let n = targets.len().max(1) as f64;
    Ok(Some(SharedEval {
        just_window,
        key,
        layout,
        mean_score: sum_mean / n,
        power: (sum_power / targets.len().max(1) as i64) as i32,
        songs,
    }))
}

fn compare_shared_desc(a: &SharedEval, b: &SharedEval) -> Ordering {
    b.mean_score.total_cmp(&a.mean_score).then_with(|| b.power.cmp(&a.power)).then_with(|| a.key.cmp(&b.key))
}

fn shared_eval_to_team(eval: &SharedEval, rank: usize, proven: bool) -> Team {
    Team {
        rank,
        song: None,
        aggregate: Some(TeamAggregate { kind: "mean", songs: eval.songs.clone() }),
        leader: eval.key.0,
        others: eval.key.1,
        power: eval.power,
        value: Some(TeamValue { score: eval.mean_score.floor() as i64, exact: None, interval: None, payoff: None }),
        bonus_percent: None,
        orders: None,
        best_order: None,
        layout: eval.layout.clone(),
        rank_certified: Some(proven),
        event_rewards: None,
        levels: None,
        parking: None,
        just_window: eval.just_window.clone(),
        section_performance: None,
        timing: None,
        gekiso_guide: None,
    }
}

/// Enumerate all legal canonical decks when the domain is small enough (at most `cap` decks).
pub(crate) fn enumerate_small_domain(
    pool: &Pool<'_>,
    domain: &crate::domain::CandidateDomain,
    cap: usize,
) -> Option<Vec<DeckIds>> {
    if !domain.is_feasible() {
        return Some(Vec::new());
    }
    let members = domain.members();
    let snaps = domain.snaps();
    if members.len() > 10 || snaps.len() > 10 {
        return None;
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut m_slots = [0usize; 5];
    let mut s_slots = [None; 5];

    #[allow(clippy::too_many_arguments)]
    fn rec_snaps(
        slot: usize,
        pool: &Pool<'_>,
        domain: &crate::domain::CandidateDomain,
        snaps: &[usize],
        m_slots: &[usize; 5],
        s_slots: &mut [Option<usize>; 5],
        used_snaps: &mut [bool],
        seen: &mut HashSet<CanonicalKey>,
        out: &mut Vec<([i64; 5], [Option<i64>; 5])>,
        cap: usize,
    ) -> bool {
        if out.len() > cap {
            return false;
        }
        if slot == 5 {
            let physical = PhysicalDeck { members: *m_slots, snaps: *s_slots };
            if domain.check_deck(pool, &physical) {
                let mids = m_slots.map(|i| pool.members[i].id);
                let sids = s_slots.map(|o| o.map(|i| pool.snaps[i].id));
                let (key, layout) = canonical_layout_from_ids(mids, sids);
                if seen.insert(key) {
                    out.push((layout.members, layout.snaps));
                    if out.len() > cap {
                        return false;
                    }
                }
            }
            return true;
        }
        let m = m_slots[slot];
        if snaps.is_empty() {
            if domain.allows_pair(m, None) {
                s_slots[slot] = None;
                if domain.can_complete_snaps(&s_slots[..=slot], 4 - slot) {
                    return rec_snaps(slot + 1, pool, domain, snaps, m_slots, s_slots, used_snaps, seen, out, cap);
                }
            }
            return true;
        }
        for (idx, &s) in snaps.iter().enumerate() {
            if !used_snaps[idx] && domain.allows_pair(m, Some(s)) {
                s_slots[slot] = Some(s);
                if domain.can_complete_snaps(&s_slots[..=slot], 4 - slot) {
                    used_snaps[idx] = true;
                    let ok = rec_snaps(slot + 1, pool, domain, snaps, m_slots, s_slots, used_snaps, seen, out, cap);
                    used_snaps[idx] = false;
                    if !ok {
                        return false;
                    }
                }
            }
        }
        if (snaps.len() < 5 || domain.bound_snap_of(m) == Some(None)) && domain.allows_pair(m, None) {
            s_slots[slot] = None;
            if domain.can_complete_snaps(&s_slots[..=slot], 4 - slot)
                && !rec_snaps(slot + 1, pool, domain, snaps, m_slots, s_slots, used_snaps, seen, out, cap)
            {
                return false;
            }
        }
        true
    }

    let mut used_snaps = vec![false; snaps.len()];
    // Choose leader first, then 4 sorted others.
    let n = members.len();
    for li in 0..n {
        let leader_m = members[li];
        if domain.leader().is_some_and(|l| l != leader_m) {
            continue;
        }
        let leader_char = pool.members[leader_m].character_id;
        m_slots[2] = leader_m;
        for a in 0..n {
            if a == li || pool.members[members[a]].character_id == leader_char {
                continue;
            }
            m_slots[0] = members[a];
            let ca = pool.members[members[a]].character_id;
            for b in (a + 1)..n {
                if b == li {
                    continue;
                }
                let cb = pool.members[members[b]].character_id;
                if cb == leader_char || cb == ca {
                    continue;
                }
                m_slots[1] = members[b];
                for c in (b + 1)..n {
                    if c == li {
                        continue;
                    }
                    let cc = pool.members[members[c]].character_id;
                    if cc == leader_char || cc == ca || cc == cb {
                        continue;
                    }
                    m_slots[3] = members[c];
                    for d in (c + 1)..n {
                        if d == li {
                            continue;
                        }
                        let cd = pool.members[members[d]].character_id;
                        if cd == leader_char || cd == ca || cd == cb || cd == cc {
                            continue;
                        }
                        m_slots[4] = members[d];
                        if !domain.check_members_complete(pool, &m_slots) {
                            continue;
                        }
                        if !rec_snaps(
                            0,
                            pool,
                            domain,
                            snaps,
                            &m_slots,
                            &mut s_slots,
                            &mut used_snaps,
                            &mut seen,
                            &mut out,
                            cap,
                        ) {
                            return None;
                        }
                    }
                }
            }
        }
    }
    Some(out)
}

/// Execute a shared multi-song mean search (`multiSong: "mean"` or `arena.mode: "shared"`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_shared_mean(
    data: &DeckData,
    roster: &Roster,
    parsed: &Parsed,
    raw_seeds: &[ContinuationTeam],
    scope: &Value,
    dataset_id: Option<String>,
    mut progress: Option<AnswerProgress<'_>>,
    start: Instant,
) -> Result<AnswerResult, Error> {
    let total = parsed.targets.len();
    if total == 0 {
        return Err(Error::Input("shared multi-song search requires at least one song".into()));
    }
    let filter = parsed.just_window_constraint.filter(|&c| crate::just_window::needs_filter(&data.master, c));
    if total == 1 {
        let target = &parsed.targets[0];
        let initial = filter_valid_seeds(data, roster, &parsed.search.constraints, raw_seeds, None);
        let req = build_target_search_request(data, parsed, target, parsed.search.limits.time_limit_ms, initial)?;
        let mut res = if let Some(constraint) = filter {
            let built = crate::handler::build_card_pool(data, roster, &req)?;
            let song = parsed_for_target(parsed, target, req);
            if let Some(n) = crate::luck_sampling::needs_luck_sampling(&built, parsed.luck_samples)? {
                crate::luck_sampling::run_sampled(data, roster, &song, &built, raw_seeds, n, scope, start)?
            } else {
                crate::just_window::run_filtered_search(
                    data, roster, &song, &built, constraint, raw_seeds, scope, start,
                )?
            }
        } else {
            let outcome = crate::engine::recommend_hooked_started(data, roster, &req, None, start)?;
            result_of(&outcome, parsed, Some((data, roster)), scope, start, true)?
        };
        let proven = res.optimality.proven;
        for team in &mut res.teams {
            let mean = team
                .value
                .as_ref()
                .and_then(|v| v.exact.as_ref().and_then(|f| exact(f).ok().map(|(n, d)| n as f64 / d as f64)))
                .or_else(|| team.value.as_ref().map(|v| v.score as f64))
                .unwrap_or(0.0);
            let (min_s, med_s, max_s) = if let Some(ord) = &team.orders {
                (ord.min.score as f64, ord.median.score as f64, ord.max.score as f64)
            } else {
                (mean, mean, mean)
            };
            team.aggregate = Some(TeamAggregate {
                kind: "mean",
                songs: vec![TeamSongScore {
                    song: target.song_ref.clone(),
                    power: team.power,
                    mean,
                    min: min_s,
                    median: med_s,
                    max: max_s,
                    section_metrics: None,
                }],
            });
        }
        res.coverage = Some(CoverageReport { covered: 1, total: 1, proven: usize::from(proven) });
        return Ok(res);
    }

    // Build reusable fixed-evaluation problems for all N songs.
    let mut requests = Vec::with_capacity(total);
    let mut builts = Vec::with_capacity(total);
    for target in &parsed.targets {
        let mut req = build_target_search_request(data, parsed, target, None, Vec::new())?;
        req.k = 1;
        req.strategy = Strategy::Exhaustive;
        let built = crate::handler::build_card_pool(data, roster, &req)?;
        requests.push(req);
        builts.push(built);
    }
    let pool = Pool::new(&data.master, roster)?;
    let domain = crate::domain::CandidateDomain::build(&pool, &parsed.search.constraints)?;
    if !domain.is_feasible() {
        let mut account = scope.clone();
        account["goal"] = json!(parsed.kind.name());
        return Ok(AnswerResult {
            goal: parsed.goal.clone(),
            metric: parsed.metric.clone(),
            aggregation: parsed.search.aggregation,
            maximum_model: None,
            phase: "done",
            exit_reason: Some("complete"),
            coverage: Some(CoverageReport { covered: total, total, proven: total }),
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
            telemetry: json!({ "sharedMean": { "songs": total, "evaluated": 0 }, "memory": memory() }),
        });
    }

    let total_limit_ms = parsed.search.limits.time_limit_ms;
    let expired = || total_limit_ms.is_some_and(|ms| start.elapsed() >= Duration::from_millis(ms));
    let mut visited: HashSet<CanonicalKey> = HashSet::new();
    let mut top: Vec<SharedEval> = Vec::new();
    let mut evaluated = 0usize;
    let last_report = Instant::now();
    let orders_arr = crate::search::uniform::all_orders();
    let orders_vec: Vec<Vec<usize>> = orders_arr.iter().map(|o| o.to_vec()).collect();
    let mut splice_skills: Option<std::sync::Arc<ournotes_sim::live::full::LuckSkills>> = None;

    #[allow(clippy::too_many_arguments)]
    fn consider_deck(
        pool: &Pool<'_>,
        domain: &crate::domain::CandidateDomain,
        builts: &[crate::handler::BuiltProblem<'_>],
        parsed: &Parsed,
        visited: &mut HashSet<CanonicalKey>,
        top: &mut Vec<SharedEval>,
        evaluated: &mut usize,
        orders_arr: &[[usize; 5]],
        orders_vec: &[Vec<usize>],
        splice_skills: &mut Option<std::sync::Arc<ournotes_sim::live::full::LuckSkills>>,
        members: [i64; 5],
        snaps: [Option<i64>; 5],
    ) -> Result<bool, Error> {
        let Ok(deck) = pool.deck(members, snaps, [0, 1, 2, 3, 4]) else {
            return Ok(false);
        };
        let phys = PhysicalDeck { members: deck.members, snaps: deck.snaps };
        if !domain.check_deck(pool, &phys) {
            return Ok(false);
        }
        let (key, layout) = canonical_layout_from_ids(members, snaps);
        if !visited.insert(key) {
            return Ok(false);
        }
        *evaluated += 1;
        let Some(eval) =
            eval_shared_deck(builts, parsed, layout.members, layout.snaps, orders_arr, orders_vec, splice_skills)?
        else {
            return Ok(false);
        };
        top.push(eval);
        top.sort_by(compare_shared_desc);
        top.truncate(parsed.k);
        Ok(true)
    }

    // Fast path for tiny domains: exact enumeration proves optimality directly.
    let mut proven = false;
    let mut upper_bound: Option<f64> = None;
    let mut exit_reason = "complete";

    if let Some(all_decks) = enumerate_small_domain(&pool, &domain, 256) {
        let mut all_done = true;
        for (m, s) in all_decks {
            if expired() {
                all_done = false;
                exit_reason = "timeLimit";
                break;
            }
            consider_deck(
                &pool,
                &domain,
                &builts,
                parsed,
                &mut visited,
                &mut top,
                &mut evaluated,
                &orders_arr,
                &orders_vec,
                &mut splice_skills,
                m,
                s,
            )?;
        }
        if all_done {
            proven = true;
            upper_bound = top.first().map(|t| t.mean_score);
        }
    } else {
        // Phase 1: Continuation seeds + per-song single-song searches to gather strong proposals and an upper bound.
        let valid_seeds = filter_valid_seeds(data, roster, &parsed.search.constraints, raw_seeds, None);
        for seed in valid_seeds {
            if expired() {
                exit_reason = "timeLimit";
                break;
            }
            consider_deck(
                &pool,
                &domain,
                &builts,
                parsed,
                &mut visited,
                &mut top,
                &mut evaluated,
                &orders_arr,
                &orders_vec,
                &mut splice_skills,
                seed.members,
                seed.snaps,
            )?;
        }

        let phase1_cap_ms = total_limit_ms.map(|ms| (ms * 45 / 100).max(50)).unwrap_or(2000);
        let per_song_ms = (phase1_cap_ms / total as u64).max(20);
        let mut song_uppers: Vec<Option<f64>> = Vec::with_capacity(total);
        let mut proposal_decks: Vec<([i64; 5], [Option<i64>; 5])> = Vec::new();

        for (target, built) in parsed.targets.iter().zip(&builts) {
            if expired() {
                exit_reason = "timeLimit";
                break;
            }
            let mut req = build_target_search_request(data, parsed, target, Some(per_song_ms), Vec::new())?;
            req.k = parsed.k.clamp(8, MAX_K);
            if let Some(constraint) = filter {
                let mut song = parsed_for_target(parsed, target, req);
                song.k = song.search.k;
                let result = crate::just_window::run_filtered_search(
                    data,
                    roster,
                    &song,
                    built,
                    constraint,
                    &[],
                    scope,
                    Instant::now(),
                )?;
                proposal_decks.extend(result.teams.into_iter().map(|t| (t.layout.members, t.layout.snaps)));
                song_uppers.push(None);
                continue;
            }
            if let Ok(outcome) = crate::engine::recommend_hooked(data, roster, &req, None) {
                let u = if outcome.optimality == Optimality::Proven {
                    outcome.results.first().and_then(|d| {
                        d.expected_score
                            .as_ref()
                            .and_then(|f| exact(f).ok().map(|(n, d)| n as f64 / d as f64))
                            .or_else(|| d.score_interval.as_ref().map(|iv| iv.upper_f64()))
                    })
                } else {
                    outcome
                        .telemetry
                        .proof
                        .global_upper_bound
                        .as_deref()
                        .and_then(|s| s.parse::<i128>().ok())
                        .map(|n| n as f64 / ORDERS as f64)
                };
                song_uppers.push(u);
                for d in outcome.results {
                    proposal_decks.push((d.members, d.snaps));
                }
            } else {
                song_uppers.push(None);
            }
        }
        if song_uppers.len() == total && song_uppers.iter().all(Option::is_some) {
            let u = song_uppers.iter().map(|x| x.unwrap()).sum::<f64>() / total as f64;
            upper_bound = Some(u);
        }

        for (m, s) in proposal_decks {
            if expired() {
                exit_reason = "timeLimit";
                break;
            }
            consider_deck(
                &pool,
                &domain,
                &builts,
                parsed,
                &mut visited,
                &mut top,
                &mut evaluated,
                &orders_arr,
                &orders_vec,
                &mut splice_skills,
                m,
                s,
            )?;
        }

        // Emit intermediate progress after Phase 1.
        if let Some(AnswerProgress { interval, report }) = progress.as_mut()
            && !top.is_empty()
            && last_report.elapsed() >= *interval
        {
            let prog_teams: Vec<Team> =
                top.iter().enumerate().map(|(i, e)| shared_eval_to_team(e, i + 1, false)).collect();
            let mut account = scope.clone();
            account["goal"] = json!(parsed.kind.name());
            let lower = prog_teams.first().and_then(|t| t.value.as_ref().map(|v| json!(v.score)));
            let res = AnswerResult {
                goal: parsed.goal.clone(),
                metric: parsed.metric.clone(),
                aggregation: parsed.search.aggregation,
                maximum_model: None,
                phase: "search",
                exit_reason: None,
                coverage: Some(CoverageReport { covered: total, total, proven: 0 }),
                reward_sampling: None,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                optimality: OptimalityReport {
                    proven: false,
                    lower_bound: lower,
                    upper_bound: upper_bound.map(|u| json!(u.ceil() as i64)),
                    best_gap: None,
                    kth_gap: None,
                    fraction: None,
                },
                teams: prog_teams,
                account,
                telemetry: json!({ "sharedMean": { "songs": total, "evaluated": evaluated }, "memory": memory() }),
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

        // Phase 2: Coordinate-ascent local search (leader rotation, snap swap/replace, member substitution).
        let mut sorted_members: Vec<usize> = domain.members().to_vec();
        sorted_members.sort_by_key(|&i| {
            let m = &pool.members[i];
            let total_p = m.power.performance.wrapping_add(m.power.technique).wrapping_add(m.power.visual);
            std::cmp::Reverse((m.rarity, total_p))
        });
        let candidate_member_ids: Vec<i64> = sorted_members.into_iter().map(|i| pool.members[i].id).collect();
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
        let candidate_snap_ids: Vec<i64> = sorted_snaps.into_iter().map(|i| pool.snaps[i].id).collect();
        let mut improved = true;
        let mut rounds = 0usize;
        while improved && rounds < 4 && !expired() {
            improved = false;
            rounds += 1;
            let frontier: Vec<Layout> = top.iter().take(4).map(|e| e.layout.clone()).collect();
            let prev_best = top.first().map(|e| e.mean_score).unwrap_or(-1.0);
            for base in frontier {
                if expired() {
                    exit_reason = "timeLimit";
                    break;
                }
                // 1) Leader rotations.
                for slot in [0, 1, 3, 4] {
                    if expired() {
                        break;
                    }
                    let mut m = base.members;
                    let mut s = base.snaps;
                    m.swap(2, slot);
                    s.swap(2, slot);
                    consider_deck(
                        &pool,
                        &domain,
                        &builts,
                        parsed,
                        &mut visited,
                        &mut top,
                        &mut evaluated,
                        &orders_arr,
                        &orders_vec,
                        &mut splice_skills,
                        m,
                        s,
                    )?;
                }
                // 2) Pairwise snap swaps.
                for i in 0..5 {
                    for j in (i + 1)..5 {
                        if expired() {
                            break;
                        }
                        if base.snaps[i] != base.snaps[j] {
                            let mut s = base.snaps;
                            s.swap(i, j);
                            consider_deck(
                                &pool,
                                &domain,
                                &builts,
                                parsed,
                                &mut visited,
                                &mut top,
                                &mut evaluated,
                                &orders_arr,
                                &orders_vec,
                                &mut splice_skills,
                                base.members,
                                s,
                            )?;
                        }
                    }
                }
                // 3) Single snap substitutions.
                for slot in 0..5 {
                    for &sid in &candidate_snap_ids {
                        if expired() {
                            break;
                        }
                        if base.snaps.contains(&Some(sid)) {
                            continue;
                        }
                        let mut s = base.snaps;
                        s[slot] = Some(sid);
                        consider_deck(
                            &pool,
                            &domain,
                            &builts,
                            parsed,
                            &mut visited,
                            &mut top,
                            &mut evaluated,
                            &orders_arr,
                            &orders_vec,
                            &mut splice_skills,
                            base.members,
                            s,
                        )?;
                    }
                }
                // 4) Single member substitutions (up to top 32 members by index).
                for slot in 0..5 {
                    for &mid in candidate_member_ids.iter().take(32) {
                        if expired() {
                            break;
                        }
                        if base.members.contains(&mid) {
                            continue;
                        }
                        let mut m = base.members;
                        m[slot] = mid;
                        consider_deck(
                            &pool,
                            &domain,
                            &builts,
                            parsed,
                            &mut visited,
                            &mut top,
                            &mut evaluated,
                            &orders_arr,
                            &orders_vec,
                            &mut splice_skills,
                            m,
                            base.snaps,
                        )?;
                    }
                }
            }
            if top.first().map(|e| e.mean_score).unwrap_or(-1.0) > prev_best + 1e-9 {
                improved = true;
            }
        }

        // Check sum-of-upper-bounds optimality certificate (holds whenever the same team achieves every song's upper bound).
        if let (Some(u), Some(kth)) = (upper_bound, top.last())
            && top.len() == parsed.k
            && u <= kth.mean_score + 1e-9
        {
            proven = true;
        }
    }

    let final_teams: Vec<Team> = top.iter().enumerate().map(|(i, e)| shared_eval_to_team(e, i + 1, proven)).collect();
    let lower_bound = final_teams.first().and_then(|t| t.value.as_ref().map(|v| json!(v.score)));
    let best_gap = match (top.first(), upper_bound) {
        (Some(best), Some(u)) if u > 0.0 => Some(((u - best.mean_score).max(0.0)) / u),
        _ => proven.then_some(0.0),
    };
    let mut account = scope.clone();
    account["goal"] = json!(parsed.kind.name());
    Ok(AnswerResult {
        goal: parsed.goal.clone(),
        metric: parsed.metric.clone(),
        aggregation: parsed.search.aggregation,
        maximum_model: None,
        phase: "done",
        exit_reason: Some(if proven { "complete" } else { exit_reason }),
        coverage: Some(CoverageReport { covered: total, total, proven: if proven { total } else { 0 } }),
        reward_sampling: None,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        optimality: OptimalityReport {
            proven,
            lower_bound,
            upper_bound: upper_bound.map(|u| json!(u.ceil() as i64)),
            best_gap,
            kth_gap: proven.then_some(0.0),
            fraction: proven.then_some(1.0),
        },
        teams: final_teams,
        account,
        telemetry: json!({
            "sharedMean": { "songs": total, "evaluated": evaluated, "mode": if parsed.multi_song_mode == Some(MultiSongMode::Mean) { "mean" } else { "single" } },
            "memory": memory(),
        }),
    })
}

/// Silence unused helper warning in non-test builds while keeping parity checks handy.
#[allow(dead_code)]
fn _check_maximum_valued(p: &Parsed) -> bool {
    maximum_valued(p)
}
#[allow(dead_code)]
fn _check_exit_label(r: ExitReason) -> &'static str {
    exit_reason_label(r)
}
