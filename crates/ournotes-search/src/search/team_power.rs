//! Native power and monotone Skip-score bounds over leader/member-Snap teams.
//! No event payoff, Skip result-rank parameter, or played-live setup is needed.
use super::{
    Objective, Pool, SearchRequest, bonus::sum_rows, budget::SearchBudget, expectation::PhysicalDeck, tables::Tables,
};
use crate::{clock::Instant, domain::CandidateDomain, types::Metric};
use ournotes_sim::{Error, live::skip::SkipEvaluator};
use std::collections::{HashMap, HashSet};

pub(crate) use super::slots::SLOTS;

/// Snap columns up to which [`TeamPowerBounds::refined_upper`] also assigns the Snap terms. The matching work grows
/// with the column count, so a wider pool keeps the cheaper column relaxation.
const ASSIGNED_SNAPS: usize = 128;

pub(crate) fn applies(objective: &Objective, metric: &Metric) -> bool {
    matches!(
        (objective.inner(), metric),
        (Objective::Power { .. }, Metric::Power)
            | (Objective::SkipScore { .. }, Metric::Score | Metric::ScoreAtLeast { .. } | Metric::CappedScore { .. })
    )
}

fn unavailable(message: &str) -> Error {
    Error::Unsupported(format!("team power bound unavailable: {message}"))
}

pub(crate) fn candidates(
    pool: &Pool,
    domain: &CandidateDomain,
    p: &PhysicalDeck,
    depth: usize,
) -> Option<(Vec<usize>, HashSet<i64>)> {
    let used: HashSet<_> = SLOTS[..depth].iter().map(|&s| pool.members[p.members[s]].character_id).collect();
    let floor = (depth >= 2).then(|| pool.members[p.members[SLOTS[depth - 1]]].id);
    let required: Vec<_> =
        domain.required().iter().copied().filter(|m| !SLOTS[..depth].iter().any(|&s| p.members[s] == *m)).collect();
    if required.len() > 5 - depth
        || required
            .iter()
            .any(|&m| used.contains(&pool.members[m].character_id) || floor.is_some_and(|id| pool.members[m].id <= id))
    {
        return None;
    }
    let available: Vec<_> = domain
        .members()
        .iter()
        .copied()
        .filter(|&m| {
            let card = &pool.members[m];
            !used.contains(&card.character_id)
                && floor.is_none_or(|id| card.id > id)
                && required.iter().all(|&r| r == m || pool.members[r].character_id != card.character_id)
        })
        .collect();
    if available.iter().map(|&m| pool.members[m].character_id).collect::<HashSet<_>>().len() < 5 - depth {
        return None;
    }
    if domain.has_member_constraints() {
        let placed: Vec<usize> = SLOTS[..depth].iter().map(|&s| p.members[s]).collect();
        if !domain.can_complete_members(pool, &placed, 5 - depth, &available) {
            return None;
        }
    }
    Some((available, required.iter().map(|&m| pool.members[m].character_id).collect()))
}

/// Each slot's fixed Snap column (the outer `Some`) and the required Snap columns.
type SnapColumns = ([Option<Option<usize>>; 5], Vec<usize>);

/// Resolves `domain`'s Snap bindings and required Snaps into column indices of `domain.snaps()` for `members`.
/// Returns `None` if a required or bound Snap is absent from `domain.snaps()`.
pub(crate) fn snap_constraints_for_layout(
    domain: &CandidateDomain,
    members: &[usize; 5],
) -> Option<SnapColumns> {
    let mut fixed = [None; 5];
    for (slot, &m) in members.iter().enumerate() {
        if let Some(req) = domain.bound_snap_of(m) {
            fixed[slot] = Some(match req {
                None => None,
                Some(snap_idx) => Some(domain.snaps().iter().position(|&s| s == snap_idx)?),
            });
        }
    }
    let mut required_cols = Vec::new();
    for &snap_idx in domain.required_snaps() {
        let col = domain.snaps().iter().position(|&s| s == snap_idx)?;
        if !required_cols.contains(&col) {
            required_cols.push(col);
        }
    }
    Some((fixed, required_cols))
}

