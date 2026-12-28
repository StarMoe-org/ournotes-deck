//! Score-frame geometry, factor windows and frame execution counts.
use super::*;

/// The scorer's binary32 time mapping, clamped to its allocated score frames.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScoreFrames {
    last: i32,
}

impl ScoreFrames {
    pub(super) fn new(params: &LiveParams) -> Self {
        let length = params.score_music_length_ms.filter(|&l| l != 0).unwrap_or(params.music_length_ms);
        Self { last: get_frame(length).wrapping_add(50).max(1) - 1 }
    }

    pub(super) fn last(self) -> i32 {
        self.last
    }

    #[inline]
    pub(super) fn at(self, time: i64) -> i32 {
        get_frame(time.clamp(i32::MIN as i64, i32::MAX as i64) as i32).clamp(0, self.last)
    }

    /// Closed endpoints include transient commands whose start and end coincide.
    pub(super) fn closed(self, start: i64, end: i64) -> Option<(i64, i64)> {
        (start <= end).then(|| (self.at(start) as i64, self.at(end) as i64))
    }

    pub(super) fn meets(self, start: i64, end: i64, frame: i32) -> bool {
        self.closed(start, end).is_some_and(|(lo, hi)| lo <= frame as i64 && frame as i64 <= hi)
    }
}

/// Frame and entry times the windows read.
pub(super) struct Geo<'g> {
    /// Frame times, non-decreasing.
    pub(super) frames: &'g [i32],
    /// Entry chart times, non-decreasing.
    pub(super) times: &'g [i32],
    pub(super) exec: &'g Exec,
    /// Last score frame when rank bonuses retain historical score snapshots.
    pub(super) snapshot_frame_limit: Option<i32>,
}

impl Geo<'_> {
    /// The number of play frames with a time in `[a, b)`.
    pub(super) fn frames_in(&self, a: i64, b: i64) -> f64 {
        let lo = self.frames.partition_point(|&x| (x as i64) < a);
        let hi = self.frames.partition_point(|&x| (x as i64) < b);
        hi.saturating_sub(lo) as f64
    }

    /// Entries with a chart time in `[a, b)`. Historical snapshots can retain a factor on its end score frame
    /// before the end command is filed, so that frame's entries also belong to the snapshot envelope.
    pub(super) fn range(&self, a: i64, b: i64) -> (u32, u32) {
        let lo = self.times.partition_point(|&x| (x as i64) < a);
        let hi = match self.snapshot_frame_limit {
            Some(last) => {
                let end = get_frame(b.clamp(i32::MIN as i64, i32::MAX as i64) as i32).min(last);
                self.times.partition_point(|&x| get_frame(x).min(last) <= end)
            }
            None => self.times.partition_point(|&x| (x as i64) < b),
        };
        (lo as u32, hi.max(lo) as u32)
    }

    /// Entries with a chart time in `[a, b)`, without the end score frame of [`Geo::range`].
    pub(super) fn range_before(&self, a: i64, b: i64) -> (u32, u32) {
        let lo = self.times.partition_point(|&x| (x as i64) < a);
        let hi = self.times.partition_point(|&x| (x as i64) < b);
        (lo as u32, hi.max(lo) as u32)
    }

    /// Index of the first frame at or after `t`.
    pub(super) fn first_frame(&self, t: i32) -> Option<usize> {
        let i = self.frames.partition_point(|&x| x < t);
        (i < self.frames.len()).then_some(i)
    }

    /// Latest finish including the release checker's skipped first elapsed
    /// check. At the first frame that must observe expiration, a release can
    /// still choose that frame's time. No release can finish later than it.
    /// The caller's release certificate supplies the exact, ordered clock.
    pub(super) fn release_end(&self, exec: i32, i0: usize, act: f32, ext: f64, unbounded: bool) -> i64 {
        if act.is_nan() || act <= 0.0 || unbounded || ext >= (1 << 24) as f64 {
            return i64::MAX;
        }
        let duration = act * 1000f32 + ext as f32;
        let end = self.frames.partition_point(|&t| t.wrapping_sub(exec) as f32 <= duration).max(i0.saturating_add(2));
        self.frames
            .get(end)
            .map_or(i64::MAX, |&time| (time as i64).max(exec as i64 + ournotes_sim::num::ceil_to_i32(duration) as i64))
    }

    /// The latest finish time of an effect started at `exec` in frame `i0` with activation `act` s and extensions
    /// adding at most `ext` ms (`unbounded`: no bound): its factor holds for the notes at chart times in
    /// `[exec, finish)`. The effect ends in the next frame (finish = that frame's time) when its duration
    /// `act * 1000 + extension` (binary32) does not exceed the elapsed time there, else at `exec + ceil(duration)` once
    /// a frame sees the elapsed time pass the duration; with no such frame it never ends (`i64::MAX`).
    pub(super) fn end(&self, exec: i32, i0: usize, act: f32, ext: f64, unbounded: bool) -> i64 {
        let n = self.frames.len();
        let next = if i0 + 1 < n { Some(self.frames[i0 + 1] as i64) } else { None };
        if act.is_nan() {
            return next.unwrap_or(i64::MAX);
        }
        if act <= 0.0 {
            if ext > 0.0 || unbounded {
                return i64::MAX;
            }
            return next.unwrap_or(i64::MAX);
        }
        if unbounded || ext >= (1 << 24) as f64 {
            return i64::MAX;
        }
        // the duration is non-decreasing in the extension (binary32 addition and ceil are monotone)
        let dur = act * 1000f32 + ext as f32;
        let last = self.frames[n - 1];
        match next {
            Some(t1) if dur < last.wrapping_sub(exec) as f32 => {
                (exec as i64 + ournotes_sim::num::ceil_to_i32(dur) as i64).max(t1)
            }
            _ => i64::MAX,
        }
    }
}

