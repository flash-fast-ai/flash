fn is_prime(n: i64) -> bool {
    let mut d = 2;
    while d * d <= n {
        if n % d == 0 {
            return false;
        }
        d += 1;
    }
    true
}

fn main() {
    let mut count = 0;
    for n in 2..1_000_000 {
        if is_prime(n) {
            count += 1;
        }
    }
    println!("{count}");
}
