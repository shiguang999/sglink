//go:build windows

package platform

// Virtual display (v1.23): when a viewer connects and the computer has no
// usable display (monitor switched off at the power button or unplugged, so
// Windows sees none), plug in a virtual monitor for the session, like
// RustDesk, Parsec and UU Remote do. The driver is the open source, signed
// Virtual Display Driver (github.com/VirtualDrivers/Virtual-Display-Driver,
// MIT, an IddCx user-mode driver; hardware id Root\MttVDD). It is installed
// on first need by the SYSTEM agent (temporary or full system service), kept
// disabled the rest of the time and enabled only while a session needs it.

import (
	"embed"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"syscall"
	"time"
	"unicode/utf16"
	"unsafe"

	"github.com/lxn/win"
	"golang.org/x/sys/windows"
)

//go:embed vdd/MttVDD.dll vdd/MttVDD.inf vdd/mttvdd.cat vdd/LICENSE.txt
var vddFiles embed.FS

const (
	vddHWID     = `Root\MttVDD`
	vddMinBuild = 17134                     // IddCx 1.2 (UmdfExtensions IddCx0102): Windows 10 1803
	vddConfDir  = `C:\VirtualDisplayDriver` // where the driver reads vdd_settings.xml
)

// vddSettingsV123 is the settings file v1.23 wrote; a file still equal to
// it is ours and may be rewritten.
const vddSettingsV123 = `<?xml version='1.0' encoding='utf-8'?>
<vdd_settings>
    <monitors>
        <count>1</count>
    </monitors>
    <gpu>
        <friendlyname>default</friendlyname>
    </gpu>
    <global>
        <g_refresh_rate>60</g_refresh_rate>
    </global>
    <resolutions>
        <resolution><width>1920</width><height>1080</height><refresh_rate>60</refresh_rate></resolution>
        <resolution><width>1600</width><height>900</height><refresh_rate>60</refresh_rate></resolution>
        <resolution><width>1366</width><height>768</height><refresh_rate>60</refresh_rate></resolution>
        <resolution><width>1280</width><height>720</height><refresh_rate>60</refresh_rate></resolution>
        <resolution><width>2560</width><height>1440</height><refresh_rate>60</refresh_rate></resolution>
    </resolutions>
    <options>
        <CustomEdid>false</CustomEdid>
        <PreventSpoof>false</PreventSpoof>
        <EdidCeaOverride>false</EdidCeaOverride>
        <HardwareCursor>true</HardwareCursor>
        <SDR10bit>false</SDR10bit>
        <HDRPlus>false</HDRPlus>
        <logging>false</logging>
        <debuglogging>false</debuglogging>
    </options>
</vdd_settings>
`

// vddSettingsMark marks a settings file written by this program (v1.24).
const vddSettingsMark = "<!-- written by mxpy_rd -->"

// vddStdModes are offered besides the wanted one.
var vddStdModes = [][2]int{{1920, 1080}, {2560, 1440}, {3840, 2160}, {1920, 1200}, {2560, 1600},
	{3440, 1440}, {2880, 1800}, {1680, 1050}, {1600, 900}, {1440, 900}, {1366, 768}, {1280, 720}}

// vddSettingsXML: one monitor, the wanted mode first (Windows takes the
// first mode as the preferred one), 60 Hz; the hardware cursor keeps the
// pointer out of the captured picture (the viewer draws its own).
func vddSettingsXML(w, h int) string {
	var b strings.Builder
	b.WriteString("<?xml version='1.0' encoding='utf-8'?>\n" + vddSettingsMark + "\n<vdd_settings>\n")
	b.WriteString("    <monitors>\n        <count>1</count>\n    </monitors>\n")
	b.WriteString("    <gpu>\n        <friendlyname>default</friendlyname>\n    </gpu>\n")
	b.WriteString("    <global>\n        <g_refresh_rate>60</g_refresh_rate>\n    </global>\n")
	b.WriteString("    <resolutions>\n")
	seen := map[[2]int]bool{}
	for _, m := range append([][2]int{{w, h}}, vddStdModes...) {
		if m[0] <= 0 || m[1] <= 0 || seen[m] {
			continue
		}
		seen[m] = true
		fmt.Fprintf(&b, "        <resolution><width>%d</width><height>%d</height><refresh_rate>60</refresh_rate></resolution>\n", m[0], m[1])
	}
	b.WriteString("    </resolutions>\n")
	b.WriteString("    <options>\n        <CustomEdid>false</CustomEdid>\n        <PreventSpoof>false</PreventSpoof>\n" +
		"        <EdidCeaOverride>false</EdidCeaOverride>\n        <HardwareCursor>true</HardwareCursor>\n" +
		"        <SDR10bit>false</SDR10bit>\n        <HDRPlus>false</HDRPlus>\n        <logging>false</logging>\n" +
		"        <debuglogging>false</debuglogging>\n    </options>\n</vdd_settings>\n")
	return b.String()
}

