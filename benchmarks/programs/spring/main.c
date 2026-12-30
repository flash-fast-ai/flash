#include <stdint.h>
#include <stdio.h>

typedef struct {
    double pos, vel;
} Body;

static Body step(Body b, double dt) {
    double vel = b.vel - b.pos * dt;
    return (Body){b.pos + vel * dt, vel};
}

int main(void) {
    Body b = {1, 0};
    for (int i = 0; i < 20000000; i++) b = step(b, 0.001);
    printf("%lld\n", (long long)(b.pos * 1e6));
}