/// Score-factor windows of the performer at one position: its live rows (with their condition results) and its
/// snap class's active rows, and the windows of a team without a conversion when they differ; also the number of
/// factor commands and the total factor that can be active at once.
#[allow(clippy::type_complexity)]
pub(super) fn windows(
    geo: &Geo,
    position: usize,
    live: &[LiveRow],
    snap: &[ActiveRow],
    events: &[i32],
    judged: &[i64],
) -> (
    Vec<Window>,
    Option<Vec<Window>>,
    f64,
    [f64; 4],
    f64,
    Vec<(i64, i64, f64)>,
    Vec<ComboRamp>,
    Vec<rush::RushRef>,
    f64,
    f64,
) {
    let nk = events.len() as f64;
    let mut ext = 0f64;
    let mut unbounded = false;
    for x in live {
        if x.row.effect_type == 15000 && x.out.is_none_or(|o| o.yes) {
            ext += (x.row.value.max(0) as f64) * nk;
        }
    }
    for r in snap {
        if r.effect_type == 15000 && r.can_start {
            if r.event_bound {
                ext += (r.value.max(0) as f64) * nk;
            } else {
                unbounded = true;
            }
        }
    }
    let factors = |t: i64, value: i64, targets: &[i64]| -> (f64, [f64; 4], f64) {
        let mut j = [0f64; 4];
        let mut note = 0f64;
        let mut cmds = 0f64;
        if t == 2000 || t == 2001 {
            note = note_factor_mill(value as f32 / 10000f32).max(0) as f64 / 1e5;
            cmds = 1.0;
        } else if t == 2004 {
            let f = judgement_factor_mill(value as f32 / 10000f32).max(0) as f64 / 1e5;
            for &x in targets {
                if (3..=6).contains(&x) {
                    j[(x - 3) as usize] += f;
                }
                cmds += 1.0;
            }
        }
        (note, j, cmds)
    };
    let mut out = Vec::new();
    let mut cmds = 0f64;
    let mut cmds_plain = 0f64;
    let mut ops = 0f64;
    let mut ops_plain = 0f64;
    let mut spans: Vec<(i64, i64, f64)> = Vec::new();
    // factor that can act on one note: the note factor plus the judgement factor of one judgement
    let mut fac = [0f64; 4];
    let add = |fac: &mut [f64; 4], note: f64, judge: [f64; 4], mult: f64| {
        for j in 0..4 {
            fac[j] += (note + judge[j]) * mult;
        }
    };
    let mut ramps: Vec<ComboRamp> = Vec::new();
    let mut rush_rows = Vec::new();
    let push = |out: &mut Vec<Window>, (lo, hi): (u32, u32), note: f64, judge: [f64; 4], ramp: u32, rush: u32| {
        if hi > lo && (note != 0.0 || judge.iter().any(|&x| x != 0.0)) {
            out.push(Window { lo, hi, note, judge, ramp, rush });
        }
    };
    // the windows `unconverted` replaces: index ranges into `out`
    let mut replaced: Vec<std::ops::Range<usize>> = Vec::new();
    let mut unconverted = Vec::new();
    let can = |x: &LiveRow| matches!(x.row.effect_type, 2000 | 2004) && x.out.is_none_or(|o| o.yes);
    for (i, x) in live.iter().enumerate() {
        let r = &x.row;
        if !can(x) {
            continue;
        }
        let (mut note, mut judge, mut c) = factors(r.effect_type, r.value, &r.targets);
        // at most one of the pair starts at an event; with a second event of the position the first factor stays,
        // so the pair is merged only when the position has one event
        if let Some(p) = x.partner.filter(|_| events.len() <= 1) {
            if p < i && can(&live[p]) {
                continue;
            }
            if can(&live[p]) {
                let (n2, j2, c2) = factors(live[p].row.effect_type, live[p].row.value, &live[p].row.targets);
                note = note.max(n2);
                for q in 0..4 {
                    judge[q] = judge[q].max(j2[q]);
                }
                c = c.max(c2);
            }
        }
        for &ev in events {
            let Some(i0) = geo.first_frame(ev) else { continue };
            // a second event of the position restarts the effect without removing the first factor
            // A release checker skips the first elapsed-time test and can
            // retain zero-duration effects. The release certificate excludes a
            // reverse window; its latest timed processing frame covers both a
            // native timed finish and a release in that frame.
            let end = if events.len() >= 2 {
                i64::MAX
            } else if r.release != 0 {
                geo.release_end(ev, i0, r.act, ext, unbounded)
            } else {
                geo.end(ev, i0, r.act, ext, unbounded)
            };
            push(&mut out, geo.range(ev as i64, end), note, judge, 0, 0);
            cmds = (cmds + 2.0 * c).next_up();
            cmds_plain = (cmds_plain + 2.0 * c).next_up();
            add(&mut fac, note, judge, 1.0);
            let op = product_up(c, (geo.exec.over(ev as i64, ev as i64) + geo.exec.over(ev as i64, end)).next_up());
            ops = (ops + op).next_up();
            ops_plain = (ops_plain + op).next_up();
            spans.push((ev as i64, end, note + judge.iter().copied().fold(0f64, f64::max)));
        }
    }
    for r in snap {
        if !matches!(r.effect_type, 2000 | 2001 | 2004) || !r.can_start {
            continue;
        }
        let (note, judge, c) = factors(r.effect_type, r.value, &r.targets);
        if let Some(ramp) = &r.cumulative_ramp {
            let segments_of = |ramp: &ramp::RampWindows, out: &mut Vec<Window>| {
                for segments in ramp.iter() {
                    for (k, &(a, b, value)) in segments.iter().enumerate() {
                        let (note, judge, _) = factors(r.effect_type, value, &r.targets);
                        // one update replaces the factor by the next segment's, at least as large: a historical
                        // snapshot of the replacement's score frame holds one of the two, so the next segment covers it
                        let range = if k + 1 < segments.len() { geo.range_before(a, b) } else { geo.range(a, b) };
                        push(out, range, note, judge, 0, 0);
                    }
                }
            };
            let from = out.len();
            segments_of(ramp, &mut out);
            if let Some(raw) = &r.cumulative_ramp_raw {
                replaced.push(from..out.len());
                segments_of(raw, &mut unconverted);
            }
        }
        if let Some(ws) = r.gk_event_win.as_ref().map(|w| &w[position]).or(r.gk_win.as_ref()) {
            let rush = match &r.rush {
                Some(spec) => {
                    rush_rows.push(rush::RushRef {
                        spec: spec.clone(),
                        note,
                        judge,
                        run_cap: r.rush_run_cap,
                        ops: 0.0,
                        ops_per_run: 0.0,
                        cmds: 0.0,
                        cmds_per_run: 0.0,
                        max_runs: 0.0,
                        // a fixed factor running once at a time while the LUCK gate's direct Rush trigger holds
                        start: (r.rush_run_cap && spec.gate == MISSION_LUCK && !r.churn && r.cumulative_ramp.is_none())
                            .then_some((0.0, 2.0 * c)),
                    });
                    rush_rows.len() as u32
                }
                None => 0,
            };
            for (wi, &(a, b, mult)) in ws.iter().enumerate() {
                if r.cumulative_ramp.is_none() {
                    // A combo-count ramp keeps its flat window for every other bound; the candidate cap may read
                    // the ramp per entry instead.
                    let ramp = match &r.combo_ramp {
                        Some((unit, max_count, table)) if judge.iter().all(|&x| x == 0.0) => {
                            // an own-event window starts at its event frame's time
                            let starts = match (&r.gk_event_win, &r.gk_starts) {
                                (Some(_), _) | (None, None) => {
                                    Rc::new(RampStarts::new(vec![(a, geo.frames.partition_point(|&x| (x as i64) < a))]))
                                }
                                (None, Some(s)) => s[wi].clone(),
                            };
                            ramps.push(ComboRamp {
                                unit: *unit,
                                max_count: *max_count,
                                table: table.clone(),
                                mult,
                                starts,
                            });
                            ramps.len() as u32
                        }
                        _ => 0,
                    };
                    push(&mut out, geo.range(a, b), note * mult, judge.map(|x| x * mult), ramp, rush);
                }
                // Pool size bounds simultaneous factors, not lifetime starts: an
                // updater can be returned and reused many times in this span.
                let starts = if r.gk_event_win.is_some() {
                    1.0
                } else {
                    r.gk_execs.as_ref().and_then(|v| v.get(wi)).copied().unwrap_or(f64::INFINITY)
                };
                let count = command_count(
                    starts,
                    mult,
                    geo.frames_in(a, b),
                    r.churn.then_some(r.churn_max.unwrap_or(f64::INFINITY)),
                    c,
                );
                cmds = (cmds + count).next_up();
                add(&mut fac, note, judge, mult);
                let e = geo.exec.over(a, b);
                let op = product_up(count, e);
                ops = (ops + op).next_up();
                if rush == 0 {
                    ops_plain = (ops_plain + op).next_up();
                    cmds_plain = (cmds_plain + count).next_up();
                } else {
                    let row = &mut rush_rows[rush as usize - 1];
                    row.ops = (row.ops + op).next_up();
                    row.ops_per_run = (row.ops_per_run + product_up(2.0 * c, e)).next_up();
                    row.cmds = (row.cmds + count).next_up();
                    row.cmds_per_run = (row.cmds_per_run + 2.0 * c).next_up();
                    row.max_runs = (row.max_runs + starts).next_up();
                    if let Some(start) = &mut row.start {
                        // one activation runs inside one window
                        start.0 = start.0.max(product_up(2.0 * c, e));
                    }
                }
                spans.push((a, b, (note + judge.iter().copied().fold(0f64, f64::max)) * mult));
            }
        } else if r.event_bound {
            for &ev in events {
                let Some(i0) = geo.first_frame(ev) else { continue };
                let exec = geo.frames[i0];
                let end = geo.end(exec, i0, r.act, ext, unbounded);
                // The own-event start count is exact; replacement churn is
                // bounded by both its certified count and the finite active
                // processing frames. Unstable mill quantization can replace on
                // every such frame, but never after the timer ends.
                if let Some((unit, max_count, step, ceiling)) = r.event_ramp {
                    let segments =
                        ramp::execution(geo.frames, judged, i0, exec as i64, end, unit, max_count, step, ceiling);
                    for (index, &(start, finish, value)) in segments.iter().enumerate() {
                        let range = if index + 1 < segments.len() {
                            geo.range_before(start, finish)
                        } else {
                            geo.range(start, finish)
                        };
                        let (note, judge, _) = factors(r.effect_type, value, &r.targets);
                        push(&mut out, range, note, judge, 0, 0);
                    }
                } else {
                    push(&mut out, geo.range(exec as i64, end), note, judge, 0, 0);
                }
                let count = command_count(
                    1.0,
                    1.0,
                    geo.frames_in(exec as i64, end),
                    r.churn.then_some(r.churn_max.unwrap_or(f64::INFINITY)),
                    c,
                );
                cmds = (cmds + count).next_up();
                cmds_plain = (cmds_plain + count).next_up();
                add(&mut fac, note, judge, 1.0);
                let op = product_up(count, geo.exec.over(exec as i64, end));
                ops = (ops + op).next_up();
                ops_plain = (ops_plain + op).next_up();
                spans.push((exec as i64, end, note + judge.iter().copied().fold(0f64, f64::max)));
            }
        } else {
            // a cumulative note score up replaces its factor (two commands) in any frame while it runs
            let churn = if r.churn { POOL + 1.0 } else { 1.0 };
            let judge5 = judge.map(|x| x * POOL);
            push(&mut out, geo.range(i64::MIN, i64::MAX), note * POOL, judge5, 0, 0);
            let count = product_up(product_up(2.0 * c, geo.frames.len() as f64), churn);
            cmds = (cmds + count).next_up();
            cmds_plain = (cmds_plain + count).next_up();
            add(&mut fac, note, judge, POOL);
            let op = product_up(count, geo.exec.max as f64);
            ops = (ops + op).next_up();
            ops_plain = (ops_plain + op).next_up();
            spans.push((i64::MIN, i64::MAX, (note + judge.iter().copied().fold(0f64, f64::max)) * POOL));
        }
    }
    let unconverted = (!replaced.is_empty()).then(|| {
        let kept = out.iter().enumerate().filter(|(i, _)| !replaced.iter().any(|r| r.contains(i)));
        kept.map(|(_, &w)| w).chain(unconverted).collect()
    });
    (out, unconverted, cmds, fac, ops, spans, ramps, rush_rows, ops_plain, cmds_plain)
}

