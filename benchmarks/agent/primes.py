def is_prime(n):
    d = 2
    while d * d <= n:
        if n % d == 0:
            return False
        d += 1
    return True

print(sum(is_prime(n) for n in range(2, 300000)))
