//! Life of a played live: a time-stamped command log folded frame by frame, with the frame cache of the game.

use crate::error::Error;
use crate::live::score::get_frame;
use crate::master::Master;
use crate::num::FxHashMap;

const NOTE_DAMAGE: u8 = 0;
const SKILL_DAMAGE: u8 = 1;
const RECOVERY: u8 = 2;
const GUARD_START: u8 = 3;
const GUARD_END: u8 = 4;
const REDUCTION_START: u8 = 5;
const REDUCTION_END: u8 = 6;

/// Judgements that neither damage nor count (Wait, Pass).
const WAIT: i32 = 0;
const PASS: i32 = 7;

/// Frames kept after the music length.
const BUFFER_FRAMES: i32 = 2;

#[derive(Clone, Copy, Debug)]
struct LifeCommand {
    time_ms: i32,
    kind: u8,
    value: i32,
    allow_over_heal: bool,
    safety: bool,
}

/// `max(x, 0)`.
#[inline]
fn non_negative(x: i32) -> i32 {
    if x < 0 { 0 } else { x }
}

/// The life settings: base life and the damage of each note judgement.
pub(crate) fn life_settings(master: &Master) -> Result<(i32, FxHashMap<i64, i64>), Error> {
    let setting = |key: &str| -> Result<i64, Error> {
        let r = master
            .live_settings
            .iter()
            .find(|r| r.key == key)
            .ok_or_else(|| Error::Master(format!("MasterLiveSettings {key} missing")))?;
        r.value.trim().parse::<i64>().map_err(|_| Error::Master(format!("MasterLiveSettings {key} is not an integer")))
    };
    let base = setting("life_base")?;
    setting("life_denger")?;
    let mut damage = FxHashMap::default();
    for r in &master.judgement_parameters {
        if damage.insert(r.note_simulate_judgement, r.damage).is_some() {
            return Err(Error::Master("duplicate judgement parameter".into()));
        }
    }
    Ok((base as i32, damage))
}

/// Whether a note judgement files no damage ([`LifeController::add_note_damage`]): Wait, Pass, or a judgement whose
/// damage is not positive.
pub(crate) fn harmless_judgement(damage: &FxHashMap<i64, i64>, judgement: i32) -> bool {
    judgement == WAIT
        || judgement == PASS
        || damage.get(&i64::from(judgement)).is_some_and(|&damage| damage as i32 <= 0)
}

const LIFE_PAGE_SHIFT: usize = 6;
const LIFE_PAGE_MASK: usize = (1 << LIFE_PAGE_SHIFT) - 1;
type LifePage = Vec<(u8, LifeCommand)>;

/// The life controller.
#[derive(Clone, Debug)]
pub(crate) struct LifeController {
    initial_life: i32,
    /// LifeParameter.BaseMaxLife (+0x1c): fixed at construction, base of every UpdateLifeMax recompute.
    base_max_life: i32,
    /// LifeParameter.MaxLife / InternalMaxLife (+0x14): recomputed by UpdateLifeMax as BaseMaxLife + sum.
    internal_max_life: i32,
    pub current_life: i32,
    damage: std::sync::Arc<FxHashMap<i64, i64>>,
    damage_lut: [i32; 8],
    guard_ids: Vec<i32>,
    guard_id_counter: i32,
    reduction_ids: FxHashMap<i32, i32>,
    reduction_id_counter: i32,
    max_life_limits: FxHashMap<i32, i32>,
    max_life_id_counter: i32,
    max_frame: i32,
    commands: Vec<Option<std::sync::Arc<LifePage>>>,
    command_count: u32,
    cached_complete_frame: i32,
    cached_life: i32,
    cached_guard: i32,
    cached_reduction: i32,
}