pub(crate) struct TeamPowerBounds {
    pub(crate) members: Vec<usize>,
    a: Vec<i64>,
    /// `w[m][column]`: the exact power increment of Snap column `column` paired with member `m`.
    pub(crate) w: Vec<Vec<i64>>,
    lead: Vec<Vec<i64>>,
    profile: Vec<usize>,
    row_max: Vec<i64>,
    maximum: i64,
    skip: Option<SkipEvaluator>,
}

impl TeamPowerBounds {
    pub(crate) fn compile(
        pool: &Pool,
        request: &SearchRequest,
        domain: &CandidateDomain,
        metric: &Metric,
    ) -> Result<Self, Error> {
        if !applies(&request.objective, metric) {
            return Err(unavailable("not a power/monotone Skip objective"));
        }
        Self::tables(pool, request, domain)
    }

    /// The power part alone: per-slot terms of the domain's canonical teams, with a certified nonwrapping power
    /// interval (and, for Skip, a score monotone across it).
    pub(crate) fn tables(pool: &Pool, request: &SearchRequest, domain: &CandidateDomain) -> Result<Self, Error> {
        if !domain.is_feasible() {
            return Err(unavailable("infeasible domain"));
        }
        // Refusal disables this algorithm, never resources or output identities.
        if request.k.saturating_mul(domain.snaps().len().max(1)) > 4096
            || pool.members.len().saturating_mul(pool.members.len().saturating_add(domain.snaps().len() + 1))
                > 1_000_000
        {
            return Err(unavailable("bounded assignment/table work limit"));
        }
        let (song, event, skip) = super::objective_song(pool, &request.objective)?;
        let t = Tables::new(pool, song, event, domain.snaps(), SearchBudget::new(Instant::now(), None)?)?
            .ok_or_else(|| unavailable("power preparation interrupted"))?;
        let leaders = domain.leader().map_or_else(|| domain.members().to_vec(), |m| vec![m]);
        let profiles: HashSet<_> = leaders.iter().map(|&m| t.profile_of[m]).collect();
        let mut max_slot = 0i64;
        for &profile in &profiles {
            for &m in domain.members() {
                if t.member_power_lower_bound(pool, profile, m)? < 0 {
                    return Err(unavailable("negative slot power is not certified"));
                }
                max_slot = max_slot.max(t.a[m] + t.lead[profile][m] + t.wmax[m]);
            }
        }
        let maximum = max_slot
            .checked_mul(5)
            .filter(|v| (0..=i64::from(i32::MAX)).contains(v))
            .ok_or_else(|| unavailable("native power nonwrapping domain not certified"))?;
        let skip = skip.map(|model| model.fast);
        if let Some(skip) = &skip
            && !skip.prove_monotone_through(maximum, || false)?
        {
            return Err(unavailable("Skip monotonicity proof interrupted"));
        }
        let mut members = domain.members().to_vec();
        let priority = |m: usize| t.a[m] + profiles.iter().map(|&p| t.lead[p][m]).max().unwrap_or(0) + t.wmax[m];
        members.sort_unstable_by(|&a, &b| {
            priority(b).cmp(&priority(a)).then_with(|| pool.members[a].id.cmp(&pool.members[b].id))
        });
        Ok(Self { members, a: t.a, w: t.w, lead: t.lead, profile: t.profile_of, row_max: t.wmax, maximum, skip })
    }

    /// The Skip score evaluator whose monotonicity [`TeamPowerBounds::tables`] proved over `0..=maximum`, or `None`
    /// when the request has no Skip score.
    pub(crate) fn monotone_skip(&self) -> Option<SkipEvaluator> {
        self.skip.clone()
    }