fn product_up(a: f64, b: f64) -> f64 {
    if a == 0.0 || b == 0.0 { 0.0 } else { (a * b).next_up() }
}

/// Start/end commands for every possible lifetime activation, plus cumulative
/// replacements. At most `concurrency` updaters replace a factor in one frame,
/// so replacement work is capped by both activation count and processing frames.
fn command_count(starts: f64, concurrency: f64, frames: f64, churn: Option<f64>, fields: f64) -> f64 {
    let replacements = churn.map_or(0.0, |steps| product_up(starts, steps).min(product_up(concurrency, frames)));
    product_up(2.0 * fields, (starts + replacements).next_up())
}

#[cfg(test)]
mod lifetime_command_tests {
    use super::*;
    use ournotes_sim::live::score::ScoreFactorState;
    use ournotes_sim::live::skill::{FactorCommand, apply_factor};

    fn live_release_row() -> Row {
        Row {
            identity: RowIdentity { source: RowSource::Live, index: 0, id: 56 },
            trigger_type: 0,
            trigger: 0,
            condition: 0,
            release: 13,
            reset: 0,
            cumulative: 0,
            effect_type: 2000,
            value: 1000,
            act: 0.06,
            limit: 0,
            execute_limit: 0,
            targets: Vec::new(),
            max_value: 0,
            gk: false,
            gate: 0,
        }
    }

