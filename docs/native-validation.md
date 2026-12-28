# 原生对照验证

歌曲统计、逐音符单局计算和编成搜索共用一个 Rust 计分模型。模型通过两类对照检查：在相同输入下与游戏客户端的原生实现逐帧比较，以及同一 Rust API 在本机与 WebAssembly 中的结果比较。本文说明比较方法和复现步骤。仓库不携带客户端、master 数据、谱面资源或原生捕获，复现时使用自己的客户端副本。

## 逐帧对照的方法

客户端的演出逻辑在离线环境中由 CPU 模拟器执行：谱面转换、Live 执行器、技能状态与触发、成员分配、效果池调度、技能条件、随机数和计分都运行客户端自身的代码。宿主环境提供文件系统、libc 和引擎服务的替身，替身只负责对象装配与展示文本，计分算术、技能条件、触发结果和判定结果都来自客户端代码。

原生自动输入接收受控的判定与时间参数，并记录实际输出的原始判定、转换后判定和顺序。Rust 模型在相同帧时刻消费这条原生判定流，独立地从谱面生成技能事件。两边逐帧记录状态后按字段契约比较：

- 整数字段必须完全相等；声明的 float32 字段按位模式比较。
- 不移动帧，不设误差界，不删除不一致的字段；契约要求的字段缺失时结果为 `incomplete`，不算通过。
- 逐帧比较还覆盖效果池身份、未发动的池、启停时间和排名前后两个取分阶段，因此能检查终分相等所不能单独保证的更新顺序。

比较数包含重复帧、空状态与池身份，是检查次数，不是独立样本数。

## 复现步骤

1. 准备客户端副本和对应的 master 数据，用 [`make_source_manifest.py`](../tools/native-validation/README.md) 的 `--resource ROLE=PATH` 记录输入身份（只记录哈希，不复制内容和本地路径）。
2. 在离线环境中运行客户端的演出逻辑，按比较器格式记录原生逐帧轨迹：顶层 `chartId` 与有序的 `frames`，每帧至少含 `frame`、`timeMs` 和契约声明的字段。
3. 用同一组判定驱动 `live::full::LiveModel`（`frame_timed` 逐帧推进），从其公开状态（`frame_score`、`score`、`current_life`、`current_combo`、`factor_state`、`gekisou_ranges` 等）导出同格式的轨迹。只比较分数、生命、连击与撃奏区间时，也可以直接用 `ournotes.replay/1` 请求的 `trace: true` 输出。
4. 写字段契约：整数字段、float32 位字段、数组长度和不比较的字段。[`ordinary-contract.json`](../tools/native-validation/ordinary-contract.json) 是普通技能矩阵的契约，其他技能配置要写明各自的效果池数量。
5. 运行比较器：

   ```text
   python tools/native-validation/compare_native_frames.py --native NATIVE.json --rust RUST.json --contract CONTRACT.json --output comparison.json
   ```

   退出码 0 表示声明字段全部相等，1 表示有差异，2 表示输入无效、不完整或缺失。输出保留第一处和全部差异、输入与契约的哈希。

## 单元级参考向量

判定、音符调度、辅助判定、各类 updater、判定窗口上限、成员顺序根、能力值与家具加成各有一组从客户端记录的参考向量。重放它们的测试在 `native-fixtures` feature 之后，测试代码即是各文件的 JSON 格式：

```text
OURNOTES_FIXTURES=/path/to/fixtures cargo test --release --features native-fixtures
```

缺少环境变量或文件时测试失败，不会跳过。不开 feature 时测试只使用合成数据。

## 本机与 WebAssembly

同一个 `ournotes.replay/1` 请求分别交给本机的 `ournotes_deck::replay::ReplaySession::run_json` 和 [`wasm/replay`](../wasm/replay/src/lib.rs) 的 `ReplaySession.run`。两边的分数、生命、逐帧最大连击、判定统计与撃奏区间必须相等，重复运行结果一致，含未知音符的请求两边都拒绝。普通 Live 与 SoloGekisou 都按这一方式比较。

## 共用模型的计算契约