// writeVDDSettings writes the settings with w x h first, unless the user
// set up the driver's settings by hand (a file that is not ours). It
// reports whether the file is ours.
func writeVDDSettings(w, h int) (bool, error) {
	path := filepath.Join(vddConfDir, "vdd_settings.xml")
	if b, err := os.ReadFile(path); err == nil {
		if !strings.Contains(string(b), vddSettingsMark) && string(b) != vddSettingsV123 {
			return false, nil
		}
	}
	if err := os.MkdirAll(vddConfDir, 0o755); err != nil {
		return true, err
	}
	return true, os.WriteFile(path, []byte(vddSettingsXML(w, h)), 0o644)
}

// pickVDMode chooses the virtual display's resolution: the viewer's screen,
// else the last real monitor seen here, else 1920x1080.
func pickVDMode(viewerW, viewerH int) (int, int, string) {
	clamp := func(w, h int) (int, int) {
		if w > 7680 {
			w = 7680
		}
		if h > 4320 {
			h = 4320
		}
		return w &^ 1, h &^ 1
	}
	if viewerW >= 640 && viewerH >= 480 {
		w, h := clamp(viewerW, viewerH)
		return w, h, "按控制端屏幕"
	}
	if w, h := loadMonitorMode(); w >= 640 && h >= 480 {
		w, h = clamp(w, h)
		return w, h, "按本机上次的显示器"
	}
	return 1920, 1080, "默认"
}

func lastMonitorFile() string {
	return filepath.Join(os.Getenv("ProgramData"), "mxpy_rd", "vdd", "last_monitor")
}

// saveMonitorMode remembers the real monitor's resolution, the fallback
// size of the virtual display. Only while no virtual display of ours is on.
func saveMonitorMode() {
	vdMu.Lock()
	on := vdEnabled
	vdMu.Unlock()
	if on || monitorCount() == 0 {
		return
	}
	w, h := PrimaryScreenMode()
	if w < 640 || h < 480 {
		return
	}
	v := fmt.Sprintf("%dx%d", w, h)
	if b, err := os.ReadFile(lastMonitorFile()); err == nil && strings.TrimSpace(string(b)) == v {
		return
	}
	_ = os.MkdirAll(filepath.Dir(lastMonitorFile()), 0o755)
	_ = os.WriteFile(lastMonitorFile(), []byte(v), 0o644)
}

func loadMonitorMode() (int, int) {
	b, err := os.ReadFile(lastMonitorFile())
	if err != nil {
		return 0, 0
	}
	var w, h int
	if _, err := fmt.Sscanf(strings.TrimSpace(string(b)), "%dx%d", &w, &h); err != nil {
		return 0, 0
	}
	return w, h
}

var (
	procEnumDisplaySettingsW     = syscall.NewLazyDLL("user32.dll").NewProc("EnumDisplaySettingsW")
	procChangeDisplaySettingsExW = syscall.NewLazyDLL("user32.dll").NewProc("ChangeDisplaySettingsExW")
)

const (
	enumCurrentSettings = ^uintptr(0) // ENUM_CURRENT_SETTINGS (-1)
	dmPelsWidth         = 0x80000
	dmPelsHeight        = 0x100000
)

func currentMode() (win.DEVMODE, bool) {
	var dm win.DEVMODE
	dm.DmSize = uint16(unsafe.Sizeof(dm))
	r, _, _ := procEnumDisplaySettingsW.Call(0, enumCurrentSettings, uintptr(unsafe.Pointer(&dm)))
	return dm, r != 0
}

// PrimaryScreenMode is the primary display's resolution in physical pixels
// (not affected by DPI scaling); 0, 0 when unknown.
func PrimaryScreenMode() (int, int) {
	dm, ok := currentMode()
	if !ok {
		return 0, 0
	}
	return int(dm.DmPelsWidth), int(dm.DmPelsHeight)
}

