# Relay Yard replay reference

The historical Windows x64 release host was built at
`25322c41e648092d11f99bd090945c7f3a5f9d46`. Its executable SHA-256 is
`30382f99689bf633307850878d17e00365268cf6cf23315de4be06e27ce74344`.
The native identity is `c87591514f7b3aa58711f9f4b63d76f0e468f51c6b87acb766751341c1cdd9ac`
and the checked game source SHA-256 is
`4f55ecb53e4156cca0d60f38a5d35e771d7b511ebbf30736d8c6cc7bf9a4658a`.

| Final sealed case | Ticks reproduced | Independent outcome |
| --- | ---: | --- |
| Victory | 296 | training objectives, transition/fresh scene handles, healing, both enemies defeated, terminal damage suppressed |
| Defeat/restart | 428 | deliberate death, no implicit revival, fresh playable run and held-restart latch |
| Cover occlusion | 314 | real cover separates actors within weapon range, blocks aimed shots, and prevents out-of-range melee damage |

All three complete recorded input streams replay with every semantic tick hash
and final outcome equal. Separate checks cover native wall stop/slide, normalized
diagonal movement, aim misses/edges, single-use pickup, intentionally false
assertions and a 73-tick duplicate replay. Rejected source, stale publication,
failing migration, successful explicit schema migration and logical rollback
preserve the declared state/native contracts. The existing shared production
physics/asset fixture binary passed all four cases against actual providers.

The [input traces](tests/traces) accompany the game. Use the
[game qualification guide](../../../docs/game-qualification-v1.md) to replay
the original artifact or check a newly compiled host against the canonical
gameplay results. Render and audio device execution are separate checks.
The traces cover recorded input on Windows x64. Human keyboard play, handheld
input and cross-platform deterministic physics remain unqualified.
