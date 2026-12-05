//go:build windows

package ui

import "testing"

func TestStreamProfile(t *testing.T) {
	h264 := []byte{0, 0, 0, 1, 0x67, 100, 0, 40, 0, 0, 0, 1, 0x68, 1}
	if p := streamProfile(1, h264); p != 100 {
		t.Fatalf("h264 %d", p)
	}
	h264x := []byte{0, 0, 1, 0x67, 244, 0}
	if p := streamProfile(1, h264x); p != 244 {
		t.Fatalf("h264 444 %d", p)
	}
	hevc := []byte{0, 0, 0, 1, 0x42, 0x01, 0x01, 0x04, 0, 0}
	if p := streamProfile(2, hevc); p != 4 {
		t.Fatalf("hevc %d", p)
	}
	// AV1 sequence header OBU with size field, seq_profile 1.
	av1 := []byte{0x0a, 0x0b, 0x20, 0, 0}
	if p := streamProfile(3, av1); p != 1 {
		t.Fatalf("av1 %d", p)
	}
}
