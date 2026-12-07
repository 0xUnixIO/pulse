package xray

// ring 是定长环形缓冲：写满后覆盖最旧元素，push 恒为 O(1)。
//
// 原先日志与 access log 缓冲用切片实现，写满后每来一行都要 copy 整个切片
// 腾出位置（access log 5000 条约 0.9 MB），而这发生在每条 xray 日志的热路径上、
// 并且持有 Manager.mu。
type ring[T any] struct {
	buf   []T
	start int // 写满后最旧元素的下标
	max   int
}

func newRing[T any](max int) ring[T] { return ring[T]{max: max} }

func (r *ring[T]) push(v T) {
	if len(r.buf) < r.max {
		r.buf = append(r.buf, v)
		return
	}
	r.buf[r.start] = v
	r.start++
	if r.start == r.max {
		r.start = 0
	}
}

func (r *ring[T]) len() int { return len(r.buf) }

// snapshot 按从旧到新的顺序返回副本。
func (r *ring[T]) snapshot() []T {
	out := make([]T, len(r.buf))
	n := copy(out, r.buf[r.start:])
	copy(out[n:], r.buf[:r.start])
	return out
}

// reset 清空缓冲，保留底层数组复用；clear 释放元素引用的字符串以便 GC。
func (r *ring[T]) reset() {
	clear(r.buf)
	r.buf = r.buf[:0]
	r.start = 0
}
