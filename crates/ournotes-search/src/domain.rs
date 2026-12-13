//! Frozen legal candidate domain, separate from search traversal and ranking.
//! Pool indexes preserve the source roster. No quality truncation or standalone
//! Snap dominance is performed: every unique resource remains available.
use crate::search::{Constraints, expectation::PhysicalDeck};
use ournotes_sim::Error;
use ournotes_sim::cards::MemberView;
use ournotes_sim::master::Master;
use ournotes_sim::pool::Pool;
use std::collections::{HashMap, HashSet};

/// Opening COMBO bonus added by a member's Gekisou skill (`12000`) immediately at the start of a COMBO range.
pub(crate) fn opening_combo_bonus_gain(master: &Master, member: &MemberView) -> i64 {
    if member.gekisou_skill_id <= 0 || member.gekisou_skill_level <= 0 {
        return 0;
    }
    let mut bonus = 0i64;
    for e in master.gekisou_skill_effects.iter().filter(|e| {
        e.skill_id == member.gekisou_skill_id
            && e.level == member.gekisou_skill_level
            && e.skill_effect_type == 12000
            && e.skill_condition_group <= 0
            && e.skill_cumulative_condition_id <= 0
    }) {
        if triggers_at_combo_opening(master, e.skill_trigger_condition_group) {
            bonus = bonus.saturating_add(e.effect_value.max(0));
        }
    }
    bonus
}

fn triggers_at_combo_opening(master: &Master, group: i64) -> bool {
    if group <= 0 {
        return true;
    }
    let mut saw_set = false;
    for set in master.skill_condition_sets.iter().filter(|s| s.group == group) {
        saw_set = true;
        let all_ok = set.condition_ids.iter().all(|&cid| {
            let Some(cond) = master.skill_condition(cid) else { return false };
            if !cond.is_positive {
                return false;
            }
            match cond.condition_type {
                0 => true,
                // 7010 = on range start, 7020 = during range
                7010 | 7020 => {
                    cond.condition_target_ids.is_empty()
                        || cond.condition_target_ids.iter().any(|&tid| {
                            master.skill_target(tid).is_some_and(|t| {
                                t.gekisou_mission_type == 0
                                    || t.gekisou_mission_type == 1
                                    || t.gekisou_mission_type == 4
                            })
                        })
                }
                _ => false,
            }
        });
        if all_ok {
            return true;
        }
    }
    !saw_set
}

fn mission_flags(member: &MemberView) -> [bool; 3] {
    match member.gekisou_mission_type {
        Some(1) => [true, false, false],
        Some(2) => [false, true, false],
        Some(3) => [false, false, true],
        // Mission type 4 = ALL: counts toward COMBO, LUCK and JUST simultaneously.
        Some(4) => [true, true, true],
        _ => [false, false, false],
    }
}

/// Immutable candidate indexes and hard constraints for one built problem.
#[derive(Clone, Debug)]
pub struct CandidateDomain {
    members: Vec<usize>,
    snaps: Vec<usize>,
    required: Vec<usize>,
    required_snaps: Vec<usize>,
    bindings: Vec<(usize, Option<usize>)>,
    min_mission_members: [usize; 3],
    min_combo_bonus: Option<i64>,
    member_combo_bonus: Vec<i64>,
    leader: Option<usize>,
    allowed_members: Vec<bool>,
    mission_stage: Option<ournotes_sim::master::MissionLiveStageRow>,
    feasible: bool,
}
impl CandidateDomain {
    /// Intersect the declared constraints with native scenario formation rules without selecting a representative
    /// card for a required character: all its allowed cards remain separate legal choices.
    pub(crate) fn for_request(pool: &Pool, request: &crate::search::SearchRequest) -> Result<Self, Error> {
        let mut domain = Self::build(pool, &request.constraints)?;
        if let Some(ournotes_sim::scenario::Scenario::MissionStage(id)) =
            request.objective.context().map(|context| context.scenario)
        {
            let stage = pool
                .master
                .mission_live_stage(id)
                .ok_or_else(|| Error::Master(format!("unknown mission live stage {id}")))?;
            if !stage.card_types.is_empty() {
                domain.members.retain(|&m| stage.card_types.contains(&pool.members[m].card_type));
                for (m, allowed) in domain.allowed_members.iter_mut().enumerate() {
                    *allowed &= stage.card_types.contains(&pool.members[m].card_type);
                }
            }
            domain.mission_stage = Some(stage.clone());
            domain.feasible = domain.compute_feasible(pool);
        }
        Ok(domain)
    }

