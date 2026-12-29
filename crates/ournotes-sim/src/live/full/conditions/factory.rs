//! Conditions and cumulative conditions built from the master data.

use super::*;

pub(super) fn life_percent_threshold(value: i64, initial_life: i32) -> i32 {
    ceil_to_i32((value as f32 / 10f32) * initial_life as f32)
}

#[cold]
pub(super) fn no_value() -> Error {
    Error::Master("skill condition without a value".into())
}

fn missing_target(id: i64) -> Error {
    Error::Master(format!("unknown skill target {id}"))
}

/// The live member-target predicate deliberately ignores the target's discriminator.
pub(super) fn target_matches(tg: &SkillTargetRow, p: &Performer) -> bool {
    p.matches_skill_target(tg)
}

/// Builds checkers for the performer at `member` of `deck`.
pub(crate) struct Factory<'a> {
    pub master: &'a Master,
    deck: &'a [Performer],
    pub initial_life: i32,
    pub initial_time_ms: i32,
    pub skill_target_music_type: i64,
    /// The target song's band ids (condition 4013 `PlayTargetBandMusic`).
    pub music_band_ids: MusicBandIds,
    /// Whether a built checker read the formation beyond its holder.
    formation_read: std::cell::Cell<bool>,
    live_effects_read: std::cell::Cell<bool>,
}

impl<'a> Factory<'a> {
    #[cfg(test)]
    pub(crate) fn new(
        master: &'a Master,
        deck: &'a [Performer],
        initial_life: i32,
        initial_time_ms: i32,
        skill_target_music_type: i64,
    ) -> Self {
        Self::with_music_band_ids(
            master,
            deck,
            initial_life,
            initial_time_ms,
            skill_target_music_type,
            MusicBandIds::EMPTY,
        )
    }

    pub(crate) fn with_music_band_ids(
        master: &'a Master,
        deck: &'a [Performer],
        initial_life: i32,
        initial_time_ms: i32,
        skill_target_music_type: i64,
        music_band_ids: MusicBandIds,
    ) -> Self {
        Self {
            master,
            deck,
            initial_life,
            initial_time_ms,
            skill_target_music_type,
            music_band_ids,
            formation_read: std::cell::Cell::new(false),
            live_effects_read: std::cell::Cell::new(false),
        }
    }