// setPrimaryMode switches the primary display (the virtual one, when it is
// the only display) to w x h for this session; Windows may have remembered
// another mode for the virtual monitor from an earlier session.
func setPrimaryMode(w, h int) error {
	dm, ok := currentMode()
	if !ok {
		return errors.New("读取当前分辨率失败")
	}
	if int(dm.DmPelsWidth) == w && int(dm.DmPelsHeight) == h {
		return nil
	}
	dm.DmPelsWidth, dm.DmPelsHeight = uint32(w), uint32(h)
	dm.DmFields = dmPelsWidth | dmPelsHeight
	r, _, _ := procChangeDisplaySettingsExW.Call(0, uintptr(unsafe.Pointer(&dm)), 0, 0, 0)
	if int32(r) != 0 {
		return fmt.Errorf("ChangeDisplaySettingsEx 返回 %d", int32(r))
	}
	return nil
}

var (
	modSetupapi                            = syscall.NewLazyDLL("setupapi.dll")
	modNewdev                              = syscall.NewLazyDLL("newdev.dll")
	modCfgmgr32                            = syscall.NewLazyDLL("cfgmgr32.dll")
	procSetupDiGetClassDevsW               = modSetupapi.NewProc("SetupDiGetClassDevsW")
	procSetupDiEnumDeviceInfo              = modSetupapi.NewProc("SetupDiEnumDeviceInfo")
	procSetupDiGetDeviceRegistryPropertyW  = modSetupapi.NewProc("SetupDiGetDeviceRegistryPropertyW")
	procSetupDiSetDeviceRegistryPropertyW  = modSetupapi.NewProc("SetupDiSetDeviceRegistryPropertyW")
	procSetupDiCreateDeviceInfoList        = modSetupapi.NewProc("SetupDiCreateDeviceInfoList")
	procSetupDiCreateDeviceInfoW           = modSetupapi.NewProc("SetupDiCreateDeviceInfoW")
	procSetupDiCallClassInstaller          = modSetupapi.NewProc("SetupDiCallClassInstaller")
	procSetupDiSetClassInstallParamsW      = modSetupapi.NewProc("SetupDiSetClassInstallParamsW")
	procSetupDiDestroyDeviceInfoList       = modSetupapi.NewProc("SetupDiDestroyDeviceInfoList")
	procUpdateDriverForPlugAndPlayDevicesW = modNewdev.NewProc("UpdateDriverForPlugAndPlayDevicesW")
	procCMGetDevNodeStatus                 = modCfgmgr32.NewProc("CM_Get_DevNode_Status")
)

// GUID_DEVCLASS_DISPLAY {4D36E968-E325-11CE-BFC1-08002BE10318}
var guidDisplayClass = windows.GUID{Data1: 0x4D36E968, Data2: 0xE325, Data3: 0x11CE,
	Data4: [8]byte{0xBF, 0xC1, 0x08, 0x00, 0x2B, 0xE1, 0x03, 0x18}}

type spDevinfoData struct {
	cbSize    uint32
	classGUID windows.GUID
	devInst   uint32
	reserved  uintptr
}

type spPropchangeParams struct {
	cbSize          uint32 // SP_CLASSINSTALL_HEADER
	installFunction uint32
	stateChange     uint32
	scope           uint32
	hwProfile       uint32
}

const (
	digcfPresent       = 0x2
	dicdGenerateID     = 0x1
	spdrpHardwareID    = 0x1
	difRemove          = 0x5
	difPropertyChange  = 0x12
	difRegisterDevice  = 0x19
	dicsEnable         = 1
	dicsDisable        = 2
	dicsFlagGlobal     = 1
	installflagForce   = 0x1
	dnStarted          = 0x8
	cmProbDisabled     = 22
	invalidHandleValue = ^uintptr(0)
)

// VirtualDisplayMode: "auto" (default) plugs one in when needed; "off" never.
var (
	vdMu      sync.Mutex
	vdMode    = "auto"
	vdUsers   int
	vdEnabled bool // enabled by us and not yet disabled
)

// SetVirtualDisplayMode sets [host] virtual_display (auto / off).
func SetVirtualDisplayMode(mode string) {
	mode = strings.ToLower(strings.TrimSpace(mode))
	if mode != "off" {
		mode = "auto"
	}
	vdMu.Lock()
	vdMode = mode
	vdMu.Unlock()
}

