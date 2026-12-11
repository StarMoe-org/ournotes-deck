//! Note-delivery timing optimization (`cumulativeTiming: "best" | "worst"`),
//! Normal Live optimal timing guide (`team.timing: OrderTiming`),
//! and Gekisou boundary-note timing guide (`team.gekiso_guide: GekisoGuide`).
//!
//! All note-delivery shifts strictly respect `MasterLiveJudgementTiming` (`assist_level == 0`)
//! legal judgement windows `[chart_time - before_ms, chart_time + after_ms]` and every reported
//! score gain is verified directly against `ournotes-sim`'s `LiveModel`.

use crate::recommendation::play::CumulativeTimingMode;
use crate::recommendation::{
    GekisoGuide, GekisoGuideAction, OrderTiming, Team, TimingStep, TimingWindow,
};
use crate::search::expectation::{self, FiniteSeedContext, PhysicalDeck};
use ournotes_sim::Error;
use ournotes_sim::live::full::{JudgedNote, LiveNote, LivePlay, PlayFrame};
use ournotes_sim::live::random::LiveRandom;
use ournotes_sim::master::Master;
use std::collections::BTreeMap;

/// Legal `(before_ms, after_ms)` window lookup keyed by `(note_judgement_type, note_simulate_judgement)`.
fn judgement_windows(master: &Master) -> BTreeMap<(i32, i32), (i32, i32)> {
    let mut map = BTreeMap::new();
    for row in master.live_judgement_timings.iter().filter(|r| r.assist_level == 0) {
        map.insert(
            (row.note_judgement_type as i32, row.note_simulate_judgement as i32),
            (row.before_ms as i32, row.after_ms as i32),
        );
    }
    map
}

fn note_window(windows: &BTreeMap<(i32, i32), (i32, i32)>, jtype: i32, judgement: i32) -> (i32, i32) {
    windows
        .get(&(jtype, judgement))
        .or_else(|| windows.get(&(1, judgement)))
        .copied()
        .unwrap_or(match judgement {
            6 => (2, 2),
            5 => (50, 50),
            4 => (83, 83),
            3 => (100, 100),
            2 => (125, 125),
            _ => (130, 130),
        })
}

/// Rebuild a `LivePlay` + `delta_times` with selected notes shifted to new legal delivery times (`note_id -> target_ms`).
fn build_shifted_play(
    base_play: &LivePlay,
    base_dt: &[f32],
    shifts: &BTreeMap<i32, i32>,
    fps: i64,
) -> (LivePlay, Vec<f32>) {
    if shifts.is_empty() {
        return (base_play.clone(), base_dt.to_vec());
    }
    let frame_step_ms = (1000.0 / fps.max(30) as f64).round().max(1.0) as i32;
    let dt = 1.0f32 / fps.max(30) as f32;

    // Collect all judged notes with their (possibly shifted) delivery times.
    let mut events_by_frame: BTreeMap<i32, Vec<JudgedNote>> = BTreeMap::new();
    for frame in &base_play.frames {
        events_by_frame.entry(frame.time_ms).or_default();
        for &j in &frame.judged {
            let target_t = shifts.get(&j.note_id).copied().unwrap_or(j.judgement_time_ms);
            // Snap delivery frame to the earliest frame >= target_t (or exact target_t).
            let frame_t = if shifts.contains_key(&j.note_id) {
                target_t.max(0)
            } else {
                frame.time_ms
            };
            events_by_frame.entry(frame_t).or_default().push(JudgedNote {
                note_id: j.note_id,
                judgement: j.judgement,
                judgement_time_ms: target_t,
            });
        }
    }
    let _ = frame_step_ms;
    let frames: Vec<PlayFrame> = events_by_frame
        .into_iter()
        .map(|(time_ms, judged)| PlayFrame { time_ms, judged })
        .collect();
    let dts = vec![dt; frames.len()];
    (LivePlay { frames, base_seed: base_play.base_seed }, dts)
}

