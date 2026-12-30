# FLASH memory model

**Status:** implemented, except where a section says "planned".
Reasons and alternatives: [ADR 0004](../docs/adr/0004-value-semantics.md).

## The rule

Every variable owns its value. No change to one variable is ever visible through another, except
through a `mut` parameter while the call runs.

```flash
struct Team: name: str, members: [str]

mut a = Team("red", ["Ann"])
let b = a
a.members.push("Bob")
print(a.members.len, b.members.len)    # 2 1
```

There are no references that can be stored, so there are no lifetimes to write and nothing dangles.

## How it works

Text, lists, maps and json live on the heap with a reference count. Assigning or passing one copies a
pointer and counts it. A value is copied only when it is changed while something else still holds it
("copy on write"). A count of one means it can be changed in place, so building a list with `push` or
updating a map in a loop does not copy. Where nothing in a loop can share a list again, the count is checked
once before the loop; if the list is shared then, it is copied there, even if the loop never changes it.

Memory is freed as soon as the last holder is gone. There is no garbage collector and no pause, other
than the time it takes to free a large value. The runtime keeps freed
blocks of up to 256 bytes for later values ([ADR 0009](../docs/adr/0009-small-blocks.md)).

**Cycles cannot exist:** a value can only contain values that were complete before it. So counting
frees everything. The test suite checks that each program ends with no heap objects left.

## Parameters

A parameter is read-only and does not change the count: the caller holds the value during the call.

A `mut` parameter is the caller's variable itself. The call must say so with `mut`, except for the
receiver in `x.f()`. Two `mut` arguments of one call must be different variables (`E0210`).

```flash
fn add_all(mut into, from) => for x in from => into.push(x)

mut xs = [1]
add_all(mut xs, [2, 3])
xs.add_all([4])
print(xs)
```

## Loops

`for x in xs` goes over the value that `xs` had at the start. Changing `xs` in the body is allowed and
does not affect the loop.

## Function values

A function value such as `x => x + n` can only be passed to a function, not stored or returned. It may
read and change the variables around it. It cannot outlive them, so this is always safe. It is expanded
where it is called and allocates nothing.

## What a program can still do wrong

- Use a lot of memory, or run out of it: this stops the program with a message.
- Recurse without end: this stops the program with `panic: stack overflow`.
- Free a very deeply nested json value: this uses stack in proportion to the depth.

## Costs

- Taking a copy of text, a list or a map changes a count; `[T]` of plain numbers has no per-element cost.
- A copy that is then changed costs a full copy, at a place that is not marked in the source.
- A struct cannot hold a reference to data owned elsewhere. Graphs and caches use indexes or map keys.

## Planned: threads

Counts are not atomic, so values cannot be shared between threads as they are. Tasks will receive their
own copies or exclusive access.

## Planned: unsafe code

Raw pointers and calls to C, only inside `unsafe` functions and blocks.