impl LifeController {
    pub(crate) fn new(life: i32, damage: FxHashMap<i64, i64>, music_length_ms: i32) -> Result<LifeController, Error> {
        let max_frame = get_frame(music_length_ms).wrapping_add(BUFFER_FRAMES);
        if max_frame < 0 {
            return Err(Error::Game("life command log: negative frame count".into()));
        }
        let pages = (max_frame as usize).div_ceil(1 << LIFE_PAGE_SHIFT);
        let mut damage_lut = [i32::MIN; 8];
        for (k, &v) in damage.iter() {
            if (0..8).contains(k) {
                damage_lut[*k as usize] = v as i32;
            }
        }
        Ok(LifeController {
            initial_life: life,
            base_max_life: life,
            internal_max_life: life,
            current_life: life,
            damage: std::sync::Arc::new(damage),
            damage_lut,
            guard_ids: Vec::new(),
            guard_id_counter: 0,
            reduction_ids: FxHashMap::default(),
            reduction_id_counter: 0,
            max_life_limits: FxHashMap::default(),
            max_life_id_counter: 0,
            max_frame,
            commands: vec![None; pages],
            command_count: 0,
            cached_complete_frame: -1,
            cached_life: 0,
            cached_guard: 0,
            cached_reduction: 0,
        })
    }

    pub(crate) fn max_life(&self) -> i32 {
        self.internal_max_life
    }

    /// The life at the start of the live.
    pub(crate) fn initial_life(&self) -> i32 {
        self.initial_life
    }

    /// Whether a note judgement has dealt damage.
    pub(crate) fn has_note_damage(&self) -> bool {
        self.commands.iter().flatten().flat_map(|page| page.iter()).any(|(_, command)| command.kind == NOTE_DAMAGE)
    }

    fn frame_of(&self, ms: i32) -> i32 {
        let f = get_frame(ms);
        if self.max_frame <= f { self.max_frame.wrapping_sub(1) } else { f }
    }

    fn add_command(&mut self, cmd: LifeCommand) -> Result<(), Error> {
        let f = self.frame_of(cmd.time_ms);
        if f < 0 || f >= self.max_frame {
            return Err(Error::Game("life command frame out of range".into()));
        }
        let page_idx = (f as usize) >> LIFE_PAGE_SHIFT;
        let off = ((f as usize) & LIFE_PAGE_MASK) as u8;
        let page = self
            .commands
            .get_mut(page_idx)
            .ok_or_else(|| Error::Game("life command frame out of range".into()))?;
        let list = std::sync::Arc::make_mut(page.get_or_insert_with(|| std::sync::Arc::new(Vec::new())));
        let mut i = list.len();
        while i >= 1 && (off, cmd.time_ms) < (list[i - 1].0, list[i - 1].1.time_ms) {
            i -= 1;
        }
        list.insert(i, (off, cmd));
        self.command_count = self.command_count.saturating_add(1);
        if f <= self.cached_complete_frame {
            // Native AddCommand and InvalidateCache reset the entire 16-byte cache
            // at offsets 0x64..0x73: complete frame, life, guard, and reduction.
            self.cached_complete_frame = -1;
            self.cached_life = 0;
            self.cached_guard = 0;
            self.cached_reduction = 0;
        }
        Ok(())
    }

    /// Note damage of a judgement at the note's chart time.
    pub(crate) fn add_note_damage(&mut self, time_ms: i32, judgement: i32) -> Result<(), Error> {
        if judgement == WAIT || judgement == PASS {
            return Ok(());
        }
        let d = if (0..8).contains(&judgement) {
            let d = self.damage_lut[judgement as usize];
            if d == i32::MIN {
                return Err(Error::Game(format!("judgement {judgement} has no damage entry")));
            }
            d
        } else {
            *self
                .damage
                .get(&(judgement as i64))
                .ok_or_else(|| Error::Game(format!("judgement {judgement} has no damage entry")))? as i32
        };
        if d > 0 {
            self.add_command(LifeCommand {
                time_ms,
                kind: NOTE_DAMAGE,
                value: d,
                allow_over_heal: false,
                safety: false,
            })?;
        }
        Ok(())
    }

    pub(crate) fn recovery(&mut self, time_ms: i32, amount: i64, allow_over_heal: bool) -> Result<(), Error> {
        let amount = amount as i32;
        if amount > 0 {
            self.add_command(LifeCommand { time_ms, kind: RECOVERY, value: amount, allow_over_heal, safety: false })?;
        }
        Ok(())
    }

