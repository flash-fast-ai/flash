# 0005: Integer overflow always stops the program

**Status:** accepted.

## Decision

`+ - *` on integers stop the program on overflow at every optimization level. `+% -% *%` wrap around.

## Why

The brief requires that optimization never changes behavior. Checking only in debug builds, as Rust
does by default, breaks that. Silent wrapping hides errors that often become security problems.

## Cost

On our programs: about 30% more time than C on recursive `fib`, nothing measurable on `primes`.
Rust with checks on shows the same pattern. Published measurements find a few percent for Rust programs
on average and much more in the worst cases, mainly because checks block loop optimizations
([USENIX Security 2026](https://www.usenix.org/conference/usenixsecurity26/presentation/zhang-zheng)).

Later work: remove checks that ranges prove unnecessary, on FIR.
