package web

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"math/big"
	"net"
	"os"
	"path/filepath"
	"time"
)

const (
	selfCertName = "mxpyrd-web-cert.pem"
	selfKeyName  = "mxpyrd-web-key.pem"
)

// loadOrCreateCert returns the configured certificate, or a self-signed one
// kept in dir (generated on first start). self is the generated file's path.
func loadOrCreateCert(certFile, keyFile, dir string) (cert tls.Certificate, self string, err error) {
	if certFile != "" {
		cert, err = tls.LoadX509KeyPair(certFile, keyFile)
		return cert, "", err
	}
	cp, kp := filepath.Join(dir, selfCertName), filepath.Join(dir, selfKeyName)
	if c, err := tls.LoadX509KeyPair(cp, kp); err == nil {
		return c, cp, nil
	}
	if err := writeSelfSigned(cp, kp); err != nil {
		return cert, "", err
	}
	cert, err = tls.LoadX509KeyPair(cp, kp)
	return cert, cp, err
}

func certPEM(certFile, dir string) []byte {
	if certFile != "" {
		return nil // a real certificate needs no import
	}
	b, err := os.ReadFile(filepath.Join(dir, selfCertName))
	if err != nil {
		return nil
	}
	return b
}

// writeSelfSigned creates a certificate for localhost, the host name and
// every address of this machine. It is its own CA, so importing it into
// the browser's or system's trusted roots removes the warning.
func writeSelfSigned(certPath, keyPath string) error {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return err
	}
	serial, _ := rand.Int(rand.Reader, new(big.Int).Lsh(big.NewInt(1), 62))
	host, _ := os.Hostname()
	tmpl := &x509.Certificate{
		SerialNumber:          serial,
		Subject:               pkix.Name{CommonName: "mxpyrd web " + host, Organization: []string{"墨雪飘影远程"}},
		NotBefore:             time.Now().Add(-time.Hour),
		NotAfter:              time.Now().AddDate(10, 0, 0),
		KeyUsage:              x509.KeyUsageDigitalSignature | x509.KeyUsageCertSign,
		ExtKeyUsage:           []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
		BasicConstraintsValid: true,
		IsCA:                  true,
		DNSNames:              []string{"localhost"},
		IPAddresses:           []net.IP{net.IPv4(127, 0, 0, 1), net.IPv6loopback},
	}
	if host != "" {
		tmpl.DNSNames = append(tmpl.DNSNames, host)
	}
	if addrs, err := net.InterfaceAddrs(); err == nil {
		for _, a := range addrs {
			if n, ok := a.(*net.IPNet); ok && !n.IP.IsLoopback() {
				tmpl.IPAddresses = append(tmpl.IPAddresses, n.IP)
			}
		}
	}
	der, err := x509.CreateCertificate(rand.Reader, tmpl, tmpl, &key.PublicKey, key)
	if err != nil {
		return err
	}
	kb, err := x509.MarshalECPrivateKey(key)
	if err != nil {
		return err
	}
	if d := filepath.Dir(certPath); d != "" {
		_ = os.MkdirAll(d, 0o755)
	}
	if err := os.WriteFile(keyPath, pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: kb}), 0o600); err != nil {
		return err
	}
	return os.WriteFile(certPath, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der}), 0o644)
}
