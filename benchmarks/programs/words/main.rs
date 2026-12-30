use std::collections::HashMap;

fn main() {
    let mut count: HashMap<String, i64> = HashMap::new();
    let mut r: i64 = 42;
    for _ in 0..2000000 {
        r = (r * 1103515245 + 12345) % 2147483648;
        *count.entry(format!("w{}", r % 50000)).or_insert(0) += 1;
    }
    let mut words: Vec<&String> = count.keys().collect();
    words.sort();
    println!("{} {} {}", words.len(), count[words[0]], count[words[49999]]);
}
