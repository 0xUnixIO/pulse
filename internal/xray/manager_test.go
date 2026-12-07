package xray

import (
	"fmt"
	"sort"
	"strconv"
	"testing"

	"github.com/0xUnixIO/Xray-core/app/stats/command"
	"github.com/0xUnixIO/Xray-core/common/conntrack"

	"pulse/internal/coremanager"
)

func TestApplyTrafficStatsUsesInboundTotals(t *testing.T) {
	result := coremanager.UsageStats{}
	applyTrafficStats(&result, []*command.Stat{
		{Name: "user>>>alice@vless-in>>>traffic>>>uplink", Value: 70},
		{Name: "user>>>alice@vless-in>>>traffic>>>downlink", Value: 30},
		{Name: "inbound>>>vless-in>>>traffic>>>uplink", Value: 170},
		{Name: "inbound>>>vless-in>>>traffic>>>downlink", Value: 230},
		{Name: "outbound>>>direct>>>traffic>>>uplink", Value: 999},
	})

	// 节点总流量始终以用户明细汇总为准（实际代理流量），
	// inbound/outbound 统计包含非用户流量，一律忽略。
	if result.UploadTotal != 70 || result.DownloadTotal != 30 {
		t.Fatalf("node traffic=%d/%d, want user totals 70/30", result.UploadTotal, result.DownloadTotal)
	}
	if len(result.Users) != 1 || result.Users[0].UploadTotal != 70 || result.Users[0].DownloadTotal != 30 {
		t.Fatalf("user traffic=%+v, want alice 70/30", result.Users)
	}
}

func TestApplyTrafficStatsFallsBackToUserTotals(t *testing.T) {
	result := coremanager.UsageStats{}
	applyTrafficStats(&result, []*command.Stat{
		{Name: "user>>>alice@vless-in>>>traffic>>>uplink", Value: 70},
		{Name: "user>>>alice@vless-in>>>traffic>>>downlink", Value: 30},
	})

	if result.UploadTotal != 70 || result.DownloadTotal != 30 {
		t.Fatalf("node traffic=%d/%d, want fallback 70/30", result.UploadTotal, result.DownloadTotal)
	}
}

