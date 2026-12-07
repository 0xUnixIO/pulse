package serverapi

import (
	"strings"
	"sync"
	"time"
)

const (
	userLoginMaxFailures = 10               // 窗口内允许的失败次数
	userLoginWindow      = 10 * time.Minute // 失败计数窗口
	userLoginLock        = 15 * time.Minute // 超限后锁定时长
)

// loginLimiter 按账号限制密码登录失败次数。
//
// 按账号而不是来源 IP 计数：来源 IP 取自可伪造的 X-Real-IP，换一个值就能绕过；
// 按账号计数则无论请求从哪里来，单个账号在锁定窗口内最多被试 max 次。
// 只为真实存在的账号计数，随机用户名不会撑大 map。被锁的用户仍可凭订阅链接进入门户。
type loginLimiter struct {
	mu      sync.Mutex
	max     int
	window  time.Duration
	lock    time.Duration
	entries map[string]*limiterEntry
}

type limiterEntry struct {
	count   int
	resetAt time.Time // 计数窗口或锁定的结束时间
}

func newLoginLimiter(max int, window, lock time.Duration) *loginLimiter {
	return &loginLimiter{max: max, window: window, lock: lock, entries: make(map[string]*limiterEntry)}
}

func limiterKey(username string) string { return strings.ToLower(strings.TrimSpace(username)) }

// locked 报告该账号当前是否处于锁定期。
func (l *loginLimiter) locked(username string, now time.Time) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	e, ok := l.entries[limiterKey(username)]
	if !ok {
		return false
	}
	if now.After(e.resetAt) {
		delete(l.entries, limiterKey(username))
		return false
	}
	return e.count >= l.max
}

// fail 记录一次失败；达到上限时把结束时间延长为锁定时长。
func (l *loginLimiter) fail(username string, now time.Time) {
	l.mu.Lock()
	defer l.mu.Unlock()
	key := limiterKey(username)
	e, ok := l.entries[key]
	if !ok || now.After(e.resetAt) {
		l.entries[key] = &limiterEntry{count: 1, resetAt: now.Add(l.window)}
		return
	}
	e.count++
	if e.count >= l.max {
		e.resetAt = now.Add(l.lock)
	}
}

// reset 在登录成功后清除该账号的失败记录。
func (l *loginLimiter) reset(username string) {
	l.mu.Lock()
	defer l.mu.Unlock()
	delete(l.entries, limiterKey(username))
}