    /// The performers whose skills the build runs through. Conditions read them through [`Factory::formation`] or
    /// [`Factory::holder`].
    pub(crate) fn deck(&self) -> &'a [Performer] {
        self.deck
    }

    /// Whether a checker built so far depends on performers other than its holder: on the whole formation.
    pub(crate) fn formation_read(&self) -> bool {
        self.formation_read.get()
    }

    pub(crate) fn live_effects_read(&self) -> bool {
        self.live_effects_read.get()
    }

    /// The formation, as a condition over the whole deck reads it.
    fn formation(&self) -> &'a [Performer] {
        self.formation_read.set(true);
        self.deck
    }

    /// The performer at `k`, as a condition on its holder reads it.
    fn holder(&self, k: usize) -> Option<&'a Performer> {
        self.deck.get(k)
    }

    #[cfg(test)]
    pub(crate) fn one(&self, cid: i64, k: usize) -> Result<Option<Checker>, Error> {
        self.one_with(cid, k, false)
    }

    fn one_with(&self, cid: i64, k: usize, is_execute_limit_reset: bool) -> Result<Option<Checker>, Error> {
        let m = self.master;
        let c = m.skill_condition(cid).ok_or_else(|| Error::Master(format!("unknown skill condition {cid}")))?;
        let v0 = c.condition_values.first().copied();
        let targets: Vec<Option<&SkillTargetRow>> = c.condition_target_ids.iter().map(|&i| m.skill_target(i)).collect();
        let target = |i: usize| targets[i].ok_or_else(|| missing_target(c.condition_target_ids[i]));
        let missions = || -> Result<Vec<i64>, Error> {
            let mut out = Vec::new();
            for i in 0..targets.len() {
                let t = target(i)?;
                if t.skill_target_type == TARGET_MISSION && t.gekisou_mission_type != 0 {
                    out.push(t.gekisou_mission_type);
                }
            }
            Ok(out)
        };
        let ch = match c.condition_type {
            0 => return Ok(None),
            2000 => Checker::LifeGreater(v0),
            2001 => Checker::LifeAtLeast(v0),
            2002 => Checker::LifeLess(v0),
            2003 => Checker::LifeAtMost(v0),
            2004 => Checker::LifeChanged { previous: self.initial_life },
            4007 => Checker::LifePercent {
                threshold: life_percent_threshold(v0.ok_or_else(no_value)?, self.initial_life),
                previous: 0,
            },
            4008 | 4009 => Checker::LifeDelta {
                threshold: v0.ok_or_else(no_value)? as i32,
                increase: c.condition_type == 4008,
                count: 0,
                previous: self.initial_life,
            },
            3000 | 3001 => {
                let formation = self.formation();
                let mut count = 0;
                for member in formation {
                    for i in 0..targets.len() {
                        if target_matches(target(i)?, member) {
                            count += 1;
                            break;
                        }
                    }
                }
                Checker::Fixed(if c.condition_type == 3000 { count > 0 } else { count == formation.len() })
            }
            4001 => Checker::LiveComboMultiple { threshold: v0.ok_or_else(no_value)? as i32, previous: 0 },
            4002 => Checker::LiveComboAtLeast(v0.ok_or_else(no_value)? as i32),
            4000 => Checker::ElapsedTime {
                period: (v0.ok_or_else(no_value)? as i32).wrapping_mul(1000),
                elapsed: 0,
                previous: self.initial_time_ms,
            },
            4010 | 5020 => Checker::SameMemberLiveSkill(k as i32),
            5021 => Checker::SnapGekisouStart { previous: -1 },
            5022 => {
                self.live_effects_read.set(true);
                Checker::SnapMemberLiveSkillEffecting { member: k as i32, override_ms: None }
            }
            4012 => {
                let mut hit = false;
                for i in 0..targets.len() {
                    let mt = target(i)?.live_music_type;
                    if mt != 0
                        && (self.skill_target_music_type == crate::calc::MUSIC_TYPE_ALL
                            || mt == self.skill_target_music_type)
                    {
                        hit = true;
                        break;
                    }
                }
                Checker::Fixed(hit)
            }
            4013 => {
                // `PlayTargetBandMusicChecker.IsTargetMusic(music_band_ids, targets)`: no band id of the song (or no
                // target with a band) never matches.
                let mut hit = false;
                for i in 0..targets.len() {
                    let band_id = target(i)?.band_id;
                    if self.music_band_ids.contains(band_id) {
                        hit = true;
                        break;
                    }
                }
                Checker::Fixed(hit)
            }
            4011 => Checker::Probability(v0.ok_or_else(no_value)? as f32 / 100f32),
            5000 => {
                let mut fixed = false;
                if let Some(p) = self.holder(k) {
                    for i in 0..targets.len() {
                        if target_matches(target(i)?, p) {
                            fixed = true;
                            break;
                        }
                    }
                }
                Checker::Fixed(fixed)
            }
            8000 => Checker::Fixed(false),
            1000 | 1010 | 1020 | 1030 | 1040 => {
                let mut judgements = Vec::with_capacity(targets.len());
                for i in 0..targets.len() {
                    let j = target(i)?.judgement;
                    if j != NO_JUDGEMENT {
                        judgements.push(j);
                    }
                }
                if matches!(c.condition_type, 1030 | 1040) {
                    Checker::NoteJudgementCount {
                        n: v0.ok_or_else(no_value)?,
                        consecutive: c.condition_type == 1040,
                        targets: judgements,
                        count: 0,
                        override_ms: None,
                    }
                } else {
                    Checker::NoteJudgementMatch { kind: c.condition_type, targets: judgements, override_ms: None }
                }
            }
            7000 => {
                Checker::LuckLotResult { target: v0.ok_or_else(no_value)?, override_ms: None, frame_execute_count: 1 }
            }
            7001 | 7002 | 7004 => Checker::GkInterval {
                kind: c.condition_type,
                n: v0.ok_or_else(no_value)? as i32,
                previous: 0,
                override_ms: None,
            },
            7003 => Checker::JustAtLeast { threshold: v0.ok_or_else(no_value)? as i32, override_ms: None },
            7006 | 7007 => Checker::GkJustEdge {
                raw: c.condition_type == 7007,
                threshold: v0.ok_or_else(no_value)? as i32,
                previous: 0,
                last_range: -1,
                override_ms: None,
            },
            7011 => Checker::GkLiveStart(false),
            7012 => Checker::GkReachRank { threshold: v0.unwrap_or(1) as i32, triggered: false },
            7005 => Checker::ComboAtLeast { threshold: v0.ok_or_else(no_value)?, override_ms: None },
            7010 => Checker::RangeStart { missions: missions()?, triggered: Vec::new(), override_ms: None },
            7013 => Checker::RangeComplete {
                detect_state: if is_execute_limit_reset { S_COMPLETE } else { S_END },
                override_ms: None,
            },
            7020 => Checker::RangePlaying {
                missions: missions()?,
                active: Vec::new(),
                override_ms: None,
                override_end_ms: None,
            },
            7021 => Checker::LuckRushPlaying { rush: false, override_end_ms: None },
            t => return Err(Error::Unsupported(format!("skill condition type {t}"))),
        };
        Ok(Some(if c.is_positive { ch } else { Checker::Not(Box::new(ch)) }))
    }

    /// The checker of a condition group (`None` for group 0 or a group without a non-empty set).
    pub(crate) fn group(&self, gid: i64, k: usize) -> Result<Option<Checker>, Error> {
        self.group_from(gid, |cid| self.one_with(cid, k, false))
    }

    /// The checker of an execute-limit reset condition group (7013 detects `Complete` instead of `RangeEndFrame`).
    pub(crate) fn group_for_reset(&self, gid: i64, k: usize) -> Result<Option<Checker>, Error> {
        self.group_from(gid, |cid| self.one_with(cid, k, true))
    }

    pub(crate) fn luck_group(
        &self,
        gid: i64,
        k: usize,
        script: &crate::live::full::luck::SharedScript,
    ) -> Result<Option<Checker>, Error> {
        self.luck_group_with(gid, k, script, false)
    }

    pub(crate) fn luck_group_for_reset(
        &self,
        gid: i64,
        k: usize,
        script: &crate::live::full::luck::SharedScript,
    ) -> Result<Option<Checker>, Error> {
        self.luck_group_with(gid, k, script, true)
    }

    fn luck_group_with(
        &self,
        gid: i64,
        k: usize,
        script: &crate::live::full::luck::SharedScript,
        is_execute_limit_reset: bool,
    ) -> Result<Option<Checker>, Error> {
        self.group_from(gid, |cid| {
            let row = self
                .master
                .skill_condition(cid)
                .ok_or_else(|| Error::Master(format!("unknown skill condition {cid}")))?;
            match row.condition_type {
                2000..=2004 | 4011 | 5000 | 3000 | 3001 => {
                    let checker = Checker::Scripted {
                        script: script.clone(),
                        sticky: matches!(row.condition_type, 5000 | 3000 | 3001),
                        memo: None,
                        true_hits: if matches!(row.condition_type, 2004 | 4011) { 0 } else { 1 },
                        life: (2000..=2003)
                            .contains(&row.condition_type)
                            .then(|| row.condition_values.first().map(|&v| (row.condition_type, v)))
                            .flatten(),
                    };
                    Ok(Some(if row.is_positive { checker } else { Checker::Not(Box::new(checker)) }))
                }
                0 | 4013 | 7000 | 7010 | 7013 | 7020 | 7021 => self.one_with(cid, k, is_execute_limit_reset),
                ty => Err(Error::Unsupported(format!("LUCK replay condition {ty}"))),
            }
        })
    }

    fn group_from(
        &self,
        gid: i64,
        mut one: impl FnMut(i64) -> Result<Option<Checker>, Error>,
    ) -> Result<Option<Checker>, Error> {
        if gid == 0 {
            return Ok(None);
        }
        let mut ors = Vec::new();
        for s in self.master.skill_condition_sets.iter().filter(|s| s.group == gid) {
            let mut items = Vec::new();
            for &cid in &s.condition_ids {
                if let Some(c) = one(cid)? {
                    items.push(c);
                }
            }
            match items.len() {
                0 => {}
                1 => ors.push(items.pop().expect("one item")),
                _ => {
                    let resettable = items.iter().map(Checker::count_resettable).collect();
                    ors.push(Checker::And {
                        items,
                        resettable,
                        override_ms: None,
                        override_end_ms: None,
                        frame_execute_count: 1,
                    });
                }
            }
        }
        Ok(match ors.len() {
            0 => None,
            1 => ors.pop(),
            _ => Some(Checker::Or { items: ors, override_ms: None, override_end_ms: None, frame_execute_count: 1 }),
        })
    }

    /// The cumulative condition of an effect (id 0: none).
    pub(crate) fn cumulative(&self, cid: i64, k: usize) -> Result<Option<Cumulative>, Error> {
        if cid == 0 {
            return Ok(None);
        }
        let m = self.master;
        let c =
            m.cumulative_condition(cid).ok_or_else(|| Error::Master(format!("unknown cumulative condition {cid}")))?;
        let max = if c.max_cumulative_count < 1 { i32::MAX as i64 } else { c.max_cumulative_count };
        let n = c.condition_values.first().copied().unwrap_or(0);
        let values_empty = c.condition_values.is_empty();
        match c.condition_type {
            7000 | 7001 => Ok(Some(Cumulative::ComboPerN { n, values_empty, max, just: c.condition_type == 7000 })),
            2000 | 2001 => {
                if c.condition_type == 2000 && values_empty {
                    return Err(no_value());
                }
                let init =
                    if c.condition_type == 2000 { floor_to_i32(self.initial_life as f32 / n as f32) as i64 } else { 0 };
                Ok(Some(Cumulative::LifePerN { init, n, values_empty, max, limit: c.condition_type == 2001 }))
            }
            1000..=1002 => {
                let mut targets = Vec::with_capacity(c.condition_target_ids.len());
                for &i in &c.condition_target_ids {
                    let j = m.skill_target(i).ok_or_else(|| missing_target(i))?.judgement;
                    if j != NO_JUDGEMENT {
                        targets.push(j);
                    }
                }
                Ok(Some(Cumulative::JudgementPerN { n, values_empty, targets, max, count: 0, kind: c.condition_type }))
            }
            3000..=3005 => {
                let count = match c.condition_type {
                    3000 | 3001 => {
                        let targets = c
                            .condition_target_ids
                            .iter()
                            .map(|&id| m.skill_target(id).ok_or_else(|| missing_target(id)))
                            .collect::<Result<Vec<_>, _>>()?;
                        self.formation()
                            .iter()
                            .enumerate()
                            .filter(|(index, member)| {
                                (c.condition_type != 3001 || *index != k)
                                    && targets.iter().any(|target| member.matches_skill_target(target))
                            })
                            .count()
                    }
                    3002 | 3003 => {
                        let band = self
                            .holder(k)
                            .ok_or_else(|| Error::Game("cumulative self member index out of range".into()))?
                            .band_id;
                        if c.condition_type == 3002 {
                            self.formation().iter().filter(|p| p.band_id == band).count()
                        } else {
                            self.formation()
                                .iter()
                                .map(|p| p.band_id)
                                .filter(|&b| b != band)
                                .collect::<std::collections::HashSet<_>>()
                                .len()
                        }
                    }
                    3004 => self.formation().iter().map(|p| p.band_id).collect::<std::collections::HashSet<_>>().len(),
                    _ => self.formation().iter().map(|p| p.card_type).collect::<std::collections::HashSet<_>>().len(),
                };
                Ok(Some(Cumulative::Fixed((count as i64).min(max))))
            }
            6000 => {
                let n = c.condition_values.first().copied().ok_or_else(no_value)? as i32;
                Ok(Some(Cumulative::ElapsedTime {
                    period: n.wrapping_mul(1000),
                    elapsed: 0,
                    previous: self.initial_time_ms,
                    count: 0,
                    max,
                }))
            }
            // The client's checker conversion throws for any other value, 0 included.
            t => Err(Error::Game(format!("ArgumentOutOfRangeException: cumulative condition type {t}"))),
        }
    }
}
