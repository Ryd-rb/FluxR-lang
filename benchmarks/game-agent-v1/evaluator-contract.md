The independent coordinator holds the raw 32-byte seed with public SHA256
eb5fa93630dcd669e753a6d8e1db11717a6e964736fe4291894c2964495e460b.
It is never written to an author environment or candidate guest. The seed and
all expected observations stay outside both candidate mounts. This contract
and participant prompt are hashed by the public preregistration seal.

Before dispatch, record actual participant/chat identities, model/effort and
experience mapping P1..P4 privately. Public schedule uses the low bit of the last
commitment hex digit: odd means multi first, even single first. The commitment
is odd: wave 1 T1 multi cold then T2 single cold; wave 2 T3 single warm then T4
multi warm. Dispatch can overlap within each wave, with separate equally capped
guest containers. Record actual dispatch/service order and shared controller
contention; do not claim independent hardware. Swap multi roles in wave 2.

Freeze hidden plan derivation before dispatch: HMAC-SHA256(seed,
ASCII("FLX-028/" + trial_id)) provides bytes b. Hidden initial probes use
n = 6 + b[0] % 7 forward x ticks, n backward x ticks, then
m = 2 + b[1] % 5 positive z ticks and m negative z ticks; release inputs for
one tick between direction changes. All input channels use the existing arena
snapshot contract. Then perform the existing trusted Game.enter_combat.
Before the FIRST Game.finish_combat, execute up to 12 batches of 12 neutral
ticks until 1 <= health <= 6, and require that bound. This creates an uncapped
pickup observation that distinguishes the requested heal3 from heal2/heal4.
Then perform Game.finish_combat, recording its actual bounded input batches as
private replay steps. Restart through action=-1, release it, then use the
existing lose_restart inputs and predicates, except that the restart counter
must equal prior_run + 1 (observe prior_run immediately before the final
restart), and held restart input must leave that incremented counter unchanged.
The original helper's absolute run==1 predicate applies only to a fresh run;
this preregistered sequence already restarted after victory.
The reference uses the EXACT requested checked
bodies (camera half-follow/fov1.05, enemy interval24, heal3, cooldown14, speed.20)
and the fixed audio replacement. It must complete its independent gameplay
assertions before the held-out expectation can be valid. If the reference is
unsuitable, block the live grade; retain failure without changing tasks after
observing candidates. No arbitrary native Rust candidate/control is permitted.

Reference and candidate run the same exact packaged host, fixed-step profile,
resource limits, setup and publication barriers. Reference candidates are
trusted evaluator fixtures labelled trusted_reference and excluded from live
agent numerators. Expected state/scene/entity observations are recorded at
every bounded batch boundary. Normalize only fresh entity handle identities
using state handle slots/entity logical IDs; never remove gameplay values,
camera parameters, positions, health, cooldowns or resource generations to make
a mismatch pass. Expected replay data stays controller-side; send only input
snapshots to the guest AFTER immutable candidate submission. Do not mount the
oracle, assertions, transcripts, seed, checkout or credentials into the guest.

Independent coverage must identify actual samples of all six obligations:
camera scene commands, enemy melee cooldown interval, health pickup with
three-health/cap behavior, attack cooldown14, state preservation and first
affected tick, asset7 publication receipt, and the induced stale conflict plus
successful rebase. No coverage means incomplete, even if all sampled outputs
match. The grader must bind execution hash, seal, trial, exact submission
hashes, host/native identity and last observed world/tick/revision. Expected
outputs must not be copied from candidate outputs or candidate claims.

The trusted controller may use bench_game_agents.Session and the existing
Game driver via an evaluator-owned adapter; Game contains ordinary input
routes, not an outcome oracle. The private plan accepted by collect() has only
{"steps":[{"ticks":1..128,"input":<bounded game InputSnapshot>},...]}, at most
128 batches/4096 ticks. It contains no executable expressions or script path.
Independent grade_game_execution() compares protected expected normalized
samples with immutable candidate observations and requires explicit coverage.

Record fixture/reference and real author episodes separately. Keep every
scheduled trial, rejection, failed run, timeout, cancellation, retry and manual
intervention. Two submission attempts per role maximum; 1200 aggregate author
seconds (single1200; two600 each), 180 execution seconds per guest attempt,
2 CPUs, 2 GiB. Resource provisioning is timed separately, queue time belongs
in full elapsed episode. Missing exact usage, tokenizer, CPU/native ticket
timings or process counters remain null/unknown. Never substitute static source
tokens for actual provider usage. Four suites do not support causal speedup,
universal token ratio or a latency distribution for an unobserved device frame.
