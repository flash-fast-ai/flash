var count: [String: Int] = [:]
var r = 42
for _ in 0..<2000000 {
    r = (r * 1103515245 + 12345) % 2147483648
    count["w\(r % 50000)", default: 0] += 1
}
let words = count.keys.sorted()
print(words.count, count[words[0]]!, count[words[49999]]!)
