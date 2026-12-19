# Agent page reads

Measured 2026-12-19 on x86_64, 96 CPUs, Linux 6.12.63+deb13-amd64: Cua Driver 0.77.0, its release's binary (SHA-256 d78d0ab9e28a) and the pinned one the sessions' agent image (sha256:448fb9e4a591) carries (SHA-256 57e61c5b7c3e), each under the agent's limits; 4 turns of 3 timed reads for each driver and page.

| posts | elements | release, first piece: median (p95) | patched, first piece: median (p95) | through the admin | speedup | whole page: release, patched | same whole page | failed reads |
|---|---|---|---|---|---|---|---|---|
| 50 | 1162 | 4.40 s (4.69 s) | 0.27 s (0.31 s) | 0.31 s (0.38 s) | 16.2x | 4.58 s, 0.41 s | yes (4 pieces) | 0 |
| 100 | 2312 | 8.83 s (8.87 s) | 0.54 s (0.58 s) | 0.54 s (0.55 s) | 16.5x | 9.16 s, 0.98 s | yes (8 pieces) | 0 |
| 200 | 4612 | 19.14 s (24.38 s) | 1.31 s (2.05 s) | 1.23 s (1.27 s) | 14.6x | 20.48 s, 2.73 s | yes (16 pieces) | 0 |
| 400 | 9212 | 36.50 s (42.78 s) | 2.50 s (2.98 s) | 2.39 s (2.39 s) | 14.6x | 41.05 s, 6.91 s | yes (31 pieces) | 0 |
