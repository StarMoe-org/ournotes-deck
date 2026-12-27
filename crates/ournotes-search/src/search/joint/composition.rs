//! Envelopes for member compositions before physical layouts and Snap bindings.
use super::*;
use crate::types::MAX_METRIC_TERMS;

#[derive(Clone, Copy, Default)]
struct Envelope {
    power: i64,
    gain: f64,
    /// At least the spread of the gain sum (see `JointBounds::spread`).
    spread: f64,
    bonus: i64,
    /// At least the event bonus under each other term of a combined metric's point bound, in the terms' order, of
    /// every deck the envelope covers. Only the first `n_others` entries are read; a term past them reads its largest
    /// bonus of a team. The composition tables carry none.
    others: [i64; MAX_METRIC_TERMS],
    n_others: u8,
    weighted: [f64; 3],
}
impl Envelope {
    fn merge(&mut self, r: Self) {
        self.power = self.power.max(r.power);
        self.gain = self.gain.max(r.gain);
        self.spread = self.spread.max(r.spread);
        self.bonus = self.bonus.max(r.bonus);
        self.n_others = self.n_others.max(r.n_others);
        for i in 0..usize::from(self.n_others) {
            self.others[i] = self.others[i].max(r.others[i]);
        }
        for i in 0..3 {
            self.weighted[i] = self.weighted[i].max(r.weighted[i]);
        }
    }
    fn add(&mut self, r: Self) {
        self.power += r.power;
        self.gain = add_up(self.gain, r.gain);
        self.spread = add_up(self.spread, r.spread);
        self.bonus += r.bonus;
        self.n_others = self.n_others.max(r.n_others);
        for i in 0..usize::from(self.n_others) {
            self.others[i] += r.others[i];
        }
        for i in 0..3 {
            self.weighted[i] = add_up(self.weighted[i], r.weighted[i]);
        }
    }
}
#[derive(Clone)]
struct Layer {
    member: Vec<Envelope>,
    leader: Vec<Envelope>,
    member_char: Vec<u16>,
    char_count: usize,
    power: Vec<(i64, u16)>,
    bonus: Option<Vec<(i64, u16)>>,
    gain: Vec<(f64, u16)>,
    spread: Vec<(f64, u16)>,
    weighted: [Vec<(f64, u16)>; 3],
}
struct SnapBestMember {
    gain: Vec<(f64, u32)>,
    spread: Vec<(f64, u32)>,
    weighted: [Vec<(f64, u32)>; 3],
}
struct SnapBest {
    members: Vec<SnapBestMember>,
    bonus: Option<Vec<(i64, u32)>>,
}
pub(super) struct CompositionTables {
    layers: Vec<[Layer; 5]>,
    snap_best: Option<SnapBest>,
    uniform: bool,
}
fn sort_int(char_ids: &[(i64, Envelope)], f: fn(&Envelope) -> i64) -> Vec<(i64, u16)> {
    let mut v: Vec<(i64, u16)> = char_ids.iter().enumerate().map(|(i, (_, e))| (f(e), i as u16)).collect();
    v.sort_unstable_by_key(|x| std::cmp::Reverse(x.0));
    v
}
fn sort_float<F: Fn(&Envelope) -> f64>(char_ids: &[(i64, Envelope)], f: F) -> Vec<(f64, u16)> {
    let mut v: Vec<(f64, u16)> = char_ids.iter().enumerate().map(|(i, (_, e))| (f(e), i as u16)).collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0));
    v
}
#[inline]
fn push_top_int(buf: &mut [i64; 5], len: &mut usize, take: usize, x: i64) {
    if take == 0 {
        return;
    }
    let mut i = if *len < take {
        let pos = *len;
        *len += 1;
        pos
    } else if x > buf[take - 1] {
        take - 1
    } else {
        return;
    };
    while i > 0 && x > buf[i - 1] {
        buf[i] = buf[i - 1];
        i -= 1;
    }
    buf[i] = x;
}
#[inline]
fn push_top_float(buf: &mut [f64; 5], len: &mut usize, take: usize, x: f64) {
    if take == 0 {
        return;
    }
    let mut i = if *len < take {
        let pos = *len;
        *len += 1;
        pos
    } else if x.total_cmp(&buf[take - 1]).is_gt() {
        take - 1
    } else {
        return;
    };
    while i > 0 && x.total_cmp(&buf[i - 1]).is_gt() {
        buf[i] = buf[i - 1];
        i -= 1;
    }
    buf[i] = x;
}
fn add_remaining(total: &mut Envelope, rows: &[Envelope], take: usize) {
    if take == 0 || rows.is_empty() {
        return;
    }
    let n_others = rows.iter().map(|r| r.n_others).fold(total.n_others, u8::max);
    if take <= 5 {
        let (mut bp, mut bb) = ([0i64; 5], [0i64; 5]);
        let (mut lp, mut lb) = (0usize, 0usize);
        let (mut bg, mut bs) = ([0.0f64; 5], [0.0f64; 5]);
        let (mut lg, mut ls) = (0usize, 0usize);
        let mut bw = [[0.0f64; 5]; 3];
        let mut lw = [0usize; 3];
        for r in rows {
            push_top_int(&mut bp, &mut lp, take, r.power);
            push_top_int(&mut bb, &mut lb, take, r.bonus);
            push_top_float(&mut bg, &mut lg, take, r.gain);
            push_top_float(&mut bs, &mut ls, take, r.spread);
            for i in 0..3 {
                push_top_float(&mut bw[i], &mut lw[i], take, r.weighted[i]);
            }
        }
        total.power += bp[..lp].iter().sum::<i64>();
        total.bonus += bb[..lb].iter().sum::<i64>();
        total.gain = bg[..lg].iter().fold(total.gain, |s, &x| add_up(s, x));
        total.spread = bs[..ls].iter().fold(total.spread, |s, &x| add_up(s, x));
        for i in 0..3 {
            total.weighted[i] = bw[i][..lw[i]].iter().fold(total.weighted[i], |s, &x| add_up(s, x));
        }
        for i in 0..usize::from(n_others) {
            let (mut bo, mut lo) = ([0i64; 5], 0usize);
            for r in rows {
                push_top_int(&mut bo, &mut lo, take, r.others[i]);
            }
            total.others[i] += bo[..lo].iter().sum::<i64>();
        }
        total.n_others = n_others;
        return;
    }
    let top_int = |f: &dyn Fn(&Envelope) -> i64| {
        let mut v: Vec<_> = rows.iter().map(f).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.into_iter().take(take).sum::<i64>()
    };
    let top_float = |f: &dyn Fn(&Envelope) -> f64| {
        let mut v: Vec<_> = rows.iter().map(f).collect();
        v.sort_by(|a, b| b.total_cmp(a));
        v.into_iter().take(take).fold(0.0, add_up)
    };
    total.power += top_int(&|r| r.power);
    total.bonus += top_int(&|r| r.bonus);
    for i in 0..usize::from(n_others) {
        total.others[i] += top_int(&|r| r.others[i]);
    }
    total.n_others = n_others;
    total.gain = add_up(total.gain, top_float(&|r| r.gain));
    total.spread = add_up(total.spread, top_float(&|r| r.spread));
    for i in 0..3 {
        total.weighted[i] = add_up(total.weighted[i], top_float(&|r| r.weighted[i]));
    }
}
impl CompositionTables {
    pub(super) fn compile(b: &JointBounds, pool: &Pool, domain: &CandidateDomain) -> Option<Self> {
        if b.lead.len().saturating_mul(5).saturating_mul(pool.members.len()) > 100_000 {
            return None;
        }
        let has_points = b.points.is_some();
        let ns = domain.snaps().len();
        // When every pair's gain is the same at all five positions (the common case), all five leader-position
        // layers are identical and the member and leader envelopes are identical: compute one layer and clone it.
        let uniform_positions = domain.members().iter().all(|&m| {
            (0..=ns).all(|choice| {
                let g = b.gains[m][choice];
                g.iter().all(|&v| v.to_bits() == g[0].to_bits() && v == g[0])
            })
        });
        let layers = (0..b.lead.len())
            .map(|profile| {
                if uniform_positions {
                    let mut member = vec![Envelope::default(); pool.members.len()];
                    let mut characters = std::collections::BTreeMap::<i64, Envelope>::new();
                    for &m in domain.members() {
                        for choice in 0..=ns {
                            let power = b.a[m] + b.lead[profile][m] + if choice == 0 { 0 } else { b.w[m][choice - 1] };
                            let bonus = b
                                .points
                                .as_ref()
                                .map_or(0, |pt| pt.member[m] + if choice == 0 { 0 } else { pt.snap[choice - 1] });
                            let gain = b.gains[m][choice][0];
                            member[m].merge(Envelope {
                                power,
                                gain,
                                spread: b.spread[m][choice],
                                bonus,
                                others: [0; MAX_METRIC_TERMS],
                                n_others: 0,
                                weighted: b.correlation_scales.map(|r| add_up(power as f64, (r * gain).next_up())),
                            });
                        }
                        characters.entry(pool.members[m].character_id).or_default().merge(member[m]);
                    }
                    let char_count = characters.len();
                    if char_count >= u16::MAX as usize {
                        return None;
                    }
                    let char_ids: Vec<(i64, Envelope)> = characters.into_iter().collect();
                    let mut member_char = vec![u16::MAX; pool.members.len()];
                    for &m in domain.members() {
                        let cid = pool.members[m].character_id;
                        member_char[m] = char_ids.binary_search_by_key(&cid, |x| x.0).expect("character listed") as u16;
                    }
                    let power = sort_int(&char_ids, |e| e.power);
                    let bonus = has_points.then(|| sort_int(&char_ids, |e| e.bonus));
                    let gain = sort_float(&char_ids, |e| e.gain);
                    let spread = sort_float(&char_ids, |e| e.spread);
                    let weighted = std::array::from_fn(|k| sort_float(&char_ids, |e| e.weighted[k]));
                    let leader = member.clone();
                    let layer =
                        Layer { member, leader, member_char, char_count, power, bonus, gain, spread, weighted };
                    return Some(std::array::from_fn(|_| layer.clone()));
                }
                let arr: [Option<Layer>; 5] = std::array::from_fn(|leader_pos| {
                    let mut member = vec![Envelope::default(); pool.members.len()];
                    let mut leader = member.clone();
                    let mut characters = std::collections::BTreeMap::<i64, Envelope>::new();
                    for &m in domain.members() {
                        for choice in 0..=ns {
                            let power = b.a[m] + b.lead[profile][m] + if choice == 0 { 0 } else { b.w[m][choice - 1] };
                            let bonus = b
                                .points
                                .as_ref()
                                .map_or(0, |pt| pt.member[m] + if choice == 0 { 0 } else { pt.snap[choice - 1] });
                            for (is_leader, target) in [(false, &mut member[m]), (true, &mut leader[m])] {
                                let gain = if is_leader {
                                    b.gains[m][choice][leader_pos]
                                } else {
                                    (0..5)
                                        .filter(|&p| p != leader_pos)
                                        .map(|p| b.gains[m][choice][p])
                                        .fold(0.0, f64::max)
                                };
                                target.merge(Envelope {
                                    power,
                                    gain,
                                    spread: b.spread[m][choice],
                                    bonus,
                                    others: [0; MAX_METRIC_TERMS],
                                    n_others: 0,
                                    weighted: b.correlation_scales.map(|r| add_up(power as f64, (r * gain).next_up())),
                                });
                            }
                        }
                        characters.entry(pool.members[m].character_id).or_default().merge(member[m]);
                    }
                    let char_count = characters.len();
                    if char_count >= u16::MAX as usize {
                        return None;
                    }
                    let char_ids: Vec<(i64, Envelope)> = characters.into_iter().collect();
                    let mut member_char = vec![u16::MAX; pool.members.len()];
                    for &m in domain.members() {
                        let cid = pool.members[m].character_id;
                        member_char[m] = char_ids.binary_search_by_key(&cid, |x| x.0).expect("character listed") as u16;
                    }
                    let power = sort_int(&char_ids, |e| e.power);
                    let bonus = has_points.then(|| sort_int(&char_ids, |e| e.bonus));
                    let gain = sort_float(&char_ids, |e| e.gain);
                    let spread = sort_float(&char_ids, |e| e.spread);
                    let weighted = std::array::from_fn(|k| sort_float(&char_ids, |e| e.weighted[k]));
                    Some(Layer { member, leader, member_char, char_count, power, bonus, gain, spread, weighted })
                });
                let [l0, l1, l2, l3, l4] = arr;
                Some([l0?, l1?, l2?, l3?, l4?])
            })
            .collect::<Option<Vec<[Layer; 5]>>>()?;
        let uniform_gains = ns <= 128
            && b.points.as_ref().is_none_or(|pt| pt.others.is_empty())
            && domain.members().iter().all(|&m| {
                b.gains[m].iter().all(|row| row.iter().all(|&g| g == row[0]))
            });
        let snap_best = uniform_gains.then(|| {
            let members = (0..pool.members.len())
                .map(|m| {
                    if b.w_sorted.get(m).is_none_or(Vec::is_empty) && ns > 0 {
                        return SnapBestMember {
                            gain: Vec::new(),
                            spread: Vec::new(),
                            weighted: [Vec::new(), Vec::new(), Vec::new()],
                        };
                    }
                    let mut gain: Vec<(f64, u32)> =
                        (0..ns).map(|j| (b.gains[m][j + 1][0], j as u32)).collect();
                    gain.sort_by(|a, b| b.0.total_cmp(&a.0));
                    let mut spread: Vec<(f64, u32)> =
                        (0..ns).map(|j| (b.spread[m][j + 1], j as u32)).collect();
                    spread.sort_by(|a, b| b.0.total_cmp(&a.0));
                    let weighted = std::array::from_fn(|k| {
                        let r = b.correlation_scales[k];
                        let mut v: Vec<(f64, u32)> = (0..ns)
                            .map(|j| (add_up(b.w[m][j] as f64, (r * b.gains[m][j + 1][0]).next_up()), j as u32))
                            .collect();
                        v.sort_by(|a, b| b.0.total_cmp(&a.0));
                        v
                    });
                    SnapBestMember { gain, spread, weighted }
                })
                .collect();
            let bonus = b.points.as_ref().map(|pt| {
                let mut v: Vec<(i64, u32)> =
                    pt.snap.iter().enumerate().map(|(j, &val)| (val, j as u32)).collect();
                v.sort_unstable_by_key(|x| std::cmp::Reverse(x.0));
                v
            });
            SnapBest { members, bonus }
        });
        Some(Self { layers, snap_best, uniform: uniform_gains })
    }
    fn envelope(
        &self,
        b: &JointBounds,
        pool: &Pool,
        p: &PhysicalDeck,
        depth: usize,
        positions: &[usize; 5],
    ) -> Envelope {
        let _ = pool;
        let layer = &self.layers[b.profile[p.members[2]]][positions[2]];
        let mut total = Envelope::default();
        let mut excluded_arr = [u16::MAX; 5];
        let mut excluded_mask = 0u128;
        let use_mask = layer.char_count <= 128;
        for (i, &slot) in SLOTS[..depth].iter().enumerate() {
            let m = p.members[slot];
            let c = layer.member_char[m];
            excluded_arr[i] = c;
            if use_mask {
                excluded_mask |= 1u128 << c;
            }
            total.add(if slot == 2 { layer.leader[m] } else { layer.member[m] });
        }
        let take = 5 - depth;
        if take == 0 {
            return total;
        }
        let skip = |c: u16| {
            if use_mask { (excluded_mask >> c) & 1 != 0 } else { excluded_arr[..depth].contains(&c) }
        };
        let mut rem = take;
        for &(v, c) in &layer.power {
            if !skip(c) {
                total.power += v;
                rem -= 1;
                if rem == 0 {
                    break;
                }
            }
        }
        if let Some(bonus_list) = &layer.bonus {
            let mut rem = take;
            for &(v, c) in bonus_list {
                if !skip(c) {
                    total.bonus += v;
                    rem -= 1;
                    if rem == 0 {
                        break;
                    }
                }
            }
        }
        let mut gain_sum = 0.0f64;
        let mut rem = take;
        for &(v, c) in &layer.gain {
            if !skip(c) {
                gain_sum = add_up(gain_sum, v);
                rem -= 1;
                if rem == 0 {
                    break;
                }
            }
        }
        total.gain = add_up(total.gain, gain_sum);
        let mut spread_sum = 0.0f64;
        let mut rem = take;
        for &(v, c) in &layer.spread {
            if !skip(c) {
                spread_sum = add_up(spread_sum, v);
                rem -= 1;
                if rem == 0 {
                    break;
                }
            }
        }
        total.spread = add_up(total.spread, spread_sum);
        for k in 0..3 {
            let mut w_sum = 0.0f64;
            let mut rem = take;
            for &(v, c) in &layer.weighted[k] {
                if !skip(c) {
                    w_sum = add_up(w_sum, v);
                    rem -= 1;
                    if rem == 0 {
                        break;
                    }
                }
            }
            total.weighted[k] = add_up(total.weighted[k], w_sum);
        }
        total
    }
}
impl JointBounds {
    /// For a fixed member layout, leader/member-only terms are constant across
    /// bindings. The validated table's exact Snap increments therefore rank true
    /// power even when a complex leader profile's constant term is only bounded.
    pub(crate) fn layout_power_frontier(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        k: usize,
    ) -> Vec<PhysicalDeck> {
        // The composition uses heuristic member order, but the frontier's ties
        // must use public-ID canonical order before retaining only K bindings.
        let mut nonleader = super::super::uniform::NONLEADER;
        nonleader.sort_unstable_by_key(|&slot| pool.members[p.members[slot]].id);
        let slots = [nonleader[0], nonleader[1], 2, nonleader[2], nonleader[3]];
        super::super::matching::best_k_assignments(slots.map(|slot| self.w[p.members[slot]].as_slice()), k)
            .into_iter()
            .map(|(_, binding)| {
                // Keep proposals in the caller's layout for its local identity
                // set and for the remaining Snap traversal.
                let mut snaps = [None; 5];
                for (canonical_slot, &slot) in slots.iter().enumerate() {
                    snaps[slot] = binding[canonical_slot].map(|j| domain.snaps()[j]);
                }
                PhysicalDeck { members: p.members, snaps }
            })
            .collect()
    }
    /// Branch ordering only. Every allowed member appears exactly once.
    pub(crate) fn member_order(&self, domain: &CandidateDomain) -> Vec<usize> {
        let mut seen = HashSet::new();
        self.choices
            .iter()
            .filter_map(|&(m, _)| (domain.members().contains(&m) && seen.insert(m)).then_some(m))
            .collect()
    }

