//go:build windows

package ui

import (
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"
)

// Log housekeeping (v1.25): one log file per day and kind instead of one
// per start, and old files are removed at start-up according to [log]
// keep_days / max_mb in mxpy_rd_config.ini.

const (
	defaultLogKeepDays = 7
	defaultLogMaxMB    = 100
)

// logLimits reads [log] keep_days and max_mb without creating or migrating
// the config file (the system-service agent calls it too). 0 disables a
// limit.
func logLimits(explicit string) (keepDays, maxMB int) {
	keepDays, maxMB = defaultLogKeepDays, defaultLogMaxMB
	path, exists := resolveConfigPath(explicit)
	if !exists {
		return
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return
	}
	f := &iniFile{values: parseINI(data)}
	num := func(key string, def int) int {
		v, ok := f.str("log", key)
		if !ok {
			return def
		}
		n, err := strconv.Atoi(strings.TrimSpace(v))
		if err != nil || n < 0 {
			return def
		}
		return n
	}
	return num("keep_days", keepDays), num("max_mb", maxMB)
}

// isLogFile matches the files this program writes into mxpy_rd_logs.
func isLogFile(name string) bool {
	lower := strings.ToLower(name)
	switch {
	case strings.HasPrefix(lower, "mxpy_rd_stacks_") && strings.HasSuffix(lower, ".txt"):
		return true
	case !strings.HasSuffix(lower, ".log"):
		return false
	}
	for _, p := range []string{"mxpy_rd_", "agent_", "service_", "crash_"} {
		if strings.HasPrefix(lower, p) {
			return true
		}
	}
	return false
}

// cleanLogs deletes log files older than keepDays, then the oldest ones
// until the directory holds at most maxMB. Files in use (open in another
// process, or keep) survive: Windows refuses to delete an open file.
// It returns how many files it removed.
func cleanLogs(dir string, keepDays, maxMB int, keep ...string) int {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return 0
	}
	skip := map[string]bool{}
	for _, k := range keep {
		skip[strings.ToLower(filepath.Base(k))] = true
	}
	type logFile struct {
		path string
		size int64
		mod  time.Time
	}
	var files []logFile
	var kept int64 // files in keep still count towards maxMB
	for _, e := range entries {
		if e.IsDir() || !isLogFile(e.Name()) {
			continue
		}
		info, err := e.Info()
		if err != nil {
			continue
		}
		if skip[strings.ToLower(e.Name())] {
			kept += info.Size()
			continue
		}
		files = append(files, logFile{filepath.Join(dir, e.Name()), info.Size(), info.ModTime()})
	}
	sort.Slice(files, func(i, j int) bool { return files[i].mod.Before(files[j].mod) })
	removed := 0
	total := kept
	var left []logFile
	cutoff := time.Now().AddDate(0, 0, -keepDays)
	for _, f := range files {
		if keepDays > 0 && f.mod.Before(cutoff) && os.Remove(f.path) == nil {
			removed++
			continue
		}
		total += f.size
		left = append(left, f)
	}
	if maxMB > 0 {
		limit := int64(maxMB) << 20
		for _, f := range left {
			if total <= limit {
				break
			}
			if os.Remove(f.path) == nil {
				removed++
				total -= f.size
			}
		}
	}
	return removed
}

// openDailyLog appends to <dir>/<prefix>_<yyyymmdd>.log, writing the UTF-8
// BOM when the file is new.
func openDailyLog(dir, prefix string) (*os.File, string, error) {
	path := filepath.Join(dir, prefix+"_"+time.Now().Format("20060102")+".log")
	f, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		return nil, "", err
	}
	if fi, err := f.Stat(); err == nil && fi.Size() == 0 {
		// A UTF-8 BOM keeps Chinese log lines readable in the Windows 7
		// Notepad, which otherwise guesses the ANSI code page.
		_, _ = f.Write([]byte{0xEF, 0xBB, 0xBF})
	}
	return f, path, nil
}
