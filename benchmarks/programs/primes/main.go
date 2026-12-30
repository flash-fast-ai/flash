package main

import "fmt"

func isPrime(n int) bool {
	for d := 2; d*d <= n; d++ {
		if n%d == 0 {
			return false
		}
	}
	return true
}

func main() {
	count := 0
	for n := 2; n < 1_000_000; n++ {
		if isPrime(n) {
			count++
		}
	}
	fmt.Println(count)
}