// VirtualDisplaySupported tells whether this build and system can use the
// driver, and why not.
func VirtualDisplaySupported() (bool, string) {
	if runtime.GOARCH != "amd64" {
		return false, "需要 64 位版本的程序（x64）"
	}
	_, _, build := WindowsVersion()
	if build < vddMinBuild {
		return false, fmt.Sprintf("需要 Windows 10 1803（版本 %d）或更高版本，本机版本 %d", vddMinBuild, build)
	}
	return true, ""
}

func monitorCount() int { return int(win.GetSystemMetrics(win.SM_CMONITORS)) }

// vddMarker records that the driver device was enabled by us, so a crash
// while a session had it on is cleaned up by the next start.
func vddMarker() string {
	return filepath.Join(os.Getenv("ProgramData"), "mxpy_rd", "vdd", "enabled_by_mxpy_rd")
}

// CleanupVirtualDisplay disables a virtual display left on by a previous run
// that ended without its session cleanup (crash, killed). SYSTEM agent start.
func CleanupVirtualDisplay(logf func(string, ...interface{})) {
	if _, err := os.Stat(vddMarker()); err != nil {
		return
	}
	if err := vddSetEnabled(false); err != nil {
		logf("虚拟显示器：上次留下的虚拟显示器停用失败：%v", err)
		return
	}
	_ = os.Remove(vddMarker())
	logf("虚拟显示器：已停用上次未关闭的虚拟显示器")
}

// NeedsVirtualDisplay implements session.VirtualDisplayer: Windows sees no
// display at all. Otherwise it remembers the real monitor's resolution.
func (c *Capturer) NeedsVirtualDisplay() bool {
	if monitorCount() > 0 {
		saveMonitorMode()
		return false
	}
	return true
}

// AcquireVirtualDisplay implements session.VirtualDisplayer: when Windows
// reports no display at all, it plugs in the virtual one (installing the
// driver the first time) and returns the function that unplugs it again
// once the session ends. It returns nil when nothing was needed or possible.
func (c *Capturer) AcquireVirtualDisplay(logf func(string, ...interface{}), viewerW, viewerH int) func() {
	n := monitorCount()
	if n > 0 {
		saveMonitorMode()
		return nil
	}
	vdMu.Lock()
	mode := vdMode
	vdMu.Unlock()
	if mode == "off" {
		logf("没有检测到显示器（显示器关闭或未连接），虚拟显示器已关闭（[host] virtual_display = off），可能没有画面")
		return nil
	}
	if ok, why := VirtualDisplaySupported(); !ok {
		logf("没有检测到显示器（显示器关闭或未连接），无法使用虚拟显示器：%s", why)
		return nil
	}
	if !SelfElevated() {
		logf("没有检测到显示器（显示器关闭或未连接）。插入虚拟显示器需要系统服务（临时系统服务或正式安装的系统服务），当前是普通方式运行")
		return nil
	}

	vdMu.Lock()
	defer vdMu.Unlock()
	if vdUsers > 0 {
		vdUsers++
		return releaseVirtualDisplay(logf)
	}
	tw, th, why := pickVDMode(viewerW, viewerH)
	logf("没有检测到显示器（显示器关闭或未连接），正在插入虚拟显示器（%dx%d，%s）…", tw, th, why)
	start := time.Now()
	installed, err := vddFind()
	if err != nil {
		logf("虚拟显示器：查找驱动失败：%v", err)
		return nil
	}
	if !installed {
		logf("虚拟显示器：首次使用，正在安装驱动（Virtual Display Driver，开源、已签名）…")
		if err := vddInstall(); err != nil {
			logf("虚拟显示器：安装失败：%v", err)
			return nil
		}
		logf("虚拟显示器：驱动已安装")
	}
	ours, err := writeVDDSettings(tw, th)
	if err != nil {
		logf("虚拟显示器：写设置失败：%v", err)
	} else if !ours {
		logf("虚拟显示器：%s\\vdd_settings.xml 是自己改过的设置，不改它", vddConfDir)
	}
	if err := vddSetEnabled(true); err != nil {
		logf("虚拟显示器：启用失败：%v", err)
		return nil
	}
	vdEnabled = true
	_ = os.MkdirAll(filepath.Dir(vddMarker()), 0o755)
	_ = os.WriteFile(vddMarker(), []byte(time.Now().Format(time.RFC3339)), 0o644)
	for i := 0; i < 100 && monitorCount() == 0; i++ {
		time.Sleep(100 * time.Millisecond)
	}
	if monitorCount() == 0 {
		logf("虚拟显示器：已启用，但 10 秒内系统仍没有显示器")
	} else {
		if ours {
			if err := setPrimaryMode(tw, th); err != nil {
				logf("虚拟显示器：切换到 %dx%d 失败：%v", tw, th, err)
			}
		}
		w, h := PrimaryScreenMode()
		logf("虚拟显示器已插入：%dx%d（用时 %.1f 秒），断开后自动拔出", w, h, time.Since(start).Seconds())
	}
	vdUsers = 1
	return releaseVirtualDisplay(logf)
}

