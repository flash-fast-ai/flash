package main

import "fmt"

type Body struct {
	pos, vel float64
}

func step(b Body, dt float64) Body {
	vel := b.vel - float64(b.pos*dt)
	return Body{b.pos + float64(vel*dt), vel}
}

func main() {
	b := Body{1, 0}
	for i := 0; i < 20_000_000; i++ {
		b = step(b, 0.001)
	}
	fmt.Println(int64(b.pos * 1e6))
}
