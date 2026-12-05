//go:build windows && !cgo

package platform

import "errors"

// Without cgo there is no C toolchain to build the Desktop Duplication shim, so
// the capture layer simply stays on GDI. This keeps `CGO_ENABLED=0` builds
// working on every Windows version the tool supports.
func init() {
	newDXGISource = func() (dxgiSource, error) {
		return nil, errors.New("本次构建未启用 cgo，DXGI 采集不可用")
	}
}
