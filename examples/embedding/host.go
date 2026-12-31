package main

// #cgo LDFLAGS: -ladd -lm
// #cgo linux LDFLAGS: -lpthread -ldl
// #include "libadd.h"
import "C"
import "fmt"

func main() {
	for _, test := range [][3]int64{{-8, 50, 42}, {-(1 << 53), -1, -9_007_199_254_740_993}} {
		a, b, expected := test[0], test[1], test[2]
		result := int64(C.ax_add(C.int64_t(a), C.int64_t(b)))
		if result != expected {
			panic(fmt.Sprintf("ax_add(%d, %d) returned %d, expected %d", a, b, result, expected))
		}
		fmt.Printf("Go: ax_add(%d, %d) = %d\n", a, b, result)
	}
}
