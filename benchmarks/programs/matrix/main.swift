let n = 400
func make(_ seed: Int) -> [[Double]] {
    (0..<n).map { i in (0..<n).map { j in Double((i * seed + j) % 10) } }
}

let a = make(3)
let b = make(7)
var c = [[Double]](repeating: [Double](repeating: 0, count: n), count: n)
for i in 0..<n {
    for k in 0..<n {
        for j in 0..<n { c[i][j] += a[i][k] * b[k][j] }
    }
}
print(c[0][0], c[n - 1][n - 1], c.reduce(0) { $0 + $1.reduce(0, +) })
