# ournotes-deck

Deck power, skip score and live score for BanG Dream! Our Notes, and an exact Top-K deck search.

[中文](README.md) · [Roadmap](docs/roadmap.en.md)

> [!NOTE]
> **Current client: 1.4.0 (versionCode 132).**
>
> This repository is updated for client 1.4.0's (1.3.1-compatible) master tables, deck power, event points, skill conditions, scenarios and live rules. It supports the Free, Mission, Battle, Arena, Challenge and Try Live goals, Skip and Power, and both Solo and MultiLive 1.4.0 Gekisou range scoring. A `Complete` search returns the exact Top-K over the declared model and inputs; a search that reaches its time limit returns `TimedOut` with legal, exactly evaluated decks but no ranking claim.
>
> These statements cover only the checked version, resources and inputs; game updates, unmodelled rules and results outside the declared range are not guaranteed. See [native validation](docs/native-validation.en.md) for the 1.4.0 and 1.3.1 native inspection and regression scope.

## Repository layout

The repository is a Cargo workspace of two crates; the search depends on the model, the model never on the search:

| crate | contents |
| --- | --- |
| `crates/ournotes-sim` | the model: deck power, skip score, live score and the whole-live simulation (`live`), event points (`event`), 1.3.1 scenarios (`scenario`, including Free / Mission / Battle / Arena / Challenge / Try and MissionStage), the card pool a roster resolves to (`pool::{Pool, Deck}`), the 1.3.1 deck data file (`data`), chart statistics (`chartstats`) and single-live replay (`replay`) |
| `crates/ournotes-search` | the exact Top-K deck search and the recommendation pipeline (the modules below), and the unified `ournotes-deck` command-line program |

Depend on `ournotes-sim` for computation or simulation alone (chart statistics, replay); depend on `ournotes-search`
to search, and take the model's types from `ournotes-sim`. `wasm/replay` is the replay WASM over `ournotes-sim`,
`wasm/recommend` the recommendation WASM over `ournotes-search`, `python` the Python package `ournotes-sim` (the
chart statistics of `ournotes-sim`, see [python/README.md](python/README.md)), and `tools/search-harness` measures the
search; these four are separate packages outside the workspace, each with its own `Cargo.lock`. Both crates have a
`search-diagnostics` feature; `ournotes-search`'s also enables `ournotes-sim`'s.

## Recommendation pipeline

Construction and search are separate stages:

`DeckData + Roster + RecommendationRequest -> handler::build_card_pool -> BuiltProblem -> search::recommend_built`

`engine` owns typed/JSON facades, `types` owns request/result contracts, `handler` resolves and validates
the scenario and objective, `domain` owns the legal candidate domain, and `search` dispatches solvers.
`auxiliary::{evaluate_fixed, evaluate_built, rank_fixed_songs}` uses the same numerical path.
CLI, WASM and the harness use these modules.

Reuse loaded `DeckData` and immutable `BuiltProblem` values. Each search has fresh budget/frontier/result state.
The one-shot deadline includes construction; execution on an already built problem starts its deadline at the call.
Outcomes carry `telemetry` (`ournotes-deck.telemetry/1`, see [telemetry](docs/telemetry.en.md)) with problem construction, bound compilation and search as separate phases; reused problems have no construction phase.

