record Body(double pos, double vel) {}

Body step(Body b, double dt) {
    double vel = b.vel - b.pos * dt;
    return new Body(b.pos + vel * dt, vel);
}

void main() {
    Body b = new Body(1, 0);
    for (int i = 0; i < 20_000_000; i++) b = step(b, 0.001);
    IO.println((long) (b.pos * 1e6));
}
