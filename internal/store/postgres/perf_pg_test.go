package postgres

import (
	"context"
	"fmt"
	"os"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"

	"pulse/internal/accesslogs"
	"pulse/internal/users"
)

// openTestDB 在有 PULSE_TEST_DATABASE_URL 时返回已初始化 schema 的 DB，否则跳过。
// 会清空测试用到的表，切勿指向生产库。
func openTestDB(t *testing.T) *DB {
	t.Helper()
	dsn := os.Getenv("PULSE_TEST_DATABASE_URL")
	if dsn == "" {
		t.Skip("PULSE_TEST_DATABASE_URL not set; skipping postgres integration test")
	}
	pool, err := pgxpool.New(context.Background(), dsn)
	if err != nil {
		t.Fatalf("pgxpool.New: %v", err)
	}
	db := &DB{conn: pool}
	if err := db.init(); err != nil {
		pool.Close()
		t.Fatalf("init schema: %v", err)
	}
	t.Cleanup(pool.Close)
	return db
}

func TestPGAccessLogInsert(t *testing.T) {
	db := openTestDB(t)
	ctx := context.Background()
	if _, err := db.conn.Exec(ctx, `TRUNCATE access_logs`); err != nil {
		t.Fatal(err)
	}
	store := db.AccessLogStore()
	const n = 5000
	entries := make([]accesslogs.Entry, n)
	base := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	for i := range entries {
		entries[i] = accesslogs.Entry{
			NodeID: "n1", Username: fmt.Sprintf("user%d", i%300), SourceIP: "10.0.0.1", SourcePort: "5555",
			Destination: fmt.Sprintf("tcp:host%d.example.com:443", i), RemoteIP: "1.2.3.4",
			RouteTag: "HK >> direct", Protocol: "vless", InboundTag: "vless-443",
			CreatedAt: base.Add(time.Duration(i) * time.Millisecond),
		}
	}
	const rounds = 5
	start := time.Now()
	for r := 0; r < rounds; r++ {
		if err := store.Insert(entries); err != nil {
			t.Fatalf("insert: %v", err)
		}
	}
	t.Logf("access log insert: %d rows × %d rounds, avg %v / batch", n, rounds, time.Since(start)/rounds)

	var cnt int64
	var last time.Time
	if err := db.conn.QueryRow(ctx, `SELECT count(*), max(created_at) FROM access_logs`).Scan(&cnt, &last); err != nil {
		t.Fatal(err)
	}
	if cnt != n*rounds || !last.Equal(entries[n-1].CreatedAt) {
		t.Fatalf("count=%d last=%v, want %d / %v", cnt, last, n*rounds, entries[n-1].CreatedAt)
	}
	got, err := store.List(accesslogs.ListParams{Limit: 1})
	if err != nil || len(got) != 1 || got[0].RouteTag != "HK >> direct" || got[0].InboundTag != "vless-443" {
		t.Fatalf("list: %v %+v", err, got)
	}
	// 超过 65535/10 行的大批量也必须能写入（旧的多行 VALUES 写法会超参数上限）。
	big := make([]accesslogs.Entry, 0, 7000)
	for len(big) < 7000 {
		big = append(big, entries...)
	}
	if err := store.Insert(big[:7000]); err != nil {
		t.Fatalf("insert 7000: %v", err)
	}
}

func TestPGApplyUsage(t *testing.T) {
	db := openTestDB(t)
	ctx := context.Background()
	for _, tbl := range []string{"users", "user_node_daily_usage"} {
		if _, err := db.conn.Exec(ctx, "TRUNCATE "+tbl); err != nil {
			t.Fatal(err)
		}
	}
	s := db.UserStore()
	prevOnline := time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
	expire := time.Date(2030, 1, 1, 0, 0, 0, 0, time.UTC)
	for _, u := range []users.User{
		{ID: "u1", Username: "alice", Status: users.StatusLimited, UploadBytes: 100, DownloadBytes: 200, RawUploadBytes: 1, Connections: 9, ExpireAt: &expire, Note: "keep"},
		{ID: "u2", Username: "bob", OnlineAt: &prevOnline, Devices: 4},
	} {
		if _, err := s.UpsertUser(u); err != nil {
			t.Fatal(err)
		}
	}
	now := time.Date(2026, 12, 7, 8, 0, 0, 0, time.UTC)
	err := s.ApplyUsage([]users.UsageUpdate{
		{UserID: "u2", Connections: 0, Devices: 0},
		{UserID: "u1", UploadDelta: 10, DownloadDelta: 20, RawUploadDelta: 3, RawDownloadDelta: 4, Connections: 2, Devices: 1, OnlineAt: &now},
		{UserID: "ghost", UploadDelta: 1},
	}, []users.UserNodeTraffic{
		{UserID: "u1", NodeID: "n1", Date: "2026-12-07", Upload: 5, Download: 6, RawUpload: 1, RawDownload: 2},
		{UserID: "u1", NodeID: "n1", Date: "2026-12-07", Upload: 5, Download: 4, RawUpload: 1, RawDownload: 1}, // 同键合并
		{UserID: "u1", NodeID: "n2", Date: "2026-12-07", Upload: 1},
	})
	if err != nil {
		t.Fatalf("ApplyUsage: %v", err)
	}
	// 再来一次，验证日流量 ON CONFLICT 累加
	if err := s.ApplyUsage(nil, []users.UserNodeTraffic{{UserID: "u1", NodeID: "n1", Date: "2026-12-07", Upload: 100}}); err != nil {
		t.Fatal(err)
	}

	a, _ := s.GetUser("u1")
	if a.UploadBytes != 110 || a.DownloadBytes != 220 || a.UsedBytes != 330 ||
		a.RawUploadBytes != 4 || a.RawDownloadBytes != 4 || a.Connections != 2 || a.Devices != 1 {
		t.Fatalf("alice counters wrong: %+v", a)
	}
	if a.OnlineAt == nil || !a.OnlineAt.Equal(now) {
		t.Fatalf("alice online_at=%v want %v", a.OnlineAt, now)
	}
	if a.Status != users.StatusLimited || a.Note != "keep" || a.ExpireAt == nil || !a.ExpireAt.Equal(expire) {
		t.Fatalf("ApplyUsage must not touch admin fields: %+v", a)
	}
	b, _ := s.GetUser("u2")
	if b.Devices != 0 || b.OnlineAt == nil || !b.OnlineAt.Equal(prevOnline) {
		t.Fatalf("bob: devices=%d online=%v (online_at must be kept when nil)", b.Devices, b.OnlineAt)
	}
	usage, err := s.ListUserNodeUsage("u1")
	if err != nil {
		t.Fatal(err)
	}
	byNode := map[string]users.UserNodeUsage{}
	for _, u := range usage {
		byNode[u.NodeID] = u
	}
	if n1 := byNode["n1"]; n1.UploadBytes != 110 || n1.DownloadBytes != 10 || n1.RawUploadBytes != 2 || n1.RawDownloadBytes != 3 {
		t.Fatalf("n1 usage=%+v", n1)
	}
	if n2 := byNode["n2"]; n2.UploadBytes != 1 {
		t.Fatalf("n2 usage=%+v", n2)
	}
}

