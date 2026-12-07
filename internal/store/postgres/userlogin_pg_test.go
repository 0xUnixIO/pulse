package postgres

import (
	"context"
	"errors"
	"testing"

	"pulse/internal/users"
)

// 管理员账号不能经 /v1/user/login 登录（那里没有管理员登录的失败锁定）。
func TestPGGetPasswordByUsernameExcludesAdmin(t *testing.T) {
	db := openTestDB(t)
	if _, err := db.conn.Exec(context.Background(), `TRUNCATE users CASCADE`); err != nil {
		t.Fatal(err)
	}
	us := db.UserStore()
	for _, u := range []users.User{
		{ID: "u-admin", Username: "root-admin", Password: "h1", SubToken: "t1", IsAdmin: true},
		{ID: "u-user", Username: "alice", Password: "h2", SubToken: "t2"},
	} {
		if _, err := us.UpsertUser(u); err != nil {
			t.Fatal(err)
		}
		if err := us.SetPassword(u.ID, u.Password); err != nil {
			t.Fatal(err)
		}
		if u.IsAdmin {
			if err := us.SetIsAdmin(u.ID, true); err != nil {
				t.Fatal(err)
			}
		}
	}
	if _, _, _, err := us.GetPasswordByUsername("root-admin"); !errors.Is(err, users.ErrUserNotFound) {
		t.Fatalf("管理员应视为不存在，err=%v", err)
	}
	id, hash, tok, err := us.GetPasswordByUsername("alice")
	if err != nil || id != "u-user" || hash != "h2" || tok != "t2" {
		t.Fatalf("普通用户 got (%q,%q,%q,%v)", id, hash, tok, err)
	}
}
