# Account recommendation

`engine::recommend_account(data, account_json, request_json, progress)` shares the existing search engine.
The request is `ournotes-deck.recommendation-request/2`; the answer is `ournotes-deck.account-recommendation/1`.
See [account input](account-input.md) for the account envelope.

```json
{"format":"ournotes-deck.recommendation-request/2","goal":{"kind":"freeLive","musicId":10,"difficulty":"expert","accuracy":{"greatFraction":0}},"metric":{"kind":"score"},"k":5,"limits":{"timeLimitMs":null}}
```

The goal grammar includes `power`, `skip`, `freeLive`, `missionLive`, `battleLive`, `arenaLive`, `challengeLive`, and `tryLive`.
`capabilities()` reports which goal/metric pairs this build actually computes, plus the unsupported pairs.
A supported pair can still reject an unsupported skill or lifecycle, and support is not a latency guarantee.
Battle/Arena use the declared room policy and per-range rank assumptions (`rank` or `ranks`, 1..=5) with native 1.3.1
completion-time range-score queries. LUCK uses certified score laws over the native lottery probabilities; a rank is proved only by separated
bounds or a verified equal-program certificate. An overlapping frontier remains `RefinementRequired` and unproven.

Live values average all 120 member performance orders. Snaps stay paired with their members. Nonleader layout is
canonical, with the leader in slot 2. Five fixed member/Snap pairs therefore give at most five teams, one per leader;
the 120 performance orders never become additional recommended teams. Scalar results preserve the search's order:
expected payoff, power, then its canonical key. Combined metrics and Challenge-point reward priorities order teams by
their levels, as described below. It does not reorder a truncated Top-K under a different secondary objective.

`metric:{"kind":"challengePoints","eventId":7,"consumption":1}` maximizes newly earned Challenge points from
an ordinary played or skipped Live. The lower-level search metric is `clientChallengePoints`. It uses the
`MasterLiveChallengePoint` row of each outcome's score rank times the consumed Live Boost's event-point rate;
member/Snap event-point bonuses do not multiply Challenge points. As with `eventPoints`, supply a result clock,
event windows and local-event context, or `eventContext.rewardProjection:true` for a single-result increment.
Explicit local records and reward projection are mutually exclusive. Projection runs private synthetic counters:
the native per-result EP amount and CP increment do not depend on previous balances, even when Int32 counters wrap.
It does not validate resource affordability, predict terminal balances, or include cumulative achievement/loop
rewards. The answer echoes `metric.rewardProjection:true`. A played point result with explicit context requires
the event's local record. Existing balances are excluded from the payoff. A challenge Live spends these points and cannot select the earnings metric.

## Challenge-point reward priorities

An optional `secondaryPriority` on `challengePoints` ranks teams by three rewards in turn:

- `eventPointsFirst`: expected CP, expected event points, expected event items, power, canonical IDs.
- `eventItemsFirst`: expected CP, expected event items, expected event points, power, canonical IDs.

```json
{"kind":"challengePoints","eventId":7,"consumption":1,"secondaryPriority":"eventPointsFirst","resourceType":4,"resourceId":88}
```

Supply the event-item resource and event context as for an item projection. The lower-level metric is a
[combined metric](#combined-metrics) of three one-term levels: `clientChallengePoints`, then `clientEventPoints`
and `rankedEventItems` in the requested order. Each terminal outcome settles all three rewards under the same
scenario. Played expectations weight all 120 member orders equally; deterministic Skip has denominator 1. Member
and Snap event bonuses contribute to their respective PT and item quantities. CP retains its ordinary earnings
formula.

The search returns the first K teams of this order over the complete legal team domain. Any positive CP advantage
takes precedence over both secondary quantities; among exact CP ties, the requested secondary order precedes power
and canonical identity; teams that earn fewer CP follow every team of the highest CP layer.

Under an active LUCK range each member order earns all three rewards at its expected score, and teams equal on
every level rank by their expected score; `eventRewards` appears once all three rewards of the team are exact.
Ordinary probability predicates with an unproved outcome distribution
return `Unsupported`. `capabilities().challengePointPriorities` declares both priorities,
`objective:lexicographicExpected` and `primary:challengePoints`.

The result echoes the priority and resource identity. Each team's `eventRewards` contains
`challengePoints`, `eventPoints` and `eventItems`, each with `score`, an exact numerator/denominator and
`interval:null`. `value.payoff` remains CP. Complete/proven covers the full lexicographic result;
time-limited answers hold the best teams evaluated so far and are unproven. Reported upper bounds and gaps
describe CP.

## Combined metrics

`metric.kind:"combined"` ranks teams by one or more levels, each the expected weighted sum of several metrics of
the goal:

```json
{"kind":"combined","consumption":1,"levels":[
  [{"kind":"eventPoints","eventId":7,"weight":2},
   {"kind":"challengePoints","eventId":7,"weight":35}],
  [{"kind":"eventItems","eventId":7,"resourceType":4,"resourceId":88,"weight":1}]]}
```

A level is a list of terms. Each term is a metric kind with that kind's own fields and an integer `weight` in
1..=1,000,000,000; a metric takes 1..=4 levels and 1..=8 terms over all levels. `metric.consumption` is given once
and covers every event term; a combination without event terms takes neither `consumption` nor `eventContext`.
Every term settles on the same terminal result, so a level's payoff of one outcome is the sum of
`weight × term payoff`, and a team's value on a level is its mean over the 120 member orders (deterministic Skip
has denominator 1).

