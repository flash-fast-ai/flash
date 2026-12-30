import json
from collections import defaultdict

with open("data/orders.json") as f:
    orders = json.load(f)
totals = defaultdict(float)
for o in orders:
    if o["paid"]:
        totals[o["customer"]] += o["price"] * o["qty"]
for name, total in sorted(totals.items(), key=lambda t: -t[1])[:3]:
    print(f"{name}: {total:.2f}")