    /// On the certified power interval, every supported Skip utility is
    /// nondecreasing. Utility then power then IDs has exactly power then IDs order.
    pub(crate) fn primary_upper(&self, power: i64, metric: &Metric) -> Result<i128, Error> {
        if !(0..=self.maximum).contains(&power) {
            return Err(unavailable("power escaped compiled interval"));
        }
        let score = self.skip.as_ref().map_or(power as i32, |s| s.score(power as i32).0);
        match *metric {
            Metric::Power => Ok(i128::from(power)),
            Metric::Score => Ok(i128::from(score)),
            Metric::ScoreAtLeast { threshold } => Ok(i128::from(score >= threshold)),
            Metric::CappedScore { threshold } => Ok(i128::from(score.min(threshold))),
            _ => Err(unavailable("metric is not monotone in power")),
        }
    }

    /// A fixed member layout and leader has one Snap-independent constant,
    /// including complex leader effects. The checked table edges are its exact
    /// additive Snap increments; its first K bindings therefore dominate all
    /// omitted bindings of that layout, even when the leader bound is loose.
    /// The evaluator, never the upper-bound leader constant, supplies results.
    pub(crate) fn frontier(&self, domain: &CandidateDomain, p: &PhysicalDeck, k: usize) -> Vec<PhysicalDeck> {
        let rows = if domain.has_snap_constraints() {
            let Some((fixed, required_cols)) = snap_constraints_for_layout(domain, &p.members) else {
                return Vec::new();
            };
            super::matching::best_k_constrained_assignments(
                p.members.map(|m| self.w[m].as_slice()),
                k,
                fixed,
                &required_cols,
            )
        } else {
            super::matching::best_k_assignments(p.members.map(|m| self.w[m].as_slice()), k)
        };
        rows.into_iter()
            .map(|(_, snaps)| PhysicalDeck { members: p.members, snaps: snaps.map(|s| s.map(|j| domain.snaps()[j])) })
            .collect()
    }

    /// An upper bound of the power of every completion of `SLOTS[..depth]`, from two relaxations: each remaining
    /// slot takes the largest `a[m] + lead[m] + wmax[m]` of its character (a team's members have distinct
    /// characters), or the largest member terms plus the five largest column terms (its Snaps occupy distinct
    /// columns). A placed slot keeps its own Snap terms in both.
    pub(crate) fn upper(&self, pool: &Pool, domain: &CandidateDomain, p: &PhysicalDeck, depth: usize) -> Option<i64> {
        let (available, required) = candidates(pool, domain, p, depth)?;
        Some(self.relaxed_upper(pool, domain, p, depth, &available, &required))
    }

    /// [`TeamPowerBounds::upper`] of a prefix whose candidates are already known.
    fn relaxed_upper(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        available: &[usize],
        required: &HashSet<i64>,
    ) -> i64 {
        let remaining = 5 - depth;
        let leaders = if depth > 0 {
            vec![p.members[2]]
        } else {
            domain.leader().map_or_else(|| domain.members().to_vec(), |m| vec![m])
        };
        let profiles: HashSet<_> = leaders.iter().map(|&m| self.profile[m]).collect();
        let mut maximum = 0;
        for profile in profiles {
            let fixed_base: i64 =
                SLOTS[..depth].iter().map(|&s| self.a[p.members[s]] + self.lead[profile][p.members[s]]).sum();
            if remaining == 0 {
                maximum = maximum
                    .max(fixed_base + super::matching::best_assignment(p.members.map(|m| self.w[m].as_slice())).0);
                continue;
            }
            let mut base = HashMap::<i64, i64>::new();
            let mut paired = HashMap::<i64, i64>::new();
            for &m in available {
                let c = pool.members[m].character_id;
                let b = self.a[m] + self.lead[profile][m];
                base.entry(c).and_modify(|v| *v = (*v).max(b)).or_insert(b);
                let w = b + self.row_max[m];
                paired.entry(c).and_modify(|v| *v = (*v).max(w)).or_insert(w);
            }
            let paired = fixed_base
                + SLOTS[..depth].iter().map(|&s| self.row_max[p.members[s]]).sum::<i64>()
                + sum_rows(&paired, required, remaining);
            let mut resources: Vec<_> = (0..domain.snaps().len())
                .map(|column| {
                    SLOTS[..depth]
                        .iter()
                        .map(|&s| p.members[s])
                        .chain(available.iter().copied())
                        .map(|m| self.w[m][column])
                        .max()
                        .unwrap_or(0)
                        .max(0)
                })
                .collect();
            resources.sort_unstable_by(|a, b| b.cmp(a));
            let resource = fixed_base + sum_rows(&base, required, remaining) + resources.iter().take(5).sum::<i64>();
            maximum = maximum.max(paired.min(resource));
        }
        maximum
    }

