# Relay Yard: FLX-027 exercise protocol

Status: pre-freeze design, not an executed game or acceptance result. The host
qualification and author endpoint must be delivered before recorded authoring.
FLX-027 owns this example and its evidence; it does not add native host code.

The game is a small elevated-view 3D arena. The training courtyard teaches
movement, aiming, attacking a target and collecting a relay cell. Completing
those objectives opens the gate to a visibly distinct combat arena. Two bounded
enemies patrol, chase and attack. A healing pickup supports recovery. Defeating
both enemies wins; reaching zero health loses. Restart creates a new run.

## Freeze prerequisites

Record an explicit qualification receipt for the composed FLX-019 production
Rapier/asset provider and FLX-020 authenticated external authoring routes.
Provider-body unit fixtures alone do not qualify checkpoint/restore/fork of the
complete game. Run the shared production fixtures and the composed-world
scenario. Check the installed executable's actual capabilities, not old docs.

Before writing executable game source, retain:

- Qualified source ancestry, clean source identities, build command, target,
  profile, toolchain and lockfiles; binary SHA-256, native identity and API catalog.
- Production provider/profile/configuration and asset import options, including
  excluded device/playback/texture state and the exact supported fork profile.
- Exact executable path and launch command, PID and creation time, executable
  digest before/after, and startup capability response.
- An operational authenticated endpoint, safe credential-file references, the
  local client protocol, a private workspace for each author and a shared target.
- A cargo/rustc tripwire plus observation adequate to detect direct launches,
  with retained start/stop times. Empty PATH alone does not detect absolute paths.
- Private native-desktop harness instructions. Never switch desktops, open a
  visible native window or use computer/browser UI automation.

Qualification gaps found during source review are retained separately in
`flx-work/evidence/FLX-027`. A capability added after freeze requires a new
qualified binary and a new exercise; it cannot be folded into the recorded run.

## Source and resource ownership

The accepted host admits one source document. `game.fluxr` will contain readable
current `fluxr 1` records and small named helpers, with exactly `game_init` and
`game_frame` entry signatures. Logical subsystems are helpers, not an invented
multi-module loader. Scene manifests describe authored data and its consuming
checked helpers; changes become active through the accepted publication route.

The player handle survives the training-to-combat transition. Each scene owns a
bounded list of floor/wall/target/enemy/pickup handles. Transition destroys the
outgoing scene handles, creates the incoming scene and teleports the player to
a nonpenetrating spawn. Health, score, aiming direction and inventory survive.
Old scene handles must reject; new handles must be fresh. Restart recreates the
player and scene and advances a run counter. Collision always uses real Rapier
static boxes and a kinematic capsule, not checked coordinate clamping.

State will expose scene, mode, run, tick, health, score, inventory, training
objectives, aim direction, attack cooldown, player handle/position, scene-owned
handles, enemy handles/health/behavior timers, pickup status and committed cue
counts. Explicit schema paths mark only actual entity/asset/ticket references.
Counters that happen to equal a handle remain ordinary counters. Checkpoint
schemas and manifest `state_entities` must match the final admitted state.

All gameplay tuning remains checked: movement distance per tick, aim selection,
attack range/cooldown/damage, enemy patrol/chase/attack, healing, objectives,
transition, victory/defeat and restart. Use four bounded input channels for
movement X/Z, aim and action; record the exact channel encoding in the final
README. Physical input routing must be qualified before claiming manual play.
No test-only teleport, damage setter or alternate gameplay implementation.

Assets are small rigid art and a short licensed cue. Prefer authored simple
geometry, or reuse native fixtures only with their exact license and provenance.
Successful publication must affect actual presentation/game use. Merely storing
a CPU binding or changing an unused file is insufficient. UI may use primitives
for health, enemy status, objectives, aim and terminal state; any text renderer
capability must already exist in the frozen host.

## Independent gameplay scenarios

Run all cases through the real endpoint and checked game. The Python driver may
encode inputs, issue/poll requests, retain receipts and independently grade state;
it must not implement gameplay, a provider, migration, world state or a scheduler.
Poll to terminal status, retain exact partial progress/faults, release tickets,
and refresh pins after controls/publications. Use bounded batches (at most the
negotiated 128 ticks and aggregate VM/output limits), never assume a sleep ticks.

1. Move from courtyard spawn to a declared region. Check authoritative entity
   coordinates and a positive movement objective, not only an authored flag.
2. Push against a real wall for enough ticks to cross its plane without collision.
   Check bounded final position and no penetration; also verify tangential motion.
3. Aim away and attack: no target damage. Aim at the target, approach within range
   and attack: health decreases, cooldown prevents immediate repeat, target dies.
4. Approach and consume the relay pickup once. Inventory/objective changes;
   repeated idle/interaction cannot consume it twice.