逐音符重放以完成判定或完整 `RawResult` 为输入，明确帧时刻、原始判定顺序、技能配置、随机 seed 和排名策略。准度百分比不能唯一确定这些输入。页面的单局结果由共享 Rust 引擎运行产生；统计摘要分别输出名义期望区间与普通技能权重。4011 条件由完整模型处理，概率技能和条件交互按随机调用顺序运行；摘要使用各次判定独立的名义概率。

计分操作门控与生命、连击、回调处理分别保留；未执行条件池的执行与结束时间为 -1。Just 任务在原始判定前切换 Just 开关，结束时恢复客户端设置。音频/技能长度与计分表长度有独立来源：后者取最后音符位置的时间加 1,000 ms。适性分别计算最高判定与 Perfect 两端，并用完整名义期望校验区间预测。

1.3.1 的 Solo 与 MultiLive 都在区间 `Complete(7)` 时，按起止时间调用计分器并冻结区间分。Solo 每帧只处理第一个完成区间，MultiLive 处理该帧全部完成区间；外部排名确认每帧最多应用一个。`new_gekisou_ranked` 保留 Solo 的单区间调度，`new_gekisou_external` 使用 MultiLive 的调度。固定名次估计不模拟对手或服务器确认。`frame_score()` 表示排名前的显示缓存，`score()` 表示排名后的计算器值，两者是不同的观察阶段。

排名奖励使用完成时冻结的区间分；之后音符被迟到判定或技能结束命令重算，奖励基数仍不变。`AddFixedScore` 只设置待处理槽，下一次计分先按普通命令执行撤销与重算，再登记固定分；收到 packet 本身不按区间终点新增一次重算。

本地静态核对的 1.4.0 B 服（`com.bilibili.sirius.official`，versionCode 132）APK MD5 为 `e38def0606f8bbea3bc887f4730b8fe1`，解密后 `libil2cpp.so` MD5 为 `2c0e181741c2246f81f03e1e6d5d2cb9`，`global-metadata.dat` MD5 为 `40179669eaa905a674245f99d15e22d6`；`IFix.WrappersManagerImpl$$IsPatched` 为 `0x6812F44` / `0xB54C168`（相对 1.3.1 零钩子集合变化）。与 1.3.1 相比仅确认以下 4 项模拟语义变化（其余战力/评分/生命/连击/激奏控制器与 `CONDITION_POOL_SIZE = 9`、`SkillEffectType` 均核验不变）：

| 1.4.0 行为 | 原生入口或指令位置 |
|---|---|
| 条件 `4013`（`PlayTargetBandMusic` / `MusicBand = 12`） | `SkillConditionUtility.ConvertCheckerType` `0x5AAE094`（掩码 `0x1f87` → `0x3f87`）；`CreateMusicBandChecker` `0x5AAEBC8`；`PlayTargetBandMusicChecker.IsTargetMusic` `0x5AAAD44`；`MasterLiveMusic.get_MusicBandIds` `0x5DF88CC` |
| 单帧多次执行 `FrameExecuteCount` | `GekisouLuckLotResultChecker` `.ctor` `0x5AA7C38` / `Check` `0x5AA7D14` / `Reset` `0x5AA809C`；`SkillConditionCheckers` `0x5AAFBF0`；`ConditionSkillUpdater.Update` `0x5AD856C` / `TryExecuteOneShot` `0x5AD9650` |
| 执行帧即时解除 `CheckReleaseOnExecute` | `SkillEffectUpdater.CheckReleaseOnExecute` `0x5ADBA38`（仅 `SkillType` 4 / 5）；`Stay` `0x5ADAFA4`；`UpdateStay` `0x5ADB0F4`；`UpdateExecuteFrame` `0x5ADB2B0` |
| `RangeEndFrame (5)` 兜底检查 | `GekisouRangeCompleteChecker.Check` `0x5AA860C`（当帧更新列表无匹配时回退检查 `CurrentPlayingGekisouRangeIndex`） |

本地静态核对的 1.3.1 B 服原生库 MD5 为 `df2683fe37e70edd110beaadb22d2a5a`。以下地址为该文件的 RVA，文件偏移比 RVA 少 `0x4000`：