    /// [`TeamPowerBounds::upper`] lowered by [`TeamPowerBounds::assigned_upper`] where the Snap pool is narrow enough
    /// for the matching work to pay off, for a prefix whose candidates are already known: both bound every
    /// completion of `SLOTS[..depth]`, so their lower one does too, and it is never above the relaxation.
    pub(crate) fn refined_upper(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        available: &[usize],
        required: &HashSet<i64>,
    ) -> i64 {
        let relaxed = self.relaxed_upper(pool, domain, p, depth, available, required);
        if domain.snaps().len() > ASSIGNED_SNAPS {
            return relaxed;
        }
        self.assigned_with(pool, domain, p, depth, available, required)
            .map_or(relaxed, |assigned| relaxed.min(assigned))
    }

    /// An upper bound of the power of every completion of `SLOTS[..depth]` that keeps the remaining member terms
    /// per character and assigns the Snap terms to the five slots. A placed slot keeps its own member's row of `w`;
    /// a remaining slot may take the largest term of any available member in a column. Every completion is one such
    /// assignment with slots on distinct columns, and none of these sums more. `None` once every member is placed,
    /// where the caller's power is already exact.
    pub(crate) fn assigned_upper(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
    ) -> Option<i64> {
        let (available, required) = candidates(pool, domain, p, depth)?;
        self.assigned_with(pool, domain, p, depth, &available, &required)
    }

    /// [`TeamPowerBounds::assigned_upper`] of a prefix whose candidates are already known.
    fn assigned_with(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        available: &[usize],
        required: &HashSet<i64>,
    ) -> Option<i64> {
        let remaining = 5 - depth;
        if remaining == 0 {
            return None;
        }
        let snap = self.assigned_snaps(domain.snaps().len(), available, p, depth);
        let leaders = if depth > 0 {
            vec![p.members[2]]
        } else {
            domain.leader().map_or_else(|| domain.members().to_vec(), |m| vec![m])
        };
        let profiles: HashSet<_> = leaders.iter().map(|&m| self.profile[m]).collect();
        let mut maximum = 0;
        for profile in profiles {
            let fixed_base: i64 =
                SLOTS[..depth].iter().map(|&s| self.a[p.members[s]] + self.lead[profile][p.members[s]]).sum();
            let mut base = HashMap::<i64, i64>::new();
            for &m in available {
                let c = pool.members[m].character_id;
                let b = self.a[m] + self.lead[profile][m];
                base.entry(c).and_modify(|v| *v = (*v).max(b)).or_insert(b);
            }
            maximum = maximum.max(fixed_base + sum_rows(&base, required, remaining) + snap);
        }
        Some(maximum)
    }

