struct Body {
    pos: f64,
    vel: f64,
}

fn step(b: Body, dt: f64) -> Body {
    let vel = b.vel - b.pos * dt;
    Body { pos: b.pos + vel * dt, vel }
}

fn main() {
    let mut b = Body { pos: 1.0, vel: 0.0 };
    for _ in 0..20_000_000 {
        b = step(b, 0.001);
    }
    println!("{}", (b.pos * 1e6) as i64);
}