func releaseVirtualDisplay(logf func(string, ...interface{})) func() {
	var once sync.Once
	return func() {
		once.Do(func() {
			vdMu.Lock()
			defer vdMu.Unlock()
			vdUsers--
			if vdUsers > 0 || !vdEnabled {
				return
			}
			if err := vddSetEnabled(false); err != nil {
				logf("虚拟显示器：拔出失败：%v", err)
				return
			}
			vdEnabled = false
			_ = os.Remove(vddMarker())
			logf("虚拟显示器已拔出")
		})
	}
}

// UninstallVirtualDisplay removes the device (the driver package stays in
// the driver store, like after any device removal). Admin.
func UninstallVirtualDisplay() error {
	_ = os.Remove(vddMarker())
	return vddForEach(func(set uintptr, d *spDevinfoData) error {
		r, _, e := procSetupDiCallClassInstaller.Call(difRemove, set, uintptr(unsafe.Pointer(d)))
		if r == 0 {
			return fmt.Errorf("删除设备失败：%v", e)
		}
		return nil
	})
}

// --- SetupAPI helpers ---

func multiSZ(s string) []uint16 {
	u := utf16.Encode([]rune(s))
	return append(u, 0, 0)
}

func devHardwareIDs(set uintptr, d *spDevinfoData) []string {
	buf := make([]uint16, 512)
	var typ, need uint32
	r, _, _ := procSetupDiGetDeviceRegistryPropertyW.Call(set, uintptr(unsafe.Pointer(d)), spdrpHardwareID,
		uintptr(unsafe.Pointer(&typ)), uintptr(unsafe.Pointer(&buf[0])), uintptr(len(buf)*2), uintptr(unsafe.Pointer(&need)))
	if r == 0 {
		return nil
	}
	var out []string
	start := 0
	for i, c := range buf {
		if c == 0 {
			if i == start {
				break
			}
			out = append(out, string(utf16.Decode(buf[start:i])))
			start = i + 1
		}
	}
	return out
}

// vddForEach calls fn for every Root\MttVDD device node.
func vddForEach(fn func(set uintptr, d *spDevinfoData) error) error {
	set, _, e := procSetupDiGetClassDevsW.Call(uintptr(unsafe.Pointer(&guidDisplayClass)), 0, 0, digcfPresent)
	if set == invalidHandleValue {
		return fmt.Errorf("SetupDiGetClassDevs：%v", e)
	}
	defer procSetupDiDestroyDeviceInfoList.Call(set)
	for i := uint32(0); ; i++ {
		d := spDevinfoData{cbSize: uint32(unsafe.Sizeof(spDevinfoData{}))}
		r, _, _ := procSetupDiEnumDeviceInfo.Call(set, uintptr(i), uintptr(unsafe.Pointer(&d)))
		if r == 0 {
			return nil
		}
		for _, id := range devHardwareIDs(set, &d) {
			if strings.EqualFold(id, vddHWID) {
				if err := fn(set, &d); err != nil {
					return err
				}
				break
			}
		}
	}
}

func vddFind() (bool, error) {
	found := false
	err := vddForEach(func(uintptr, *spDevinfoData) error { found = true; return nil })
	return found, err
}

