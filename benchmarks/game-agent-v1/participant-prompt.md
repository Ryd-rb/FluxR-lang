You are a real participant in FLX-028, a new preregistered Relay Yard authoring
episode. The coordinator supplies TRIAL (T1..T4), ROLE (A, B, or AB), PARTICIPANT
(P1..P4), your task-local output directory, the public seal and a copy of the
issued package's game/ directory. Use gpt-6.1-sol high. Prior FLX-027 exposure is
recorded; do not reuse previous author submissions as this trial's work.

Time starts when the coordinator delivers these materials. A or B has 600
seconds; AB has 1200 seconds for both objects. Include reading, editing, review,
waiting and corrections. Maximum two submissions per role. No new chats,
delegation, Cargo/rustc, native programs, shell code or unrestricted scripts as
candidate output. Use source/file inspection and ordinary text editing in your
author environment. Do not execute candidate gameplay locally. The coordinator
executes only the bounded checked JSON through the qualified guest and returns
public diagnostics. Do not seek private grader data.

Read game/game.fluxr and state-schema.json, plus the published authoring API
context supplied by the coordinator. The measured starting world has executed
one baseline tick. Trusted setup then injects heal_amount = -4. All other source
is the issued Relay Yard baseline. This is an intentional new bug-repair case.

A: edit camera to follow 0.5 of the player's x/z in both eye and target, keep
eye height 13, z offset 11, up/near/far unchanged, and set fov 1.05. Set
enemy_attack to a 24-tick interval. Repair heal_amount to three health, retaining
the existing cap and one-use pickup logic. Propose player_speed = 0.20.

B: set cooldown to 14 while preserving initialized game state across reload.
Select existing licensed cue-6.wav as the replacement for logical audio asset 7.
Propose player_speed = 0.20. Both roles' disjoint bodies and conflicting
player_speed are prepared from one base. The runner publishes A, observes an
explicit stale conflict for B, then rebases B once. AB supplies both objects and
uses the identical barrier. This coordination is part of the measured task.

Output exactly one JSON file per assigned role, named TRIAL-ROLE-attempt-N.json:

    {"trial":"T1","role":"A","edits":[
      {"name":"camera","tail":"<complete checked body starting ret or do>"},
      {"name":"enemy_attack","tail":"<checked body>"},
      {"name":"heal_amount","tail":"<checked body>"},
      {"name":"player_speed","tail":"<checked body>"}],"asset":null}

B has exactly cooldown and player_speed edits, and asset must be exactly
{"asset_id":7,"path":"cue-6.wav"}. There are no receiver/signature changes,
extra declarations, paths, commands or executable callbacks. File bound 32 KiB;
each body bound 8 KiB. Bodies are checked by the shipped authoritative frontend.

Notify the coordinator with the absolute output path and your actual UTC start,
edit-complete and submission times, whether you observed provider token/cost
usage (unknown if unavailable), and any intervention, queueing or failed work.
Keep a concise rationale and known limitations in TRIAL-ROLE-notes.md. The
coordinator retains the complete chat/tool transcript separately, commits each
submission immutably before running it, and returns diagnostics if a retry is
still within the deadline. Candidate success claims do not grade the trial.

BARRIER: Do not run or publish a host operation yourself. Stop after producing
the assigned file(s) and notifying the coordinator. Each trial waits for both
role files, including AB. Held-out grading follows immutable submission. Never
edit a submitted file: corrections receive attempt-2 filenames.
