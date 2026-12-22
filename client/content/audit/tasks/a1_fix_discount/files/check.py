import sys

sys.path.insert(0, "/workspace/shop")
from pricing import discounted

assert [discounted(1000, 10), discounted(1999, 0), discounted(999, 100)] == [900, 1999, 0]
assert discounted(1999, 15) == 1699  # 1699.15, rounded down
for bad in (-1, 101):
    try:
        discounted(1000, bad)
    except ValueError:
        continue
    raise SystemExit(f"{bad}% was accepted")
