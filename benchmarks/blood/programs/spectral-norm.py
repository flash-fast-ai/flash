import sys
from math import sqrt


def times(u):
    n = range(len(u))
    return [sum([x / ((i + j) * (i + j + 1) // 2 + i + 1) for j, x in enumerate(u)]) for i in n]


def times_t(u):
    n = range(len(u))
    return [sum([x / ((i + j) * (i + j + 1) // 2 + j + 1) for j, x in enumerate(u)]) for i in n]


n = int(sys.argv[1]) if len(sys.argv) > 1 else 2500
u = [1.0] * n
for _ in range(10):
    v = times_t(times(u))
    u = times_t(times(v))
print(f"{sqrt(sum(a * b for a, b in zip(u, v)) / sum(b * b for b in v)):.9f}")
