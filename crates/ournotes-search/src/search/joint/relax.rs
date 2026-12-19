//! The cheap relaxation of a node: the position-mean payoff cap of every completion of a prefix.

use super::*;

/// The largest gain sums of per-position gain rows over their placements on distinct positions: `best[mask]` over
/// the placements onto exactly the positions in `mask` (negative infinity for the other masks), rounded up.
fn placement_sums<'a>(rows: impl Iterator<Item = &'a [f64; 5]>) -> [f64; 32] {
    let mut best = [f64::NEG_INFINITY; 32];
    best[0] = 0.0;
    for row in rows {
        let mut next = [f64::NEG_INFINITY; 32];
        for (mask, &sum) in best.iter().enumerate() {
            if sum == f64::NEG_INFINITY {
                continue;
            }
            for (pos, &g) in row.iter().enumerate() {
                if mask & (1 << pos) == 0 {
                    next[mask | (1 << pos)] = next[mask | (1 << pos)].max(add_up(sum, g));
                }
            }
        }
        best = next;
    }
    best
}

/// At least the gain sum of every order of five slots: the placed rows with their placement sums `best`, every other
/// slot at most `column[p]` at its position `p`, and the positions in `excluded` taken by none of them.
pub(super) fn order_gain_bound(best: &[f64; 32], column: &[f64; 5], excluded: usize) -> f64 {
    let mut bound = f64::NEG_INFINITY;
    for (mask, &sum) in best.iter().enumerate() {
        if mask & excluded != 0 || sum == f64::NEG_INFINITY {
            continue;
        }
        bound = bound
            .max((0..5).filter(|&pos| (mask | excluded) & (1 << pos) == 0).fold(sum, |s, pos| add_up(s, column[pos])));
    }
    bound
}

impl JointBounds {
    /// Optimistic (payoff, power) for every legal completion of this prefix, read at `positions`: with the
    /// position-mean gains, at any positions, a bound of the mean payoff over the performance orders.
    /// Remaining characters are distinct; their maxima may reuse a Snap or choose different
    /// members for power/gain/PT. Those relaxations only enlarge the completion set.
    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn upper(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        positions: &[usize; 5],
    ) -> (i128, i64) {
        self.upper_reading(pool, domain, p, depth, positions, None, true)
    }