    pub(crate) fn damage(&mut self, time_ms: i32, amount: i64, safety: bool) -> Result<(), Error> {
        let amount = amount as i32;
        if amount > 0 {
            self.add_command(LifeCommand {
                time_ms,
                kind: SKILL_DAMAGE,
                value: amount,
                allow_over_heal: false,
                safety,
            })?;
        }
        Ok(())
    }

    pub(crate) fn enable_damage_reduction(&mut self, time_ms: i32, bp: i64) -> Result<i32, Error> {
        self.reduction_id_counter = self.reduction_id_counter.wrapping_add(1);
        let id = self.reduction_id_counter;
        if self.reduction_ids.contains_key(&id) {
            return Err(Error::Game("duplicate damage reduction id".into()));
        }
        self.reduction_ids.insert(id, bp as i32);
        self.add_command(LifeCommand {
            time_ms,
            kind: REDUCTION_START,
            value: bp as i32,
            allow_over_heal: false,
            safety: false,
        })?;
        Ok(id)
    }

    pub(crate) fn disable_damage_reduction(&mut self, time_ms: i32, id: i32) -> Result<(), Error> {
        let Some(bp) = self.reduction_ids.remove(&id) else { return Ok(()) };
        self.add_command(LifeCommand { time_ms, kind: REDUCTION_END, value: bp, allow_over_heal: false, safety: false })
    }

    pub(crate) fn add_life_limit(&mut self, amount: i64) -> Result<i32, Error> {
        self.max_life_id_counter = self.max_life_id_counter.wrapping_add(1);
        let id = self.max_life_id_counter;
        if self.max_life_limits.contains_key(&id) {
            return Err(Error::Game("duplicate life limit id".into()));
        }
        self.max_life_limits.insert(id, amount as i32);
        self.update_life_max();
        Ok(id)
    }

    pub(crate) fn subtract_life_limit(&mut self, id: i32) {
        if self.max_life_limits.remove(&id).is_some() {
            self.update_life_max();
        }
    }

    fn update_life_max(&mut self) {
        // Native LiveLifeController.UpdateLifeMax (0x59A293C): MaxLife = BaseMaxLife + sum(active limit values).
        // Updates the cap directly (not a time-stamped command) and does not invalidate the life cache.
        let sum = self.max_life_limits.values().fold(0i32, |a, &v| a.wrapping_add(v));
        self.internal_max_life = self.base_max_life.wrapping_add(sum);
    }

    pub(crate) fn enable_guard(&mut self, time_ms: i32) -> Result<i32, Error> {
        self.guard_id_counter = self.guard_id_counter.wrapping_add(1);
        let id = self.guard_id_counter;
        self.guard_ids.push(id);
        self.add_command(LifeCommand { time_ms, kind: GUARD_START, value: 0, allow_over_heal: false, safety: false })?;
        Ok(id)
    }

    pub(crate) fn disable_guard(&mut self, time_ms: i32, id: i32) -> Result<(), Error> {
        let Some(pos) = self.guard_ids.iter().position(|&g| g == id) else { return Ok(()) };
        self.guard_ids.remove(pos);
        self.add_command(LifeCommand { time_ms, kind: GUARD_END, value: 0, allow_over_heal: false, safety: false })
    }

    fn apply_command(&self, life: i32, cmd: &LifeCommand, guard: i32, reduction: i32) -> (i32, i32, i32) {
        let (mut life, mut guard, mut reduction) = (life, guard, reduction);
        match cmd.kind {
            NOTE_DAMAGE => {
                if guard < 1 {
                    life = non_negative(life.wrapping_sub(apply_damage_reduction(cmd.value, reduction)));
                }
            }
            SKILL_DAMAGE => {
                if guard < 1 && (life > 0 || !cmd.safety) {
                    life = life.wrapping_sub(apply_damage_reduction(cmd.value, reduction));
                    life = life.max(i32::from(cmd.safety));
                }
            }
            RECOVERY => {
                if life > 0 {
                    let cap = if cmd.allow_over_heal {
                        self.internal_max_life.wrapping_shl(1)
                    } else {
                        self.internal_max_life
                    };
                    let s = cmd.value.wrapping_add(life);
                    let target = if s < cap { s } else { cap };
                    life = if life <= target { target } else { life };
                }
            }
            GUARD_START => guard = guard.wrapping_add(1),
            GUARD_END => guard = non_negative(guard.wrapping_sub(1)),
            REDUCTION_START => reduction = reduction.wrapping_add(cmd.value),
            REDUCTION_END => reduction = non_negative(reduction.wrapping_sub(cmd.value)),
            _ => {}
        }
        (life, guard, reduction)
    }

