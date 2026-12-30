package main

import (
	"fmt"
	"sort"
	"strconv"
)

func main() {
	count := map[string]int{}
	r := 42
	for i := 0; i < 2000000; i++ {
		r = (r*1103515245 + 12345) % 2147483648
		count["w"+strconv.Itoa(r%50000)]++
	}
	words := []string{}
	for w := range count {
		words = append(words, w)
	}
	sort.Strings(words)
	fmt.Println(len(words), count[words[0]], count[words[49999]])
}