    #[test]
    fn live_event_release_timer_covers_the_skipped_elapsed_check_without_global_replay() {
        let setup = FullSetup {
            notes: Vec::new(),
            events: vec![(0, 20)],
            play: LivePlay {
                frames: [0, 40, 80, 120, 160, 200]
                    .into_iter()
                    .map(|time_ms| ournotes_sim::live::full::PlayFrame { time_ms, judged: Vec::new() })
                    .collect(),
                base_seed: 0,
            },
            params: LiveParams {
                skill_target_music_type: 0,
                music_band_ids: Default::default(),
                total_power: 1000,
                music_level: 1,
                converted_note_count: 1,
                music_length_ms: 1000,
                score_music_length_ms: None,
                assist_factor: 1.0,
            },
            gk: None,
        };
        let mut row = live_release_row();
        assert_eq!(command_floor_times(&setup, [&row].into_iter(), |_| false), [0, 0, 40, 80, 120, 160]);
        let frames: Vec<_> = setup.play.frames.iter().map(|f| f.time_ms).collect();
        let times = [20, 40, 80, 100, 120, 160];
        let exec = Exec::new(&setup, &times, None, &[0; 6]);
        let geo = Geo { frames: &frames, times: &times, exec: &exec, snapshot_frame_limit: None };
        let live = vec![LiveRow { row: row.clone(), out: None, partner: None }];
        let judged = [0i64; 6];
        let (windows, _, _, _, _, spans, _, _, _, _) = windows(&geo, 0, &live, &[], &[20], &judged);
        assert_eq!(spans[0].1, 120);
        assert!(windows.iter().all(|w| w.hi <= 4), "release-aware timer must exclude notes after the processing end");
        row.act = 0.059;
        assert_eq!(command_floor_times(&setup, [&row].into_iter(), |_| false), [0; 6]);
    }

