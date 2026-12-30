# Benchmarks

```sh
cargo build --release
python3 benchmarks/run.py > benchmarks/RESULTS.md
```

Close other programs first. A run takes about a minute.

## Method

- Every program uses the same algorithm and 64-bit integers, and must print the same output in every
  language before anything is measured.
- Full optimization for each compiler. Programs are timed one at a time, including process start.
- "Edit to output" changes the text that `hello` prints, then runs it the way each tool does during
  development. FLASH, Go, Java and Python have one command for this; the others compile, then run.
- Fused multiply-add is off for C, C++ and Go, so that all languages compute the same floats.
- Source size ignores comments, blank lines and indentation. "Type names" counts built-in type names
  and struct names in the text.

## Limits

- Seven small programs written by the authors of FLASH. They do not represent real software.
- The languages do not give the same guarantees. FLASH, Swift and checked Rust stop on overflow; C and
  C++ have undefined behavior; Go, Java and default Rust wrap around; Python has big integers.
- Java time includes starting and warming up the JVM.
- `words` (text and maps) and `matrix` (nested lists) are not written in C or Java. `words` compares
  the languages' own hash maps and number formatting as much as their compilers.
- Compile time and edit to output are for one tiny file. The very first FLASH build on a computer also
  compiles its C runtime, which takes over a second and is not in these numbers.
- Not measured: memory, incremental builds, threads, networking, readability, cognitive complexity.
  FLASH lacks the features for most of these, and the last two need people, not a script.
