//go:build windows && cgo

// Package crashguard records crashes that a GUI process would otherwise lose:
// Go runtime fatal errors and panics on any goroutine (by pointing the
// process's standard error at a log file) and native exceptions on threads Go
// does not own, such as Media Foundation or driver worker threads.
package crashguard

/*
#include "crashguard.h"
*/
import "C"

import (
	"syscall"
	"unsafe"
)

func installNative(path string) {
	p, err := syscall.UTF16PtrFromString(path)
	if err != nil {
		return
	}
	C.mxpyrd_crashguard_install((*C.wchar_t)(unsafe.Pointer(p)))
}

func testNative() { C.mxpyrd_crashguard_test_native() }