func TestParseSessionLog_AccessLog_IPv4(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	m.parseSessionLog("from 1.2.3.4:12345 accepted tcp:example.com:443 [proxy] email: alice@vless-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	ips := m.sessionSourceIPs["alice@vless-in"]
	if len(ips) != 1 {
		t.Fatalf("expected 1 IP, got %d", len(ips))
	}
	if _, ok := ips["1.2.3.4"]; !ok {
		t.Errorf("expected IP 1.2.3.4, got %v", ips)
	}
}

func TestParseSessionLog_AccessLog_IPv6(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	m.parseSessionLog("from [2001:db8::1]:8080 accepted tcp:example.com:443 [proxy] email: bob@trojan-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	ips := m.sessionSourceIPs["bob@trojan-in"]
	if len(ips) != 1 {
		t.Fatalf("expected 1 IP, got %d", len(ips))
	}
	if _, ok := ips["2001:db8::1"]; !ok {
		t.Errorf("expected IP 2001:db8::1, got %v", ips)
	}
}

func TestParseSessionLog_AccessLog_Rejected(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	m.parseSessionLog("from 1.2.3.4:12345 rejected tcp:example.com:443 email: alice@vless-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	if len(m.sessionSourceIPs) != 0 {
		t.Errorf("rejected connections should not be tracked, got %v", m.sessionSourceIPs)
	}
}

func TestParseSessionLog_AccessLog_NoEmail(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	m.parseSessionLog("from 1.2.3.4:12345 accepted tcp:example.com:443 [proxy]")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	if len(m.sessionSourceIPs) != 0 {
		t.Errorf("no email lines should not be tracked, got %v", m.sessionSourceIPs)
	}
}

func TestParseSessionLog_AccessLog_MultipleIPs(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	m.parseSessionLog("from 1.1.1.1:111 accepted tcp:a.com:443 [p] email: alice@vless-in")
	m.parseSessionLog("from 2.2.2.2:222 accepted tcp:b.com:443 [p] email: alice@vless-in")
	m.parseSessionLog("from 1.1.1.1:333 accepted tcp:c.com:443 [p] email: alice@vless-in") // duplicate IP
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	ips := m.sessionSourceIPs["alice@vless-in"]
	if len(ips) != 2 {
		t.Fatalf("expected 2 unique IPs, got %d: %v", len(ips), ips)
	}
}

func TestParseSessionLog_AccessLog_MultipleUsers(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	m.parseSessionLog("from 1.1.1.1:111 accepted tcp:a.com:443 [p] email: alice@vless-in")
	m.parseSessionLog("from 2.2.2.2:222 accepted tcp:b.com:443 [p] email: alice@trojan-in")
	m.parseSessionLog("from 3.3.3.3:333 accepted tcp:c.com:443 [p] email: bob@vless-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	if len(m.sessionSourceIPs["alice@vless-in"]) != 1 {
		t.Errorf("alice@vless-in: want 1 IP, got %v", m.sessionSourceIPs["alice@vless-in"])
	}
	if len(m.sessionSourceIPs["alice@trojan-in"]) != 1 {
		t.Errorf("alice@trojan-in: want 1 IP, got %v", m.sessionSourceIPs["alice@trojan-in"])
	}
	if len(m.sessionSourceIPs["bob@vless-in"]) != 1 {
		t.Errorf("bob@vless-in: want 1 IP, got %v", m.sessionSourceIPs["bob@vless-in"])
	}
}

func TestParseSessionLog_SessionMeta(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	defer m.mu.Unlock()
	m.parseSessionLog("[Info] [42] proxy/anytls: anytls: alice@vless-in tunnelling to tcp:example.com:443")
	m.parseSessionLog("[Info] [43] proxy/vless/inbound: firstLen = 100")
	m.parseSessionLog("[Info] [43] proxy/freedom: connection opened to tcp:example.com:443, local endpoint 10.0.0.2:5000, remote endpoint 93.184.216.34:443")

	if p, _ := m.sessionProtocol.get("42"); p != "anytls" {
		t.Errorf("session 42 protocol=%q want anytls", p)
	}
	if p, _ := m.sessionProtocol.get("43"); p != "vless" {
		t.Errorf("session 43 protocol=%q want vless", p)
	}
	if ip, _ := m.sessionRemoteIP.get("43"); ip != "93.184.216.34" {
		t.Errorf("session 43 remote=%q", ip)
	}

	// 出错结束的连接提前释放。
	m.parseSessionLog("[Info] [43] app/proxyman/outbound: failed to process outbound traffic")
	if _, ok := m.sessionProtocol.get("43"); ok {
		t.Error("session 43 should be released after its end log")
	}
	if _, ok := m.sessionRemoteIP.get("43"); ok {
		t.Error("session 43 remote IP should be released after its end log")
	}
}

// 回归：正常关闭的连接不打任何结束日志，会话元数据曾只增不减（节点 5 周 433 MB）。
func TestParseSessionLog_MetaBoundedWithoutEndLogs(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	defer m.mu.Unlock()
	for i := 0; i < maxSessionMeta*3; i++ {
		sid := strconv.Itoa(1_000_000 + i)
		m.parseSessionLog("[Info] [" + sid + "] proxy/anytls: anytls: alice@any-in tunnelling to tcp:example.com:443")
		m.parseSessionLog("[Info] [" + sid + "] proxy/freedom: connection opened to tcp:example.com:443, local endpoint 10.0.0.2:5000, remote endpoint 93.184.216.34:443")
	}
	if n := m.sessionProtocol.len(); n > maxSessionMeta {
		t.Fatalf("sessionProtocol=%d entries, cap %d", n, maxSessionMeta)
	}
	if n := m.sessionRemoteIP.len(); n > maxSessionMeta {
		t.Fatalf("sessionRemoteIP=%d entries, cap %d", n, maxSessionMeta)
	}
	// 最近的会话仍可查到（access log 关联只需要最近的会话）。
	last := strconv.Itoa(1_000_000 + maxSessionMeta*3 - 1)
	if p, _ := m.sessionProtocol.get(last); p != "anytls" {
		t.Fatalf("most recent session lost: %q", p)
	}
}

// 连接数来自 conntrack：随连接结束自动减少，且按复合用户（user@tag）区分。
func TestActiveConnsByUser(t *testing.T) {
	const base = 3_900_000_000 // 远离真实 session ID，避免与同进程其他测试冲突
	reg := func(sid uint32, email string) {
		conntrack.Register(sid, nil, nil)
		conntrack.BindUser(sid, email)
	}
	reg(base+1, "alice@vless-in")
	reg(base+2, "alice@vless-in")
	reg(base+3, "alice@trojan-in")
	conntrack.Register(base+4, nil, nil) // 尚未鉴权、未绑定用户的连接不计入
	defer func() {
		for i := uint32(1); i <= 4; i++ {
			conntrack.Unregister(base + i)
		}
	}()

	counts, total := activeConnsByUser([]string{"alice@vless-in", "alice@trojan-in", "bob@vless-in"})
	if counts["alice@vless-in"] != 2 || counts["alice@trojan-in"] != 1 || counts["bob@vless-in"] != 0 || total != 3 {
		t.Fatalf("counts=%v total=%d", counts, total)
	}

	conntrack.Unregister(base + 1) // 连接结束
	counts, total = activeConnsByUser([]string{"alice@vless-in", "alice@trojan-in"})
	if counts["alice@vless-in"] != 1 || total != 2 {
		t.Fatalf("after close: counts=%v total=%d", counts, total)
	}
}

func TestFIFOMap(t *testing.T) {
	f := newFIFOMap(3)
	f.set("a", "1")
	f.set("b", "2")
	f.set("c", "3")
	f.set("a", "1b") // 更新不改变淘汰顺序
	f.set("d", "4")  // 淘汰最早插入的 a
	if _, ok := f.get("a"); ok {
		t.Error("a should be evicted")
	}
	for k, want := range map[string]string{"b": "2", "c": "3", "d": "4"} {
		if v, _ := f.get(k); v != want {
			t.Errorf("%s=%q want %q", k, v, want)
		}
	}
	f.del("c")
	f.set("e", "5") // 淘汰 b（c 已删，槽位照常轮转）
	f.set("g", "6") // 覆盖 c 的空槽位
	if f.len() != 3 {
		t.Fatalf("len=%d want 3", f.len())
	}
	if _, ok := f.get("b"); ok {
		t.Error("b should be evicted")
	}
}

func TestParseAccessLog_WithDetour(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	// Access log with compound detour (e.g., "inbound >> outbound")
	m.parseSessionLog("from 10.0.0.1:5555 accepted tcp:api.example.com:443 [vless-in >> direct] email: carol@vless-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	ips := m.sessionSourceIPs["carol@vless-in"]
	if len(ips) != 1 {
		t.Fatalf("expected 1 IP, got %d", len(ips))
	}
	if _, ok := ips["10.0.0.1"]; !ok {
		t.Errorf("expected IP 10.0.0.1, got %v", ips)
	}
}

func TestParseAccessLog_ResetClearsIPs(t *testing.T) {
	m := NewManager("")

	// Simulate access log entries
	m.mu.Lock()
	m.parseSessionLog("from 1.1.1.1:111 accepted tcp:a.com:443 [p] email: alice@vless-in")
	m.parseSessionLog("from 2.2.2.2:222 accepted tcp:b.com:443 [p] email: alice@vless-in")
	m.mu.Unlock()

	// Simulate Usage(reset=true): snapshot and clear
	m.mu.Lock()
	snapshot := make(map[string][]string)
	for user, ips := range m.sessionSourceIPs {
		list := make([]string, 0, len(ips))
		for ip := range ips {
			list = append(list, ip)
		}
		sort.Strings(list)
		snapshot[user] = list
	}
	m.sessionSourceIPs = make(map[string]map[string]struct{})
	m.mu.Unlock()

	// Verify snapshot
	ips := snapshot["alice@vless-in"]
	if len(ips) != 2 {
		t.Fatalf("snapshot: want 2 IPs, got %d", len(ips))
	}

	// After reset, new access logs should start fresh
	m.mu.Lock()
	m.parseSessionLog("from 3.3.3.3:333 accepted tcp:c.com:443 [p] email: alice@vless-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	newIPs := m.sessionSourceIPs["alice@vless-in"]
	if len(newIPs) != 1 {
		t.Fatalf("after reset: want 1 IP, got %d", len(newIPs))
	}
	if _, ok := newIPs["3.3.3.3"]; !ok {
		t.Errorf("expected 3.3.3.3, got %v", newIPs)
	}
}

func TestParseSessionLog_NonLogLines(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	// These should not panic or modify state
	m.parseSessionLog("")
	m.parseSessionLog("random text")
	m.parseSessionLog("xray started (in-process, version 1.0)")
	m.parseSessionLog("[Info] no session id here")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	if m.sessionProtocol.len() != 0 || m.sessionRemoteIP.len() != 0 {
		t.Errorf("expected no session meta, got %d/%d", m.sessionProtocol.len(), m.sessionRemoteIP.len())
	}
	if len(m.sessionSourceIPs) != 0 {
		t.Errorf("expected no IPs, got %v", m.sessionSourceIPs)
	}
}

func TestParseAccessLog_InvalidIP(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	// "baddata" is not a valid IP, should be rejected
	m.parseSessionLog("from baddata accepted tcp:a.com:443 [p] email: alice@vless-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	if len(m.sessionSourceIPs) != 0 {
		t.Errorf("invalid IP should not be tracked, got %v", m.sessionSourceIPs)
	}
}

func TestParseAccessLog_IPCap(t *testing.T) {
	m := NewManager("")
	m.mu.Lock()
	// Add maxSourceIPsPerUser + 50 unique IPs
	for i := 0; i < maxSourceIPsPerUser+50; i++ {
		ip := fmt.Sprintf("10.%d.%d.%d", i/65536%256, i/256%256, i%256)
		m.parseSessionLog(fmt.Sprintf("from %s:1234 accepted tcp:a.com:443 [p] email: alice@vless-in", ip))
	}
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	got := len(m.sessionSourceIPs["alice@vless-in"])
	if got != maxSourceIPsPerUser {
		t.Errorf("IP cap: want %d, got %d", maxSourceIPsPerUser, got)
	}
}

func TestParseAccessLog_EmailInDestination(t *testing.T) {
	// Edge case: " email: " appears in both destination and actual email field.
	// strings.LastIndex should pick the real email at the end.
	m := NewManager("")
	m.mu.Lock()
	m.parseSessionLog("from 1.2.3.4:5678 accepted tcp:evil.com/path?q= email: fake@tag [proxy] email: alice@vless-in")
	m.mu.Unlock()

	m.mu.Lock()
	defer m.mu.Unlock()
	if _, ok := m.sessionSourceIPs["alice@vless-in"]; !ok {
		t.Errorf("should track the real email, got %v", m.sessionSourceIPs)
	}
	if _, ok := m.sessionSourceIPs["fake@tag [proxy]"]; ok {
		t.Errorf("should not track the fake email embedded in destination")
	}
}