    #[test]
    fn a_settled_suffix_keeps_earlier_tail_roundoff_in_the_certificate() {
        let params = LiveParams {
            skill_target_music_type: 0,
            music_band_ids: Default::default(),
            total_power: 1000,
            music_level: 1,
            converted_note_count: 1,
            music_length_ms: 1000,
            score_music_length_ms: None,
            assist_factor: 1.0,
        };
        let play = LivePlay {
            frames: [0, 40, 80, 120, 160, 200]
                .into_iter()
                .map(|time_ms| ournotes_sim::live::full::PlayFrame { time_ms, judged: Vec::new() })
                .collect(),
            base_seed: 0,
        };
        let setup = FullSetup { notes: Vec::new(), events: Vec::new(), play, params, gk: None };
        // A late command at t=120 can rewrite the note at t=40. The command
        // frames at t=80 and t=120 remain relevant to its floating-point state.
        let exec = Exec::new(&setup, &[40], None, &[0, 0, 40, 0, 120, 160]);
        assert!(exec.over(80, 120) > 0.0);
        // Play frames at 160 and 200 still execute score frames beyond note_last: on frame 160 `added` in bucket
        // 3 makes Call A and Call B each execute score frames 3..=4 (u4 +2), and on frame 200 floor 120 (bucket 3)
        // gives `u = min(5, 3 - 1) = 2` -> `start = 3` executing 3..=5 (u4 +2 more): u4 executes exactly 4 times.
        // Clamping the horizon to `note_last` wrongly reported 0.0 for a command in bucket `get_frame(160)`.
        assert_eq!(exec.over(160, 200), 4.0);
        // Score frames above every candidate `calculate` call's `to` (`clamp(200) = 5`) never execute at all.
        assert_eq!(exec.over(600, 640), 0.0);
        // With an unknown floor, the same suffix stays in the certificate.
        let full = Exec::new(&setup, &[40], None, &[]);
        assert!(full.over(160, 200) > 0.0);
    }

    #[test]
    fn execution_counts_include_factor_roundoff_after_the_last_note() {
        let params = LiveParams {
            skill_target_music_type: 0,
            music_band_ids: Default::default(),
            total_power: 1000,
            music_level: 1,
            converted_note_count: 1,
            music_length_ms: 1000,
            score_music_length_ms: None,
            assist_factor: 1.0,
        };
        let play = LivePlay {
            frames: [0, 40, 80, 120]
                .into_iter()
                .map(|time_ms| ournotes_sim::live::full::PlayFrame { time_ms, judged: Vec::new() })
                .collect(),
            base_seed: 0,
        };
        let setup = FullSetup { notes: Vec::new(), events: Vec::new(), play, params, gk: None };
        let executions = Exec::new(&setup, &[40], None, &[0; 4]);
        assert!(executions.over(80, 120) > 0.0);
        assert!(executions.over(200, 240) == 0.0);
        let mut state = ScoreFactorState::new(1000);
        let initial = state.note_score_up;
        let command = FactorCommand { note_mill: 129999, ..Default::default() };
        apply_factor(&mut state, &command);
        let frame_difference = command.note_mill as f32 / 100000f32;
        state.note_score_up -= frame_difference;
        assert!(state.note_score_up > initial);
        let error = factor_drift(executions.over(80, 120), 1.0, 1.29999).unwrap();
        assert!((state.note_score_up as f64 - initial as f64).abs() <= error);
    }

    #[test]
    fn window_execution_counts_preserve_a_finite_rounding_certificate() {
        // Commands occupy frames replayed eight times, while an unrelated frame
        // is replayed 6000 times. Both counts bound the same complete schedule.
        let (commands, executions, norm) = (8_000.0, 64_000.0, 0.7);
        assert!(factor_drift(6000.0 * commands, commands, norm).is_none());
        let drift = factor_drift(executions, commands, norm).unwrap();
        assert!(drift > 0.0 && drift < 0.5);
        assert!(factor_roundings(executions, commands) >= 208_000.0);
        for invalid in [f64::NAN, f64::INFINITY, -1.0] {
            assert!(factor_drift(invalid, commands, norm).is_none());
            assert!(factor_drift(executions, invalid, norm).is_none());
            assert!(factor_drift(executions, commands, invalid).is_none());
        }
    }

