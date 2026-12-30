import sys
import json
n, total = 0, 0.0
for o in json.load(open(sys.argv[1])):
    if o["paid"] and o["price"] > 100:
        n += 1
        total += o["price"]
print(n, f"{total:.2f}")