    /// The cheap bound, with the envelope of a node's placed carriers, if any, the other terms of a combined metric at
    /// [`JointBounds::other_bonuses`] (`per_term`) or at their largest bonuses of a team.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn upper_reading(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        positions: &[usize; 5],
        keyed: Option<&Keyed>,
        per_term: bool,
    ) -> (i128, i64) {
        let (power, gain, bonus) = self.relax(pool, domain, p, depth, &SLOTS[depth..], positions, keyed);
        let max_gain = self.node_order_gain(domain, p, depth, gain, keyed);
        let others = if per_term { self.other_bonuses(pool, domain, p, depth) } else { Vec::new() };
        (self.payoff_cap_with(keyed.map_or(self.a0, |k| k.a0), power, gain, bonus, &others, max_gain), power)
    }

    /// For a combined metric, at least the event bonus under each other term of the point bound (in their order) of
    /// every completion of the first `depth` search slots of `p`: the placed pairs' bonuses under the term, plus the
    /// largest member bonuses of as many distinct characters not placed as there are slots to fill and as many of the
    /// largest positive bonuses of the Snaps not placed, and at most the term's largest bonus of a team. A completion
    /// takes distinct characters and distinct Snaps (or none) for its slots to fill, so its bonus under the term is
    /// at most that sum. Empty without other terms.
    pub(super) fn other_bonuses(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
    ) -> Vec<i64> {
        let Some(pt) = &self.points else { return Vec::new() };
        let mut bonuses = self.other_bonuses_free(pool, domain, p, depth, 5 - depth);
        for (bonus, (_, largest, _)) in bonuses.iter_mut().zip(&pt.others) {
            *bonus = (*bonus).min(*largest);
        }
        bonuses
    }

    /// [`JointBounds::other_bonuses`] of `free` slots to fill, without the cap at the largest bonus of a team.
    pub(super) fn other_bonuses_free(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        free: usize,
    ) -> Vec<i64> {
        let Some(pt) = self.points.as_ref().filter(|pt| !pt.others.is_empty()) else { return Vec::new() };
        let choices = Self::prefix_choices(domain, p, depth);
        let placed = |m: usize| {
            SLOTS[..depth].iter().any(|&s| pool.members[p.members[s]].character_id == pool.members[m].character_id)
        };
        let used = |j: usize| SLOTS[..depth].iter().any(|&s| choices[s] == j + 1);
        let top = |mut values: Vec<i64>| {
            values.sort_unstable_by(|a, b| b.cmp(a));
            values.iter().take(free).sum::<i64>()
        };
        pt.others
            .iter()
            .map(|(_, _, part)| {
                let own: i64 = SLOTS[..depth].iter().map(|&s| part.pair_bonus(p.members[s], choices[s])).sum();
                let mut characters = HashMap::<i64, i64>::new();
                for &m in domain.members() {
                    if placed(m) {
                        continue;
                    }
                    let best = characters.entry(pool.members[m].character_id).or_insert(i64::MIN);
                    *best = (*best).max(part.member[m]);
                }
                let snaps = (0..part.snap.len()).filter(|&j| !used(j)).map(|j| part.snap[j].max(0)).collect();
                own + top(characters.into_values().collect()) + top(snaps)
            })
            .collect()
    }

    /// Diagnostics only: the relaxation behind a node's cheap bound (keyed when given) with its mean score cap, and
    /// the PT read at that cap on the concave majorant and on the step function.
    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn node_score_profile(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        keyed: Option<&Keyed>,
    ) -> serde_json::Value {
        let (power, gain, bonus) = self.relax(pool, domain, p, depth, &SLOTS[depth..], &[0, 1, 2, 3, 4], keyed);
        let (spread, best) = self.order_gain_bounds(domain, p, depth, 5 - depth, keyed);
        let max_gain = self.node_order_gain(domain, p, depth, gain, keyed);
        let a0 = keyed.map_or(self.a0, |k| k.a0);
        let cap = |gain: f64| ((power as f64) * add_up(a0, gain).min(self.global) * (1.0 + self.eps)).ceil() as i128;
        let (score_cap, max_cap) = (cap(gain), cap(max_gain));
        serde_json::json!({"power":power,"gain":gain,"spread":spread,"a0":a0,"global":self.global,"eps":self.eps,
            "placementGain":order_gain_bound(&best, &self.column, 0),"maxGain":max_gain,
            "bonus":bonus,"meanScoreCap":score_cap.to_string(),"maxScoreCap":max_cap.to_string(),
            "payoff":self.points.as_ref().map(|pt| pt.mean_payoff(bonus, score_cap, max_cap).to_string()),
            "fullHullPayoff":self.points.as_ref().map(|pt| pt.mean_payoff(bonus, score_cap, i128::MAX).to_string()),
            "stepPayoff":self.points.as_ref().map(|pt| pt.order_payoff(bonus, score_cap).to_string())})
    }

    /// Diagnostics only: the cheap score caps of a complete team per order ([`JointBounds::order_cheap_caps`]
    /// before the PT step).
    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn order_score_caps(
        &self,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        power: i64,
        orders: &[[usize; 5]],
    ) -> Vec<i128> {
        let choices = Self::prefix_choices(domain, p, 5);
        let level = self.carrier_level(self.carriers_placed(p, 5, &choices));
        let keyed = self.keyed(p, 5, &choices, 0, 0);
        let a0 = level.less_offset(keyed.as_ref().map_or(level.a0, |k| k.a0));
        orders
            .iter()
            .map(|positions| {
                let gain = (0..5).fold(0.0, |gain, slot| {
                    add_up(
                        gain,
                        keyed
                            .as_ref()
                            .map_or(level.order_gains[p.members[slot]][choices[slot]][positions[slot]], |k| {
                                k.order_placed[slot][positions[slot]]
                            }),
                    )
                });
                ((power as f64) * add_up(a0, gain).min(level.global) * (1.0 + level.eps)).ceil() as i128
            })
            .collect()
    }

    /// A bound of the payoff of every performance order of every completion of this prefix, and of its power. The
    /// order-gain envelope bounds the score of each individual order, and the payoff steps read that score ceiling,
    /// so no completion's best order exceeds it. It reads the envelope of the Gekisou combo carrier level the
    /// completions can reach, keyed by the placed carriers, as the node bounds and the per-order caps of a complete
    /// team do (see [`JointBounds::order_cheap_caps`]).
    pub(crate) fn maximum_upper(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
    ) -> (i128, i64) {
        let choices = Self::prefix_choices(domain, p, depth);
        let level = self.carrier_level((self.carriers_placed(p, depth, &choices) + 5 - depth).min(5));
        let keyed = if depth > 0 { self.keyed(p, depth, &choices, 5 - depth, 5 - depth) } else { None };
        let keyed = keyed.as_ref();
        let (power, gain, bonus) = level.relax(pool, domain, p, depth, &SLOTS[depth..], &[0, 1, 2, 3, 4], keyed);
        let (spread, best) = level.order_gain_bounds(domain, p, depth, 5 - depth, keyed);
        let gain = add_up(gain, spread).min(level.less_offset(order_gain_bound(&best, &level.column, 0)));
        let a0 = keyed.map_or(level.a0, |k| k.a0);
        let cap = ((power as f64) * add_up(a0, gain).min(level.global) * (1.0 + level.eps)).ceil() as i128;
        (level.points.as_ref().map_or(cap, |pt| pt.order_payoff(bonus, cap)), power)
    }

    pub(super) fn payoff_cap(&self, power: i64, gain: f64, bonus: i64) -> i128 {
        self.payoff_cap_from(self.a0, power, gain, bonus, f64::INFINITY)
    }

    /// `payoff_cap` with the `A0` of some envelope at most this one's: a bound of the mean payoff over the orders when
    /// `gain` sums position-mean gains and `max_gain` bounds the gain sum of every order (an infinite `max_gain`
    /// leaves the global coefficient). Under [`JointBounds::order_maximum`] both bound the gain sum of every order,
    /// and the score cap reads the smaller.
    pub(super) fn payoff_cap_from(&self, a0: f64, power: i64, gain: f64, bonus: i64, max_gain: f64) -> i128 {
        self.payoff_cap_with(a0, power, gain, bonus, &[], max_gain)
    }

    /// [`JointBounds::payoff_cap_from`] with the other terms of a combined metric at the event bonuses `others` (see
    /// [`PointBound::mean_payoff_with`]).
    pub(super) fn payoff_cap_with(
        &self,
        a0: f64,
        power: i64,
        gain: f64,
        bonus: i64,
        others: &[i64],
        max_gain: f64,
    ) -> i128 {
        let cap = |gain: f64| ((power as f64) * add_up(a0, gain).min(self.global) * (1.0 + self.eps)).ceil() as i128;
        let score_cap = cap(if self.is_order_maximum() { gain.min(max_gain) } else { gain });
        self.points.as_ref().map_or(score_cap, |pt| pt.mean_payoff_with(bonus, others, score_cap, cap(max_gain)))
    }

    /// Two bounds of the gain sum of any completion of a prefix in any order (in the keyed envelope, if any, for the
    /// placed slots): the spread above its position-mean gain sum, of its placed slots and the largest member spreads
    /// for its `free` slots to fill; and the placement sums of its placed slots' per-position rows (see
    /// `order_gain_bound`, whose other slots take the largest per-position gains).
    pub(super) fn order_gain_bounds(
        &self,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        free: usize,
        keyed: Option<&Keyed>,
    ) -> (f64, [f64; 32]) {
        let mut spread = self.spread_top[free];
        let mut rows = [[0.0; 5]; 5];
        for (row, &slot) in rows.iter_mut().zip(&SLOTS[..depth]) {
            let placed = match keyed {
                Some(k) => {
                    *row = k.order_placed[slot];
                    // the excess rows of the bounds of each order's payoff leave no spread
                    if self.is_order_maximum() { 0.0 } else { row_spread(&k.order_placed[slot], &k.placed[slot]) }
                }
                None => {
                    let choice = p.snaps[slot].map_or(0, |s| self.snap_pos(domain, s) + 1);
                    *row = self.order_gains[p.members[slot]][choice];
                    self.spread[p.members[slot]][choice]
                }
            };
            spread = add_up(spread, placed);
        }
        (spread, placement_sums(rows[..depth].iter()))
    }

    /// At least the gain sum of every order of every completion of a prefix whose position-mean gain sum is at most
    /// `gain` (see `order_gain_bounds`); infinite without points, unless the bounds are those of each order's payoff
    /// ([`JointBounds::order_maximum`]).
    pub(super) fn node_order_gain(
        &self,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        gain: f64,
        keyed: Option<&Keyed>,
    ) -> f64 {
        if self.points.is_none() && !self.is_order_maximum() {
            return f64::INFINITY;
        }
        let (spread, best) = self.order_gain_bounds(domain, p, depth, 5 - depth, keyed);
        add_up(gain, spread).min(self.less_offset(order_gain_bound(&best, &self.column, 0)))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn relax(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        remaining_slots: &[usize],
        positions: &[usize; 5],
        keyed: Option<&Keyed>,
    ) -> (i64, f64, i64) {
        let profile = self.profile[p.members[2]];
        let mut forced_buf: [(usize, &[bool]); 5] = [(0, &[]); 5];
        let mut forced_len = 0usize;
        let mut free_buf = [0usize; 5];
        let mut free_len = 0usize;
        if let Some(rules) = &self.rules {
            for &slot in remaining_slots {
                if let Some(mask) = rules.forced[slot].as_deref() {
                    forced_buf[forced_len] = (slot, mask);
                    forced_len += 1;
                } else {
                    free_buf[free_len] = slot;
                    free_len += 1;
                }
            }
        } else {
            for &slot in remaining_slots {
                free_buf[free_len] = slot;
                free_len += 1;
            }
        }
        let forced = &forced_buf[..forced_len];
        let remaining_slots = &free_buf[..free_len];
        let need_sets = self.relax_tables.is_none()
            || forced.iter().any(|&(slot, _)| self.forced_tables[slot].is_none());
        let mut characters = HashSet::new();
        let mut used = HashSet::new();
        let (mut power, mut gain, mut bonus) = (0i64, 0.0, 0i64);
        for &slot in &SLOTS[..depth] {
            let m = p.members[slot];
            if need_sets {
                characters.insert(pool.members[m].character_id);
            }
            let j = p.snaps[slot].map(|s| {
                if need_sets {
                    used.insert(s);
                }
                self.snap_pos(domain, s)
            });
            power += self.a[m] + self.lead[profile][m] + j.map_or(0, |j| self.w[m][j]);
            let placed = keyed
                .map_or(self.gains[m][j.map_or(0, |j| j + 1)][positions[slot]], |k| k.placed[slot][positions[slot]]);
            gain = add_up(gain, placed);
            if let Some(pt) = &self.points {
                bonus += pt.member[m] + j.map_or(0, |j| pt.snap[j]);
            }
        }
        let taken = self.relax_tables.as_ref().map(|t| t.taken(pool, domain, p, depth));
        let (free_power, free_gain, free_bonus) = match (self.relax_tables.as_deref(), &taken) {
            (Some(t), Some(taken)) => t.free_part(self, profile, remaining_slots, positions, taken),
            _ => self.scan_free(pool, domain, profile, &characters, &used, remaining_slots, positions),
        };
        power += free_power;
        gain = add_up(gain, free_gain);
        bonus += free_bonus;
        // Each forced slot takes an allowed, still unused choice with some unused-character member. Its maxima may
        // use different members and choices, and may share a character or Snap with the other remaining slots;
        // this only enlarges the completion set. Free slots stay relaxed to every choice.
        for &(slot, mask) in forced {
            if let (Some(table), Some(taken)) = (&self.forced_tables[slot], &taken) {
                let (fp, fg, fb) = table.best(profile, positions[slot], self.points.is_some(), taken);
                power += fp;
                gain = add_up(gain, fg);
                bonus += fb;
                continue;
            }
            let (mut fp, mut fg, mut fb) = (0i64, 0.0f64, 0i64);
            for &m in domain.members() {
                if characters.contains(&pool.members[m].character_id) {
                    continue;
                }
                for choice in (0..mask.len()).filter(|&c| mask[c]) {
                    if choice > 0 && used.contains(&domain.snaps()[choice - 1]) {
                        continue;
                    }
                    fp =
                        fp.max(self.a[m] + self.lead[profile][m] + if choice == 0 { 0 } else { self.w[m][choice - 1] });
                    fg = fg.max(self.gains[m][choice][positions[slot]]);
                    if let Some(pt) = &self.points {
                        fb = fb.max(pt.member[m] + if choice == 0 { 0 } else { pt.snap[choice - 1] });
                    }
                }
            }
            power += fp;
            gain = add_up(gain, fg);
            bonus += fb;
        }
        (power, gain, bonus)
    }

    /// Diagnostics: the table relaxation must equal the member/Snap scan bit for bit.
    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn check_relax_tables(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        remaining_slots: &[usize],
        positions: &[usize; 5],
    ) -> Result<(), Error> {
        let Some(t) = &self.relax_tables else { return Ok(()) };
        let profile = self.profile[p.members[2]];
        let characters: HashSet<i64> =
            SLOTS[..depth].iter().map(|&s| pool.members[p.members[s]].character_id).collect();
        let used: HashSet<usize> = SLOTS[..depth].iter().filter_map(|&s| p.snaps[s]).collect();
        let taken = t.taken(pool, domain, p, depth);
        let table = t.free_part(self, profile, remaining_slots, positions, &taken);
        let scan = self.scan_free(pool, domain, profile, &characters, &used, remaining_slots, positions);
        if table.0 != scan.0 || table.1.to_bits() != scan.1.to_bits() || table.2 != scan.2 {
            return Err(Error::Game(format!("relax table {table:?} differs from scan {scan:?}")));
        }
        Ok(())
    }

    /// The free-slot part of the cheap relaxation by scanning every member/Snap pair.
    #[allow(clippy::too_many_arguments)]
    fn scan_free(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        profile: usize,
        characters: &HashSet<i64>,
        used: &HashSet<usize>,
        remaining_slots: &[usize],
        positions: &[usize; 5],
    ) -> (i64, f64, i64) {
        let (mut power, mut bonus) = (0i64, 0i64);
        let mut remaining = HashMap::<i64, (i64, f64, i64)>::new();
        // A second relaxation accounts for scarce, unique Snap resources: choose member-only
        // maxima by character, then at most one optimistic increment from each available Snap.
        let mut bases = HashMap::<i64, (i64, f64, i64)>::new();
        let mut snap_power = vec![0i64; domain.snaps().len()];
        let mut snap_gain = vec![0.0f64; domain.snaps().len()];
        let mut snap_bonus = vec![0i64; domain.snaps().len()];
        if !remaining_slots.is_empty() {
            for &m in domain.members() {
                let c = pool.members[m].character_id;
                if characters.contains(&c) {
                    continue;
                }
                let remaining_gain = |choice: usize| {
                    remaining_slots.iter().map(|&slot| self.gains[m][choice][positions[slot]]).fold(0.0, f64::max)
                };
                let mut best = (
                    self.a[m] + self.lead[profile][m],
                    remaining_gain(0),
                    self.points.as_ref().map_or(0, |pt| pt.member[m]),
                );
                let base = bases.entry(c).or_insert(best);
                base.0 = base.0.max(best.0);
                base.1 = base.1.max(best.1);
                base.2 = base.2.max(best.2);
                for (j, &s) in domain.snaps().iter().enumerate() {
                    if used.contains(&s) {
                        continue;
                    }
                    snap_power[j] = snap_power[j].max(self.w[m][j]);
                    let delta = remaining_slots
                        .iter()
                        .map(|&slot| {
                            (self.gains[m][j + 1][positions[slot]] - self.gains[m][0][positions[slot]]).next_up()
                        })
                        .fold(0.0, f64::max);
                    snap_gain[j] = snap_gain[j].max(delta);
                    if let Some(pt) = &self.points {
                        snap_bonus[j] = pt.snap[j].max(0);
                    }
                    best.0 = best.0.max(self.a[m] + self.lead[profile][m] + self.w[m][j]);
                    best.1 = best.1.max(remaining_gain(j + 1));
                    if let Some(pt) = &self.points {
                        best.2 = best.2.max(pt.member[m] + pt.snap[j]);
                    }
                }
                let row = remaining.entry(c).or_insert(best);
                row.0 = row.0.max(best.0);
                row.1 = row.1.max(best.1);
                row.2 = row.2.max(best.2);
            }
        }
        let mut powers: Vec<_> = remaining.values().map(|r| r.0).collect();
        powers.sort_unstable_by(|a, b| b.cmp(a));
        let mut gains: Vec<_> = remaining.values().map(|r| r.1).collect();
        gains.sort_by(|a, b| b.total_cmp(a));
        let mut bonuses: Vec<_> = remaining.values().map(|r| r.2).collect();
        bonuses.sort_unstable_by(|a, b| b.cmp(a));
        let take = remaining_slots.len();
        let top_int = |mut v: Vec<i64>| {
            v.sort_unstable_by(|a, b| b.cmp(a));
            v.iter().take(take).sum::<i64>()
        };
        let top_float = |mut v: Vec<f64>| {
            v.sort_by(|a, b| b.total_cmp(a));
            v.iter().take(take).fold(0.0, |sum, &x| add_up(sum, x))
        };
        power += powers
            .iter()
            .take(take)
            .sum::<i64>()
            .min(top_int(bases.values().map(|r| r.0).collect()) + top_int(snap_power));
        let gain_by_character = gains.iter().take(take).fold(0.0, |sum, &x| add_up(sum, x));
        let gain_by_snaps = add_up(top_float(bases.values().map(|r| r.1).collect()), top_float(snap_gain));
        // The caller adds this part to the prefix with the one outward rounding of the original relaxation.
        let gain = gain_by_character.min(gain_by_snaps);
        bonus += bonuses
            .iter()
            .take(take)
            .sum::<i64>()
            .min(top_int(bases.values().map(|r| r.2).collect()) + top_int(snap_bonus));
        (power, gain, bonus)
    }
}
