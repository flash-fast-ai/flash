boolean is_prime(long n) {
    for (long d = 2; d * d <= n; d++) {
        if (n % d == 0) return false;
    }
    return true;
}

void main() {
    long count = 0;
    for (long n = 2; n < 1000000; n++) {
        if (is_prime(n)) count++;
    }
    IO.println(count);
}