    pub(crate) fn build(pool: &Pool, constraints: &Constraints) -> Result<Self, Error> {
        let (allowed, snaps) = crate::search::resolve_allowed(pool, constraints)?;
        let mut members: Vec<_> = (0..pool.members.len()).filter(|&i| allowed.members[i]).collect();
        members.sort_by_key(|&i| pool.members[i].id);
        let mut required = allowed.required;
        if let Some(leader) = allowed.leader
            && !required.contains(&leader)
        {
            required.push(leader);
        }
        let mut required_snaps = Vec::new();
        for &sid in &constraints.include_snaps {
            let si = pool.snap_index(sid).ok_or_else(|| Error::Input(format!("snap {sid} is not in the roster")))?;
            if constraints.no_snaps {
                return Err(Error::Input(format!("snap {sid} cannot be required when noSnaps is true")));
            }
            if constraints.exclude_snaps.contains(&sid) {
                return Err(Error::Input(format!("snap {sid} is both required and excluded")));
            }
            if !required_snaps.contains(&si) {
                required_snaps.push(si);
            }
        }
        let mut binding_map: HashMap<usize, Option<usize>> = HashMap::new();
        let mut bound_snap_owners: HashMap<usize, usize> = HashMap::new();
        for &(mid, sid_opt) in &constraints.bindings {
            let mi = pool
                .member_index(mid)
                .ok_or_else(|| Error::Input(format!("member card {mid} is not in the roster")))?;
            let si_opt = match sid_opt {
                None => None,
                Some(sid) => {
                    let si =
                        pool.snap_index(sid).ok_or_else(|| Error::Input(format!("snap {sid} is not in the roster")))?;
                    if constraints.no_snaps {
                        return Err(Error::Input(format!("binding snap {sid} conflicts with noSnaps")));
                    }
                    if constraints.exclude_snaps.contains(&sid) {
                        return Err(Error::Input(format!("binding snap {sid} is also excluded")));
                    }
                    Some(si)
                }
            };
            if let Some(&prev) = binding_map.get(&mi) {
                if prev != si_opt {
                    return Err(Error::Input(format!("conflicting bindings for member card {mid}")));
                }
            } else {
                binding_map.insert(mi, si_opt);
            }
            if let Some(si) = si_opt {
                if let Some(&owner) = bound_snap_owners.get(&si)
                    && owner != mi
                {
                    return Err(Error::Input(format!(
                        "snap {} cannot be bound to multiple members",
                        pool.snaps[si].id
                    )));
                }
                bound_snap_owners.insert(si, mi);
                if !required_snaps.contains(&si) {
                    required_snaps.push(si);
                }
            }
            if !required.contains(&mi) {
                required.push(mi);
            }
        }
        let mut bindings: Vec<(usize, Option<usize>)> = binding_map.into_iter().collect();
        bindings.sort_unstable_by_key(|&(m, _)| m);
        required_snaps.sort_unstable_by_key(|&s| pool.snaps[s].id);

        let min_mission_members = constraints.min_mission_members;
        let min_combo_bonus = constraints.min_combo_bonus.filter(|&v| v > 1);
        let member_combo_bonus = if min_combo_bonus.is_some() {
            pool.members.iter().map(|m| opening_combo_bonus_gain(pool.master, m)).collect()
        } else {
            vec![0; pool.members.len()]
        };

        let mut domain = Self {
            members,
            snaps,
            required,
            required_snaps,
            bindings,
            min_mission_members,
            min_combo_bonus,
            member_combo_bonus,
            leader: allowed.leader,
            allowed_members: allowed.members,
            mission_stage: None,
            feasible: true,
        };
        domain.feasible = domain.compute_feasible(pool);
        Ok(domain)
    }

