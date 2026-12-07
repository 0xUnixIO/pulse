package jobs

import (
	"context"
	"encoding/json"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"pulse/internal/inbounds"
	"pulse/internal/nodes"
	"pulse/internal/users"
)

// recordingHub 记录每个节点收到的 RPC 方法名。
type recordingHub struct {
	mu    sync.Mutex
	calls map[string][]string // nodeID → methods
}

func (h *recordingHub) Call(_ context.Context, nodeID, method string, _ any) (json.RawMessage, error) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.calls == nil {
		h.calls = make(map[string][]string)
	}
	h.calls[nodeID] = append(h.calls[nodeID], method)
	if method == "Restart" || method == "Start" {
		return json.RawMessage(`{"running":true}`), nil
	}
	return json.RawMessage(`{}`), nil
}

func recordingDial(hub *recordingHub) NodeDialer {
	return func(nodeID string) (*nodes.Client, error) { return nodes.NewClientWithHub(nodeID, hub), nil }
}

func (h *recordingHub) methods(nodeID string) []string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return append([]string(nil), h.calls[nodeID]...)
}

// flipFixture：n1 本轮推送的流量让 alice 超限；n2 最近推送过但本轮没有新帧（push 空闲）。
// aliceOnN2 控制 alice 是否也在 n2 上有入站。
func flipFixture(t *testing.T, aliceOnN2 bool) (*users.MemoryStore, *nodes.MemoryStore, *inbounds.MemoryStore, *nodes.UsageBuffer) {
	t.Helper()
	ns := nodes.NewMemoryStore()
	us := users.NewMemoryStore()
	ibs := inbounds.NewMemoryStore()
	for _, id := range []string{"n1", "n2"} {
		_, _ = ns.Upsert(nodes.Node{ID: id, Name: id})
		_, _ = ibs.UpsertInbound(inbounds.Inbound{ID: "ib-" + id, NodeID: id, Protocol: "vless", Tag: "vless-" + id, Port: 443})
	}
	_, _ = us.UpsertUser(users.User{ID: "u1", Username: "alice", Status: users.StatusActive, TrafficLimit: 100})
	_, _ = us.UpsertUser(users.User{ID: "u2", Username: "bob", Status: users.StatusActive})
	_, _ = us.UpsertUserInbound(users.UserInbound{ID: "a1", UserID: "u1", NodeID: "n1", InboundID: "ib-n1", UUID: "11111111-1111-1111-1111-111111111111"})
	_, _ = us.UpsertUserInbound(users.UserInbound{ID: "b2", UserID: "u2", NodeID: "n2", InboundID: "ib-n2", UUID: "22222222-2222-2222-2222-222222222222"})
	if aliceOnN2 {
		_, _ = us.UpsertUserInbound(users.UserInbound{ID: "a2", UserID: "u1", NodeID: "n2", InboundID: "ib-n2", UUID: "33333333-3333-3333-3333-333333333333"})
	}
	buf := nodes.NewUsageBuffer()
	_ = buf.Append("n2", 1, nodes.UsageStats{Available: true, Running: true})
	buf.Drain("n2") // n2 进入 push 模式，但本轮没有待处理帧
	_ = buf.Append("n1", 1, nodes.UsageStats{Available: true, Running: true,
		Users: []nodes.UserUsage{{User: "alice", UploadTotal: 1000}}})
	return us, ns, ibs, buf
}

// 回归：状态翻转的那一轮，push 空闲节点曾以 nil client 进入下发队列，空指针 panic 打崩进程。
func TestSyncUsage_FlipWithPushIdleNode(t *testing.T) {
	t.Run("idle node without the user is left alone", func(t *testing.T) {
		us, ns, ibs, buf := flipFixture(t, false)
		hub := &recordingHub{}
		res, err := SyncUsageWith(context.Background(), us, ns, ibs, recordingDial(hub), ApplyOptions{}, nil, buf)
		if err != nil {
			t.Fatal(err)
		}
		if got := hub.methods("n2"); len(got) != 0 {
			t.Fatalf("push 空闲且不含变化用户的节点不应收到任何下发，got %v", got)
		}
		if got := hub.methods("n1"); len(got) == 0 {
			t.Fatalf("n1 应收到 alice 的变更下发, errors=%v", res.Errors)
		}
	})
	t.Run("idle node carrying the user gets a hot update, not a restart", func(t *testing.T) {
		us, ns, ibs, buf := flipFixture(t, true)
		hub := &recordingHub{}
		if _, err := SyncUsageWith(context.Background(), us, ns, ibs, recordingDial(hub), ApplyOptions{}, nil, buf); err != nil {
			t.Fatal(err)
		}
		got := hub.methods("n2")
		if len(got) == 0 {
			t.Fatal("alice 在 n2 上也有入站，n2 必须收到变更，否则超限用户在 n2 上仍可用")
		}
		for _, m := range got {
			if m == "Restart" {
				t.Fatalf("应走 RemoveUser 热更新而不是整机重启，got %v", got)
			}
		}
	})
}

