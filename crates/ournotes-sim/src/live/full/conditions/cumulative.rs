//! Cumulative conditions: the counts that scale an effect.

use super::*;

/// A cumulative condition: the count an effect state carries while it runs (read by Gekisou effects).
#[derive(Clone, Debug)]
pub(crate) enum Cumulative {
    Fixed(i64),
    ElapsedTime {
        period: i32,
        elapsed: i32,
        previous: i32,
        count: i32,
        max: i64,
    },
    /// `floor(Gekisou combo of the playing range / n)`, 0 outside a range (and without Gekisou).
    ComboPerN {
        n: i64,
        values_empty: bool,
        max: i64,
        just: bool,
    },
    /// `floor(judged target notes counted while the effect runs / n)`.
    JudgementPerN {
        n: i64,
        values_empty: bool,
        targets: Vec<i64>,
        max: i64,
        count: i32,
        kind: i64,
    },
    LifePerN {
        init: i64,
        n: i64,
        values_empty: bool,
        max: i64,
        limit: bool,
    },
}

impl Cumulative {
    pub(crate) fn init_count(&self) -> i64 {
        match self {
            Self::LifePerN { init, .. } | Self::Fixed(init) => *init,
            _ => 0,
        }
    }

    pub(crate) fn unit(&self) -> i64 {
        match self {
            Cumulative::ComboPerN { n, .. } | Cumulative::JudgementPerN { n, .. } => *n,
            Cumulative::LifePerN { .. } | Cumulative::Fixed(_) | Cumulative::ElapsedTime { .. } => 0,
        }
    }

    pub(crate) fn max(&self) -> i64 {
        match self {
            Cumulative::ComboPerN { max, .. } | Cumulative::JudgementPerN { max, .. } => *max,
            Cumulative::LifePerN { .. } | Cumulative::Fixed(_) | Cumulative::ElapsedTime { .. } => 0,
        }
    }

    pub(crate) fn update_count(&mut self, ctx: &mut CheckCtx) -> Result<i64, Error> {
        match self {
            Cumulative::Fixed(value) => Ok(*value),
            Cumulative::ElapsedTime { period, elapsed, previous, count, max } => {
                *elapsed = elapsed.wrapping_add(ctx.frame_time.wrapping_sub(*previous));
                *previous = ctx.frame_time;
                if *elapsed >= *period {
                    *elapsed = elapsed.wrapping_sub(*period);
                    *count = count.wrapping_add(1);
                }
                Ok((*count as i64).min(*max))
            }
            Cumulative::ComboPerN { n, values_empty, max, just } => {
                let Some(g) = ctx.gk else { return Ok(0) };
                let idx = g.ctrl.current_playing_index;
                let mut v = 0i64;
                if idx >= 0 {
                    if *values_empty {
                        return Err(no_value());
                    }
                    let state = &g.ctrl.states[idx as usize];
                    let count = if *just { state.just } else { state.combo };
                    v = floor_to_i32(count as f32 / *n as f32) as i64;
                }
                Ok(if v >= *max { *max } else { v })
            }
            Cumulative::LifePerN { n, values_empty, max, limit, .. } => {
                // Native SkillCumulativeConditionLifeCheckerBase.UpdateCumulativeCount calls _lifeGetter()
                // (GetLifeAtMs at frame time) before _lifeLimitGetter() even when the value is unused:
                // GetLifeAtMs advances the life cache, which UpdateLifeMax (3000 limit) does not invalidate.
                let cur_life = ctx.life.get_life_at_ms(ctx.frame_time)?;
                let life = if *limit { ctx.life.max_life() } else { cur_life };
                if *values_empty {
                    return Err(no_value());
                }
                Ok((floor_to_i32(life as f32 / *n as f32) as i64).min(*max))
            }
            Cumulative::JudgementPerN { n, values_empty, targets, max, count, kind } => {
                for &(_, j, _) in ctx.judged {
                    if targets.iter().any(|&target| match *kind {
                        1001 => j as i64 >= target,
                        1002 => j as i64 <= target,
                        _ => j as i64 == target,
                    }) {
                        *count = count.wrapping_add(1);
                    }
                }
                if *values_empty {
                    return Err(no_value());
                }
                Ok((floor_to_i32(*count as f32 / *n as f32) as i64).min(*max))
            }
        }
    }

    /// Whether [`Self::update_count`] leaves the count and its state unchanged on a frame whose judged notes are
    /// empty (`judged_empty`) or any (`judged_empty == false`).
    pub(crate) fn quiet_for_judged(&self, judged_empty: bool) -> bool {
        match self {
            Cumulative::Fixed(_) => true,
            Cumulative::JudgementPerN { values_empty: false, .. } => judged_empty,
            _ => false,
        }
    }

    pub(crate) fn reset(&mut self) {
        match self {
            Cumulative::JudgementPerN { count, .. } => *count = 0,
            Cumulative::ElapsedTime { elapsed, count, .. } => {
                *elapsed = 0;
                *count = 0;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod life_per_n_tests {
    use super::*;

    /// Native SkillCumulativeConditionLifeCheckerBase.UpdateCumulativeCount (0x59d88ec) calls _lifeGetter()
    /// unconditionally (GetLifeAtMs at frame time) before _lifeLimitGetter(), even for IntLifeLimitPerN (2001),
    /// which ignores the life value. GetLifeAtMs advances the life cache; UpdateLifeMax (3000 limit applier) does
    /// not invalidate that cache, so omitting the read re-folds earlier recoveries with the NEW cap.
    #[test]
    fn life_per_n_limit_reads_life_for_cache_side_effect() {
        for limit in [true, false] {
            let mut life = LifeController::new(1000, Default::default(), 4000).unwrap();
            life.damage(0, 500, false).unwrap();
            life.recovery(40, 300, false).unwrap();
            // Populates cache (complete_frame=0, life=500); partial frame 1 heals to 800 under MaxLife=1000.
            assert_eq!(life.get_life_at_ms(40).unwrap(), 800);

            let mut random = LiveRandom::new(0);
            let mut cum = Cumulative::LifePerN { init: 0, n: 100, values_empty: false, max: i32::MAX as i64, limit };
            {
                let mut ctx = CheckCtx {
                    life: &mut life,
                    random: &mut random,
                    frame_time: 200,
                    current_combo: 0,
                    judged: &[],
                    events: &[],
                    live_effects: &[],
                    gk: None,
                    prev_confirmed_rank: None,
                };
                // limit=true reads MaxLife=1000 -> 10; limit=false reads current life 800 -> 8.
                let expected_count = if limit { 10 } else { 8 };
                assert_eq!(cum.update_count(&mut ctx).unwrap(), expected_count, "limit={limit}");
            }

            // 3000 LifeLimitUp effect: -400 cap, updates MaxLife without invalidating the cache.
            life.add_life_limit(-400).unwrap();
            assert_eq!(life.max_life(), 600);
            // Native cache was already advanced past frame 1's recovery (folded under cap 1000 -> 800);
            // without that read the fold happens now under cap 600 and yields 600 instead of 800.
            assert_eq!(
                life.sync_current_life(200).unwrap(),
                800,
                "limit={limit} cache must reflect folded frame 1 at cap 1000"
            );
        }
    }
}
