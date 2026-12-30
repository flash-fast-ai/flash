const N: usize = 400;

fn make(seed: usize) -> Vec<Vec<f64>> {
    (0..N).map(|i| (0..N).map(|j| ((i * seed + j) % 10) as f64).collect()).collect()
}

fn main() {
    let (a, b) = (make(3), make(7));
    let mut c = vec![vec![0.0; N]; N];
    for i in 0..N {
        for k in 0..N {
            for j in 0..N {
                c[i][j] += a[i][k] * b[k][j];
            }
        }
    }
    let sum: f64 = c.iter().flatten().sum();
    println!("{:?} {:?} {:?}", c[0][0], c[N - 1][N - 1], sum);
}
