# Native validation

Song statistics, per-note play calculation and deck search share one Rust scoring model. The model is checked in two ways: frame-by-frame comparison with the game client's native implementation on identical inputs, and comparison of the same Rust API built natively and for WebAssembly. This document describes the comparison method and how to reproduce it. The repository ships no client, master data, chart assets or native captures; reproduction uses your own copy of the client.

## Frame-by-frame comparison

The client's play logic runs offline in a CPU emulator: chart conversion, the live executor, skill state and triggers, member routing, effect-pool scheduling, skill conditions, randomness and scoring all execute the client's own code. The host supplies stand-ins for the file system, libc and engine services. Stand-ins only construct objects and return display text; scoring arithmetic, skill conditions, trigger outcomes and judgement results all come from the client's code.

Native auto-input receives controlled grades and timing parameters, and the harness records the actual original and converted results and their order. The Rust model consumes that native result stream at the same frame times and derives chart skill events independently. Both sides record per-frame state, which is compared under a field contract:

- Integer fields must match exactly; declared float32 fields are compared by their bit patterns.
- Frames are never shifted, no tolerance is applied, and no differing field is dropped. A field the contract requires but a trace lacks makes the result `incomplete`, which is not a pass.
- The frame comparison also covers effect-pool identities, inactive pools, start and finish times, and the score observations before and after ranking, so it checks update order that equal final scores alone cannot establish.

Comparison counts include repeated frames, empty states and pool identities. They count checks, not independent samples.

## Reproducing a comparison

1. Prepare a copy of the client and its master data. Record their identities with [`make_source_manifest.py`](../tools/native-validation/README.md) `--resource ROLE=PATH`; it records hashes only, never content or local paths.
2. Run the client's play logic offline and record a native frame trace in the comparator format: a top-level `chartId` and ordered `frames`, each frame holding at least `frame`, `timeMs` and the fields the contract declares.
3. Drive `live::full::LiveModel` with the same results (`frame_timed` advances one frame) and export a trace in the same format from its public state (`frame_score`, `score`, `current_life`, `current_combo`, `factor_state`, `gekisou_ranges` and so on). For score, life, combo and Gekisou ranges alone, the `trace: true` output of an `ournotes.replay/1` request is sufficient.
4. Write a field contract: integer fields, float32 bit fields, array lengths and the fields left out. [`ordinary-contract.json`](../tools/native-validation/ordinary-contract.json) is the contract of the ordinary-skill matrix; other skill configurations state their own effect-pool count.
5. Run the comparator:

   ```text
   python tools/native-validation/compare_native_frames.py --native NATIVE.json --rust RUST.json --contract CONTRACT.json --output comparison.json
   ```

   Exit code 0 means every declared field is equal, 1 means differences, and 2 means invalid, incomplete or absent input. The output keeps the first and all differences and the hashes of the inputs and the contract.

## Unit-level reference vectors

Judgement, note scheduling, assist judgement, the updaters, judgement-window limits, member-order roots, power and furniture bonuses each have reference vectors recorded from the client. The tests that replay them build with the `native-fixtures` feature, and the test code defines each file's JSON layout:

```text
OURNOTES_FIXTURES=/path/to/fixtures cargo test --release --features native-fixtures
```

A missing variable or file fails the test instead of skipping it. Without the feature, the tests use synthetic data only.

## Native and WebAssembly

The same `ournotes.replay/1` request is run by the native `ournotes_deck::replay::ReplaySession::run_json` and by `ReplaySession.run` in [`wasm/replay`](../wasm/replay/src/lib.rs). Score, life, frame-max combo, judgement totals and Gekisou ranges must be equal; repeated runs agree, and both sides reject a request with an unknown note. Normal lives and SoloGekisou are compared this way.

## Calculation contract of the shared model

Per-note replay accepts completed judgements or full `RawResult` values, with explicit frame times, original result order, skills, random seed and ranking policy. Accuracy percentages alone do not determine those inputs. The page calculates a declared play by running the shared Rust model. Summary outputs provide nominal expectation intervals and ordinary skill weights. The full model handles condition 4011 and executes probability skills and interactions in their draw order; the summary law uses independent nominal probabilities.