    fn compute_feasible(&self, pool: &Pool) -> bool {
        if self.required.len() > 5 || self.required_snaps.len() > 5 {
            return false;
        }
        if self.required.iter().any(|&m| !self.allowed_members[m]) {
            return false;
        }
        if self.leader.is_some_and(|l| !self.allowed_members[l]) {
            return false;
        }
        if self.required_snaps.iter().any(|s| !self.snaps.contains(s)) {
            return false;
        }
        let locked_empty = self.bindings.iter().filter(|(_, s)| s.is_none()).count();
        if self.required_snaps.len() + locked_empty > 5 {
            return false;
        }
        let req_chars: HashSet<i64> = self.required.iter().map(|&i| pool.members[i].character_id).collect();
        if req_chars.len() != self.required.len() {
            return false;
        }
        let avail_chars: HashSet<i64> = self.members.iter().map(|&i| pool.members[i].character_id).collect();
        if avail_chars.len() < 5 {
            return false;
        }
        if let Some(stage) = &self.mission_stage {
            let required_chars: HashSet<_> = stage.character_ids.iter().copied().collect();
            if required_chars.iter().any(|c| !avail_chars.contains(c)) || req_chars.union(&required_chars).count() > 5 {
                return false;
            }
        }
        if self.min_mission_members != [0, 0, 0] {
            let mut per_mission: [HashSet<i64>; 3] = Default::default();
            for &m in &self.members {
                let c = pool.members[m].character_id;
                if req_chars.contains(&c) && !self.required.contains(&m) {
                    continue;
                }
                let flags = mission_flags(&pool.members[m]);
                for idx in 0..3 {
                    if flags[idx] {
                        per_mission[idx].insert(c);
                    }
                }
            }
            for idx in 0..3 {
                if per_mission[idx].len() < self.min_mission_members[idx] {
                    return false;
                }
            }
        }
        if let Some(min_combo) = self.min_combo_bonus {
            let fixed_bonus: i64 = self.required.iter().map(|&m| self.member_combo_bonus[m]).sum();
            let mut by_char: HashMap<i64, i64> = HashMap::new();
            for &m in &self.members {
                let c = pool.members[m].character_id;
                if req_chars.contains(&c) {
                    continue;
                }
                let b = self.member_combo_bonus[m];
                by_char.entry(c).and_modify(|v| *v = (*v).max(b)).or_insert(b);
            }
            let mut gains: Vec<i64> = by_char.into_values().collect();
            gains.sort_unstable_by(|a, b| b.cmp(a));
            let rem = 5 - self.required.len();
            if 1 + fixed_bonus + gains.into_iter().take(rem).sum::<i64>() < min_combo {
                return false;
            }
        }
        true
    }

    /// Internal proof-restricted view; the caller must prove discarded members cannot
    /// tie or beat an already evaluated incumbent in the ORIGINAL domain.
    pub(crate) fn retain_proven_members(&self, pool: &Pool, keep: &HashSet<usize>) -> Self {
        let mut d = self.clone();
        d.members.retain(|m| keep.contains(m));
        for (m, allowed) in d.allowed_members.iter_mut().enumerate() {
            *allowed &= keep.contains(&m);
        }
        d.feasible &= d.compute_feasible(pool);
        d
    }

    /// Internal partition view keeping only the Snaps `keep` accepts; the caller must also search the complement.
    pub(crate) fn retain_snaps(&self, keep: impl Fn(usize) -> bool) -> Self {
        let mut d = self.clone();
        d.snaps.retain(|&s| keep(s));
        d.feasible &= d.required_snaps.iter().all(|s| d.snaps.contains(s));
        d
    }

