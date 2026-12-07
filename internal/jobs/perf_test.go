package jobs

import (
	"reflect"
	"testing"

	"pulse/internal/inbounds"
	"pulse/internal/nodes"
	"pulse/internal/routerules"
	"pulse/internal/users"
)

func TestReferencedNodeInboundCreds(t *testing.T) {
	ibs := []inbounds.Inbound{
		{ID: "a", OutboundID: "nodeib:ib-x:uib-1"},
		{ID: "b", OutboundID: "ob-plain"},
		{ID: "c", OutboundID: ""},
		{ID: "d", OutboundID: "nodeib:ib-y:uib-1"}, // 重复凭据只取一次
		{ID: "e", OutboundID: "nodeib:malformed"},
	}
	rules := []routerules.RouteRule{
		{OutboundID: "nodeib:ib-z:uib-2"},
		{OutboundID: "direct"},
	}
	got := referencedNodeInboundCreds(ibs, rules)
	want := []string{"uib-2", "uib-1"}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v, want %v", got, want)
	}
}

// TestSyncUsage_IdleUsersNotWritten 验证空闲用户（无流量、连接/设备数本就为 0）不产生写入，
// 而上轮有连接、本轮空闲的用户会被清零。
func TestSyncUsage_IdleUsersNotWritten(t *testing.T) {
	nodeStore := nodes.NewMemoryStore()
	base := users.NewMemoryStore()
	store := &countingUserStore{MemoryStore: base}
	_, _ = nodeStore.Upsert(nodes.Node{ID: "n1", Name: "n1"})
	for _, u := range []users.User{
		{ID: "u1", Username: "alice", Status: users.StatusActive},
		{ID: "u2", Username: "bob", Status: users.StatusActive},                   // 空闲
		{ID: "u3", Username: "carol", Status: users.StatusActive, Connections: 3}, // 上轮有连接
	} {
		_, _ = base.UpsertUser(u)
		_, _ = base.UpsertUserInbound(users.UserInbound{ID: u.ID + "-ib", UserID: u.ID, NodeID: "n1"})
	}
	buf := nodes.NewUsageBuffer()
	_ = buf.Append("n1", 1, nodes.UsageStats{Available: true, Running: true,
		Users: []nodes.UserUsage{{User: "alice", UploadTotal: 10, DownloadTotal: 10, Connections: 1}}})

	res, err := SyncUsageWith(t.Context(), store, nodeStore, inbounds.NewMemoryStore(), noDial, ApplyOptions{}, nil, buf)
	if err != nil {
		t.Fatal(err)
	}
	if res.UsersUpdated != 3 {
		t.Fatalf("UsersUpdated=%d want 3", res.UsersUpdated)
	}
	if store.applyCalls != 1 {
		t.Fatalf("ApplyUsage calls=%d want 1 (单次批量写)", store.applyCalls)
	}
	ids := map[string]bool{}
	for _, u := range store.lastUpdates {
		ids[u.UserID] = true
	}
	if !ids["u1"] || ids["u2"] || !ids["u3"] {
		t.Fatalf("written users=%v, want u1 and u3 only", ids)
	}
	carol, _ := base.GetUser("u3")
	if carol.Connections != 0 {
		t.Fatalf("carol.Connections=%d want 0", carol.Connections)
	}
	alice, _ := base.GetUser("u1")
	if alice.UsedBytes != 44 || alice.Connections != 1 || alice.OnlineAt == nil {
		t.Fatalf("alice=%+v", alice)
	}
}

type countingUserStore struct {
	*users.MemoryStore
	applyCalls  int
	lastUpdates []users.UsageUpdate
}

func (s *countingUserStore) ApplyUsage(up []users.UsageUpdate, nt []users.UserNodeTraffic) error {
	s.applyCalls++
	s.lastUpdates = up
	return s.MemoryStore.ApplyUsage(up, nt)
}

func noDial(string) (*nodes.Client, error) { return nil, errNoDial }

var errNoDial = errorString("no dial in test")

type errorString string

func (e errorString) Error() string { return string(e) }