| 行为 | 原生入口或指令位置 |
|---|---|
| 起止时间查询与冻结区间分 | `GetScoreAtTimeMs` `0x59A7818`；MultiLive 调用 `0x6882BE4`；区间差值 getter `0x59B7674` |
| 设置固定分待处理槽 | `AddFixedScore` `0x59C4E3C`；`AddFixedScoreCommand` `0x59C1D9C` |
| 先重算、后登记固定分 | `Calculate` `0x59C1F48`；Undo `0x59C200C`、Execute `0x59C2024`、待处理槽 `0x59C2098`、加分 `0x59C20F0` |
| 带解除条件的技能跳过第一次超时检查 | `UpdateExecuteFrame` `0x5A000F4`；`0x5A001BC` 至 `0x5A001C0` 的解除条件分支 |
| 持续技能结束时间向上取整并加发动时间 | `UpdateExecuting` `0x5A002F8`；`0x5A0069C` 至 `0x5A006B8` |
| 条件技能池容量（Support / Gekisou / GekisouSupport） | `SkillStatus` `0x59F2840`–`0x59F2888`；`.cctor` `0x59FBF78`（`0x213D460` 载入 `(5, 9)`，`CONDITION_POOL_SIZE = 9`；`LiveSkill` 维持 5 实例池） |
| 生命上限重算（`BaseMaxLife + sum`） | `LiveLifeController.UpdateLifeMax` `0x59A293C`（`+0x1C` → `+0x14`，不失效生命缓存） |
| 生命变化条件（2004）`Reset` 清零 | `SkillConditionLifeCountChecker` Check `0x59CFA6C` / OnInitialize `0x59CFA40` / Reset `0x59CFA88`（`_currentLife = 0`） |
| 生命每 N 累计条件（含 2001 上限型）读取缓存副作用 | `SkillCumulativeConditionLifeCheckerBase.UpdateCumulativeCount` `0x59D88EC`（先调 `GetLifeAtMs` 推进缓存） |
| 全部音符完成后连击/计分时间钳制 | `GetComboEvaluationTimeMs`（`int.MaxValue`）；`LiveExecutor.GetScoreCalculateTimeMs` `0x59A59DC`–`0x59A59E8` / `0x59A76C4`–`0x59A76D0`（`max(t, CalculationEndTimeMs)`） |
| 撃奏待处理判定队列与上一次更新切片 | `GekisouController.Update` `0x59B0410` → `0x59B0428`（`ConsumePendingJudgements` `0x59B0794`）、`0x59B2880` |
| 撃奏累计 Just 规则停用保留历史记录 | `DisableCumulativeJustCountBonus` `0x59B438C`（按 `end_time_ms` / `end_seq` 跳过停用后条目） |
| 撃奏连击阈值条件（7005）触发时间偏移 | `GekisouComboCountGreaterEqualChecker.Check` `0x59CB9B8` → `TryGetComboReachedNoteTimeMsInLastUpdate` `0x59B76B0`（达标音符时间 `+ 1 ms`） |
| 撃奏幸运抽签条件（7000）仅在游玩中有效 | `GekisouLuckLotResultChecker.Check` `0x59CD390` → `IsLuckRangePlaying` `0x59CD584`（`S_START` / `S_PLAYING`，排除 `S_END`） |
| Challenge / Try 技能目标曲风 | `GetRegulatedMusic`（仅 `ArenaLive` 覆盖 `skill_target_music_type`，其余模式保留基础 `MasterLiveMusic.music_type`） |

`client_1_3_1` 回归保留了完成后迟判 Miss 导致音符降分但最终仍为 50,000 分的例子，以及带解除条件的短技能回溯结束、最终为 70,000 分的例子。第三轮补充的 `gekisou_rule_tests`、`finished_notes_tests`、`rank_freeze_invariance_tests`（含晚到外部确认回归，确保 `can_advance_quiet_to` 不跳过已写入但被回退的命令帧）、`frozen_rank_bounds`、`replay/skill_order` 与 `r3_adversarial_fuzz` 进一步覆盖了上表规则。它们验证推导出的模拟器语义；这些合成回归与静态反汇编核对不等同于新增的客户端逐帧捕获。

## 比较结果的含义

一次比较说明所声明的资源、输入、字段与阶段上的一致。以完成判定为输入时，比较验证的是下游的算术和状态转换；触控分类由单独的输入轨迹比较。契约中列为不比较的字段不参与结论。
