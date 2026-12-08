# Agent page reads

Measured 2026-12-08 on x86_64, 96 CPUs, Linux 6.12.63+deb13-amd64: Cua Driver 0.73.4, its release's binary (SHA-256 434752af0af9) and the pinned one the sessions' agent image (sha256:4438c1f18ba7) carries (SHA-256 3f18160f587d), each under the agent's limits; 4 turns of 3 timed reads for each driver and page.

| posts | elements | release, first piece: median (p95) | patched, first piece: median (p95) | through the admin | speedup | whole page: release, patched | same whole page | failed reads |
|---|---|---|---|---|---|---|---|---|
| 50 | 1162 | 4.61 s (4.81 s) | 0.30 s (0.35 s) | 0.29 s (0.31 s) | 15.4x | 4.76 s, 0.45 s | yes (4 pieces) | 0 |
| 100 | 2312 | 9.36 s (9.60 s) | 0.60 s (0.65 s) | 0.61 s (0.63 s) | 15.6x | 9.84 s, 1.07 s | yes (8 pieces) | 0 |
| 200 | 4612 | 19.35 s (19.97 s) | 1.34 s (1.60 s) | 1.17 s (1.23 s) | 14.5x | 20.44 s, 2.70 s | yes (16 pieces) | 0 |
| 400 | 9212 | 39.12 s (39.68 s) | 2.65 s (3.18 s) | 2.63 s (2.73 s) | 14.7x | 44.70 s, 7.97 s | yes (31 pieces) | 0 |
