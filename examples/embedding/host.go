package main

// #cgo LDFLAGS: -ladd -lm
// #cgo linux LDFLAGS: -lpthread -ldl
// #include "libadd.h"
import "C"
import (
	"fmt"
	"unsafe"
)

func main() {
	for _, test := range [][3]int64{{-8, 50, 42}, {-(1 << 53), -1, -9_007_199_254_740_993}} {
		a, b, expected := test[0], test[1], test[2]
		result := int64(C.ax_add(C.int64_t(a), C.int64_t(b)))
		if result != expected {
			panic(fmt.Sprintf("ax_add(%d, %d) returned %d, expected %d", a, b, result, expected))
		}
		fmt.Printf("Go: ax_add(%d, %d) = %d\n", a, b, result)
	}
	for _, test := range []struct {
		packet   []byte
		valid    bool
		expected uint64
	}{{[]byte{2, 0, 255}, true, 2}, {[]byte{2, 0}, false, 2}, {nil, false, 0}} {
		var out C.axiom_result_u64_u64
		C.ax_frame((*C.uint8_t)(unsafe.SliceData(test.packet)), C.uint64_t(len(test.packet)), &out)
		value := out.err
		if out.is_ok {
			value = out.ok
		}
		if bool(out.is_ok) != test.valid || uint64(value) != test.expected {
			panic(fmt.Sprintf("ax_frame(%v) returned %+v", test.packet, out))
		}
	}
}
