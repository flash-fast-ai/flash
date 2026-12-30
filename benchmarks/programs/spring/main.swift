struct Body {
    var pos, vel: Double
}

func step(_ b: Body, _ dt: Double) -> Body {
    let vel = b.vel - b.pos * dt
    return Body(pos: b.pos + vel * dt, vel: vel)
}

var b = Body(pos: 1, vel: 0)
for _ in 0..<20_000_000 { b = step(b, 0.001) }
print(Int(b.pos * 1e6))
