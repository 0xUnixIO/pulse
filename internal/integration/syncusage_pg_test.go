package integration_test

// SyncUsage 在真实 Postgres 上的规模测试：N 用户 × M 节点，每节点一部分用户有流量。
// 默认跳过；设置 PULSE_TEST_DATABASE_URL 指向一个可清空的库后运行：
//
//	PULSE_TEST_DATABASE_URL=postgres://... go test -run TestSyncUsagePGScale -v ./internal/integration/
//
// 会清空 users / user_inbounds / nodes / inbounds / user_node_daily_usage 等表，切勿指向生产库。

import (
	"context"
	"errors"
	"fmt"
	"os"
	"strconv"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"

	"pulse/internal/inbounds"
	"pulse/internal/jobs"
	"pulse/internal/nodes"
	pgStore "pulse/internal/store/postgres"
)

func envInt(name string, def int) int {
	if v, err := strconv.Atoi(os.Getenv(name)); err == nil && v > 0 {
		return v
	}
	return def
}

func TestSyncUsagePGScale(t *testing.T) {
	dsn := os.Getenv("PULSE_TEST_DATABASE_URL")
	if dsn == "" {
		t.Skip("PULSE_TEST_DATABASE_URL not set")
	}
	numUsers := envInt("PULSE_SCALE_USERS", 5000)
	numNodes := envInt("PULSE_SCALE_NODES", 10)
	activePct := envInt("PULSE_SCALE_ACTIVE_PCT", 10)
	ctx := context.Background()

	db, err := pgStore.Open(dsn)
	if err != nil {
		t.Fatalf("open: %v", err)
	}
	defer db.Close()
	raw, err := pgxpool.New(ctx, dsn)
	if err != nil {
		t.Fatalf("raw pool: %v", err)
	}
	defer raw.Close()

	for _, tbl := range []string{"users", "user_inbounds", "nodes", "inbounds", "user_node_daily_usage", "node_daily_usage", "node_uptime_log"} {
		if _, err := raw.Exec(ctx, "TRUNCATE "+tbl); err != nil {
			t.Fatalf("truncate %s: %v", tbl, err)
		}
	}
	now := time.Now().UTC().Format(time.RFC3339Nano)
	if _, err := raw.Exec(ctx, `
		INSERT INTO users (id, username, status, traffic_limit_bytes, created_at, sub_token, uuid, secret)
		SELECT 'u'||g, 'user'||g, 'active', 1099511627776, $1, 'tok'||g, 'uuid'||g, 'sec'||g
		FROM generate_series(1, $2) g`, now, numUsers); err != nil {
		t.Fatalf("seed users: %v", err)
	}
	nodeStore := db.NodeStore()
	ibStore := db.InboundStore()
	for n := 1; n <= numNodes; n++ {
		nid := fmt.Sprintf("n%d", n)
		if _, err := nodeStore.Upsert(nodes.Node{ID: nid, Name: nid, BaseURL: "http://" + nid}); err != nil {
			t.Fatalf("node: %v", err)
		}
		if _, err := ibStore.UpsertInbound(inbounds.Inbound{
			ID: "ib-" + nid, NodeID: nid, Protocol: "vless", Tag: "vless-" + nid, Port: 443, TrafficRate: 1.5,
		}); err != nil {
			t.Fatalf("inbound: %v", err)
		}
	}
	if _, err := raw.Exec(ctx, `
		INSERT INTO user_inbounds (id, user_id, inbound_id, node_id, created_at)
		SELECT 'ui-'||g||'-'||n, 'u'||g, 'ib-n'||n, 'n'||n, $1
		FROM generate_series(1, $2) g, generate_series(1, $3) n`, now, numUsers, numNodes); err != nil {
		t.Fatalf("seed user_inbounds: %v", err)
	}

	userStore := db.UserStore()
	buf := nodes.NewUsageBuffer()
	activeEvery := 100 / activePct
	fill := func(seq uint64) {
		for n := 1; n <= numNodes; n++ {
			stats := nodes.UsageStats{Available: true, Running: true}
			for g := 1; g <= numUsers; g++ {
				if (g+n)%activeEvery != 0 {
					continue
				}
				stats.Users = append(stats.Users, nodes.UserUsage{
					User:          fmt.Sprintf("user%d@vless-n%d", g, n),
					UploadTotal:   1000,
					DownloadTotal: 3000,
					Connections:   2,
					SourceIPs:     []string{fmt.Sprintf("10.0.%d.%d", g/250, g%250)},
				})
			}
			if err := buf.Append(fmt.Sprintf("n%d", n), seq, stats); err != nil {
				t.Fatalf("append: %v", err)
			}
		}
	}
	dial := func(string) (*nodes.Client, error) { return nil, errors.New("no network in scale test") }

	xacts := func() int64 {
		time.Sleep(1200 * time.Millisecond) // 等其他 backend 把统计刷进共享内存
		var v int64
		_ = raw.QueryRow(ctx, `SELECT xact_commit FROM pg_stat_database WHERE datname = current_database()`).Scan(&v)
		return v
	}

	const rounds = 3
	var total time.Duration
	var totalX int64
	for r := 1; r <= rounds; r++ {
		fill(uint64(r))
		before := xacts()
		start := time.Now()
		res, err := jobs.SyncUsageWith(ctx, userStore, nodeStore, ibStore, dial, jobs.ApplyOptions{}, nil, buf)
		el := time.Since(start)
		if err != nil {
			t.Fatalf("sync: %v", err)
		}
		x := xacts() - before - 1 // 减去 xacts() 自身那次查询
		total += el
		totalX += x
		t.Logf("round %d: %v, ~%d DB transactions, users_updated=%d nodes_synced=%d", r, el, x, res.UsersUpdated, res.NodesSynced)
	}
	t.Logf("SCALE users=%d nodes=%d active=%d%%: avg %v / round, avg ~%d DB transactions / round",
		numUsers, numNodes, activePct, total/rounds, totalX/rounds)

	// 正确性：每个用户在每个节点上每轮活跃 1/activeEvery 次（按 (g+n)%activeEvery），
	// 计费 = (1000+3000) × 1.5 倍率 × 2.2 放大。
	var sumUsed, sumRaw int64
	if err := raw.QueryRow(ctx, `SELECT COALESCE(SUM(used_bytes),0), COALESCE(SUM(raw_upload_bytes+raw_download_bytes),0) FROM users`).Scan(&sumUsed, &sumRaw); err != nil {
		t.Fatalf("sum: %v", err)
	}
	var activePairs int64
	for n := 1; n <= numNodes; n++ {
		for g := 1; g <= numUsers; g++ {
			if (g+n)%activeEvery == 0 {
				activePairs++
			}
		}
	}
	wantUsed := activePairs * rounds * (1500*22/10 + 4500*22/10)
	wantRaw := activePairs * rounds * (1000*22/10 + 3000*22/10)
	if sumUsed != wantUsed || sumRaw != wantRaw {
		t.Fatalf("sum used=%d raw=%d, want used=%d raw=%d", sumUsed, sumRaw, wantUsed, wantRaw)
	}
	var sumDaily int64
	if err := raw.QueryRow(ctx, `SELECT COALESCE(SUM(upload_bytes+download_bytes),0) FROM user_node_daily_usage`).Scan(&sumDaily); err != nil {
		t.Fatalf("daily: %v", err)
	}
	if sumDaily != wantUsed {
		t.Fatalf("user_node_daily_usage sum=%d want %d", sumDaily, wantUsed)
	}
}
