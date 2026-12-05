//go:build windows

package platform

import (
	"errors"
	"syscall"
	"unsafe"
)

// DPAPI (CryptProtectData) encrypts small secrets, such as the remembered
// passwords of the recent connections list, with a key tied to the current
// Windows user: another account, or a copy of the file on another computer,
// cannot decrypt them.

var (
	modCrypt32             = syscall.NewLazyDLL("crypt32.dll")
	procCryptProtectData   = modCrypt32.NewProc("CryptProtectData")
	procCryptUnprotectData = modCrypt32.NewProc("CryptUnprotectData")
	procLocalFree          = modKernel32.NewProc("LocalFree")
)

type dataBlob struct {
	cbData uint32
	pbData *byte
}

const cryptprotectUIForbidden = 0x1

var dpapiEntropy = []byte("mxpyrd-recent-v1")

func blobOf(b []byte) *dataBlob {
	if len(b) == 0 {
		return &dataBlob{}
	}
	return &dataBlob{cbData: uint32(len(b)), pbData: &b[0]}
}

func (b *dataBlob) bytes() []byte {
	if b.pbData == nil || b.cbData == 0 {
		return nil
	}
	out := make([]byte, b.cbData)
	copy(out, unsafe.Slice(b.pbData, b.cbData))
	return out
}

// ProtectData encrypts data for the current Windows user.
func ProtectData(data []byte) ([]byte, error) {
	if err := procCryptProtectData.Find(); err != nil {
		return nil, err
	}
	in := blobOf(data)
	ent := blobOf(dpapiEntropy)
	var out dataBlob
	r, _, err := procCryptProtectData.Call(uintptr(unsafe.Pointer(in)), 0, uintptr(unsafe.Pointer(ent)),
		0, 0, cryptprotectUIForbidden, uintptr(unsafe.Pointer(&out)))
	if r == 0 {
		return nil, err
	}
	defer procLocalFree.Call(uintptr(unsafe.Pointer(out.pbData)))
	return out.bytes(), nil
}

// UnprotectData decrypts what ProtectData produced for this user.
func UnprotectData(data []byte) ([]byte, error) {
	if len(data) == 0 {
		return nil, errors.New("空数据")
	}
	if err := procCryptUnprotectData.Find(); err != nil {
		return nil, err
	}
	in := blobOf(data)
	ent := blobOf(dpapiEntropy)
	var out dataBlob
	r, _, err := procCryptUnprotectData.Call(uintptr(unsafe.Pointer(in)), 0, uintptr(unsafe.Pointer(ent)),
		0, 0, cryptprotectUIForbidden, uintptr(unsafe.Pointer(&out)))
	if r == 0 {
		return nil, err
	}
	defer procLocalFree.Call(uintptr(unsafe.Pointer(out.pbData)))
	return out.bytes(), nil
}