5. Attempt the locked gate before objectives: stay in training. Complete the
   objectives and enter it: combat scene, preserved player state, fresh scene
   handles and invalid outgoing handles.
6. Observe patrol, then approach an enemy: chase and attack; health decreases
   only within declared range/cooldown. A wall must prevent impossible movement.
7. Take the healing pickup after damage: bounded health increase, single consume.
8. Defeat both enemies with aimed attacks: victory, no further incoming damage.
9. In a separate fresh run, deliberately take attacks without fighting: defeat.
   Movement/attack cannot revive a defeated run. Restart returns to a playable
   courtyard with baseline health/objectives and fresh handles.
10. Replay from the pinned initial source/assets/seed/configuration twice. Compare
    semantic tick hashes and meaningful state/physics predicates. No image tests.

Each trace records source/asset/host identity, complete inputs, per-tick hashes,
state/physics observations, expected predicates and actual results. Include a
deliberately false assertion and a deliberately unsuccessful gameplay attempt.
Do not silently remove failed runs. Render the same game and manually review a
few useful original product captures on the qualified private graphics backend.
Automated checks may assert render/pass/state/layout/visibility contracts only.

## Reload, migration, rejection and rollback

Keep one host PID and unchanged binary throughout. Record each exact request,
response, context, timing and observed route. Prepare off the active revision,
then publish using the original host-issued artifact and complete expected pin.

- Compatible speed patch: preserve player health/inventory/location and native
  colliders; independently measure a changed distance under identical inputs.
- Enemy patch: change a bounded chase/attack parameter; observe new behavior.
- Scene placement patch: recreate scene-owned geometry through checked logic and
  valid handles; verify its collider and draw intent both use the new placement.
- Asset replacement: import, await real readiness, publish at a safe boundary,
  use the new generation, and retain an old pin/checkpoint to test isolation.
- Explicit schema migration: add a meaningful state field, preserving declared
  player/native/asset state under an explicit from/to schema. Test a failing
  migration on the current boundary state and compare the entire retained pin,
  gameplay/physics projection and asset identity before/after rejection.
- Invalid source: retain diagnostic and exact failed body; observe old behavior.
- Stale publication: two valid artifacts from one base; accept one, reject the
  other explicitly. Recapture, rebase and revalidate the loser; never relabel it.
- Checkpoint/rollback: move, consume a pickup and mutate the world after capture;
  rollback restores declared logical/production-provider state with fresh handles.
  Already emitted audio/device effects are excluded and must not be replayed.

## Four actual authors

The coordinator allocates the real author sessions. Do not start substitute
threads, scripted personas, extra chats or background agents. Announce readiness
only after the frozen game baseline and endpoint/workspaces are operational.
Supply safe capability references, never raw credentials in prompts or evidence.

All authors start from the same recorded, checkpointed baseline with real
nonempty physics and used semantic assets. Each owns one private fork and its
workspace; the coordinator is the sole writer to the tracked final example.
Each author must issue their own authenticated source, input, step, inspection,
assertion, preparation and publication requests against their real world.

| Author | Exclusive first scope | Independent success evidence |
| --- | --- | --- |
| movement | `player_speed`, aim/camera helpers | movement distance, wall stop, aim direction and health preservation |
| combat | attack/cooldown/heal helpers | miss/hit/cooldown, single pickup, win/lose |
| enemies | patrol/chase/attack helpers | bounded patrol, chase threshold, damage interval |
| scene/assets | layout/draw helpers and licensed replacement | collision/placement agreement and actual new asset use |

Keep signatures/state schema stable during compatible composition. Publish the
four successful independent changes serially to the shared target through fresh
authorized captures. A dedicated deliberate overlap has movement and combat
prepare different bodies for `player_speed` from the exact same shared base.
Accept movement first; combat's original artifact must conflict while preserving
the winner. Combat then recaptures and rebases its intended compatible change.
Run independent final scenarios after each accepted change and after all compose.

The coordinator records a start barrier and completion barrier. At least four
actual sessions must have overlapping active intervals and submit requests while
the others are active; serialized author completion is not concurrent evidence.
Record real session identity, prompt, source/context, checks, exact edits, failed
attempts, conflict, acceptance and final per-world projections. Mutating each fork
must leave every other fork's inspected state/physics/assets unchanged. Include
an unauthorized cross-world request. Distinguish the driver from actual authors.

## Completion

Every mandatory numbered criterion requires retained execution evidence. Missing
freeze, real-author, sound/asset, graphics or production-provider evidence stays
blocked. No broad performance claim follows from iteration latency. Retain the
final source and command/results, review the final committed diff, run repository
completion hooks and submit the whole qualified ancestry through the paired gate.
