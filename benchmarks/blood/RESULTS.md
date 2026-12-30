# FLASH next to Blood

Written by `benchmarks/blood/run.py`; see [README.md](README.md).

- Apple M3 Max, macOS-27.2.1-arm64-arm-64bit; load average 3.9 at the start
- flash 0.2.0; blood 0.0.27 (#fcb6d629, store vintage #b6a0044a)
- Apple clang version 21.0.0 (clang-2100.3.34.2); Python 3.12.6
- Milliseconds for the whole program, median of 15 rounds after one that does not count;
  Python ran the first five once and the others 3 times. All outputs are identical.
- The last column is Blood's time divided by FLASH's. Under 2% apart counts as level.

| Test | FLASH | Blood | C | Python | Faster |
|---|--:|--:|--:|--:|---|
| nbody | 118.1 | 118.8 | 117.9 | 12,484 | level, 1.01× |
| spectral-norm | 76.0 | 166.5 | 167.6 | 25,630 | FLASH, 2.19× |
| fannkuch-redux | 145.3 | 149.2 | 175.5 | 2,934 | FLASH, 1.03× |
| mandelbrot | 684.8 | 683.2 | 680.5 | 61,124 | level, 1.00× |
| binary-trees | 79.8 | 94.1 | 247.9 | 922.2 | FLASH, 1.18× |
| orders | 21.3 | 22.0 | – | 171.6 | FLASH, 1.03× |
| search | 27.7 | 70.9 | – | 91.6 | FLASH, 2.56× |
| regex | 27.3 | 30.1 | – | 278.4 | FLASH, 1.10× |
| floats | 44.5 | 45.0 | – | 521.4 | level, 1.01× |

Executables: FLASH 53–89 kB, Blood 185–864 kB.
