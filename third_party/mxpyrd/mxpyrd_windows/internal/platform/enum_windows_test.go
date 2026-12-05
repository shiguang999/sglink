//go:build windows

package platform

import "testing"

// Regression: each call used to create a new syscall callback, and the
// process ran out of them after about 2000 calls.
func TestEnumerateMonitorsManyTimes(t *testing.T) {
	for i := 0; i < 5000; i++ {
		if m := enumerateMonitorsGDI(); len(m) == 0 && i == 0 {
			t.Log("no monitors reported")
		}
	}
}