    #[test]
    fn score_frame_mapping_and_execution_limits_use_the_scoring_clock() {
        for (score_music_length_ms, length) in [(None, 1000), (Some(0), 1000), (Some(200), 200)] {
            let params = LiveParams {
                skill_target_music_type: 0,
                music_band_ids: Default::default(),
                total_power: 1,
                music_level: 1,
                converted_note_count: 1,
                music_length_ms: 1000,
                score_music_length_ms,
                assist_factor: 1.0,
            };
            let frames = ScoreFrames::new(&params);
            let count = get_frame(length) + 50;
            assert_eq!(frames.last(), count - 1);
            assert_eq!(frames.at(i64::MIN), 0);
            assert_eq!(frames.at(i64::MAX), count - 1);
            assert_eq!(frames.closed(i64::MAX, i64::MAX), Some(((count - 1) as i64, (count - 1) as i64)));
            let setup =
                FullSetup { notes: Vec::new(), events: Vec::new(), play: LivePlay::default(), params, gk: None };
            assert_eq!(Exec::new(&setup, &[], None, &[]).max_frame, count);
        }
    }

    #[test]
    fn snapshot_windows_include_the_end_score_frame() {
        let times = [360, 380, 390, 400, 401, 420];
        let exec = Exec { e: Vec::new(), max: 2, max_frame: 100, sparse: Vec::new() };
        let mut geo = Geo { frames: &[], times: &times, exec: &exec, snapshot_frame_limit: None };
        assert_eq!(geo.range(160, 390), (0, 2));
        assert_eq!(geo.range(160, 400), (0, 3));
        geo.snapshot_frame_limit = Some(99);
        assert_eq!(geo.range(160, 390), (0, 4));
        assert_eq!(geo.range(160, 400), (0, 4));
        assert_eq!(geo.range(160, i64::MAX), (0, 6));
        geo.snapshot_frame_limit = Some(10);
        assert_eq!(geo.range(160, 400), (0, 6));
        // a factor replaced at 390 leaves the end score frame to its successor
        geo.snapshot_frame_limit = Some(99);
        assert_eq!(geo.range_before(160, 390), (0, 2));
        assert_eq!(geo.range(390, 420), (2, 6));
    }

    #[test]
    fn reused_pool_slots_do_not_bound_total_starts() {
        let plain = command_count(100.0, 5.0, 1000.0, None, 1.0);
        assert!((200.0..201.0).contains(&plain));
        let cumulative = command_count(1000.0, 5.0, 100.0, Some(f64::INFINITY), 1.0);
        assert!((3000.0..3001.0).contains(&cumulative));
        assert!(plain > 2.0 * POOL);
    }

    #[test]
    fn repeated_factor_pulses_and_frame_replay_fit_lifetime_drift_margin() {
        let (pulses, repeats) = (256usize, 3usize);
        let commands = command_count(pulses as f64, 1.0, (pulses * 2) as f64, None, 2.0);
        let executions = commands * repeats as f64;
        let norm = 6.0;
        let error = factor_drift(executions, commands, norm - 1.0).unwrap();
        let mut state = ScoreFactorState::new(1000);
        let mut actual_commands = 0usize;
        for pulse in 0..pulses {
            let (a, b) = [(129999, 3000), (33333, 270000), (141421, 173205)][pulse % 3];
            for (values, ideal) in [([a, b], 1.0 + (a + b) as f64 / 100000.0), ([-b, -a], 1.0)] {
                let mut difference = 0f32;
                for replay in 0..repeats {
                    if replay != 0 {
                        state.note_score_up -= difference;
                        difference = 0.0;
                    }
                    for mill in values {
                        apply_factor(&mut state, &FactorCommand { note_mill: mill, ..Default::default() });
                        difference += mill as f32 / 100000f32;
                        actual_commands += 1;
                    }
                    assert!((state.note_score_up as f64 - ideal).abs() <= error);
                }
            }
        }
        assert!(executions >= actual_commands as f64);
    }
}