The facade supports the client 1.3.1 goals Power, Skip, Free Live, Mission / Battle / Arena Gekisou, Challenge Live and Try Live, with score, score threshold, capped score, score with terminal life, event points, Challenge points, event items and combined metrics; see `capabilities()` for the support status of each goal and metric. Battle and Arena use the declared room policy and per-range rank assumptions with native 1.3.1 completion-time range-score queries; 1.3.1 scenario rules such as MissionStage, Try and Arena league regulations are included.
Power/Skip retain canonical member-set identity. Played Live/PT rank teams (a leader, four other members and the Snap
paired with each) by their mean payoff over the 120 equally likely performance orders; the positions of the four
non-leader members are a layout, not a decision, and each team is reported in a canonical layout with its score
distribution over the orders and its best order. A skill probability check with Gekisou off is rejected as
unsupported. In a Gekisou live without a LUCK range it gates nothing that can run, so each order keeps one exact
score; a LUCK range values each order at its expected score over the native lottery probabilities, ranks equal
step and target payoffs by that expected score, and ranks decks by certified intervals; an overlapping frontier ends
`RefinementRequired`.
The default `branchAndBound` decomposes ordinary Live into member compositions and Snap pairings; Gekisou retains
joint member/Snap traversal. Both bound the mean score with position-mean skill gains and bound normal-played PT in a
certified nonwrapping bonus domain. Unsupported bounds fall back to enumeration with
`telemetry.environment.bounds.fallback`. Both completed `branchAndBound` and `exhaustive` certify conditional Top-K; candidate searches remain heuristic.
For non-certified Maximum Score requests with at least 128 choices, the search compiles order-specific bounds and
runs an ordered traversal with the single unit-mass order `[([0,1,2,3,4],1)]`; large score domains also estimate a
correlation scale, translate order potentials so their minimum is zero, and store prefix-character suffix maxima per
block. Ordinary event-bound cumulative `effect_type=2001` skills (trigger type 1, cumulative condition type 1000) use
judgement-count piecewise factor windows instead of a flat peak window. Leaves run cheap and fine cap pruning before
the team-score cache, live-context preparation and program-cache initialization, and warm-start proposals check Snap
and member completion.
`telemetry.joint` reports bound checks and prunes by depth. See the [search argument](docs/search.md#uniform-member-order-search).
`telemetry.composition` reports the decomposition stages; the [composition argument](docs/search.md#member-compositions-snap-pairings-and-power-frontiers) covers the Snap search and conditional PT closure.
`telemetry.proof.globalUpperBound` bounds the best value of the whole domain while the search runs.
The default deadline is three seconds with no candidate-count cap. Explicit budgets remain available; only exhausted/proven search returns `Complete`.
The reproducible correctness experiments (bounded exhaustive comparisons, bound audits and cutoff audits) and how to run them are listed under [search validation](docs/search.md#validation).
The lower-level `search` API below has a separate contract: one result per member set, with a chosen performance order, rather than the facade's uniform order target.

## What it computes

- **Deck power**: per-slot terms (card stats from level, awake count and rank; character rank and total rank;
  band items; song type and tag bonuses; the snap's power bonus and type link; the leader skill; VIP; memory; event
  parameters) and the deck total, with the game's integer and binary32 float arithmetic, including its rounding and
  floor conversions.
- **Skip score**: the score of a skipped live for a chart.
- **Live score**: the per-note score, frames, the combo bonus table, factor commands, and the whole live frame by
  frame (`live::full`): judgement conversion, combo, life (recovery, guard, life zero), the score calculator
  (including the rewind a late judgement causes), and the conditions and effects of live skills and snap skills.
  Gekisou (range states, the Gekisou combo and Just counts, the luck lottery, the rank bonus, Gekisou and
  Gekisou snap skills) is modelled as well; client 1.3.1 Solo/MultiLive completion-time range-score queries and
  freezing, condition 5022, MissionStage / Try / Battle / Arena scenarios and the related skill timing are aligned.
  The unified entry point searches Mission / Battle / Arena Gekisou score and PT under declared conditions.
- **Event points**: event bonuses, score ranks, boosts and the event-point amount the game client computes,
  including 1.3.1 64-bit saturated bonuses, flat extra event points, Skip score-rank overrides and Gekisou ranking
  event points. The game server decides the awarded amount; this crate reproduces the client's own computation.
- **Search**: the best K decks for deck power (with or without a song, with or without event parameters), for the
  skip score and for the live score, one result per set of five member cards. The live score is the whole-live
  simulation with live skills and snap skills under a judgement stream (Gekisou off by default; `--gekisou` enables
  1.3.1 Gekisou), or, with snap skills excluded, the score of a per-note play with live skills only. The unified
  recommendation entry ranks by the mean payoff over the 120 equally likely member orders; with a LUCK range it ranks
  by expected score under the native lottery probabilities and certified intervals. With snap skills the search
  simulates candidate decks, so it is slower, and streams with many missed or late notes can take much longer; a time
  limit bounds such requests.

## Correctness

**Agreement with the game.** Every calculation follows the client 1.3.1 behavior function by function. Each unit is
then checked against the client's own implementation: the client's functions run on the same inputs, and the results
are compared bit for bit (floats by their bits, with integer overflow and the paths that throw compared too). The
checks cover:
- the deck-power primitives and the slot calculation;
- note scores, frames and the combo bonus;
- factor commands and the score calculator's rewind;
- the conditions and effects of live skills and snap skills;
- life, combo and judgement;
- randomness;
- score ranks and event points.

Deliberately broken variants run alongside, to confirm that the comparison does catch differences. The five-slot sum
and the bonus builders are integer code, ported function by function. The whole live is compared with the client
frame by frame; the method and how to reproduce it are in [native validation](docs/native-validation.en.md). The
tests that replay the client's reference vectors build with the `native-fixtures` feature. The 1.3.1 Solo/MultiLive
completion-time range score, conditions 5022 / 2004 / 7000 / 7005, condition-skill pool capacity 9, `UpdateLifeMax`,
`FinishedAllNoteUpdate`, Try / Challenge / Battle / Arena scenarios and Skip score-rank overrides are covered by
`client_1_3_1`, `client_1_3_1_search`, `gekisou_rule_tests`, `finished_notes_tests`, `rank_freeze_invariance_tests`,
`frozen_rank_bounds`, `r3_adversarial_fuzz` and related regressions; the native-library inspection and regression scope
are described in that document.

**Exact search.** A `Complete` search result is exactly the canonical Top-K over every legal deck. Pruning uses only
bounds that are proven admissible under the game's arithmetic (proofs in [docs/search.md](docs/search.md)). Search
results are compared item by item with an independent exhaustive enumeration, which shares no bound, decomposition
or Top-K code with the search; with snap skills it simulates every member set, leader, snap placement and
performance order. The cases and the commands that run them are under [search validation](docs/search.md#validation).
A search that reaches its time limit returns `TimedOut`, with legal and exactly evaluated decks but no
ranking claim. Inputs outside the proven range, unknown cards, rules the game would reject and parts of the game that
are not modelled are reported as errors.

**Shared runtime.** Per-note calculation, chart statistics and search share one Rust model; the same replay request
gives the same result natively and in WebAssembly, compared as described in
[native validation](docs/native-validation.en.md#native-and-webassembly).

**Applicability.** Results hold for the declared resources, inputs, fields and phases. A per-play result uses
explicit judgements, frame order, seed and ranking policy; statistical baselines and weights do not replace it.

## Data

The crate contains no game data. It reads a deck data file (`nnnotes.deck-data/1`, written by the
`nnnotes deck-data` command) with the client 1.3.1 master tables, optional 1.3.1 extension tables and every chart of
one master data version, plus the user's card box:

```json
{
  "player": { "characterRanks": { "1": 20 }, "bandItems": { "101": 10 }, "vipRank": 3, "events": [] },
  "members": [ { "id": 1, "level": 60, "awake": 3, "rank": 2, "liveSkillLevel": 3, "gekisouSkillLevel": 1 } ],
  "snaps": [ { "id": 1, "level": 20, "rank": 1 } ]
}
```

`level` may be replaced by `exp`. Charts are selected by score id (`MasterLiveMusicScore._id`).

The live score with snap skills plays a judgement stream:
`{"frames": [0, 16, 33], "judged": [[frame, noteId, judgement, judgementTimeMs]], "baseSeed": 0, "assist": false}`.
`frames` holds the music time of each frame in ms (non-decreasing); each `judged` row judges a note in frame
`frames[frame]`, with its judgement before conversion (1 Miss, 2 Bad, 3 Good, 4 Great, 5 Perfect, 6 Just); life,
combo and skills follow from the simulation. The default stream is the theoretical best: frames at 60 fps
(`floor(i * 1000 / 60)` ms) until 2000 ms after the last judged note or skill event, and every judged note Perfect,
at its chart time, in the first frame that reaches it (with Gekisou off the game judges no Just).

The live score with snap skills excluded defaults to the theoretical best as a per-note play: every judged note
Perfect, a full combo and no life lost. Another play can be given as
`{"notes": [{"noteId", "timeMs", "noteType", "scoreType", "life", "combo"}], "lifeAtEvent": [...], "assist"}`
(score types: 1 Just, 2 Perfect, 3 Great, 4 Good, 5 Bad, 6 Miss).

## Library use

```toml
[dependencies]
ournotes-sim = { git = "https://github.com/StarMoe-org/ournotes-deck" }
ournotes-search = { git = "https://github.com/StarMoe-org/ournotes-deck" }
```

```rust
use ournotes_search::search::{Constraints, Objective, SearchRequest, search};
use ournotes_sim::cards::Roster;
use ournotes_sim::data::DeckData;
use ournotes_sim::pool::Pool;

let data = DeckData::from_path("deck-data.json").unwrap();
let roster = Roster::from_json(&std::fs::read_to_string("box.json").unwrap()).unwrap();
let pool = Pool::new(&data.master, &roster).unwrap();
let out = search(&pool, &SearchRequest {
    objective: Objective::SkipScore { score_id: 10000103, chart: data.chart(10000103).unwrap() },
    k: 10,
    constraints: Constraints::default(),
    time_limit: None,
})
.unwrap();
for deck in &out.results {
    println!("{:?} {} {:?} {:?}", deck.score, deck.power, deck.members, deck.snaps);
}
```

From Python, the PyPI package `ournotes-sim` measures the chart statistics of a deck data document with the model of
the same release:

```python
import json
import ournotes_sim

stats = json.loads(ournotes_sim.chart_stats(open("deck-data.json", encoding="utf-8").read()))
```

## Command line

Use one entry point, `ournotes-deck`. JSON recommendation requests use its
`recommend` subcommand:

```sh
ournotes-deck recommend --data deck-data.json --roster box.json --request request.json
ournotes-deck recommend --data deck-data.json --snapshot owned-snapshot.json --request request.json
ournotes-deck recommend --help
```

Choose exactly one of `--roster` and `--snapshot`. `--progress-ms N` writes JSON
progress lines to stderr; `-o FILE` writes the final result to a file.
The task-specific interfaces are:

```sh
ournotes-deck power --data deck-data.json --roster box.json -k 10
ournotes-deck skip  --data deck-data.json --roster box.json --score SCORE_ID -k 10
ournotes-deck live  --data deck-data.json --roster box.json --score SCORE_ID --expectation finite --seed-law law.json [--play stream.json] [--gekisou] -k 10
```

`live` scores with snap skills and ranks by the expected score over the native member orders of the finite root-seed
law in `--seed-law` (JSON `[[rootSeed,positiveWeight],...]`); `--play` is a judgement stream and defaults to the
theoretical best play; `--gekisou` turns Gekisou on. `--scenario` (`free|mission|battle|arena|challenge|try`),
`--scenario-music`, Arena's `--scenario-regulation` and `--context` select the scenario (see `ournotes-deck --help`).

Constraints: `--leader ID`, `--include ID,...`, `--exclude ID,...`, `--exclude-snaps ID,...`, `--no-snaps`,
`--time-limit-ms N`. The output is JSON.

Chart statistics:

```sh
ournotes-deck chart-stats --data deck-data.json [--seeds 8] [--charts ID,...] [--jobs N] \
  [--stats-cache DIR] -o chart-stats.json
```

The document uses `ournotes-deck.chart-stats/3`; [Chart statistics](docs/chart-stats.en.md) describes its fields, how the expectations and intervals are computed, the Gekisou skill aptitude and the cache.

## Tests

`cargo test` at the repository root runs the unit and integration tests of both crates: it reads synthetic deck data
files and compares the search with exhaustive enumeration on small synthetic pools. The two WASM packages build with
`cargo build --manifest-path wasm/<replay|recommend>/Cargo.toml --target wasm32-unknown-unknown --release`. The Python
package builds and installs with `pip install ./python[test]`; `pytest python/tests` tests it. `OURNOTES_DECK_ORACLE_CASES`, `OURNOTES_DECK_ORACLE_SEED0`,
`OURNOTES_DECK_ORACLE_MEMBERS` and `OURNOTES_DECK_ORACLE_SNAPS` enlarge that comparison. For the live score with snap
skills, `OURNOTES_DECK_SNAPS_CASES`, `OURNOTES_DECK_SNAPS_SEED0`, `OURNOTES_DECK_SNAPS_MEMBERS`,
`OURNOTES_DECK_SNAPS_SNAPS`, `OURNOTES_DECK_SNAPS_NOTES` and `OURNOTES_DECK_SNAPS_VARIANTS` do the same.
Additional regression suites `search_patch_optimizations` and `event_ramp_bounds` (the latter requires
`search-diagnostics`) cover the large-domain Maximum route, pruning order, compact prefix-character tables and
event-ramp timing/bound audits. The 1.3.1 model, scenarios, skill conditions, MultiLive range scoring and full-catalog
bounds are covered by `client_1_3_1`, `client_1_3_1_search`, `frontend_features`, `current_catalog_bounds` and
`frozen_rank_bounds`, among others.

## Changelog

[CHANGELOG.md](CHANGELOG.md) lists the changes, generated from the commits (Conventional Commits) by
[git-cliff](https://git-cliff.org/). The commit that bumps the version (the workspace, `wasm/*` and `python`
manifests with their lockfiles) regenerates it with `git cliff --tag vX.Y.Z -o CHANGELOG.md`.

## Licence

MIT OR Apache-2.0.
