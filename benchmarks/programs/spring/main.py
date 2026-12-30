from typing import NamedTuple

class Body(NamedTuple):
    pos: float
    vel: float

def step(b, dt):
    vel = b.vel - b.pos * dt
    return Body(b.pos + vel * dt, vel)

b = Body(1, 0)
for _ in range(20_000_000):
    b = step(b, 0.001)
print(int(b.pos * 1e6))
