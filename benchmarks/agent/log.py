from collections import Counter

count = Counter()
slow = 0
with open("data/server.log") as f:
    for line in f:
        _, _, _, code, ms = line.split()
        count[code] += 1
        slow = max(slow, int(ms.removesuffix("ms")))
for code in sorted(count):
    print(code, count[code])
print("slowest", slow)
