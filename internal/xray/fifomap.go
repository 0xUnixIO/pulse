package xray

// fifoMap 是容量固定的字符串 map：插入新 key 时若已满，淘汰最早插入的 key。
//
// 用于只在短时间内有用的会话元数据（入站协议、出站目标 IP）：它们只在 access log
// 被控制面取走（30s 一次）之前需要。xray 只在连接出错时打印 "connection ends"，
// 正常关闭的会话没有任何结束信号——原先用普通 map 按该日志删除，正常连接全部残留，
// 节点跑几周就涨到数百 MB。
//
// 被提前删除的 key 仍占着 order 里的槽位，直到被覆盖；map 大小始终 ≤ max。
type fifoMap struct {
	m     map[string]string
	order []string
	next  int // order 写满后，下一个被覆盖（也是最旧）的槽位
	max   int
}

func newFIFOMap(max int) *fifoMap {
	return &fifoMap{m: make(map[string]string), max: max}
}

func (f *fifoMap) get(k string) (string, bool) {
	v, ok := f.m[k]
	return v, ok
}

// set 写入 k；已存在时只更新值，不改变淘汰顺序。
func (f *fifoMap) set(k, v string) {
	if _, ok := f.m[k]; ok {
		f.m[k] = v
		return
	}
	if len(f.order) < f.max {
		f.order = append(f.order, k)
	} else {
		delete(f.m, f.order[f.next])
		f.order[f.next] = k
		f.next = (f.next + 1) % f.max
	}
	f.m[k] = v
}

func (f *fifoMap) del(k string) { delete(f.m, k) }

func (f *fifoMap) len() int { return len(f.m) }