func vddSetEnabled(on bool) error {
	n := 0
	err := vddForEach(func(set uintptr, d *spDevinfoData) error {
		n++
		var status, problem uint32
		procCMGetDevNodeStatus.Call(uintptr(unsafe.Pointer(&status)), uintptr(unsafe.Pointer(&problem)), uintptr(d.devInst), 0)
		disabled := problem == cmProbDisabled
		if on && !disabled && status&dnStarted != 0 {
			return nil
		}
		if !on && disabled {
			return nil
		}
		p := spPropchangeParams{cbSize: 8, installFunction: difPropertyChange, scope: dicsFlagGlobal}
		p.stateChange = dicsDisable
		if on {
			p.stateChange = dicsEnable
		}
		r, _, e := procSetupDiSetClassInstallParamsW.Call(set, uintptr(unsafe.Pointer(d)), uintptr(unsafe.Pointer(&p)), unsafe.Sizeof(p))
		if r == 0 {
			return fmt.Errorf("SetupDiSetClassInstallParams：%v", e)
		}
		r, _, e = procSetupDiCallClassInstaller.Call(difPropertyChange, set, uintptr(unsafe.Pointer(d)))
		if r == 0 {
			return fmt.Errorf("SetupDiCallClassInstaller：%v", e)
		}
		return nil
	})
	if err == nil && n == 0 {
		return errors.New("没有找到虚拟显示器设备")
	}
	return err
}

// vddInstall writes the driver files, the settings, creates the root device
// node and installs the driver on it (devcon install), then leaves it
// disabled: AcquireVirtualDisplay enables it right after.
func vddInstall() error {
	dir := filepath.Join(os.Getenv("ProgramData"), "mxpy_rd", "vdd")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	for _, name := range []string{"MttVDD.dll", "MttVDD.inf", "mttvdd.cat", "LICENSE.txt"} {
		b, err := vddFiles.ReadFile("vdd/" + name)
		if err != nil {
			return err
		}
		if err := os.WriteFile(filepath.Join(dir, name), b, 0o644); err != nil {
			return err
		}
	}
	// Do not overwrite the settings of a Virtual Display Driver the user
	// already set up by hand.
	if _, err := os.Stat(filepath.Join(vddConfDir, "vdd_settings.xml")); err != nil {
		if _, err := writeVDDSettings(1920, 1080); err != nil {
			return err
		}
	}

	set, _, e := procSetupDiCreateDeviceInfoList.Call(uintptr(unsafe.Pointer(&guidDisplayClass)), 0)
	if set == invalidHandleValue {
		return fmt.Errorf("SetupDiCreateDeviceInfoList：%v", e)
	}
	defer procSetupDiDestroyDeviceInfoList.Call(set)
	d := spDevinfoData{cbSize: uint32(unsafe.Sizeof(spDevinfoData{}))}
	name, _ := syscall.UTF16PtrFromString("Display")
	r, _, e := procSetupDiCreateDeviceInfoW.Call(set, uintptr(unsafe.Pointer(name)), uintptr(unsafe.Pointer(&guidDisplayClass)),
		0, 0, dicdGenerateID, uintptr(unsafe.Pointer(&d)))
	if r == 0 {
		return fmt.Errorf("SetupDiCreateDeviceInfo：%v", e)
	}
	ids := multiSZ(vddHWID)
	r, _, e = procSetupDiSetDeviceRegistryPropertyW.Call(set, uintptr(unsafe.Pointer(&d)), spdrpHardwareID,
		uintptr(unsafe.Pointer(&ids[0])), uintptr(len(ids)*2))
	if r == 0 {
		return fmt.Errorf("设置硬件 ID 失败：%v", e)
	}
	r, _, e = procSetupDiCallClassInstaller.Call(difRegisterDevice, set, uintptr(unsafe.Pointer(&d)))
	if r == 0 {
		return fmt.Errorf("注册设备失败：%v", e)
	}
	hw, _ := syscall.UTF16PtrFromString(vddHWID)
	inf, _ := syscall.UTF16PtrFromString(filepath.Join(dir, "MttVDD.inf"))
	var reboot int32
	r, _, e = procUpdateDriverForPlugAndPlayDevicesW.Call(0, uintptr(unsafe.Pointer(hw)), uintptr(unsafe.Pointer(inf)),
		installflagForce, uintptr(unsafe.Pointer(&reboot)))
	if r == 0 {
		// Leave no half-installed device node behind.
		procSetupDiCallClassInstaller.Call(difRemove, set, uintptr(unsafe.Pointer(&d)))
		return fmt.Errorf("安装驱动失败：%v", e)
	}
	return nil
}
