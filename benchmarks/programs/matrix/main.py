n = 400

def make(seed):
    return [[float((i * seed + j) % 10) for j in range(n)] for i in range(n)]

a = make(3)
b = make(7)
c = [[0.0] * n for _ in range(n)]
for i in range(n):
    for k in range(n):
        for j in range(n):
            c[i][j] += a[i][k] * b[k][j]
print(c[0][0], c[n - 1][n - 1], sum(sum(row) for row in c))