Score-operation registration is separate from life, combo and callback processing. Inactive conditional-pool execution and finish times are -1. Just missions switch Just enable state before raw grading and restore the client setting at the end. Audio/skill duration and score-table duration have independent sources: the latter is the last-note position time plus 1,000 ms. Aptitude computes both the best-grade and Perfect endpoints and checks full nominal expectations against interval predictions.

In client 1.3.1, both Solo and MultiLive query the calculator at the range's start and end timestamps when the range reaches `Complete(7)`, freezing its score then. Solo handles only the first completion per frame; MultiLive handles every completing range. At most one external ranking confirmation applies per frame. `new_gekisou_ranked` retains Solo's scheduling, while `new_gekisou_external` uses MultiLive's scheduling. Fixed-rank estimates do not simulate opponents or server confirmations. `frame_score()` is the pre-ranking display cache and `score()` is the post-ranking calculator value; they are distinct observation stages.

The ranking bonus uses the frozen range score even when a later judgement or skill-end command changes a note's final score. `AddFixedScore` only sets a pending slot. The next calculation first undoes and reexecutes ordinary commands, then files the fixed score; receiving a packet does not itself request another rewind at the range end.

The locally inspected 1.4.0 Bilibili client (`com.bilibili.sirius.official`, versionCode 132) has APK MD5 `e38def0606f8bbea3bc887f4730b8fe1`, decrypted `libil2cpp.so` MD5 `2c0e181741c2246f81f03e1e6d5d2cb9`, and decrypted `global-metadata.dat` MD5 `40179669eaa905a674245f99d15e22d6`; `IFix.WrappersManagerImpl$$IsPatched` is at `0x6812F44` / `0xB54C168` (zero hook transitions vs 1.3.1). Only four simulation-semantics changes were found relative to 1.3.1 (power, scoring, life, combo, Gekisou controller constants, `CONDITION_POOL_SIZE = 9`, and `SkillEffectType` are unchanged):

| 1.4.0 behavior | Native entry or instruction |
|---|---|
| Condition `4013` (`PlayTargetBandMusic` / `MusicBand = 12`) | `SkillConditionUtility.ConvertCheckerType` `0x5AAE094` (mask `0x1f87` → `0x3f87`); `CreateMusicBandChecker` `0x5AAEBC8`; `PlayTargetBandMusicChecker.IsTargetMusic` `0x5AAAD44`; `MasterLiveMusic.get_MusicBandIds` `0x5DF88CC` |
| Multi-execution per frame (`FrameExecuteCount`) | `GekisouLuckLotResultChecker` `.ctor` `0x5AA7C38` / `Check` `0x5AA7D14` / `Reset` `0x5AA809C`; `SkillConditionCheckers` `0x5AAFBF0`; `ConditionSkillUpdater.Update` `0x5AD856C` / `TryExecuteOneShot` `0x5AD9650` |
| Same-frame release (`CheckReleaseOnExecute`) | `SkillEffectUpdater.CheckReleaseOnExecute` `0x5ADBA38` (`SkillType` 4 / 5 only); `Stay` `0x5ADAFA4`; `UpdateStay` `0x5ADB0F4`; `UpdateExecuteFrame` `0x5ADB2B0` |
| `RangeEndFrame (5)` fallback | `GekisouRangeCompleteChecker.Check` `0x5AA860C` (falls back to `CurrentPlayingGekisouRangeIndex` when `state_updates` omits a match) |

The locally inspected 1.3.1 Bilibili native library has MD5 `df2683fe37e70edd110beaadb22d2a5a`. These addresses are RVAs in that binary; file offsets are `0x4000` lower:

