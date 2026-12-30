# FLASH next to Blood

[Blood](https://github.com/anomalyco/blood) is another compiled language made for AI agents. Its site
publishes many tests; this folder repeats the ones that FLASH can take part in.

| Test | What it does | Blood program |
|---|---|---|
| nbody, spectral-norm, fannkuch-redux, mandelbrot, binary-trees | the five kernels, at Blood's sizes | theirs, unchanged |
| orders | reads 17 MB of JSON, filters and adds up | ours |
| search | prints the lines of a 45 MB log that contain a text | ours |
| regex | finds all matches of a pattern in that log | ours, with Blood's `regex` package |
| floats | reads 2 million numbers made by Blood's generator | ours |

The programs we wrote in Blood are plain ones, checked for equal output. Someone who knows Blood
better may write faster ones. FLASH programs keep their checks for overflow and list indexes, except
where the compiler proves that they cannot fail; C has none.

**What to make of it.** In nbody and mandelbrot, FLASH, Blood and C do the same arithmetic and take the
same time. A program that works on two points of mandelbrot at once would be faster in all three
languages, so it would say nothing about them. In spectral-norm the gain comes from joining four rounds of the outer
loop, which FLASH asks LLVM for (`-unroll-and-jam`) and can allow because it knows that the lists do not
overlap. In nbody the FLASH program keeps the five bodies in variables, as Blood's copies its arrays to
local ones. In orders, FLASH builds only the members of the JSON that the program can look at, and still
checks all of it. How: [ADR 0011](../../docs/adr/0011-less-work.md).

An earlier version of this page had FLASH behind Blood in eight of the nine tests.

**Not repeated, because FLASH cannot do it:** zlib, brotli, zstd and lz4, image formats,
WebAssembly, HTTP servers, SQL, tree-sitter. Blood has libraries for these; that is a clear advantage of
Blood. Its results against ripgrep, simdjson and others are on its own site and were not
checked here.
