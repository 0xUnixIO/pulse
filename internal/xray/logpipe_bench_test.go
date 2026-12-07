package xray

import (
	"strconv"
	"testing"

	xrayCommonLog "github.com/0xUnixIO/Xray-core/common/log"
)

// connLines 生成一条代理连接在 info 级别下 xray 输出的典型日志序列。
func connLines(sid int, user string) []string {
	s := strconv.Itoa(sid)
	return []string{
		"[Info] [" + s + "] proxy/vless/inbound: firstLen = 517",
		"[Info] [" + s + "] proxy/vless/inbound: received request for tcp:www.example.com:443",
		"[Info] [" + s + "] app/dispatcher: taking detour [direct] for [tcp:www.example.com:443]",
		"from 203.0.113." + strconv.Itoa(sid%250) + ":51234 accepted tcp:www.example.com:443 [vless-443 >> direct] email: " + user + "@vless-443",
		"[Info] [" + s + "] proxy/freedom: connection opened to tcp:www.example.com:443, local endpoint 10.0.0.2:40000, remote endpoint 93.184.216.34:443",
		"[Info] [" + s + "] app/proxyman/inbound: connection ends > proxy/vless/inbound: connection ends > io: read/write on closed pipe",
	}
}

// BenchmarkLogPipeline 衡量每条日志行在 runLogCapture 中的处理开销（持 m.mu）。
// 稳态下日志环（2000）与 access log 缓冲（5000）都已写满——控制面 30s 才拉一次，
// 繁忙节点几秒就会写满，之后每一行都走「满缓冲」路径。
func BenchmarkLogPipeline(b *testing.B) {
	m := NewManager("")
	var lines []string
	for i := 0; i < 1000; i++ {
		lines = append(lines, connLines(1000000+i, "user"+strconv.Itoa(i%200))...)
	}
	// 预热到满缓冲状态
	for r := 0; r < maxAccessLogBuf/1000+1; r++ { // 每轮 1000 条 access log
		for _, l := range lines {
			m.mu.Lock()
			m.appendLogLocked(l)
			m.mu.Unlock()
		}
	}
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		l := lines[i%len(lines)]
		m.mu.Lock()
		m.appendLogLocked(l)
		m.mu.Unlock()
	}
}

type countingHandler struct{ n int }

func (c *countingHandler) Handle(xrayCommonLog.Message) { c.n++ }

// TestLogHandlerStdoutFilter 验证 info / access 日志只进解析通道、不进 stdout，
// warning 及以上两边都进；verbose 时全部写 stdout。
func TestLogHandlerStdoutFilter(t *testing.T) {
	msgs := []xrayCommonLog.Message{
		&xrayCommonLog.GeneralMessage{Severity: xrayCommonLog.Severity_Info, Content: "info"},
		&xrayCommonLog.GeneralMessage{Severity: xrayCommonLog.Severity_Warning, Content: "warn"},
		&xrayCommonLog.GeneralMessage{Severity: xrayCommonLog.Severity_Error, Content: "err"},
		&xrayCommonLog.GeneralMessage{Severity: xrayCommonLog.Severity_Debug, Content: "debug"},
		&xrayCommonLog.AccessMessage{From: "1.2.3.4:5", To: "tcp:x:443", Status: xrayCommonLog.AccessAccepted, Email: "a@b"},
	}
	for _, tc := range []struct {
		verbose            bool
		wantStdout, wantCh int
	}{{false, 2, 4}, {true, 4, 4}} {
		out := &countingHandler{}
		ch := make(chan string, 16)
		h := &xrayLogHandler{stdout: out, ch: ch, verbose: tc.verbose}
		for _, m := range msgs {
			h.Handle(m)
		}
		if out.n != tc.wantStdout || len(ch) != tc.wantCh {
			t.Errorf("verbose=%v: stdout=%d ch=%d, want %d / %d", tc.verbose, out.n, len(ch), tc.wantStdout, tc.wantCh)
		}
	}
	// ch 为 nil（停止后的兜底 handler）不得阻塞
	(&xrayLogHandler{stdout: &countingHandler{}}).Handle(msgs[0])
}