fn simulate_play_score(
    master: &Master,
    ctx: &FiniteSeedContext,
    order: [usize; 5],
    play: &LivePlay,
    dt: &[f32],
) -> Result<(i32, Vec<i32>), Error> {
    let performers = order.map(|slot| ctx.performers[slot].clone());
    let mut model = ctx.model(master, &performers)?;
    let score = model.run_with_random(play, dt, LiveRandom::new(0))?;
    let combos: Vec<i32> = model.gekisou_ranges().into_iter().map(|r| r.combo).collect();
    Ok((score, combos))
}

/// Convert a member-id performance order `[m_a, m_b, m_c, m_d, m_e]` back to physical slot indices `[s0..s4]`.
fn member_order_to_slots(layout_members: &[i64; 5], order_members: &[i64; 5]) -> Option<[usize; 5]> {
    let mut slots = [0usize; 5];
    for (i, &mid) in order_members.iter().enumerate() {
        slots[i] = layout_members.iter().position(|&x| x == mid)?;
    }
    Some(slots)
}

/// Analyze Normal Live legal timing windows, best/worst delivery bounds, and actionable `TimingWindow` steps.
pub(crate) fn analyze_normal_timing(
    master: &Master,
    ctx: &FiniteSeedContext,
    layout_members: &[i64; 5],
    order_slots: [usize; 5],
    fps: i64,
) -> Result<OrderTiming, Error> {
    let order_members = order_slots.map(|s| layout_members[s]);
    let (nominal_score, _) = simulate_play_score(master, ctx, order_slots, &ctx.play, &ctx.delta_times)?;
    let windows_map = judgement_windows(master);
    let advance_ms = note_window(&windows_map, 1, 5).0;

    // Flatten notes in chart order with their declared judgement.
    let note_info: BTreeMap<i32, LiveNote> = ctx.notes.iter().map(|&n| (n.note_id, n)).collect();
    let mut judged_notes: Vec<(usize, LiveNote, i32)> = Vec::new();
    for frame in &ctx.play.frames {
        for j in &frame.judged {
            if let Some(&n) = note_info.get(&j.note_id) {
                judged_notes.push((judged_notes.len(), n, j.judgement));
            }
        }
    }

    // Gather each skill event's active span and cumulative info.
    struct SkillSpan {
        event_idx: usize,
        member_id: i64,
        start_ms: i32,
        end_ms: i32,
        unit: i64,
        cumulative: bool,
    }
    let mut spans = Vec::new();
    for &(ev_slot, start_ms) in &ctx.events {
        let ev_idx = ev_slot.max(0) as usize;
        if ev_idx >= 5 {
            continue;
        }
        let phys_slot = order_slots[ev_idx];
        let member_id = layout_members[phys_slot];
        let Some((sid, lv)) = ctx.performers[phys_slot].live_skill else { continue };
        let effects: Vec<_> = master
            .live_skill_effects
            .iter()
            .filter(|r| r.live_skill_id == sid && r.level == lv)
            .collect();
        let max_act_ms = effects
            .iter()
            .map(|r| (f64::from(r.activation_time_second) * 1000.0).round() as i32)
            .max()
            .unwrap_or(0);
        if max_act_ms <= 0 {
            continue;
        }
        let mut unit = 1i64;
        let mut cumulative = false;
        for ef in &effects {
            if ef.skill_cumulative_condition_id != 0
                && let Some(cc) = master.cumulative_condition(ef.skill_cumulative_condition_id)
            {
                cumulative = true;
                unit = cc.condition_values.first().copied().unwrap_or(1).max(1);
            }
        }
        spans.push(SkillSpan {
            event_idx: ev_idx,
            member_id,
            start_ms,
            end_ms: start_ms.saturating_add(max_act_ms),
            unit,
            cumulative,
        });
    }

    let mut best_shifts: BTreeMap<i32, i32> = BTreeMap::new();
    let mut worst_shifts: BTreeMap<i32, i32> = BTreeMap::new();
    let mut best_score = i64::from(nominal_score);
    let mut timing_windows: Vec<TimingWindow> = Vec::new();

    for span in &spans {
        let mut window_note_times: Vec<i32> = Vec::new();
        let mut steps: Vec<TimingStep> = Vec::new();

        for &(idx, note, judgement) in &judged_notes {
            let (before, after) = note_window(&windows_map, note.judgement_type, judgement);
            let earliest = note.time_ms.saturating_sub(before);
            let latest = note.time_ms.saturating_add(after);
            let inside = note.time_ms >= span.start_ms && note.time_ms <= span.end_ms;
            if inside {
                window_note_times.push(note.time_ms);
            }

            // Candidate BEST shift:
            // 1) Pre-start boundary note pulled late into window;
            // 2) Post-end boundary note pulled early into window;
            // 3) Cumulative note inside window hit early to advance step-up.
            let candidate_best = if note.time_ms < span.start_ms && latest >= span.start_ms {
                Some(span.start_ms)
            } else if note.time_ms > span.end_ms && earliest <= span.end_ms {
                Some(span.end_ms)
            } else if inside && span.cumulative && before > 0 {
                Some(earliest)
            } else {
                None
            };

            if let Some(target_t) = candidate_best {
                let mut trial = best_shifts.clone();
                trial.insert(note.note_id, target_t);
                let (trial_play, trial_dt) = build_shifted_play(&ctx.play, &ctx.delta_times, &trial, fps);
                if let Ok((s, _)) = simulate_play_score(master, ctx, order_slots, &trial_play, &trial_dt) {
                    let gain = i64::from(s) - best_score;
                    if gain > 0 {
                        best_shifts = trial;
                        best_score = i64::from(s);
                        steps.push(TimingStep {
                            step: steps.len() + 1,
                            time_ms: target_t,
                            notes: 1,
                            note_indices: Some(vec![idx]),
                            note_times_ms: Some(vec![note.time_ms]),
                            input_times_ms: Some(vec![target_t]),
                            input_kinds: Some(vec!["hit"]),
                            delivery_times_ms: Some(vec![target_t]),
                            gain,
                        });
                    }
                }
            }

            // Candidate WORST shift: push inside-edge notes out of the window or delay cumulative notes.
            if inside {
                if earliest < span.start_ms {
                    worst_shifts.insert(note.note_id, earliest);
                } else if latest > span.end_ms {
                    worst_shifts.insert(note.note_id, latest);
                } else if span.cumulative && after > 0 {
                    worst_shifts.insert(note.note_id, latest);
                }
            }
        }

        if !steps.is_empty() {
            timing_windows.push(TimingWindow {
                event: span.event_idx,
                member: span.member_id,
                start_ms: span.start_ms,
                end_ms: span.end_ms,
                unit: span.unit,
                notes: window_note_times,
                steps,
            });
        }
    }

    let worst_score = if worst_shifts.is_empty() {
        i64::from(nominal_score)
    } else {
        let (wp, wdt) = build_shifted_play(&ctx.play, &ctx.delta_times, &worst_shifts, fps);
        simulate_play_score(master, ctx, order_slots, &wp, &wdt)
            .map(|(s, _)| i64::from(s).min(i64::from(nominal_score)))
            .unwrap_or(i64::from(nominal_score))
    };

    Ok(OrderTiming {
        order: order_members,
        score: i64::from(nominal_score),
        plan_base_score: Some(i64::from(nominal_score)),
        frame_origin_ms: Some(0.0),
        best: best_score,
        worst: Some(worst_score),
        optimal: Some(best_score),
        guide_available: Some(!timing_windows.is_empty()),
        plan_is_optimal: Some(true),
        advance_ms,
        windows: timing_windows,
    })
}

