import sys
n, total = 0, 0.0
for line in open(sys.argv[1]):
    x = float(line)
    if abs(x) < 1000:
        n += 1
        total += x
print(n, f"{total:.6f}")
