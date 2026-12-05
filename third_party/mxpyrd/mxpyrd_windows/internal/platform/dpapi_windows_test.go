//go:build windows

package platform

import (
	"bytes"
	"testing"
)

func TestDPAPIRoundTrip(t *testing.T) {
	secret := []byte("pw-测试-123456")
	enc, err := ProtectData(secret)
	if err != nil {
		t.Skip("DPAPI unavailable:", err)
	}
	if bytes.Contains(enc, secret) {
		t.Fatal("ciphertext contains the secret")
	}
	dec, err := UnprotectData(enc)
	if err != nil || !bytes.Equal(dec, secret) {
		t.Fatalf("round trip: %q %v", dec, err)
	}
	enc[len(enc)-1] ^= 1
	if _, err := UnprotectData(enc); err == nil {
		t.Fatal("tampered blob decrypted")
	}
}
