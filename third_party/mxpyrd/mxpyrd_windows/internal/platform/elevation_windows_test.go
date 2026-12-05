//go:build windows

package platform

import "testing"

func TestForegroundBlocksInput(t *testing.T) {
	blocked, name := ForegroundBlocksInput()
	t.Logf("self elevated=%v foreground blocked=%v name=%q", SelfElevated(), blocked, name)
	WaitProcessExit(999999, 0)
}