Teams are ordered by the first level, teams equal on it by the second, and so on through the levels, then by power
and the canonical key. Any positive advantage on a level precedes every later level. The example above ranks by
`2 × event points + 35 × Challenge points` and decides exact ties by event items.

Weights within a level express an exchange rate between rewards: with weights 2 and 35, one Challenge point counts
as much as 17.5 event points. Integer weights state a rational rate exactly: a rate of `p/q` is the pair of weights
`q` and `p`. A later level suits a reward without a rate against the earlier ones.

The terms of the levels after the first pay nonnegative amounts. A metric whose weights and reward ranges together
leave the exact integer range of the search is an input error; a raw `score` term on a level before the last has
the widest range.

The lower-level metric is `{"kind":"combined","levels":[{"terms":[{"metric":{...},"weight":2}, ...]}, ...]}`.
The search bounds a team by the weighted sum of the terms' bounds over all levels. When every term is an event
reward of a Skip, or steps with the local score of a played Live, teams are first ranked by that sum as a function
of each term's event bonus and the team power. Under an active LUCK range each member order pays every term at the
integer part of its expected score, a `score` term that integer part, and teams equal on every level rank by their
expected score; `levels` appears once every term reward of the team is exact.
`capabilities().combinedMetric` declares `objective:lexicographicWeightedExpectedSums` and the level, term and
weight limits.

The result echoes `metric.levels`. Each team's `levels` lists, in request order, the level's `value` (its exact
expected weighted sum) and its `terms`: the exact expectation of every term's own payoff, unweighted and in request
order. Every entry has `score`, an exact numerator/denominator and `interval:null`; the entry of a `scoreAndLife`
term is null. `value.payoff` is the first level's value, and reported upper bounds and gaps describe the first
level.

## Aggregation over performance orders

`aggregation` is `"expected"` (the default) or `"maximum"`. With `"expected"` a team is worth the mean of its
payoff over the 120 equally likely performance orders. With `"maximum"` a team is worth the greatest value among the
120 orders, where each order is valued by the expectation of its own terminal payoff over the random draws that order
contains. Orders are not weighted, and the payoff of a draw is valued by its true probability.

The value is an exact integer over denominator one in `expectedPayoff`. Each team reports `bestOrder`, the first
order, in the canonical enumeration, that attains the value, and `objectiveValue`. The outcome echoes `aggregation`
and a `maximumModel` that states the order count and how an order is valued. `capabilities()` lists both
aggregations, their laws and their tie breaks.

A live with LUCK lotteries values each order by the payoff at its expected score under its certified lottery
law, as under `"expected"`, and orders with equal payoffs rank by their expected scores. A team's
payoff interval then runs from the greatest lower bound to the greatest upper bound over its orders, and is exact
once an order's exact payoff reaches the upper bound of every other order. `bestOrder` appears once one order is
proved to attain the greatest ranking value: the first order with the exact maximum, or the only order whose upper
bound reaches the others' lower bounds. Its score is that order's expected score rounded down, and `payoffInterval`
and `scoreInterval` keep the proved bounds while the value is not exact.

For every team the maximum value is at least its expected value.