    /// Fixed-member additive power assignment. Returned bindings are proposals;
    /// numeric bounds use the value, and all equal canonical variants are recovered.
    pub(crate) fn layout_power(
        &self,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        snap_depth: usize,
    ) -> (i64, PhysicalDeck) {
        let profile = self.profile[p.members[2]];
        let ns = domain.snaps().len();
        let use_mask = ns <= 128 && !self.snap_index.is_empty();
        let mut used_mask = 0u128;
        let mut used_vec = if use_mask { Vec::new() } else { vec![false; ns] };
        let mut base = 0;
        for (depth, &slot) in SLOTS.iter().enumerate() {
            let m = p.members[slot];
            base += self.a[m] + self.lead[profile][m];
            if depth < snap_depth
                && let Some(s) = p.snaps[slot]
            {
                let j = self.snap_pos(domain, s);
                if use_mask {
                    used_mask |= 1u128 << j;
                } else {
                    used_vec[j] = true;
                }
                base += self.w[m][j];
            }
        }
        if snap_depth == 5 {
            return (base, *p);
        }
        let rem = 5 - snap_depth;
        if use_mask && !self.w_sorted.is_empty() {
            if rem <= 2 {
                // Only each row's top `rem` unused snaps (or 0 for empty) can participate in an optimal matching.
                let mut choices = [[(0i64, u32::MAX); 2]; 2];
                let mut lens = [1usize; 2];
                for r in 0..rem {
                    let m = p.members[SLOTS[r + snap_depth]];
                    let mut n = 0usize;
                    let mut inserted_none = false;
                    for &(val, j) in &self.w_sorted[m] {
                        if (used_mask >> j) & 1 != 0 {
                            continue;
                        }
                        if val <= 0 && !inserted_none {
                            choices[r][n] = (0, u32::MAX);
                            n += 1;
                            inserted_none = true;
                            if n == rem {
                                break;
                            }
                        }
                        choices[r][n] = (val, j);
                        n += 1;
                        if n == rem {
                            break;
                        }
                    }
                    if !inserted_none && n < rem {
                        choices[r][n] = (0, u32::MAX);
                        n += 1;
                    }
                    lens[r] = n;
                }
                let mut out = *p;
                if rem == 1 {
                    let (v, j) = choices[0][0];
                    out.snaps[SLOTS[snap_depth]] = (j != u32::MAX).then(|| domain.snaps()[j as usize]);
                    return (base + v, out);
                }
                let mut best = (0i64, [u32::MAX; 2]);
                for &(a, sa) in &choices[0][..lens[0]] {
                    for &(b, sb) in &choices[1][..lens[1]] {
                        if sa != u32::MAX && sa == sb {
                            continue;
                        }
                        if a + b > best.0 {
                            best = (a + b, [sa, sb]);
                        }
                    }
                }
                out.snaps[SLOTS[snap_depth]] = (best.1[0] != u32::MAX).then(|| domain.snaps()[best.1[0] as usize]);
                out.snaps[SLOTS[snap_depth + 1]] = (best.1[1] != u32::MAX).then(|| domain.snaps()[best.1[1] as usize]);
                return (base + best.0, out);
            }
            // By pigeonhole, an optimal matching only ever picks columns from the union of each row's top `rem`
            // unused snaps (at most rem*rem <= 25 columns). Keep columns sorted by ascending index for tie-breaks.
            let mut cols = [0u32; 25];
            let mut col_len = 0usize;
            for r in 0..rem {
                let m = p.members[SLOTS[r + snap_depth]];
                let mut took = 0usize;
                for &(_, j) in &self.w_sorted[m] {
                    if (used_mask >> j) & 1 != 0 {
                        continue;
                    }
                    if !cols[..col_len].contains(&j) {
                        cols[col_len] = j;
                        col_len += 1;
                    }
                    took += 1;
                    if took == rem {
                        break;
                    }
                }
            }
            if col_len == 0 {
                return (base, *p);
            }
            cols[..col_len].sort_unstable();
            let mut w_buf = [[0i64; 25]; 5];
            for r in 0..rem {
                let m = p.members[SLOTS[r + snap_depth]];
                for (c, &j) in cols[..col_len].iter().enumerate() {
                    w_buf[r][c] = self.w[m][j as usize];
                }
            }
            let refs = [
                &w_buf[0][..col_len],
                &w_buf[1][..col_len],
                &w_buf[2][..col_len],
                &w_buf[3][..col_len],
                &w_buf[4][..col_len],
            ];
            let (extra, binding) = super::super::matching::best_assignment(refs);
            let mut out = *p;
            for r in 0..rem {
                out.snaps[SLOTS[r + snap_depth]] = binding[r].map(|c| domain.snaps()[cols[c] as usize]);
            }
            return (base + extra, out);
        }
        let available: Vec<_> = (0..ns)
            .filter(|&j| if use_mask { (used_mask >> j) & 1 == 0 } else { !used_vec[j] })
            .collect();
        if snap_depth >= 3 {
            let weights: Vec<Vec<i64>> = SLOTS[snap_depth..]
                .iter()
                .map(|&slot| available.iter().map(|&j| self.w[p.members[slot]][j]).collect())
                .collect();
            let rows: Vec<_> = weights.iter().map(|v| v.as_slice()).collect();
            let (extra, binding) = super::super::matching::best_small_assignment(&rows);
            let mut out = *p;
            for (row, snap) in binding.into_iter().enumerate() {
                out.snaps[SLOTS[row + snap_depth]] = snap.map(|j| domain.snaps()[available[j]]);
            }
            return (base + extra, out);
        }
        let weights: [Vec<i64>; 5] = std::array::from_fn(|row| {
            if row + snap_depth >= 5 {
                vec![0; available.len()]
            } else {
                let m = p.members[SLOTS[row + snap_depth]];
                available.iter().map(|&j| self.w[m][j]).collect()
            }
        });
        let (extra, binding) = super::super::matching::best_assignment(weights.each_ref().map(|v| v.as_slice()));
        let mut out = *p;
        for row in 0..5 - snap_depth {
            out.snaps[SLOTS[row + snap_depth]] = binding[row].map(|j| domain.snaps()[available[j]]);
        }
        (base + extra, out)
    }

