//go:build hostonly

package ui

// hostOnly is true in the dedicated "被控端" build: the window only contains
// the host controls, there is no viewer panel and no way to connect out.
const hostOnly = true
