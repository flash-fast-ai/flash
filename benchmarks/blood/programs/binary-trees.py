import sys


def make(d):
    return (None, None) if d == 0 else (make(d - 1), make(d - 1))


def count(t):
    return 1 if t[0] is None else 1 + count(t[0]) + count(t[1])


n = max(6, int(sys.argv[1]) if len(sys.argv) > 1 else 16)
print(f"stretch tree of depth {n + 1}\t check: {count(make(n + 1))}")
long = make(n)
for d in range(4, n + 1, 2):
    times = 1 << (n - d + 4)
    print(f"{times}\t trees of depth {d}\t check: {sum(count(make(d)) for _ in range(times))}")
print(f"long lived tree of depth {n}\t check: {count(long)}")