// TestPGTimeSeriesIndexes 用约一年的数据量对比仪表盘/状态页查询在有无索引时的耗时。
func TestPGTimeSeriesIndexes(t *testing.T) {
	db := openTestDB(t)
	ctx := context.Background()
	for _, tbl := range []string{"users", "user_node_daily_usage", "node_uptime_log", "nodes"} {
		if _, err := db.conn.Exec(ctx, "TRUNCATE "+tbl); err != nil {
			t.Fatal(err)
		}
	}
	seed := []string{
		`INSERT INTO users (id, username, created_at) SELECT 'u'||g, 'user'||g, '2026-01-01T00:00:00Z' FROM generate_series(1, 5000) g`,
		`INSERT INTO nodes (id, name, base_url) SELECT 'n'||n, 'n'||n, '' FROM generate_series(1, 10) n`,
		// 一年 × 每天 5000 个有流量的 (user,node) 组合 ≈ 180 万行
		`INSERT INTO user_node_daily_usage (user_id, node_id, date, upload_bytes, download_bytes)
		 SELECT 'u'||g, 'n'||(1 + (g + d) % 10), to_char(now() - make_interval(days => d), 'YYYY-MM-DD'), g, d
		 FROM generate_series(1, 5000) g, generate_series(0, 364) d`,
		// 30 天 × 10 节点 × 每 30 秒一条 ≈ 86 万行
		`INSERT INTO node_uptime_log (node_id, checked_at, online, running)
		 SELECT 'n'||n, to_char((now() - make_interval(secs => s * 30)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'), 1, 1
		 FROM generate_series(1, 10) n, generate_series(0, 30*2880) s`,
		`ANALYZE user_node_daily_usage`, `ANALYZE node_uptime_log`,
	}
	for _, q := range seed {
		if _, err := db.conn.Exec(ctx, q); err != nil {
			t.Fatalf("seed: %v\n%s", err, q)
		}
	}
	us := db.UserStore()
	ns := db.NodeStore()
	timeIt := func(label string, fn func() error) time.Duration {
		if err := fn(); err != nil { // 预热
			t.Fatalf("%s: %v", label, err)
		}
		const n = 5
		start := time.Now()
		for i := 0; i < n; i++ {
			_ = fn()
		}
		d := time.Since(start) / n
		t.Logf("%-28s %v", label, d)
		return d
	}
	queries := []struct {
		name string
		fn   func() error
	}{
		{"ListTodayUserStats", func() error { _, err := us.ListTodayUserStats(20); return err }},
		{"ListTodayNodeUserStats", func() error { _, err := us.ListTodayNodeUserStats("n3", 20); return err }},
		{"ListTodayUserNodeStats", func() error { _, err := us.ListTodayUserNodeStats("user42"); return err }},
		{"ListNodeUptimeBars(3)", func() error { _, err := ns.ListNodeUptimeBars(3); return err }},
		{"ListNodeUptimeSummary(1)", func() error { _, err := ns.ListNodeUptimeSummary(1); return err }},
	}
	drop := []string{
		`DROP INDEX IF EXISTS idx_user_node_daily_usage_date_node`,
		`DROP INDEX IF EXISTS idx_node_uptime_log_checked_at`,
	}
	for _, q := range drop {
		if _, err := db.conn.Exec(ctx, q); err != nil {
			t.Fatal(err)
		}
	}
	before := make([]time.Duration, len(queries))
	t.Log("--- without indexes ---")
	for i, q := range queries {
		before[i] = timeIt(q.name, q.fn)
	}
	// 重新跑迁移里的建索引语句
	for _, m := range schemaMigrations {
		if m.version != 7 {
			continue
		}
		for _, stmt := range m.stmts {
			if _, err := db.conn.Exec(ctx, stmt); err != nil {
				t.Fatal(err)
			}
		}
	}
	t.Log("--- with indexes ---")
	for i, q := range queries {
		after := timeIt(q.name, q.fn)
		t.Logf("%-28s speedup ×%.0f", q.name, float64(before[i])/float64(after))
	}
}
