package main

import "fmt"

const n = 400

func make2(seed int) [][]float64 {
	m := make([][]float64, n)
	for i := range m {
		m[i] = make([]float64, n)
		for j := range m[i] {
			m[i][j] = float64((i*seed + j) % 10)
		}
	}
	return m
}

func main() {
	a, b, c := make2(3), make2(7), make2(0)
	for i := range c {
		for j := range c[i] {
			c[i][j] = 0
		}
	}
	for i := 0; i < n; i++ {
		for k := 0; k < n; k++ {
			for j := 0; j < n; j++ {
				c[i][j] += float64(a[i][k] * b[k][j])
			}
		}
	}
	sum := 0.0
	for _, row := range c {
		for _, x := range row {
			sum += x
		}
	}
	fmt.Printf("%.1f %.1f %.1f\n", c[0][0], c[n-1][n-1], sum)
}