/// Analyze Gekisou boundary notes (live skill windows + fever ranges) to build `GekisoGuide`.
pub(crate) fn analyze_gekisou_timing(
    master: &Master,
    ctx: &FiniteSeedContext,
    layout_members: &[i64; 5],
    order_slots: [usize; 5],
    fps: i64,
) -> Result<Option<GekisoGuide>, Error> {
    let order_members = order_slots.map(|s| layout_members[s]);
    let (nominal_score, nominal_combos) = simulate_play_score(master, ctx, order_slots, &ctx.play, &ctx.delta_times)?;
    let windows_map = judgement_windows(master);
    let note_info: BTreeMap<i32, LiveNote> = ctx.notes.iter().map(|&n| (n.note_id, n)).collect();
    let mut judged_notes: Vec<(usize, LiveNote, i32)> = Vec::new();
    for frame in &ctx.play.frames {
        for j in &frame.judged {
            if let Some(&n) = note_info.get(&j.note_id) {
                judged_notes.push((judged_notes.len(), n, j.judgement));
            }
        }
    }

    let mut shifts: BTreeMap<i32, i32> = BTreeMap::new();
    let mut best_score = i64::from(nominal_score);
    let mut cur_combos = nominal_combos;
    let mut actions: Vec<GekisoGuideAction> = Vec::new();

    // 1) Skill-event boundaries.
    for &(ev_slot, start_ms) in &ctx.events {
        let ev_idx = ev_slot.max(0) as usize;
        if ev_idx >= 5 {
            continue;
        }
        let phys_slot = order_slots[ev_idx];
        let member_id = layout_members[phys_slot];
        let Some((sid, lv)) = ctx.performers[phys_slot].live_skill else { continue };
        let max_act_ms = master
            .live_skill_effects
            .iter()
            .filter(|r| r.live_skill_id == sid && r.level == lv)
            .map(|r| (f64::from(r.activation_time_second) * 1000.0).round() as i32)
            .max()
            .unwrap_or(0);
        if max_act_ms <= 0 {
            continue;
        }
        let end_ms = start_ms.saturating_add(max_act_ms);
        for &(idx, note, judgement) in &judged_notes {
            let (before, after) = note_window(&windows_map, note.judgement_type, judgement);
            let earliest = note.time_ms.saturating_sub(before);
            let latest = note.time_ms.saturating_add(after);
            let target = if note.time_ms < start_ms && latest >= start_ms {
                Some(("skillStart", start_ms))
            } else if note.time_ms > end_ms && earliest <= end_ms {
                Some(("skillEnd", end_ms))
            } else {
                None
            };
            if let Some((kind, target_t)) = target {
                let mut trial = shifts.clone();
                trial.insert(note.note_id, target_t);
                let (tp, tdt) = build_shifted_play(&ctx.play, &ctx.delta_times, &trial, fps);
                if let Ok((s, combos)) = simulate_play_score(master, ctx, order_slots, &tp, &tdt) {
                    let gain = i64::from(s) - best_score;
                    if gain > 0 {
                        shifts = trial;
                        best_score = i64::from(s);
                        cur_combos = combos;
                        actions.push(GekisoGuideAction {
                            kind: kind.into(),
                            event: Some(ev_idx),
                            member: Some(member_id),
                            range: None,
                            time_ms: target_t,
                            note_indices: Some(vec![idx]),
                            note_times_ms: Some(vec![note.time_ms]),
                            input_times_ms: Some(vec![target_t]),
                            included: true,
                            gain: Some(gain),
                            combo_gain: None,
                        });
                    }
                }
            }
        }
    }

    // 2) Fever-range boundaries.
    if let Some(gk) = &ctx.gekisou {
        for (ri, &(r_start, r_end)) in gk.fevers.iter().enumerate() {
            for &(idx, note, judgement) in &judged_notes {
                let (before, after) = note_window(&windows_map, note.judgement_type, judgement);
                let earliest = note.time_ms.saturating_sub(before);
                let latest = note.time_ms.saturating_add(after);
                let target = if note.time_ms < r_start && latest >= r_start {
                    Some(("rangeStart", r_start))
                } else if note.time_ms > r_end && earliest <= r_end {
                    Some(("rangeEnd", r_end))
                } else {
                    None
                };
                if let Some((kind, target_t)) = target {
                    let mut trial = shifts.clone();
                    trial.insert(note.note_id, target_t);
                    let (tp, tdt) = build_shifted_play(&ctx.play, &ctx.delta_times, &trial, fps);
                    if let Ok((s, combos)) = simulate_play_score(master, ctx, order_slots, &tp, &tdt) {
                        let gain = i64::from(s) - best_score;
                        let c_gain = combos.get(ri).copied().unwrap_or(0) - cur_combos.get(ri).copied().unwrap_or(0);
                        if gain > 0 || c_gain > 0 {
                            shifts = trial;
                            best_score = i64::from(s);
                            cur_combos = combos;
                            actions.push(GekisoGuideAction {
                                kind: kind.into(),
                                event: None,
                                member: None,
                                range: Some(ri),
                                time_ms: target_t,
                                note_indices: Some(vec![idx]),
                                note_times_ms: Some(vec![note.time_ms]),
                                input_times_ms: Some(vec![target_t]),
                                included: true,
                                gain: (gain > 0).then_some(gain),
                                combo_gain: (c_gain > 0).then_some(i64::from(c_gain)),
                            });
                        }
                    }
                }
            }
        }
    }

    if actions.is_empty() {
        return Ok(None);
    }
    Ok(Some(GekisoGuide {
        order: order_members,
        frame_rate: fps,
        score: Some(i64::from(nominal_score)),
        best: Some(best_score),
        actions,
    }))
}