    /// The largest power of the team `p` with its `SLOTS[..snap_depth]` Snaps fixed and the remaining slots filled
    /// by distinct unused domain Snaps (None reusable). Same value as [`Self::layout_power`].0, without constructing
    /// the binding: each remaining row only needs its top `rem` unused choices by pigeonhole, enumerated directly.
    fn layout_power_max(&self, domain: &CandidateDomain, p: &PhysicalDeck, snap_depth: usize) -> i64 {
        let profile = self.profile[p.members[2]];
        let ns = domain.snaps().len();
        let use_mask = ns <= 128 && !self.snap_index.is_empty();
        let mut used_mask = 0u128;
        let mut base = 0i64;
        for (depth, &slot) in SLOTS.iter().enumerate() {
            let m = p.members[slot];
            base += self.a[m] + self.lead[profile][m];
            if depth < snap_depth
                && let Some(s) = p.snaps[slot]
            {
                if !use_mask {
                    return self.layout_power(domain, p, snap_depth).0;
                }
                let j = self.snap_pos(domain, s);
                used_mask |= 1u128 << j;
                base += self.w[m][j];
            }
        }
        if snap_depth == 5 {
            return base;
        }
        if !use_mask || self.w_sorted.is_empty() {
            return self.layout_power(domain, p, snap_depth).0;
        }
        let rem = 5 - snap_depth;
        if rem == 5 {
            return self.layout_power(domain, p, snap_depth).0;
        }
        let mut cand_vals = [[0i64; 6]; 5];
        let mut cand_ids = [[0u32; 6]; 5];
        let mut cand_len = [0usize; 5];
        for r in 0..rem {
            let m = p.members[SLOTS[r + snap_depth]];
            let mut n = 0usize;
            for &(val, j) in &self.w_sorted[m] {
                if (used_mask >> j) & 1 != 0 {
                    continue;
                }
                cand_vals[r][n] = val;
                cand_ids[r][n] = j;
                n += 1;
                if n == rem {
                    break;
                }
            }
            if n < rem {
                cand_vals[r][n] = 0;
                cand_ids[r][n] = u32::MAX;
                n += 1;
            } else if cand_vals[r][n - 1] < 0 {
                cand_vals[r][n - 1] = 0;
                cand_ids[r][n - 1] = u32::MAX;
            }
            cand_len[r] = n;
        }
        fn dfs(
            r: usize,
            rem: usize,
            used: u128,
            cand_vals: &[[i64; 6]; 5],
            cand_ids: &[[u32; 6]; 5],
            cand_len: &[usize; 5],
        ) -> i64 {
            if r == rem {
                return 0;
            }
            let mut best = i64::MIN / 4;
            for k in 0..cand_len[r] {
                let id = cand_ids[r][k];
                let sub = if id == u32::MAX {
                    dfs(r + 1, rem, used, cand_vals, cand_ids, cand_len)
                } else {
                    let bit = 1u128 << id;
                    if used & bit != 0 {
                        continue;
                    }
                    dfs(r + 1, rem, used | bit, cand_vals, cand_ids, cand_len)
                };
                let v = cand_vals[r][k] + sub;
                if v > best {
                    best = v;
                }
            }
            best
        }
        base + dfs(0, rem, used_mask, &cand_vals, &cand_ids, &cand_len)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn composition_upper_at(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        member_depth: usize,
        snap_depth: usize,
        free_order: bool,
        positions: &[usize; 5],
        power_cap: Option<i64>,
    ) -> (i128, i64) {
        debug_assert!(member_depth >= 1 && snap_depth <= member_depth && (!free_order || snap_depth == 0));
        if free_order && let Some(table) = &self.composition {
            return self.composition_cap(table.envelope(self, pool, p, member_depth, positions), power_cap);
        }
        let profile = self.profile[p.members[2]];
        let ns = domain.snaps().len();
        let use_mask = ns <= 128 && !self.snap_index.is_empty();
        let mut used_mask = 0u128;
        let mut used_choices = [u32::MAX; 5];
        for (i, &s) in SLOTS[..snap_depth].iter().enumerate() {
            if let Some(snap) = p.snaps[s] {
                let j = self.snap_pos(domain, snap);
                used_choices[i] = j as u32;
                if use_mask {
                    used_mask |= 1u128 << j;
                }
            }
        }
        if member_depth == 5
            && !free_order
            && use_mask
            && let Some(sb) = self.composition.as_ref().and_then(|c| c.snap_best.as_ref())
        {
            let mut total = Envelope::default();
            let first_int = |list: &[(i64, u32)]| list.iter().find(|&&(_, j)| (used_mask >> j) & 1 == 0).map(|&(v, _)| v);
            let first_f64 = |list: &[(f64, u32)]| list.iter().find(|&&(_, j)| (used_mask >> j) & 1 == 0).map(|&(v, _)| v);
            let best_bonus = self.points.as_ref().map(|_| {
                sb.bonus.as_ref().and_then(|list| first_int(list)).map_or(0, |v| v.max(0))
            });
            for (depth, &slot) in SLOTS.iter().enumerate() {
                let m = p.members[slot];
                let base_p = self.a[m] + self.lead[profile][m];
                if depth < snap_depth {
                    let choice = if used_choices[depth] == u32::MAX { 0 } else { used_choices[depth] as usize + 1 };
                    let power = base_p + if choice == 0 { 0 } else { self.w[m][choice - 1] };
                    let gain = self.gains[m][choice][0];
                    let bonus = self
                        .points
                        .as_ref()
                        .map_or(0, |pt| pt.member[m] + if choice == 0 { 0 } else { pt.snap[choice - 1] });
                    total.add(Envelope {
                        power,
                        gain,
                        spread: self.spread[m][choice],
                        bonus,
                        others: [0; MAX_METRIC_TERMS],
                        n_others: 0,
                        weighted: self.correlation_scales.map(|r| add_up(power as f64, (r * gain).next_up())),
                    });
                } else {
                    let sm = &sb.members[m];
                    let best_w = self.w_sorted.get(m).and_then(|list| first_int(list)).map_or(0, |v| v.max(0));
                    let power = base_p + best_w;
                    let g0 = self.gains[m][0][0];
                    let gain = first_f64(&sm.gain).map_or(g0, |v| v.max(g0));
                    let s0 = self.spread[m][0];
                    let spread = first_f64(&sm.spread).map_or(s0, |v| v.max(s0));
                    let bonus = self.points.as_ref().map_or(0, |pt| pt.member[m] + best_bonus.unwrap_or(0));
                    let base_f = base_p as f64;
                    let weighted = std::array::from_fn(|k| {
                        let w0 = add_up(base_f, (self.correlation_scales[k] * g0).next_up());
                        first_f64(&sm.weighted[k]).map_or(w0, |x| w0.max(add_up(base_f, x)))
                    });
                    total.add(Envelope {
                        power,
                        gain,
                        spread,
                        bonus,
                        others: [0; MAX_METRIC_TERMS],
                        n_others: 0,
                        weighted,
                    });
                }
            }
            return self.composition_cap(total, power_cap);
        }
        let mut characters = [0i64; 5];
        for (i, &s) in SLOTS[..member_depth].iter().enumerate() {
            characters[i] = pool.members[p.members[s]].character_id;
        }
        let used = &used_choices[..snap_depth];
        let characters = &characters[..member_depth];
        // The other terms of a combined metric, in their order, whose event bonuses the envelope bounds per slot.
        let other_terms: &[(i128, i64, PointBound)] = self.points.as_ref().map_or(&[][..], |pt| pt.others.as_slice());
        let n_others = other_terms.len().min(MAX_METRIC_TERMS) as u8;
        let row = |m: usize, choice: usize, slot: Option<usize>| {
            let power = self.a[m] + self.lead[profile][m] + if choice == 0 { 0 } else { self.w[m][choice - 1] };
            let gain = if let Some(slot) = slot {
                self.gains[m][choice][positions[slot]]
            } else {
                SLOTS[1..].iter().map(|&s| self.gains[m][choice][positions[s]]).fold(0.0, f64::max)
            };
            let bonus =
                self.points.as_ref().map_or(0, |pt| pt.member[m] + if choice == 0 { 0 } else { pt.snap[choice - 1] });
            let others =
                std::array::from_fn(|i| other_terms.get(i).map_or(0, |(_, _, part)| part.pair_bonus(m, choice)));
            Envelope {
                power,
                gain,
                spread: self.spread[m][choice],
                bonus,
                others,
                n_others,
                weighted: self.correlation_scales.map(|r| add_up(power as f64, (r * gain).next_up())),
            }
        };
        let best = |m: usize, slot: Option<usize>| {
            let mut v = row(m, 0, slot);
            for j in 0..ns {
                let taken = if use_mask { (used_mask >> j) & 1 != 0 } else { used.contains(&(j as u32)) };
                if !taken {
                    v.merge(row(m, j + 1, slot));
                }
            }
            v
        };
        let mut total = Envelope::default();
        for (depth, &slot) in SLOTS[..member_depth].iter().enumerate() {
            let m = p.members[slot];
            let position = if free_order && slot != 2 { None } else { Some(slot) };
            if depth < snap_depth {
                let choice = if used_choices[depth] == u32::MAX { 0 } else { used_choices[depth] as usize + 1 };
                total.add(row(m, choice, position));
            } else {
                total.add(best(m, position));
            }
        }
        let mut remaining = ournotes_sim::num::FxHashMap::<i64, Envelope>::default();
        if member_depth < 5 {
            for &m in domain.members() {
                let c = pool.members[m].character_id;
                if !characters.contains(&c) {
                    remaining.entry(c).or_default().merge(best(m, None));
                }
            }
        }
        add_remaining(&mut total, &remaining.into_values().collect::<Vec<_>>(), 5 - member_depth);
        // A team's event bonus under a term is at most the term's largest bonus of a team.
        if let Some(pt) = &self.points {
            for (i, (_, largest, _)) in pt.others.iter().enumerate().take(MAX_METRIC_TERMS) {
                total.others[i] = total.others[i].min(*largest);
            }
        }
        self.composition_cap(total, power_cap)
    }
    fn composition_cap(&self, total: Envelope, power_cap: Option<i64>) -> (i128, i64) {
        let power = power_cap.map_or(total.power, |v| v.min(total.power));
        let cap =
            |gain: f64| ((power as f64) * add_up(self.a0, gain).min(self.global) * (1.0 + self.eps)).ceil() as i128;
        let mut score = cap(total.gain);
        for (i, &r) in self.correlation_scales.iter().enumerate() {
            let w = add_up(total.weighted[i], (r * self.a0).next_up());
            score = score.min(
                ((((w * w).next_up() / (4.0 * r)).next_up() * (1.0 + self.eps).next_up()).next_up().ceil()) as i128,
            );
        }
        (
            self.points.as_ref().map_or(score, |pt| {
                pt.mean_payoff_with(
                    total.bonus,
                    &total.others[..usize::from(total.n_others)],
                    score,
                    cap(add_up(total.gain, total.spread)),
                )
            }),
            power,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn composition_expected_upper(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        member_depth: usize,
        snap_depth: usize,
        free_order: bool,
        orders: &[([usize; 5], u128)],
    ) -> Result<(i128, i64), Error> {
        let power_cap = (member_depth == 5).then(|| self.layout_power_max(domain, p, snap_depth));
        self.composition_expected_upper_with_power(
            pool,
            domain,
            p,
            member_depth,
            snap_depth,
            free_order,
            orders,
            power_cap,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn composition_expected_upper_with_power(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        member_depth: usize,
        snap_depth: usize,
        free_order: bool,
        orders: &[([usize; 5], u128)],
        power_cap: Option<i64>,
    ) -> Result<(i128, i64), Error> {
        // The fold is non-decreasing in every recovery: with none it bounds no team below the least final life, and
        // with the largest at every position it bounds every order of every team.
        let life = self
            .node_life(pool, domain, p, member_depth, snap_depth, free_order)
            .filter(|&(fine, least, _)| fine.final_life_reach([0; 5]) < least);
        // Position-mean gains make every order's cap identical: evaluate one order and multiply by the total mass.
        if life.is_none() && self.composition.as_ref().is_some_and(|c| c.uniform) {
            let Some((positions, _)) = orders.first() else { return Ok((0, 0)) };
            let (cap, power) =
                self.composition_upper_at(pool, domain, p, member_depth, snap_depth, free_order, positions, power_cap);
            if cap == 0 {
                return Ok((0, power));
            }
            let mut mass = 0u128;
            for &(_, weight) in orders {
                mass = mass.checked_add(weight).ok_or_else(|| unavailable("composition mass overflow"))?;
            }
            let total = cap
                .checked_mul(i128::try_from(mass).map_err(|_| unavailable("composition mass overflow"))?)
                .ok_or_else(|| unavailable("composition product overflow"))?;
            return Ok((total, power));
        }
        if let Some((fine, least, recovery)) = life
            && fine.final_life_reach([recovery.into_iter().max().unwrap_or(0); 5]) < least
            && let Some((positions, _)) = orders.last()
        {
            let (_, power) =
                self.composition_upper_at(pool, domain, p, member_depth, snap_depth, free_order, positions, power_cap);
            return Ok((0, power));
        }
        let mut short: Vec<([i64; 5], bool)> = Vec::new();
        let mut total = 0i128;
        let mut power = 0;
        for (positions, weight) in orders {
            let (mut cap, p) =
                self.composition_upper_at(pool, domain, p, member_depth, snap_depth, free_order, positions, power_cap);
            power = p;
            if let Some((fine, least, recovery)) = life {
                let mut rec = [0i64; 5];
                for (&position, &r) in positions.iter().zip(&recovery) {
                    rec[position] = r;
                }
                let is_short = match short.iter().find(|(r, _)| *r == rec) {
                    Some(&(_, s)) => s,
                    None => {
                        let s = fine.final_life_reach(rec) < least;
                        short.push((rec, s));
                        s
                    }
                };
                if is_short {
                    cap = 0;
                }
            }
            total = total
                .checked_add(
                    cap.checked_mul(i128::try_from(*weight).map_err(|_| unavailable("composition mass overflow"))?)
                        .ok_or_else(|| unavailable("composition product overflow"))?,
                )
                .ok_or_else(|| unavailable("composition sum overflow"))?;
        }
        Ok((total, power))
    }

    /// For a score and life target: the fine bounds, its least final life and, per slot of `p`, the most life the
    /// slot's performer recovers at its own skill events in any team of the node (`member_depth` members and the
    /// Snaps of `SLOTS[..snap_depth]` assigned; with `free_order` the nonleader slots take their largest value, their
    /// positions being free). None when some team of the node may have another life-raising row.
    fn node_life(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        member_depth: usize,
        snap_depth: usize,
        free_order: bool,
    ) -> Option<(&JointFineBounds, i64, [i64; 5])> {
        let least = self.min_final_life?;
        let fine = self.fine.as_ref()?;
        let used: ournotes_sim::num::FxHashSet<_> = SLOTS[..snap_depth].iter().filter_map(|&s| p.snaps[s]).collect();
        let open = |m: usize| {
            let snaps = domain.snaps().iter().enumerate().filter(|(_, s)| !used.contains(s)).map(|(j, _)| j + 1);
            fine.recovery_reach(m, std::iter::once(0).chain(snaps))
        };
        let mut recovery = [0i64; 5];
        for (depth, &slot) in SLOTS[..member_depth].iter().enumerate() {
            let m = p.members[slot];
            recovery[slot] = if depth < snap_depth {
                let choice = p.snaps[slot].map_or(0, |s| self.snap_pos(domain, s) + 1);
                fine.recovery_reach(m, [choice])?
            } else {
                open(m)?
            };
        }
        if member_depth < 5 {
            let characters: ournotes_sim::num::FxHashSet<_> =
                SLOTS[..member_depth].iter().map(|&s| pool.members[p.members[s]].character_id).collect();
            let mut rest = 0i64;
            for &m in domain.members() {
                if !characters.contains(&pool.members[m].character_id) {
                    rest = rest.max(open(m)?);
                }
            }
            for &slot in &SLOTS[member_depth..] {
                recovery[slot] = rest;
            }
        }
        if free_order {
            let most = SLOTS[1..].iter().map(|&s| recovery[s]).max().unwrap_or(0);
            for &slot in &SLOTS[1..] {
                recovery[slot] = most;
            }
        }
        Some((fine, least, recovery))
    }

    pub(crate) fn slot_choices(
        &self,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        slot: usize,
        orders: &[([usize; 5], u128)],
    ) -> Vec<usize> {
        let m = p.members[slot];
        let profile = self.profile[p.members[2]];
        let mass = orders.iter().map(|(_, w)| *w as f64).sum::<f64>();
        let priority = |choice: usize| {
            let power = self.a[m] + self.lead[profile][m] + if choice == 0 { 0 } else { self.w[m][choice - 1] };
            if let Some(pt) = &self.points {
                return (if choice == 0 { 0 } else { pt.snap[choice - 1] }) as f64 * 1e12 + power as f64;
            }
            let gain = orders.iter().map(|(pos, w)| self.gains[m][choice][pos[slot]] * (*w as f64 / mass)).sum::<f64>();
            power as f64 * (self.a0 / 5.0 + gain)
        };
        let mut choices: Vec<_> = (0..=domain.snaps().len()).collect();
        choices.sort_by(|&a, &b| priority(b).total_cmp(&priority(a)).then(a.cmp(&b)));
        choices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bounds whose score caps are zero, holding `points` as the point bound.
    fn bounds(points: PointBound) -> JointBounds {
        JointBounds {
            a: vec![0; 5],
            w: vec![Vec::new(); 5],
            lead: vec![vec![0; 5]],
            profile: vec![0; 5],
            gains: vec![vec![[0.0; 5]; 1]; 5],
            order_gains: vec![vec![[0.0; 5]; 1]; 5],
            spread: vec![vec![0.0; 1]; 5],
            spread_top: [0.0; 6],
            column: [0.0; 5],
            a0: 0.0,
            global: 1.0,
            eps: 0.0,
            points: Some(points),
            min_final_life: None,
            fine: None,
            correlation_scales: [1.0; 3],
            tails: None,
            composition: None,
            modules: Vec::new(),
            gekisou: false,
            class_search: false,
            class_resource_caps: false,
            prefix_resource: None,
            prefix_character: None,
            rules: None,
            relax_tables: None,
            forced_tables: Default::default(),
            forced_cache: Default::default(),
            step_pairs: None,
            choices: Vec::new(),
            carrier_levels: None,
            carrier_split: None,
            laws: Vec::new(),
            law_clusters: None,
            part: None,
            order_potentials: None,
            order_offset: 0.0,
            root_keys: None,
            snap_index: Vec::new(),
            w_sorted: Vec::new(),
        }
    }

    /// A bounded payoff of weight 2 plus one other term of weight 3 and largest bonus 1500.
    fn combined() -> PointBound {
        let mut own = PointBound::plain(vec![0; 5], Vec::new(), 100, None, None, None);
        own.weight = 2;
        own.others =
            vec![(3, 1_500, PointBound::plain(vec![100, 200, 300, 400, 500], Vec::new(), 100, None, None, None))];
        own
    }

    #[test]
    fn a_fixed_composition_caps_each_other_term_at_the_teams_own_bonus() {
        let pt = combined();
        let bound = bounds(pt.clone());
        let (own, other) = (700, 900);
        let mut total = Envelope { bonus: own, n_others: 1, ..Envelope::default() };
        total.others[0] = other;
        let (tight, _) = bound.composition_cap(total, None);
        let (loose, _) = bound.composition_cap(Envelope { bonus: own, ..Envelope::default() }, None);
        assert_eq!(tight, pt.mean_payoff_with(own, &[other], 0, 0));
        assert_eq!(loose, pt.mean_payoff(own, 0, 0));
        assert!(tight < loose);
    }

    #[test]
    fn other_term_bonuses_merge_sum_and_take_the_top_slots() {
        let mut a = Envelope { n_others: 2, ..Envelope::default() };
        a.others[0] = 7;
        a.others[1] = 5;
        let mut b = Envelope { n_others: 2, ..Envelope::default() };
        b.others[0] = 9;
        b.others[1] = 2;
        a.merge(b);
        let mut total = Envelope::default();
        total.add(a);
        assert_eq!(&total.others[..2], &[9, 5]);
        let mut rows = [Envelope::default(); 3];
        for (row, values) in rows.iter_mut().zip([[1, 5], [4, 0], [2, 3]]) {
            row.n_others = 2;
            row.others[0] = values[0];
            row.others[1] = values[1];
        }
        add_remaining(&mut total, &rows, 2);
        assert_eq!(&total.others[..2], &[9 + 4 + 2, 5 + 5 + 3]);
        assert_eq!(total.n_others, 2);
    }
}