// ctx 已取消（server 关闭中）时，已从缓冲取出并 ack 的 push 数据必须照常记账。
func TestSyncUsage_CanceledContextKeepsPushedUsage(t *testing.T) {
	ns := nodes.NewMemoryStore()
	us := users.NewMemoryStore()
	_, _ = ns.Upsert(nodes.Node{ID: "n1", Name: "n1"})
	_, _ = us.UpsertUser(users.User{ID: "u1", Username: "alice", Status: users.StatusActive})
	_, _ = us.UpsertUserInbound(users.UserInbound{ID: "a1", UserID: "u1", NodeID: "n1"})
	buf := nodes.NewUsageBuffer()
	_ = buf.Append("n1", 1, nodes.UsageStats{Available: true, Running: true,
		Users: []nodes.UserUsage{{User: "alice", UploadTotal: 10, DownloadTotal: 10}}})

	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := SyncUsageWith(ctx, us, ns, inbounds.NewMemoryStore(), noDial, ApplyOptions{}, nil, buf); err != nil {
		t.Fatal(err)
	}
	alice, _ := us.GetUser("u1")
	if alice.UsedBytes != 44 {
		t.Fatalf("UsedBytes=%d want 44：ctx 取消时已 ack 的流量被丢弃", alice.UsedBytes)
	}
}

type uptimeCountingNodes struct {
	*nodes.MemoryStore
	uptimeCalls atomic.Int32
}

func (s *uptimeCountingNodes) RecordNodeUptime(id string, online, running bool) error {
	s.uptimeCalls.Add(1)
	return s.MemoryStore.RecordNodeUptime(id, online, running)
}

func TestFlushPushedUsage(t *testing.T) {
	ns := &uptimeCountingNodes{MemoryStore: nodes.NewMemoryStore()}
	us := users.NewMemoryStore()
	_, _ = ns.Upsert(nodes.Node{ID: "n1", Name: "n1"})
	_, _ = ns.Upsert(nodes.Node{ID: "n2", Name: "n2"}) // 从未推送过：flush 不应去拉取，也不应记离线
	_, _ = us.UpsertUser(users.User{ID: "u1", Username: "alice", Status: users.StatusActive})
	_, _ = us.UpsertUserInbound(users.UserInbound{ID: "a1", UserID: "u1", NodeID: "n1"})
	buf := nodes.NewUsageBuffer()
	_ = buf.Append("n1", 1, nodes.UsageStats{Available: true, Running: true,
		Users: []nodes.UserUsage{{User: "alice", UploadTotal: 10, DownloadTotal: 10}}})

	res, err := FlushPushedUsage(context.Background(), us, ns, inbounds.NewMemoryStore(), ApplyOptions{}, nil, buf)
	if err != nil {
		t.Fatal(err)
	}
	if len(res.Errors) != 0 {
		t.Fatalf("flush 不应产生错误（关闭时节点 RPC 不可用是预期的）: %v", res.Errors)
	}
	if alice, _ := us.GetUser("u1"); alice.UsedBytes != 44 {
		t.Fatalf("UsedBytes=%d want 44", alice.UsedBytes)
	}
	if n := ns.uptimeCalls.Load(); n != 0 {
		t.Fatalf("flush 写了 %d 条可用性记录，关闭时不应把节点记为离线", n)
	}
	if _, ok := buf.Drain("n1"); ok {
		t.Fatal("flush 后缓冲应已清空")
	}
}

func TestLockUsers_ReleasedOnPanic(t *testing.T) {
	func() {
		defer func() { _ = recover() }()
		unlock := lockUsers()
		defer unlock()
		panic("boom")
	}()
	if !mu.TryLock() {
		t.Fatal("临界区 panic 后 mu 仍被持有：之后所有计费轮次都会永久阻塞")
	}
	mu.Unlock()

	unlock := lockUsers()
	unlock()
	unlock() // 幂等：重复调用不会对未加锁的 mutex 解锁
	if !mu.TryLock() {
		t.Fatal("unlock 后 mu 应可用")
	}
	mu.Unlock()
}

func TestScheduler_RecoversPanicAndWaits(t *testing.T) {
	var runs atomic.Int32
	s := NewScheduler(nil)
	s.Add(Job{Name: "panicky", Interval: 5 * time.Millisecond, Fn: func(context.Context) error {
		runs.Add(1)
		panic("job bug")
	}})
	ctx, cancel := context.WithCancel(context.Background())
	s.Start(ctx)
	deadline := time.Now().Add(2 * time.Second)
	for runs.Load() < 3 && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
	}
	cancel()
	if runs.Load() < 3 {
		t.Fatalf("panic 后任务应继续按周期执行，runs=%d", runs.Load())
	}
	if !s.Wait(time.Second) {
		t.Fatal("ctx 取消后 Wait 应在超时前返回")
	}
}
