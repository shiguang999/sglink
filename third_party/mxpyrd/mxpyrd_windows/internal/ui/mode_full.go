//go:build !hostonly

package ui

// hostOnly is false in the full build (host + viewer). The host-only build
// sets it to true with the "hostonly" tag, which hides the viewer panel and
// the remote screen entirely.
const hostOnly = false