    /// Public-ID sorted indexes into BuiltProblem::pool().members.
    pub fn members(&self) -> &[usize] {
        &self.members
    }
    /// Public-ID sorted indexes; None is always an additional pairing choice.
    pub fn snaps(&self) -> &[usize] {
        &self.snaps
    }
    pub fn required(&self) -> &[usize] {
        &self.required
    }
    pub fn required_snaps(&self) -> &[usize] {
        &self.required_snaps
    }
    pub fn bindings(&self) -> &[(usize, Option<usize>)] {
        &self.bindings
    }
    pub fn min_mission_members(&self) -> [usize; 3] {
        self.min_mission_members
    }
    pub fn min_combo_bonus(&self) -> Option<i64> {
        self.min_combo_bonus
    }
    pub fn leader(&self) -> Option<usize> {
        self.leader
    }
    pub fn is_feasible(&self) -> bool {
        self.feasible
    }
    pub fn has_snap_constraints(&self) -> bool {
        !self.required_snaps.is_empty() || !self.bindings.is_empty()
    }
    pub fn has_member_constraints(&self) -> bool {
        self.mission_stage.is_some() || self.min_mission_members != [0, 0, 0] || self.min_combo_bonus.is_some()
    }
    pub fn bound_snap_of(&self, member: usize) -> Option<Option<usize>> {
        self.bindings.binary_search_by_key(&member, |&(m, _)| m).ok().map(|idx| self.bindings[idx].1)
    }
    pub fn bound_member_of_snap(&self, snap: usize) -> Option<usize> {
        self.bindings.iter().find_map(|&(m, s)| (s == Some(snap)).then_some(m))
    }
    pub fn allows_pair(&self, member: usize, snap: Option<usize>) -> bool {
        if let Some(req) = self.bound_snap_of(member)
            && snap != req
        {
            return false;
        }
        if let Some(s) = snap
            && let Some(owner) = self.bound_member_of_snap(s)
            && owner != member
        {
            return false;
        }
        true
    }
    pub fn can_complete_snaps(&self, placed_snaps: &[Option<usize>], remaining_slots: usize) -> bool {
        if self.required_snaps.is_empty() {
            return true;
        }
        let missing = self.required_snaps.iter().filter(|&&rs| !placed_snaps.contains(&Some(rs))).count();
        missing <= remaining_slots
    }
    pub fn can_complete_members(
        &self,
        pool: &Pool,
        placed: &[usize],
        remaining_slots: usize,
        available: &[usize],
    ) -> bool {
        if let Some(stage) = &self.mission_stage {
            let missing: HashSet<_> = stage
                .character_ids
                .iter()
                .copied()
                .filter(|&c| !placed.iter().any(|&m| pool.members[m].character_id == c))
                .collect();
            if missing.len() > remaining_slots
                || missing
                    .iter()
                    .any(|&c| !available.iter().any(|&m| self.allowed_members[m] && pool.members[m].character_id == c))
            {
                return false;
            }
        }
        if self.min_mission_members != [0, 0, 0] {
            let mut have = [0usize; 3];
            for &m in placed {
                let flags = mission_flags(&pool.members[m]);
                for idx in 0..3 {
                    have[idx] += usize::from(flags[idx]);
                }
            }
            for idx in 0..3 {
                if have[idx] + remaining_slots < self.min_mission_members[idx] {
                    return false;
                }
                if have[idx] < self.min_mission_members[idx] {
                    let mut chars = HashSet::new();
                    for &m in available {
                        if mission_flags(&pool.members[m])[idx] {
                            chars.insert(pool.members[m].character_id);
                        }
                    }
                    if have[idx] + chars.len() < self.min_mission_members[idx] {
                        return false;
                    }
                }
            }
        }
        if let Some(min_combo) = self.min_combo_bonus {
            let placed_bonus: i64 = placed.iter().map(|&m| self.member_combo_bonus[m]).sum();
            let mut by_char: HashMap<i64, i64> = HashMap::new();
            for &m in available {
                let c = pool.members[m].character_id;
                let b = self.member_combo_bonus[m];
                by_char.entry(c).and_modify(|v| *v = (*v).max(b)).or_insert(b);
            }
            let mut gains: Vec<i64> = by_char.into_values().collect();
            gains.sort_unstable_by(|a, b| b.cmp(a));
            if 1 + placed_bonus + gains.into_iter().take(remaining_slots).sum::<i64>() < min_combo {
                return false;
            }
        }
        true
    }
    pub fn check_members_complete(&self, pool: &Pool, members: &[usize; 5]) -> bool {
        if let Some(stage) = &self.mission_stage
            && ournotes_sim::scenario::validate_mission_live_deck(stage, &members.map(|m| &pool.members[m])).is_err()
        {
            return false;
        }
        if self.min_mission_members != [0, 0, 0] {
            let mut counts = [0usize; 3];
            for &m in members {
                let flags = mission_flags(&pool.members[m]);
                for idx in 0..3 {
                    counts[idx] += usize::from(flags[idx]);
                }
            }
            for idx in 0..3 {
                if counts[idx] < self.min_mission_members[idx] {
                    return false;
                }
            }
        }
        if let Some(min_combo) = self.min_combo_bonus {
            let total: i64 = 1 + members.iter().map(|&m| self.member_combo_bonus[m]).sum::<i64>();
            if total < min_combo {
                return false;
            }
        }
        true
    }
    pub fn check_deck(&self, pool: &Pool, p: &PhysicalDeck) -> bool {
        if p.members.iter().any(|&m| !self.allowed_members[m])
            || self.required.iter().any(|m| !p.members.contains(m))
            || self.leader.is_some_and(|leader| p.members[2] != leader)
            || p.snaps.iter().flatten().any(|snap| !self.snaps.contains(snap))
            || self.required_snaps.iter().any(|rs| !p.snaps.contains(&Some(*rs)))
        {
            return false;
        }
        for &(bm, bs) in &self.bindings {
            let Some(slot) = p.members.iter().position(|&m| m == bm) else { return false };
            if p.snaps[slot] != bs {
                return false;
            }
        }
        self.check_members_complete(pool, &p.members)
    }
    pub(crate) fn check_fixed(&self, pool: &Pool, p: &PhysicalDeck) -> Result<(), Error> {
        pool.check_deck(&p.as_deck())?;
        if !self.check_deck(pool, p) {
            return Err(Error::Input("fixed deck violates the declared constraints".into()));
        }
        Ok(())
    }
}