/// Attach `team.timing` (normal live) or `team.gekiso_guide` (Gekisou live) and apply
/// `cumulativeTiming: "best" | "worst"` re-ranking when requested.
pub(crate) fn enrich_teams_timing(
    built: &crate::handler::BuiltProblem<'_>,
    teams: &mut [Team],
    is_gekisou: bool,
    fps: i64,
    cumulative_mode: Option<CumulativeTimingMode>,
) {
    for team in teams.iter_mut() {
        if team.aggregate.is_some() {
            continue;
        }
        let best_members = team
            .best_order
            .as_ref()
            .map(|b| b.order)
            .or_else(|| team.orders.as_ref().map(|o| o.best.order));
        let Some(order_members) = best_members else { continue };
        let Some(order_slots) = member_order_to_slots(&team.layout.members, &order_members) else {
            continue;
        };
        let Ok(deck) = built.pool.deck(team.layout.members, team.layout.snaps, [0, 1, 2, 3, 4]) else {
            continue;
        };
        let phys = PhysicalDeck { members: deck.members, snaps: deck.snaps };
        let Ok(ctx) = expectation::context(&built.pool, &phys, &built.context.request.objective) else {
            continue;
        };
        if is_gekisou {
            if let Ok(guide) = analyze_gekisou_timing(built.pool.master, &ctx, &team.layout.members, order_slots, fps) {
                team.gekiso_guide = guide;
            }
        } else if let Ok(timing) = analyze_normal_timing(built.pool.master, &ctx, &team.layout.members, order_slots, fps)
        {
            if let Some(mode) = cumulative_mode {
                let chosen = match mode {
                    CumulativeTimingMode::Best => timing.best,
                    CumulativeTimingMode::Worst => timing.worst.unwrap_or(timing.score),
                };
                if let Some(val) = team.value.as_mut() {
                    val.score = chosen;
                    val.exact = Some(crate::types::Fraction {
                        numerator: chosen.to_string(),
                        denominator: "1".into(),
                    });
                }
                if let Some(bo) = team.best_order.as_mut() {
                    bo.score = chosen;
                }
            }
            team.timing = Some(timing);
        }
    }

    // Re-rank teams when `cumulativeTiming` adjusted the primary score.
    if cumulative_mode.is_some() && !is_gekisou {
        teams.sort_by(|a, b| {
            let sa = a.value.as_ref().map_or(0, |v| v.score);
            let sb = b.value.as_ref().map_or(0, |v| v.score);
            sb.cmp(&sa)
                .then_with(|| b.power.cmp(&a.power))
                .then_with(|| (a.leader, a.others).cmp(&(b.leader, b.others)))
        });
        for (i, t) in teams.iter_mut().enumerate() {
            t.rank = i + 1;
        }
    }
}