For large non-certified live-score domains (at least 128 choices) under `maximum` aggregation, the search uses
order-specific bounds with the single unit-mass order described in [Maximum aggregation](search.md#maximum-aggregation);
this changes only bound compilation and traversal, not the maximum value, canonical team identity or tie order.


## Event-item rewards

`metric:{"kind":"eventItems","eventId":7,"resourceType":4,"resourceId":88,"consumption":1}` maximizes
items of the requested resource. The lower-level metric is `rankedEventItems` (`Metric::RankedEventItems`).
Use `eventContext.rewardProjection:true` with the declared result clock and event windows; this projection
requires neither account balances nor selected reward IDs. An event outside its held result-time window has
zero payoff.

Each terminal score resolves its result grade under the selected solo, room or Skip model. Skip uses the configured
fixed result grade. The event's `liveEventRewardGroup` or `challengeLiveEventRewardGroup` selects rows by
`eventGroup` in the corresponding reward table. The supported deterministic domain requires exactly one row for
the exact grade, with `probability` marker 10000. This check applies to the entire grade before filtering by the
requested resource. Missing grades, multiple rows and other probability markers are explicit unsupported inputs.

Only that grade's reward is counted. A different resource gives zero for the requested metric; rewards from lower
grades are not accumulated. The quantity uses member and Snap `EVENT_ITEM` effects and the route's item multiplier
(the first boost-rate component): `resourceCount * (10000 + bonus) * itemRate / 10000`, with native Int32 operations
and truncation. Each terminal outcome is settled before averaging; the mean score is not used to select a grade.

`capabilities().eventItemRewards` declares `selection:exactResultGrade`, `eventGroupField:eventGroup`,
`rowsPerGrade:1`, and `probabilityMarker:10000`. Clients can require this contract before submitting an item
projection. Counter increments, affordability and cumulative achievement rewards remain separate quantities.

## Context and output

The event song-ranking choice uses `goal:{"kind":"challengeLive","challengeMusicId":...,"difficulty":"expert"}`
with `metric:{"kind":"score"}` and the applicable held `eventIds`. `capabilities().eventMusicRanking` describes this
mapping. The verified client stores per-difficulty high scores and the maximum SoloScore for each challenge song;
the challenge-song ranking query is keyed by challengeMusicId, without difficulty. The recommendation maximizes
expected score on the selected song and difficulty. It does not predict a server rank, combine different songs,
or treat event-point accumulation as a song-ranking score.
This mapping describes the verified challenge-song route. It does not infer the semantics of newer master-data
`isMusicRankingDisabled` / `isTotalMusicRankingDisabled` fields absent from the verified native MasterEvent schema.
Accuracy is a deterministic declared play: Greats are spread evenly over judged notes, then the Just fraction is
applied to remaining Just-eligible notes. It is not a distribution of human errors. Gekisou-off goals require Just 0.
In a live with an active LUCK range, a play with Great judgements (a Great accuracy, pattern or stream) returns
`Unsupported` when a team of the candidate domain holds a judgement conversion that can change those Greats, and
`capabilities().luckGreatConversions` is false. Plays without Greats, and Great plays whose candidates hold no such
conversion, are supported.

Event requests accept `eventContext.resultClock` with `kind: played|skip`, `serverNowJstTicks`, and nullable
`liveStartJstTicks` for a played live. Ticks remain 64-bit integers in the raw JSON text.
`room` supplies the Battle/Arena score aggregation policy.
Only Challenge and power with `eventParameter:true` read event IDs for power bonuses.

Answers use status `ok`, `incomplete`, `invalid`, or `failed`; input issues never masquerade as an empty successful
search. An `ok` result has `optimality.proven` only when the underlying search proves its canonical Top-K.
Timeout and unresolved-overlap results keep `proven:false`. `value.exact` is a true expectation fraction or null;
`value.interval` contains certified lower/upper endpoints as exact binary rational fractions. Its integer `score`
is a downward-rounded display bound when an exact expectation is unavailable. Non-score objectives use the same
contract under `value.payoff`. `rankCertified` reports whether that team's displayed rank has been established.
Final deterministic played-live teams include 120 scores and their order statistics. Lottery intervals and progress
omit unavailable exact order scores. A certified rank does not claim that its expectation is known as an exact fraction.

Each progress callback is a complete answer with `final:false`. `recommend` returns `final:true` and is synchronous;
run it in a Worker and terminate that Worker to cancel. Progress and final answers include the account scope but no
ignored identity fields. Telemetry reports WebAssembly linear memory; `memoryBudgetBytes:null` means no configured
budget is being claimed.

Validation includes synthetic account parsing, structured error/privacy checks, actual account-to-search results,
and native/WASM transport comparison. Generate the transport corpus with:

```sh
OURNOTES_ACCOUNT_CORPUS=$PWD/target/account-corpus cargo test --release --locked -p ournotes-search --test adapter_fixture_export export_account_transport_corpus -- --ignored --exact
node tools/search-harness/account-wasm.cjs target/recommend-node/ournotes_recommend_wasm.js target/account-corpus
```

The Node comparison checks dataset identity, byte and legacy-text construction, invalid UTF-8, full progress schema,
structured missing facts, and native/WASM results. Timing and platform memory telemetry are excluded from equality.