/// Times representing lower score-frame bounds for timer commands, one per play frame. A compact floor requires exact i32
/// elapsed times in binary32, nondecreasing durations, and an update of every active timer in every play frame.
/// A release checker skips the elapsed-time check in ExecuteFrame; gated sustained updaters may pause while their
/// mission gate is closed. Such a timer still admits the compact floor when its finite binary32 duration is at least
/// the final play-frame time: execution timestamps are nonnegative, so every elapsed time is at most that horizon.
/// Nonnegative extensions preserve this inequality, and the timed-end comparison is strict. A one-shot release
/// timer whose trigger group (`range_start`) holds only in the first frame at or after a range start `s` starts at
/// `s` or later; it also admits the compact floor when `s + ceil(d0)` reaches the time of the frame after that
/// trigger frame, the previous frame of its first elapsed-time check. Release and forced finishes use the current
/// time. Other timers use frame zero without these premises. The music-length clamp applies to released and timed
/// finishes independently.
pub(super) fn command_floor_times<'r>(
    setup: &FullSetup,
    mut rows: impl Iterator<Item = &'r Row>,
    range_start: impl Fn(&Row) -> bool,
) -> Vec<i32> {
    let exact_clock = |t: i32| (0..=1 << 24).contains(&t);
    let frames = &setup.play.frames;
    let horizon = frames.last().map_or(0.0, |frame| frame.time_ms as f32);
    let fevers = setup.gk.as_ref().map_or(&[][..], |g| &g.setup.fevers[..]);
    // Frame `k` is the trigger frame of a range starting at `s`; the first timed finish is filed in frame `k + 2`.
    let range_starts_covered = |duration: f32| {
        duration.is_finite()
            && fevers.iter().all(|&(s, _)| {
                let k = frames.partition_point(|f| f.time_ms < s);
                frames.get(k + 1).is_none_or(|next| {
                    s as i64 + ournotes_sim::num::ceil_to_i32(duration) as i64 >= next.time_ms as i64
                })
            })
    };
    let live_starts_covered = |duration: f32| {
        duration.is_finite()
            && setup.events.iter().filter(|&&(position, _)| (0..5).contains(&position)).all(|&(_, time)| {
                let start = frames.partition_point(|f| f.time_ms < time);
                frames.get(start + 1).is_none_or(|next| {
                    time as i64 + ournotes_sim::num::ceil_to_i32(duration) as i64 >= next.time_ms as i64
                })
            })
    };
    let compact = frames.iter().all(|f| exact_clock(f.time_ms))
        && frames.windows(2).all(|w| w[0].time_ms <= w[1].time_ms)
        && setup.notes.iter().all(|n| exact_clock(n.time_ms))
        && setup.events.iter().all(|&(_, t)| exact_clock(t))
        && fevers.iter().all(|&(a, b)| exact_clock(a) && exact_clock(b))
        && rows.all(|r| {
            // 15000 adds the row's raw value to live-effect durations; cumulative counts do not scale it.
            let duration = r.act * 1000f32;
            let covers_play = duration.is_finite() && duration >= horizon;
            let may_expire = r.act > 0.0 && !covers_play;
            let has_live_release = r.identity.source == RowSource::Live && r.release != 0;
            let started_release = r.trigger_type == 1 && range_start(r) && range_starts_covered(duration);
            !(r.effect_type == 15000 && r.value < 0
                || may_expire
                    && (r.release != 0 && !started_release && !(has_live_release && live_starts_covered(duration))
                        || r.gk && r.trigger_type == 2))
        });
    setup
        .play
        .frames
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let previous = if compact && i > 0 { setup.play.frames[i - 1].time_ms } else { 0 };
            let length = setup.params.music_length_ms;
            if length > 0 { previous.min(length) } else { previous }
        })
        .collect()
}

/// Per-score-frame upper bound on `IncrementalCalculator::execute` calls across the whole play, from
/// `ournotes_sim::live::full::cursor_exec_envelope`. Covers every play frame's cursor advance and Call A/Call B
/// at `score_t` (including `max(t, calculation_end_time_ms)` once all notes are Done) and every range's Complete
/// freeze pair, so command windows after the last note's chart time still get their true execution counts.
/// Score frames above every candidate `calculate` call's `to` are never executed and have no `e` entry.
pub(super) struct Exec {
    pub(super) e: Vec<u32>,
    pub(super) max: u32,
    pub(super) max_frame: i32,
    /// `sparse[j][i]`: the largest of `e[i..i + 2^j]`.
    pub(super) sparse: Vec<Vec<u32>>,
}

impl Exec {
    pub(super) fn new(setup: &FullSetup, _times: &[i32], gk: Option<&GkFactors>, command_floors: &[i32]) -> Exec {
        let score_frames = ScoreFrames::new(&setup.params);
        let max_frame = score_frames.last() + 1;
        let clamp = |t: i32| score_frames.at(t as i64);
        let notes: HashMap<i32, i32> = setup.notes.iter().map(|n| (n.note_id, n.time_ms)).collect();
        let score_length =
            setup.params.score_music_length_ms.filter(|&l| l != 0).unwrap_or(setup.params.music_length_ms);
        let lower = |i: usize, f: &ournotes_sim::live::full::PlayFrame| {
            let mut lo = command_floors.get(i).copied().map(clamp).unwrap_or(0);
            for j in &f.judged {
                if let Some(&t) = notes.get(&j.note_id) {
                    lo = lo.min(clamp(t));
                }
            }
            if let Some(x) = gk.and_then(|g| g.exec_lo.get(i)) {
                lo = lo.min(clamp(*x));
            }
            lo
        };

        // Rebuild `FinishedAllNoteUpdate` per play frame exactly as `LiveModel` does: distinct chart note ids
        // appearing in cumulative `judged` entries, compared against all chart notes (`done_note_ids`).
        let mut done = std::collections::HashSet::new();
        let mut play_to = Vec::with_capacity(setup.play.frames.len());
        let mut play_added_lo = Vec::with_capacity(setup.play.frames.len());
        for (i, f) in setup.play.frames.iter().enumerate() {
            for j in &f.judged {
                if notes.contains_key(&j.note_id) {
                    done.insert(j.note_id);
                }
            }
            let finished = !notes.is_empty() && done.len() >= notes.len();
            let score_t = if finished { f.time_ms.max(score_length) } else { f.time_ms };
            play_to.push(clamp(score_t));
            play_added_lo.push(lower(i, f));
        }

        // Map each `confirm` entry `(range start, frames[f_complete])` to its play frame index(es) so freeze pairs
        // are attached to the play frame where Complete's two timestamp queries run. `b` is `frames[f_complete]`.
        let mut freeze_pairs: Vec<(usize, i32, i32)> = Vec::new();
        for &(a, b) in gk.map_or(&[][..], |g| &g.confirm[..]) {
            let mut i = setup.play.frames.partition_point(|f| f.time_ms < b);
            while i < setup.play.frames.len() && setup.play.frames[i].time_ms == b {
                freeze_pairs.push((i, clamp(a), clamp(b)));
                i += 1;
            }
        }

        let e = ournotes_sim::live::full::cursor_exec_envelope(max_frame, &play_to, &play_added_lo, &freeze_pairs);
        let max = e.iter().copied().max().unwrap_or(1).max(2);
        let mut sparse = vec![e.clone()];
        let mut w = 1usize;
        while 2 * w <= e.len() {
            let prev = &sparse[sparse.len() - 1];
            let next: Vec<u32> = (0..=e.len() - 2 * w).map(|i| prev[i].max(prev[i + w])).collect();
            sparse.push(next);
            w *= 2;
        }
        Exec { e, max, max_frame, sparse }
    }