    /// The largest total Snap term of the five slots when a placed slot keeps its own row of `w` and a remaining
    /// slot may take any available member's term in a column, on distinct columns.
    ///
    /// Every completion is one such assignment: its placed slots take their own member's term at their own column,
    /// and each of its remaining slots takes at most the largest available member's term there. Distinct Snaps mean
    /// distinct columns, and an unpaired slot takes the zero of "no Snap". So the largest assignment is an upper
    /// bound of every completion's Snap terms.
    ///
    /// Only the five best columns of each row are kept. Four other slots occupy at most four columns, so a row on a
    /// column outside its five best always has one of them free; moving to that column keeps the sum and the
    /// distinctness. An assignment of the kept columns is therefore as good as any other.
    fn assigned_snaps(&self, snaps: usize, available: &[usize], p: &PhysicalDeck, depth: usize) -> i64 {
        let columns: Vec<i64> =
            (0..snaps).map(|column| available.iter().map(|&m| self.w[m][column]).max().unwrap_or(0).max(0)).collect();
        let rows: [&[i64]; 5] = std::array::from_fn(|slot| {
            if SLOTS[..depth].contains(&slot) { self.w[p.members[slot]].as_slice() } else { columns.as_slice() }
        });
        let mut kept = Vec::<usize>::new();
        for row in rows {
            let mut top: Vec<(i64, usize)> = row.iter().copied().enumerate().map(|(at, v)| (v, at)).collect();
            top.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            for &(_, column) in top.iter().take(5) {
                kept.push(column);
            }
        }
        kept.sort_unstable();
        kept.dedup();
        let weights: [Vec<i64>; 5] =
            std::array::from_fn(|slot| kept.iter().map(|&column| rows[slot][column]).collect());
        super::matching::best_assignment(weights.each_ref().map(|row| row.as_slice())).0
    }

    pub(crate) fn least_key(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
    ) -> Option<([i64; 5], [Option<i64>; 5])> {
        if depth == 0 || domain.has_member_constraints() {
            return None;
        }
        let mut deck = *p;
        for at in depth..5 {
            let (mut available, _) = candidates(pool, domain, &deck, at)?;
            available.sort_unstable_by_key(|&m| pool.members[m].id);
            let member = available.into_iter().find(|&m| {
                deck.members[SLOTS[at]] = m;
                candidates(pool, domain, &deck, at + 1).is_some()
            })?;
            deck.members[SLOTS[at]] = member;
        }
        Some((deck.members.map(|m| pool.members[m].id), [None; 5]))
    }

    pub(crate) fn seeds(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        mut cancelled: impl FnMut() -> bool,
    ) -> Vec<PhysicalDeck> {
        let leaders = domain.leader().map_or_else(|| self.members.clone(), |m| vec![m]);
        let mut seeds = Vec::new();
        for leader in leaders {
            if cancelled() {
                break;
            }
            let profile = self.profile[leader];
            let value = |m: usize| self.a[m] + self.lead[profile][m] + self.row_max[m];
            let mut selected = vec![leader];
            let mut chars = HashSet::from([pool.members[leader].character_id]);
            let mut valid = true;
            for &m in domain.required() {
                if m == leader {
                    continue;
                }
                if !chars.insert(pool.members[m].character_id) {
                    valid = false;
                    break;
                }
                selected.push(m);
            }
            if !valid || selected.len() > 5 {
                continue;
            }
            let mut groups = HashMap::<i64, usize>::new();
            for &m in &self.members {
                let c = pool.members[m].character_id;
                if chars.contains(&c) {
                    continue;
                }
                groups
                    .entry(c)
                    .and_modify(|old| {
                        if value(m) > value(*old)
                            || (value(m) == value(*old) && pool.members[m].id < pool.members[*old].id)
                        {
                            *old = m;
                        }
                    })
                    .or_insert(m);
            }
            let mut rest: Vec<_> = groups.into_values().collect();
            rest.sort_unstable_by(|&a, &b| {
                value(b).cmp(&value(a)).then_with(|| pool.members[a].id.cmp(&pool.members[b].id))
            });
            selected.extend(rest.into_iter().take(5 - selected.len()));
            if selected.len() != 5 {
                continue;
            }
            let mut others: Vec<_> = selected.into_iter().filter(|&m| m != leader).collect();
            others.sort_unstable_by_key(|&m| pool.members[m].id);
            let p = PhysicalDeck { members: [others[0], others[1], leader, others[2], others[3]], snaps: [None; 5] };
            seeds.extend(self.frontier(domain, &p, 1));
        }
        seeds
    }
}
