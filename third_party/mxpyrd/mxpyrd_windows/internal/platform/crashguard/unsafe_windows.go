//go:build windows

package crashguard

import "unsafe"

func unsafePtr(p *uint16) unsafe.Pointer { return unsafe.Pointer(p) }
