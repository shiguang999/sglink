//go:build windows

package wailsui

import (
	"os"

	"golang.org/x/sys/windows/registry"
)

// Available reports whether the WebView2 runtime is installed (the same
// registry keys Wails' loader reads). Without it main shows the classic
// window instead, since Wails would exit on its own.
func Available() bool {
	channels := []string{
		"{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}", // stable
		"{2CD8A007-E189-409D-A2C8-9AF4EF3C72AA}", // beta
		"{0D50BFEC-CD6A-4F9A-964C-C7416E3ACB10}", // dev
		"{65C35B14-6C1D-4122-AC46-7148CC9D6497}", // canary
	}
	for _, root := range []registry.Key{registry.LOCAL_MACHINE, registry.CURRENT_USER} {
		for _, c := range channels {
			k, err := registry.OpenKey(root, `Software\Microsoft\EdgeUpdate\ClientState\`+c, registry.READ|registry.WOW64_32KEY)
			if err != nil {
				continue
			}
			dir, _, err := k.GetStringValue("EBWebView")
			k.Close()
			if err == nil && dir != "" {
				if st, err := os.Stat(dir); err == nil && st.IsDir() {
					return true
				}
			}
		}
	}
	return false
}