| Behavior | Native entry or instruction |
|---|---|
| Timestamp queries and frozen range score | `GetScoreAtTimeMs` `0x59A7818`; MultiLive call `0x6882BE4`; range-difference getter `0x59B7674` |
| Pending fixed-score slot | `AddFixedScore` `0x59C4E3C`; `AddFixedScoreCommand` `0x59C1D9C` |
| Reexecute before filing the fixed score | `Calculate` `0x59C1F48`; Undo `0x59C200C`, Execute `0x59C2024`, pending slot `0x59C2098`, addition `0x59C20F0` |
| Release checker bypasses the first expiry check | `UpdateExecuteFrame` `0x5A000F4`; release branch `0x5A001BC` through `0x5A001C0` |
| Timed expiry rounds duration upward and adds execution time | `UpdateExecuting` `0x5A002F8`; `0x5A0069C` through `0x5A006B8` |
| Condition-skill pool capacity (Support / Gekisou / GekisouSupport) | `SkillStatus` `0x59F2840`–`0x59F2888`; `.cctor` `0x59FBF78` (`0x213D460` loads `(5, 9)`, `CONDITION_POOL_SIZE = 9`; `LiveSkill` keeps its 5-instance pool) |
| Max-life recomputation (`BaseMaxLife + sum`) | `LiveLifeController.UpdateLifeMax` `0x59A293C` (`+0x1C` → `+0x14`, without invalidating the life cache) |
| Life-change condition (2004) `Reset` clears previous life | `SkillConditionLifeCountChecker` Check `0x59CFA6C` / OnInitialize `0x59CFA40` / Reset `0x59CFA88` (`_currentLife = 0`) |
| Life-per-N cumulative condition (incl. 2001 limit variant) cache side-effect | `SkillCumulativeConditionLifeCheckerBase.UpdateCumulativeCount` `0x59D88EC` (calls `GetLifeAtMs` first, advancing the life cache) |
| Finished-all-notes combo/score time clamping | `GetComboEvaluationTimeMs` (`int.MaxValue`); `LiveExecutor.GetScoreCalculateTimeMs` `0x59A59DC`–`0x59A59E8` / `0x59A76C4`–`0x59A76D0` (`max(t, CalculationEndTimeMs)`) |
| Pending Gekisou judgements and last-update slice | `GekisouController.Update` `0x59B0410` → `0x59B0428` (`ConsumePendingJudgements` `0x59B0794`), `0x59B2880` |
| Disabling cumulative Just rules retains earlier entries | `DisableCumulativeJustCountBonus` `0x59B438C` (skips entries past `end_time_ms` / `end_seq`) |
| Gekisou combo threshold condition (7005) trigger-time override | `GekisouComboCountGreaterEqualChecker.Check` `0x59CB9B8` → `TryGetComboReachedNoteTimeMsInLastUpdate` `0x59B76B0` (threshold-crossing note time `+ 1 ms`) |
| Gekisou luck-lot condition (7000) active-range gate | `GekisouLuckLotResultChecker.Check` `0x59CD390` → `IsLuckRangePlaying` `0x59CD584` (`S_START` / `S_PLAYING`, excluding `S_END`) |
| Challenge / Try skill-target music type | `GetRegulatedMusic` (only `ArenaLive` overrides `skill_target_music_type`; other modes retain base `MasterLiveMusic.music_type`) |

The `client_1_3_1` regressions include a late Miss after completion whose final score remains 50,000, and a short skill with a release checker whose retroactive end leaves a final score of 70,000. Round 3 adds `gekisou_rule_tests`, `finished_notes_tests`, `rank_freeze_invariance_tests` (including late external confirmation ensuring `can_advance_quiet_to` never skips already-filed commands after a rewind), `frozen_rank_bounds`, `replay/skill_order`, and `r3_adversarial_fuzz` covering the entries above. They check the simulator semantics derived from this inspection. These synthetic regressions and static disassembly checks are separate from new client frame captures.

## What a comparison establishes

A comparison establishes agreement on the declared resources, inputs, fields and phases. With completed results as input, it checks the downstream arithmetic and state transitions; touch classification is compared with separate input traces. Fields a contract leaves out take no part in the conclusion.
