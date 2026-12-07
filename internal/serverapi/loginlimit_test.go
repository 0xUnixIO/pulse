package serverapi

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"golang.org/x/crypto/bcrypt"
	"pulse/internal/users"
)

func TestLoginLimiter(t *testing.T) {
	l := newLoginLimiter(3, time.Minute, 5*time.Minute)
	now := time.Now()
	for i := 0; i < 2; i++ {
		l.fail("Alice", now)
	}
	if l.locked("alice", now) {
		t.Fatal("未达上限不应锁定")
	}
	l.fail(" alice ", now) // 大小写与空白归一到同一账号
	if !l.locked("ALICE", now) {
		t.Fatal("达到上限应锁定")
	}
	if !l.locked("alice", now.Add(4*time.Minute)) {
		t.Fatal("锁定期内应保持锁定")
	}
	if l.locked("alice", now.Add(6*time.Minute)) {
		t.Fatal("锁定期过后应解锁")
	}
	l.fail("bob", now)
	l.reset("bob")
	if _, ok := l.entries["bob"]; ok {
		t.Fatal("reset 应清除记录")
	}
}

func newLoginTestAPI(t *testing.T) *portalAPI {
	t.Helper()
	us := users.NewMemoryStore()
	hash, err := bcrypt.GenerateFromPassword([]byte("secret-pass"), bcrypt.MinCost)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = us.UpsertUser(users.User{ID: "u1", Username: "alice", Password: string(hash), SubToken: "tok-alice"})
	_, _ = us.UpsertUser(users.User{ID: "u0", Username: "admin", Password: string(hash), SubToken: "tok-admin", IsAdmin: true})
	return &portalAPI{users: us, loginLimit: newLoginLimiter(userLoginMaxFailures, userLoginWindow, userLoginLock)}
}

func doUserLogin(a *portalAPI, username, password string) *httptest.ResponseRecorder {
	body, _ := json.Marshal(map[string]string{"username": username, "password": password})
	rec := httptest.NewRecorder()
	a.handleUserLogin(rec, httptest.NewRequest(http.MethodPost, "/v1/user/login", strings.NewReader(string(body))))
	return rec
}

func TestUserLogin_RejectsAdminAccount(t *testing.T) {
	a := newLoginTestAPI(t)
	if rec := doUserLogin(a, "admin", "secret-pass"); rec.Code != http.StatusUnauthorized {
		t.Fatalf("管理员用正确密码走用户登录应被拒绝，got %d %s", rec.Code, rec.Body)
	}
	rec := doUserLogin(a, "alice", "secret-pass")
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "tok-alice") {
		t.Fatalf("普通用户应能登录，got %d %s", rec.Code, rec.Body)
	}
}

func TestUserLogin_LocksAfterRepeatedFailures(t *testing.T) {
	a := newLoginTestAPI(t)
	for i := 0; i < userLoginMaxFailures; i++ {
		if rec := doUserLogin(a, "alice", "wrong"); rec.Code != http.StatusUnauthorized {
			t.Fatalf("第 %d 次失败应返回 401，got %d", i+1, rec.Code)
		}
	}
	// 锁定后即使密码正确也拒绝，且不再做 bcrypt 比对。
	if rec := doUserLogin(a, "alice", "secret-pass"); rec.Code != http.StatusTooManyRequests {
		t.Fatalf("超过失败上限后应返回 429，got %d", rec.Code)
	}
	// 不存在的账号不计数，不会撑大 map。
	for i := 0; i < 50; i++ {
		doUserLogin(a, "ghost-"+strings.Repeat("x", i), "wrong")
	}
	if n := len(a.loginLimit.entries); n != 1 {
		t.Fatalf("只应记录真实账号，entries=%d", n)
	}
}