    /// Life at a music time. Adding a command in a completed frame invalidates the
    /// entire cache, so the next query folds the log again from initial life.
    pub(crate) fn get_life_at_ms(&mut self, ms: i32) -> Result<i32, Error> {
        if self.command_count == 0 {
            return Ok(self.initial_life);
        }
        let f = self.frame_of(ms);
        let c = self.cached_complete_frame;
        let (full, mut life, mut guard, mut reduction, start) = if c < 0 || f <= c {
            (c >= 0 && f <= c, self.initial_life, 0, 0, 0)
        } else {
            (false, self.cached_life, self.cached_guard, self.cached_reduction, c + 1)
        };
        let end_k = f.max(start);
        if start < end_k {
            let max_page = self.commands.len();
            if start >= self.max_frame || end_k > self.max_frame {
                return Err(Error::Game("life frame out of range".into()));
            }
            let first_page = (start as usize) >> LIFE_PAGE_SHIFT;
            let last_page = ((end_k - 1) as usize) >> LIFE_PAGE_SHIFT;
            if first_page >= max_page || last_page >= max_page {
                return Err(Error::Game("life frame out of range".into()));
            }
            for page_idx in first_page..=last_page {
                if let Some(page) = self.commands[page_idx].as_deref() {
                    let lo = if page_idx == first_page { ((start as usize) & LIFE_PAGE_MASK) as u8 } else { 0 };
                    let hi = if page_idx == last_page { (((end_k - 1) as usize) & LIFE_PAGE_MASK) as u8 } else { 63 };
                    let pos = page.partition_point(|&(off, _)| off < lo);
                    for &(off, ref cmd) in &page[pos..] {
                        if off > hi {
                            break;
                        }
                        (life, guard, reduction) = self.apply_command(life, cmd, guard, reduction);
                    }
                }
            }
        }
        if f < 0 {
            return Ok(life);
        }
        if !full {
            self.cached_complete_frame = f - 1;
            self.cached_life = life;
            self.cached_guard = guard;
            self.cached_reduction = reduction;
        }
        if f >= self.max_frame {
            return Ok(life);
        }
        let page_idx = (f as usize) >> LIFE_PAGE_SHIFT;
        let off = ((f as usize) & LIFE_PAGE_MASK) as u8;
        let slot = self.commands.get(page_idx).ok_or_else(|| Error::Game("life frame out of range".into()))?;
        if let Some(page) = slot.as_deref() {
            let pos = page.partition_point(|&(o, _)| o < off);
            for &(o, ref cmd) in &page[pos..] {
                if o != off || cmd.time_ms > ms {
                    break;
                }
                (life, guard, reduction) = self.apply_command(life, cmd, guard, reduction);
            }
        }
        Ok(life)
    }

    /// Observe the same value as a cloned controller without changing its native
    /// cache. `get_life_at_ms` writes only these four fields, including on errors.
    pub(crate) fn peek_life_at_ms(&mut self, ms: i32) -> Result<i32, Error> {
        let saved = (self.cached_complete_frame, self.cached_life, self.cached_guard, self.cached_reduction);
        let result = self.get_life_at_ms(ms);
        (self.cached_complete_frame, self.cached_life, self.cached_guard, self.cached_reduction) = saved;
        result
    }

    /// Stores the life at the frame time as the current life.
    pub(crate) fn sync_current_life(&mut self, t: i32) -> Result<i32, Error> {
        let life = self.get_life_at_ms(t)?;
        self.current_life = life;
        Ok(life)
    }
}

