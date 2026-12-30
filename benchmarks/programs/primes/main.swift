func isPrime(_ n: Int) -> Bool {
    var d = 2
    while d * d <= n {
        if n % d == 0 { return false }
        d += 1
    }
    return true
}

var count = 0
for n in 2..<1_000_000 {
    if isPrime(n) { count += 1 }
}
print(count)
