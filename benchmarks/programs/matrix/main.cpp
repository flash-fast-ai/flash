#include <cstdio>
#include <vector>

using Matrix = std::vector<std::vector<double>>;
const int n = 400;

Matrix make(int seed) {
    Matrix m(n, std::vector<double>(n));
    for (int i = 0; i < n; i++)
        for (int j = 0; j < n; j++) m[i][j] = (i * seed + j) % 10;
    return m;
}

int main() {
    Matrix a = make(3), b = make(7), c(n, std::vector<double>(n));
    for (int i = 0; i < n; i++)
        for (int k = 0; k < n; k++)
            for (int j = 0; j < n; j++) c[i][j] += a[i][k] * b[k][j];
    double sum = 0;
    for (auto& row : c)
        for (double x : row) sum += x;
    printf("%.1f %.1f %.1f\n", c[0][0], c[n - 1][n - 1], sum);
}