    /// Executions of the worst score frame a command in closed chart-time range `[a, b]` can occupy
    /// (zero only beyond every candidate `calculate` call's `to`, where score frames never execute).
    pub(super) fn over(&self, a: i64, b: i64) -> f64 {
        if a > b || self.e.is_empty() {
            return 0.0;
        }
        let score_frames = ScoreFrames { last: self.max_frame - 1 };
        let clamp = |t: i64| score_frames.at(t) as usize;
        let ga = clamp(a);
        if ga >= self.e.len() {
            return 0.0;
        }
        // Score frames above `e.len() - 1` have zero executions; `at` is monotone and `a <= b`, so `ga <= hi`.
        let hi = clamp(b).min(self.e.len() - 1);
        let j = (usize::BITS - 1 - (hi - ga + 1).leading_zeros()) as usize;
        self.sparse[j][ga].max(self.sparse[j][hi + 1 - (1 << j)]) as f64
    }
}

/// Index of the last frame whose judgements a convert function registered in frame `i0` (activation `act` s) can
/// still see: the frame that processes its end at the latest (unbounded when no frame is late enough). The windows
/// of convert functions are in frame indexes: they see the notes judged in frames `i0 + 1 ..= end`.
pub(super) fn register_end(frames: &[i32], i0: usize, act: f32) -> i64 {
    let next = (i0 + 1) as i64;
    if act.is_nan() || act <= 0.0 {
        return next;
    }
    let dur = act as f64 * 1000.0 * (1.0 + 2f64.powi(-22)) + 1.0;
    let limit = frames[i0] as f64 + dur;
    let i = frames.partition_point(|&t| t as f64 <= limit);
    if i >= frames.len() { i64::MAX } else { (i as i64).max(next) }
}

#[cfg(test)]
mod member_target_regression {
    use super::*;
    use ournotes_sim::cards::{OwnedMember, Player};

    #[test]
    fn member_master_attributes_reach_live_and_search_matchers() {
        let tables = [
            (
                "MasterMemberCard",
                r#"{"_allData":[{"_id":1,"_characterID":2,"_cardType":3,"_bestMusicTagIDs":[7],"_memberCardLevelGroup":1,"_memberCardAwakeGroup":1,"_memberCardRankGroup":1,"_liveSkillID":10,"_gekisouSkillID":20}]}"#,
            ),
            ("MasterCharacter", r#"{"_allData":[{"_id":2,"_bandID":1}]}"#),
            ("MasterMemberCardLevel", r#"{"_allData":[{"_id":1,"_group":1,"_level":1}]}"#),
            ("MasterMemberCardAwake", r#"{"_allData":[{"_id":1,"_group":1,"_awakeCount":0}]}"#),
            ("MasterMemberCardRank", r#"{"_allData":[{"_id":1,"_group":1,"_rank":1}]}"#),
            ("MasterLiveSkill", r#"{"_allData":[{"_id":10,"_skillCategories":[11]}]}"#),
            ("MasterGekisouSkill", r#"{"_allData":[{"_id":20,"_skillCategories":[21],"_gekisouMissionType":2}]}"#),
        ];
        let master = Master::from_json_tables(|name| tables.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)).unwrap();
        let owned: OwnedMember = serde_json::from_str(r#"{"id":1,"level":1,"awake":0,"rank":1}"#).unwrap();
        let m = MemberView::resolve(&master, &Player::default(), &owned).unwrap();
        let p = performer(&m, None).unwrap();
        assert_eq!(p.tag_ids, vec![7]);
        assert_eq!(p.live_skill_categories, vec![11]);
        assert_eq!(p.gekisou_skill_categories, vec![21]);
        assert_eq!(p.gekisou_mission_type, 2);
        for target in [
            SkillTargetRow { skill_target_type: 1, band_id: 1, character_id: 999, ..Default::default() },
            SkillTargetRow { tag_id: 7, ..Default::default() },
            SkillTargetRow { tag_id: 999, live_skill_categories: vec![11], ..Default::default() },
            SkillTargetRow { gekisou_skill_categories: vec![21], ..Default::default() },
            SkillTargetRow { gekisou_mission_type: 2, ..Default::default() },
        ] {
            assert!(p.matches_skill_target(&target));
            assert!(target_matches(&target, &m).unwrap());
        }
    }
}