/// Damage after a reduction in basis points.
fn apply_damage_reduction(damage: i32, reduction_bp: i32) -> i32 {
    if reduction_bp < 1 {
        return damage;
    }
    if (reduction_bp as u32 >> 4) > 0x270 {
        return 0;
    }
    non_negative(10000i32.wrapping_sub(reduction_bp).wrapping_mul(damage) / 10000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> LifeController {
        LifeController::new(1000, FxHashMap::from_iter([(1, 100)]), 1000).unwrap()
    }

    #[test]
    fn backdated_command_invalidates_all_four_native_cache_fields() {
        let mut c = controller();
        c.damage(0, 100, false).unwrap();
        let guard = c.enable_guard(40).unwrap();
        c.enable_damage_reduction(80, 2000).unwrap();
        assert_eq!(c.get_life_at_ms(200).unwrap(), 900);
        assert_eq!((c.cached_complete_frame, c.cached_life, c.cached_guard, c.cached_reduction), (4, 900, 1, 2000));

        c.recovery(120, 50, false).unwrap();
        assert_eq!((c.cached_complete_frame, c.cached_life, c.cached_guard, c.cached_reduction), (-1, 0, 0, 0));
        assert_eq!(c.get_life_at_ms(200).unwrap(), 950);
        c.disable_guard(220, guard).unwrap();
        c.damage(240, 100, false).unwrap();
        assert_eq!(c.get_life_at_ms(240).unwrap(), 870);
    }

    #[test]
    fn life_peek_matches_clone_and_preserves_every_controller_field() {
        let mut c = controller();
        c.damage(0, 100, false).unwrap();
        let guard = c.enable_guard(40).unwrap();
        c.enable_damage_reduction(80, 2000).unwrap();
        c.recovery(120, 50, false).unwrap();
        c.disable_guard(220, guard).unwrap();
        c.damage(240, 100, false).unwrap();
        for native_query in [-1, 0, 40, 200, 120, 240, 1000, 0] {
            c.get_life_at_ms(native_query).unwrap();
            for peek_query in [-100, 0, 39, 40, 121, 200, 239, 240, 1000, 5000] {
                let before = format!("{c:?}");
                let expected = c.clone().get_life_at_ms(peek_query).unwrap();
                assert_eq!(c.peek_life_at_ms(peek_query).unwrap(), expected);
                assert_eq!(format!("{c:?}"), before);
            }
        }
        c.commands.clear();
        let before = format!("{c:?}");
        assert!(c.peek_life_at_ms(240).is_err());
        assert_eq!(format!("{c:?}"), before, "restore cache even when a query fails");
    }

    #[test]
    fn native_max_life_update_does_not_invalidate_cached_recovery() {
        let mut unobserved = controller();
        unobserved.recovery(40, 50, false).unwrap();
        let mut observed = unobserved.clone();
        assert_eq!(observed.get_life_at_ms(200).unwrap(), 1000);
        unobserved.add_life_limit(100).unwrap();
        observed.add_life_limit(100).unwrap();
        // Native UpdateLifeMax changes the cap directly. Unlike AddCommand it
        // does not invalidate the cache: replayed recovery uses the current cap.
        assert_eq!(unobserved.get_life_at_ms(240).unwrap(), 1050);
        assert_eq!(observed.get_life_at_ms(240).unwrap(), 1000);
    }

    #[test]
    fn safe_skill_damage_does_not_kill_or_revive() {
        let mut c = controller();
        c.damage(0, 5000, true).unwrap();
        assert_eq!(c.get_life_at_ms(0).unwrap(), 1);
        c.add_note_damage(1, 1).unwrap();
        c.damage(2, 5000, true).unwrap();
        c.recovery(3, 5000, true).unwrap();
        assert_eq!(c.get_life_at_ms(3).unwrap(), 0);
        let mut c = controller();
        c.damage(0, 5000, false).unwrap();
        assert_eq!(c.get_life_at_ms(0).unwrap(), 0);
    }

    #[test]
    fn reductions_stack_and_expire_by_id() {
        let mut c = controller();
        let a = c.enable_damage_reduction(0, 2000).unwrap();
        let b = c.enable_damage_reduction(0, 3000).unwrap();
        c.add_note_damage(1, 1).unwrap();
        c.disable_damage_reduction(2, a).unwrap();
        c.disable_damage_reduction(2, a).unwrap();
        c.damage(3, 100, true).unwrap();
        c.disable_damage_reduction(4, b).unwrap();
        c.add_note_damage(5, 1).unwrap();
        assert_eq!(c.get_life_at_ms(5).unwrap(), 1000 - 50 - 70 - 100);
    }

    #[test]
    fn guards_block_skill_damage_and_negative_amounts_add_no_commands() {
        let mut c = controller();
        let guard = c.enable_guard(0).unwrap();
        c.damage(1, 5000, true).unwrap();
        c.disable_guard(2, guard).unwrap();
        c.damage(3, -1, false).unwrap();
        c.damage(4, 1i64 << 32, false).unwrap();
        assert_eq!(c.get_life_at_ms(4).unwrap(), 1000);
    }

    #[test]
    fn life_limit_sums_onto_base_max_life() {
        // Client 1.3.1 LiveLifeController.UpdateLifeMax (0x59A293C, +0x1c BaseMaxLife -> +0x14 MaxLife).
        let mut c = controller();
        let a = c.add_life_limit(100).unwrap();
        assert_eq!(c.internal_max_life, 1100);
        let b = c.add_life_limit(200).unwrap();
        assert_eq!(c.internal_max_life, 1300);
        c.subtract_life_limit(a);
        assert_eq!(c.internal_max_life, 1200);
        c.subtract_life_limit(b);
        c.subtract_life_limit(b);
        assert_eq!(c.internal_max_life, 1000);
        c.recovery(0, 5000, false).unwrap();
        assert_eq!(c.get_life_at_ms(0).unwrap(), 1000);
        c.recovery(1, 5000, true).unwrap();
        assert_eq!(c.get_life_at_ms(1).unwrap(), 2000);
    }

    /// Native LiveLifeController.UpdateLifeMax (0x59A293C) computes MaxLife (LifeParameter+0x14) as
    /// BaseMaxLife (+0x1c) + sum of active max-life limit values, never adding onto the current MaxLife.
    #[test]
    fn life_limit_uses_base_max_plus_sum_and_expires_back_to_base() {
        let mut c = controller();
        let a = c.add_life_limit(100).unwrap();
        assert_eq!(c.max_life(), 1100);
        let b = c.add_life_limit(200).unwrap();
        assert_eq!(c.max_life(), 1300, "two active limits must sum onto base max, not current max");
        c.subtract_life_limit(a);
        assert_eq!(c.max_life(), 1200);
        c.subtract_life_limit(b);
        assert_eq!(c.max_life(), 1000, "expiring all limits must restore BaseMaxLife");
    }

    #[test]
    fn life_limit_expiry_restores_recovery_cap() {
        let mut c = controller();
        let id = c.add_life_limit(-400).unwrap();
        assert_eq!(c.max_life(), 600);
        c.damage(50, 800, true).unwrap();
        c.recovery(100, 5000, false).unwrap();
        assert_eq!(c.get_life_at_ms(120).unwrap(), 600, "while -400 limit is active, heal caps at 600");

        c.subtract_life_limit(id);
        assert_eq!(c.max_life(), 1000, "after expiry BaseMaxLife cap is restored");
        c.recovery(200, 5000, false).unwrap();
        assert_eq!(c.get_life_at_ms(220).unwrap(), 1000, "after expiry recovery reaches 1000, not stuck at 600");
        c.recovery(400, 5000, true).unwrap();
        assert_eq!(c.get_life_at_ms(420).unwrap(), 2000, "over-heal cap is twice restored MaxLife");
    }

    #[test]
    fn reduction_saturates_at_full_and_wraps_its_integer_product() {
        assert_eq!(apply_damage_reduction(100, 10000), 0);
        assert_eq!(apply_damage_reduction(100, 20000), 0);
        assert_eq!(apply_damage_reduction(100, -100), 100);
        assert_eq!(apply_damage_reduction(i32::MAX, 5000), 0);
    }
}
