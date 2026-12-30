#include <cstdint>
#include <iostream>

struct Body {
    double pos, vel;
};

static Body step(Body b, double dt) {
    double vel = b.vel - b.pos * dt;
    return {b.pos + vel * dt, vel};
}

int main() {
    Body b{1, 0};
    for (int i = 0; i < 20000000; i++) b = step(b, 0.001);
    std::cout << int64_t(b.pos * 1e6) << '\n';
}
