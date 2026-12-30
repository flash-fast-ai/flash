#include <cstdint>
#include <iostream>

static bool is_prime(int64_t n) {
    for (int64_t d = 2; d * d <= n; d++) {
        if (n % d == 0) return false;
    }
    return true;
}

int main() {
    int64_t count = 0;
    for (int64_t n = 2; n < 1000000; n++) {
        if (is_prime(n)) count++;
    }
    std::cout << count << '\n';
}
