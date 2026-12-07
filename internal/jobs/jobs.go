package jobs

import (
	"context"
	"errors"
	"fmt"
	"log"
	"net/url"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"pulse/internal/inbounds"
	"pulse/internal/nodes"
	"pulse/internal/outbounds"
	"pulse/internal/proxycfg"
	"pulse/internal/routerules"
	"pulse/internal/users"
)

// NodeCertStoragePath 是 pulse-node 上 certmgr 默认的证书落盘根目录。
// 必须与 sniproxy 同步逻辑、节点端 certmgr.Config.StoragePath 三处保持一致。
const NodeCertStoragePath = "/var/lib/pulse-node/certs"

// nodeCertPath 按 certmagic 约定推导节点上指定域名的 cert / key 路径。
// panel 端无法 stat 节点磁盘，只生成预测路径；运行时 xray 加载时若文件不存在会自行报错。
func nodeCertPath(domain string) (certFile, keyFile string, err error) {
	if domain == "" {
		return "", "", fmt.Errorf("hy2 cert path: domain is required")
	}
	if !isValidDomain(domain) {
		return "", "", fmt.Errorf("hy2 cert path: invalid domain %q", domain)
	}
	dir := filepath.Join(NodeCertStoragePath, "certificates",
		"acme-v02.api.letsencrypt.org-directory", domain)
	return filepath.Join(dir, domain+".crt"), filepath.Join(dir, domain+".key"), nil
}

// isValidDomain 校验域名只含合法字符（字母/数字/点/连字符），防止路径穿越。
func isValidDomain(d string) bool {
	if d == "" || len(d) > 253 || strings.HasPrefix(d, ".") || strings.HasPrefix(d, "-") {
		return false
	}
	for _, r := range d {
		if !((r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') ||
			(r >= '0' && r <= '9') || r == '.' || r == '-') {
			return false
		}
	}
	return !strings.Contains(d, "..")
}

// collectHy2SNIs 提取节点 inbound 列表中所有 hy2 inbound 的 SNI（去重）。
func collectHy2SNIs(ibs []inbounds.Inbound) []string {
	seen := make(map[string]struct{})
	var out []string
	for _, ib := range ibs {
		if ib.Protocol != "hy2" {
			continue
		}
		sni := parseHy2SNI(ib.Extra)
		if sni == "" {
			continue
		}
		if _, dup := seen[sni]; dup {
			continue
		}
		seen[sni] = struct{}{}
		out = append(out, sni)
	}
	return out
}

// mu 保护三个 job 之间的数据一致性。
// 所有 job 均使用 UpsertUser 全字段覆盖写，因此读-改-写必须互斥。
// 锁只包住 DB 读写段，网络 IO（节点流量拉取、配置下发）在锁外执行。
var mu sync.Mutex

// WithUserLock 串行化用户写路径（支付 webhook / 面板与 SyncUsage 等），
// 避免全字段 UpsertUser 与流量累加互相覆盖。
func WithUserLock(fn func()) {
	mu.Lock()
	defer mu.Unlock()
	fn()
}

// lockUsers 获取 mu 并返回幂等的解锁函数。调用方既在临界区末尾显式解锁，
// 也 defer 一次兜底：临界区内 panic 时锁照样释放。scheduler 会 recover job 的
// panic，若锁不释放，之后每一轮计费都会永久阻塞在这里，比进程崩溃更难发现。
func lockUsers() (unlock func()) {
	mu.Lock()
	var once sync.Once
	return func() { once.Do(mu.Unlock) }
}

// errFlushOnly 由 FlushPushedUsage 的拨号器返回：只把 push 缓冲里已 ack 的帧落库，
// 不拉取、不下发、不记录节点可用性（关闭时 gRPC 已停，所有节点都会显示离线）。
var errFlushOnly = errors.New("jobs: flush only, node RPC disabled")

// FlushPushedUsage 在进程退出前把 push 缓冲中已 ack 的流量最后落一次库。
//
// 节点收到 ack 就删除本地帧，缓冲里的数据此时只存在于 server 内存：不落库就退出，
// 每次重启/升级都会丢掉所有节点最近一个同步周期（约 30s）的流量。
func FlushPushedUsage(ctx context.Context, store users.Store, nodeStore nodes.Store, ibStore inbounds.InboundStore, applyOpts ApplyOptions, outboundStore outbounds.Store, usageBuf *nodes.UsageBuffer) (SyncUsageResult, error) {
	noRPC := func(string) (*nodes.Client, error) { return nil, errFlushOnly }
	return SyncUsageWith(ctx, store, nodeStore, ibStore, noRPC, applyOpts, outboundStore, usageBuf)
}

// nodeFailCount 记录每个节点的连续失败次数，用于告警防抖。
// 连续失败 alertThreshold 次才推送通知，避免单次瞬断误报。
var (
	nodeFailMu    sync.Mutex
	nodeFailCount = make(map[string]int)
	// serverStartTime 记录进程启动时间，用于启动宽限期内抑制误报。
	serverStartTime = time.Now()
)

const (
	alertThreshold = 3
	// alertStartupGrace 启动后此时间内不触发离线告警，避免冷启动时节点短暂不可达产生误报。
	alertStartupGrace = 3 * time.Minute
)

// NodeDialer 根据节点 ID 返回 RPC 客户端。
type NodeDialer func(nodeID string) (*nodes.Client, error)

// ─── SyncUsage ────────────────────────────────────────────────────────────────

// SyncUsageResult 记录一次同步的结果摘要。
type SyncUsageResult struct {
	NodesSynced   int      `json:"nodes_synced"`
	UsersUpdated  int      `json:"users_updated"`
	NodesReloaded int      `json:"nodes_reloaded"`
	NodesStopped  int      `json:"nodes_stopped"`
	Errors        []string `json:"errors"`
	// AutoTrafficResets 本轮因流量用尽而自动重置流量的用户数。
	AutoTrafficResets int `json:"auto_traffic_resets"`
}

// SyncUsage 从各节点拉取流量统计，更新用户字节数，
// 若某节点上的用户启用状态发生变化则重新下发配置。
//
// 执行分三阶段，最小化锁持有时间：
//  1. 并发拉取各节点流量（网络 IO，不持锁）
//  2. 批量更新 DB（持锁，纯 DB 操作，快速）
//  3. 对状态变化的节点重新下发配置（网络 IO，不持锁）
//
// 兼容老调用方：未传 buffer 时纯走按需 hub 拉取。
func SyncUsage(ctx context.Context, store users.Store, nodeStore nodes.Store, ibStore inbounds.InboundStore, dial NodeDialer, applyOpts ApplyOptions, outboundStore outbounds.Store) (SyncUsageResult, error) {
	return SyncUsageWith(ctx, store, nodeStore, ibStore, dial, applyOpts, outboundStore, nil)
}

// SyncUsageWith 与 SyncUsage 相同，但额外接受 *nodes.UsageBuffer：
// 优先按节点 Drain 消费 push delta。节点连续静默一段时间后回退到
// c.Usage(ctx, true)，避免一次旧 push 把节点永久卡在没有流量入库的状态。
//
// 记账与 dial 解耦：push 路径只要 buffer 有数据即可写库，不因 dial 失败丢弃
// 已 push 的流量。禁用节点不参与本轮，其 buffer 帧保留到重新启用后再 Drain。
func SyncUsageWith(ctx context.Context, store users.Store, nodeStore nodes.Store, ibStore inbounds.InboundStore, dial NodeDialer, applyOpts ApplyOptions, outboundStore outbounds.Store, usageBuf *nodes.UsageBuffer) (SyncUsageResult, error) {
	allNodes, err := nodeStore.List()
	if err != nil {
		return SyncUsageResult{}, err
	}
	// 过滤掉已禁用的节点，禁用节点不拉取流量也不下发配置（push buffer 保留）
	nodesList := make([]nodes.Node, 0, len(allNodes))
	for _, n := range allNodes {
		if !n.Disabled {
			nodesList = append(nodesList, n)
		}
	}

	result := SyncUsageResult{Errors: make([]string, 0)}
	now := time.Now().UTC()
	const pushSilenceFallbackAfter = 3 * time.Minute

	// ── 阶段 1：并发获取各节点流量（网络 IO，不持锁） ────────────────────────
	type nodeFetch struct {
		node     nodes.Node
		client   *nodes.Client
		usage    nodes.UsageStats
		hasUsage bool // 是否有可记账的 usage 快照
		fromPush bool // 来自 push buffer（记账不依赖 dial）
		pushIdle bool // 已进入 push 模式，但本轮尚无新帧
		dialErr  error
		usageErr error
	}
	fetched := make([]nodeFetch, len(nodesList))
	var wg sync.WaitGroup
	for i, node := range nodesList {
		wg.Add(1)
		go func(idx int, n nodes.Node) {
			defer wg.Done()
			// 优先按节点 drain：禁用节点不在列表中，其 pending 帧不会被清掉。
			if usageBuf != nil {
				if u, ok := usageBuf.Drain(n.ID); ok {
					c, dialErr := dial(n.ID) // best-effort，仅供后续配置下发
					fetched[idx] = nodeFetch{
						node: n, client: c, usage: u,
						hasUsage: true, fromPush: true, dialErr: dialErr,
					}
					return
				}
				if usageBuf.HasRecentPush(n.ID, now, pushSilenceFallbackAfter) {
					// 本轮无新帧不拉取流量；client 仅供本轮有用户状态翻转时补全下发。
					c, dialErr := dial(n.ID)
					fetched[idx] = nodeFetch{node: n, client: c, pushIdle: true, dialErr: dialErr}
					return
				}
			}
			c, err := dial(n.ID)
			if err != nil {
				fetched[idx] = nodeFetch{node: n, dialErr: err}
				return
			}
			// fallback：节点尚未 push 过，按需拉取。
			u, err := c.Usage(ctx, true)
			fetched[idx] = nodeFetch{
				node: n, client: c, usage: u,
				hasUsage: err == nil, usageErr: err,
			}
		}(i, node)
	}
	wg.Wait()

	// ── 阶段 2：更新 DB（持锁，不含网络 IO） ─────────────────────────────────
	type pendingApply struct {
		node    nodes.Node
		client  *nodes.Client
		recover bool // true = xray 未运行，需恢复重启
	}
	var pending []pendingApply

	// 统计本轮失败节点数：push 已到手时 dial 失败不计入「无数据失败」。
	failedCount := 0
	for _, fr := range fetched {
		if fr.usageErr != nil || (fr.dialErr != nil && !fr.hasUsage) {
			failedCount++
		}
	}
	totalNodes := len(fetched)
	// 超过半数节点同时失败，视为控制面网络抖动，不触发单节点告警。
	massOutage := totalNodes > 1 && failedCount*2 > totalNodes

	unlock := lockUsers()
	defer unlock()
	date := now.Format("2006-01-02")
	// changedUsers: userID → 新的 EffectiveEnabled 状态（true=启用，false=禁用）
	// 跨节点补全时用于判断该走 AddUser 还是 RemoveUser。
	changedUsers := make(map[string]bool)
	// 记录每个节点包含的用户 ID 集合，用于补全时无需再查数据库。
	userIDsPerNode := make(map[string][]string)

	// 2a：逐节点只读——解析 delta、查本节点用户与倍率，不写用户表。
	// 用户读取与写入都推迟到 2b/2c 跨节点合并后各做一次，避免「节点数 × 用户数」次往返。
	type nodeAcct struct {
		fr          *nodeFetch
		userIDs     []string // 本节点用户（去重）
		deltaByUser map[string]*syncUserDelta
		upDelta     int64
		downDelta   int64
	}
	var accts []*nodeAcct

	for i := range fetched {
		fr := &fetched[i]
		if fr.pushIdle {
			continue
		}
		// 正在关闭（ctx 取消）或只做最终落库时：拉取失败是关闭本身造成的，不记离线、
		// 不告警；但已到手的流量必须照常记账——push 帧已 ack，跳过就永久丢失。
		closing := ctx.Err() != nil || errors.Is(fr.dialErr, errFlushOnly)
		if closing && !fr.hasUsage {
			continue
		}
		if !closing {
			// 记录本次可用性快照（无论节点是否正常，都写入一条记录）
			online := fr.dialErr == nil && fr.usageErr == nil
			running := online && (fr.usage.Running || fr.usage.Available)
			_ = nodeStore.RecordNodeUptime(fr.node.ID, online, running)
		}

		if fr.dialErr != nil && !closing {
			result.Errors = append(result.Errors, fr.node.ID+": "+fr.dialErr.Error())
			if !fr.hasUsage {
				if !massOutage && nodeOfflineAlert(fr.node.ID) {
					sendAlert(ctx, applyOpts.Alerter, "节点离线", fmt.Sprintf("无法连接节点 %s", fr.node.Name))
				}
				continue
			}
			// push 数据已到手：继续记账，不因 dial 失败丢弃流量。
		}
		if fr.usageErr != nil {
			result.Errors = append(result.Errors, fr.node.ID+": "+fr.usageErr.Error())
			if !massOutage && nodeOfflineAlert(fr.node.ID) {
				sendAlert(ctx, applyOpts.Alerter, "节点离线", fmt.Sprintf("无法连接节点 %s", fr.node.Name))
			}
			continue
		}
		if !fr.hasUsage {
			continue
		}
		if !fr.usage.Available && !usageHasBytes(fr.usage) {
			result.Errors = append(result.Errors, fr.node.ID+": V2Ray Stats not available")
			if !fr.usage.Running && fr.client != nil {
				sendAlert(ctx, applyOpts.Alerter, "节点异常", fmt.Sprintf("节点 %s xray 停止运行", fr.node.Name))
				pending = append(pending, pendingApply{node: fr.node, client: fr.client, recover: true})
			}
			continue
		}
		result.NodesSynced++
		if fr.dialErr == nil {
			nodeResetFail(fr.node.ID)
		}

		userAccesses, err := store.ListUserInboundsByNode(fr.node.ID)
		if err != nil {
			result.Errors = append(result.Errors, fr.node.ID+": "+err.Error())
			requeueSyncPush(usageBuf, fr.fromPush, fr.node.ID, fr.usage)
			continue
		}
		// 记录本节点用户列表（用于后续补全跨节点重下发，避免事后再查 DB）
		nodeUIDs := collectUserIDs(userAccesses)
		userIDsPerNode[fr.node.ID] = nodeUIDs
		// 构建 inbound tag → TrafficRate 映射
		nodeInbounds, err := ibStore.ListInboundsByNode(fr.node.ID)
		if err != nil {
			result.Errors = append(result.Errors, fr.node.ID+": list inbounds: "+err.Error())
			requeueSyncPush(usageBuf, fr.fromPush, fr.node.ID, fr.usage)
			continue
		}

		ibRateByTag := make(map[string]float64, len(nodeInbounds))
		for _, ib := range nodeInbounds {
			tag := ib.Tag
			if tag == "" {
				tag = fmt.Sprintf("%s-%d", ib.Protocol, ib.Port)
			}
			rate := ib.TrafficRate
			if rate <= 0 {
				rate = 1.0
			}
			ibRateByTag[tag] = rate
		}

		deltaByUser, upDelta, downDelta := aggregateNodeUsage(fr.usage, ibRateByTag)
		accts = append(accts, &nodeAcct{
			fr: fr, userIDs: nodeUIDs, deltaByUser: deltaByUser,
			upDelta: upDelta, downDelta: downDelta,
		})
	}

	// 2b：一次性读取本轮涉及的全部用户快照。
	var allIDs []string
	{
		seen := make(map[string]struct{})
		for _, a := range accts {
			for _, id := range a.userIDs {
				if _, ok := seen[id]; !ok {
					seen[id] = struct{}{}
					allIDs = append(allIDs, id)
				}
			}
		}
	}
	userMap, err := store.GetUsersByIDs(allIDs)
	usersOK := err == nil
	if err != nil {
		result.Errors = append(result.Errors, "load users: "+err.Error())
	}

	// 2c：按用户跨节点合并本轮增量。连接数/设备数是本轮快照：首次出现时从零开始，
	// 设备数按跨节点源 IP 去重（同一 IP 连多个节点只算一台）。
	type userAgg struct {
		user        users.User // 本轮读取的快照
		prevEnabled bool
		up, down    int64
		rawUp       int64
		rawDown     int64
		conns       int
		devFallback int
		ips         map[string]struct{}
		online      bool
	}
	aggs := make(map[string]*userAgg)
	var aggOrder []string
	var nodeTraffic []users.UserNodeTraffic
	pairs := 0
	if usersOK {
		for _, a := range accts {
			for _, uid := range a.userIDs {
				u, ok := userMap[uid]
				if !ok {
					continue
				}
				pairs++
				ag, ok := aggs[uid]
				if !ok {
					ag = &userAgg{user: u, prevEnabled: u.EffectiveEnabledAt(now)}
					aggs[uid] = ag
					aggOrder = append(aggOrder, uid)
				}
				d, ok := a.deltaByUser[u.Username]
				if !ok {
					continue
				}
				ag.up += d.upload
				ag.down += d.download
				ag.rawUp += d.rawUpload
				ag.rawDown += d.rawDownload
				ag.conns += d.connections
				ag.devFallback += d.devices
				for ip := range d.sourceIPs {
					if ag.ips == nil {
						ag.ips = make(map[string]struct{})
					}
					ag.ips[ip] = struct{}{}
				}
				if d.hasTraffic {
					ag.online = true
					nodeTraffic = append(nodeTraffic, users.UserNodeTraffic{
						UserID: uid, NodeID: a.fr.node.ID, Date: date,
						Upload: d.upload, Download: d.download,
						RawUpload: d.rawUpload, RawDownload: d.rawDownload,
					})
				}
			}
		}
	}

	// 只写本轮真正有变化的用户：空闲用户（无流量、连接/设备数仍为 0）不产生任何写入。
	newUsers := make(map[string]users.User, len(aggs))
	var updates []users.UsageUpdate
	for _, uid := range aggOrder {
		ag := aggs[uid]
		devices := ag.devFallback
		if len(ag.ips) > 0 {
			devices = len(ag.ips)
		}
		nu := ag.user
		nu.UploadBytes += ag.up
		nu.DownloadBytes += ag.down
		nu.UsedBytes = nu.UploadBytes + nu.DownloadBytes
		nu.RawUploadBytes += ag.rawUp
		nu.RawDownloadBytes += ag.rawDown
		nu.Connections = ag.conns
		nu.Devices = devices
		var onlineAt *time.Time
		if ag.online {
			onlineAt = &now
			nu.OnlineAt = &now
		}
		newUsers[uid] = nu
		if ag.up == 0 && ag.down == 0 && ag.rawUp == 0 && ag.rawDown == 0 && !ag.online &&
			ag.conns == ag.user.Connections && devices == ag.user.Devices {
			continue
		}
		updates = append(updates, users.UsageUpdate{
			UserID:      uid,
			UploadDelta: ag.up, DownloadDelta: ag.down,
			RawUploadDelta: ag.rawUp, RawDownloadDelta: ag.rawDown,
			Connections: ag.conns, Devices: devices, OnlineAt: onlineAt,
		})
	}

	// 用户写入在一个事务里完成；失败时整批回填 push 帧（ack 已发，不能静默丢），
	// 且这些节点本轮不写节点总量，下轮重放时才不会双计。
	written := false
	if usersOK {
		if err := store.ApplyUsage(updates, nodeTraffic); err != nil {
			result.Errors = append(result.Errors, "apply usage: "+err.Error())
		} else {
			written = true
			result.UsersUpdated += pairs
		}
	}
	if !written {
		for _, a := range accts {
			requeueSyncPush(usageBuf, a.fr.fromPush, a.fr.node.ID, a.fr.usage)
		}
	}

	// 2d：状态翻转检测（超限/到期/自动重置），只在写入成功后进行。
	if written {
		for _, uid := range aggOrder {
			ag := aggs[uid]
			savedUser := newUsers[uid]
			// 超限且用户开启了自动重置：本轮流量已落库，再原子地扣减有效期换取重置，
			// 成功则用户保持（或恢复）可用；不满足条件时保持超限处置。
			if reset, ok := autoResetTraffic(ctx, store, savedUser, now, applyOpts.Alerter); ok {
				savedUser = reset
				result.AutoTrafficResets++
			}
			if ag.prevEnabled == savedUser.EffectiveEnabledAt(now) {
				continue
			}
			changedUsers[uid] = savedUser.EffectiveEnabledAt(now)
			switch savedUser.EffectiveStatusAt(now) {
			case users.StatusLimited:
				sendAlert(ctx, applyOpts.Alerter, "流量超限", fmt.Sprintf("用户 %s 已超出流量限额", savedUser.Username))
			case users.StatusExpired:
				sendAlert(ctx, applyOpts.Alerter, "用户到期", fmt.Sprintf("用户 %s 已到期", savedUser.Username))
			}
		}
	}

	// 2e：节点总量（每节点两条累加语句，节点数级别）+ 含变化用户的节点进入下发队列。
	for _, a := range accts {
		fr := a.fr
		if !written && fr.fromPush && usageBuf != nil {
			continue // 已回填，下轮整体重放
		}
		if a.upDelta > 0 || a.downDelta > 0 {
			if err := nodeStore.AddTraffic(fr.node.ID, a.upDelta, a.downDelta); err != nil {
				result.Errors = append(result.Errors, fr.node.ID+": add traffic: "+err.Error())
			}
			if err := nodeStore.AddNodeDailyUsage(fr.node.ID, date, a.upDelta, a.downDelta); err != nil {
				result.Errors = append(result.Errors, fr.node.ID+": daily usage: "+err.Error())
			}
		}
		if fr.client == nil || len(changedUsers) == 0 {
			continue
		}
		for _, uid := range a.userIDs {
			if _, changed := changedUsers[uid]; changed {
				pending = append(pending, pendingApply{node: fr.node, client: fr.client})
				break
			}
		}
	}

	unlock()

	// 补全跨节点状态变化漏网的节点（lock 外）。
	//
	// 两类场景需要补全：
	// 1. 顺序处理竞态：节点 A 写库后节点 B 读到的 prevEnabled 已是变更后的值，
	//    statusChanged=false，节点 B 不重下发。通过 userIDsPerNode 判断是否含变化用户。
	// 2. 节点抖动恢复：节点 B 本轮因 usageErr 被跳过，下轮恢复后 prevEnabled 与
	//    currentEnabled 都是 false，statusChanged 永远不会触发。
	//    对策：本轮有状态变化时，对所有可连接（dialErr==nil）但未在 pending 的节点
	//    一律补入——config push 与流量统计走不同接口，usageErr 不影响推送能力。
	if len(changedUsers) > 0 {
		pendingSet := make(map[string]struct{}, len(pending))
		for _, p := range pending {
			pendingSet[p.node.ID] = struct{}{}
		}
		for _, fr := range fetched {
			if fr.dialErr != nil || fr.client == nil {
				continue
			}
			if _, already := pendingSet[fr.node.ID]; already {
				continue
			}
			var needApply bool
			if fr.pushIdle {
				// 本轮没有新帧，usage 是零值，不能据此判定节点异常（否则任何一次状态翻转
				// 都会把所有空闲节点整机重启）。只看它是否承载了状态变化的用户；
				// 2a 跳过了这类节点，用户列表在这里按需读取（仅在有翻转的轮次发生）。
				uids := userIDsPerNode[fr.node.ID]
				if uids == nil {
					accs, err := store.ListUserInboundsByNode(fr.node.ID)
					if err != nil {
						result.Errors = append(result.Errors, fr.node.ID+": list accesses: "+err.Error())
						continue
					}
					uids = collectUserIDs(accs)
				}
				needApply = containsChangedUser(uids, changedUsers)
			} else {
				needApply = !fr.usage.Available || fr.usageErr != nil ||
					containsChangedUser(userIDsPerNode[fr.node.ID], changedUsers)
			}
			if needApply {
				pending = append(pending, pendingApply{node: fr.node, client: fr.client})
			}
		}
	}

	// ── 阶段 3：下发配置（网络 IO，不持锁） ──────────────────────────────────
	for _, pa := range pending {
		if pa.client == nil {
			continue // 没有可用连接的节点无法下发；由 reconcile / 重连 self-sync 兜底
		}
		// 下发前重新从 DB 读取最新数据（锁住读取段，下发本身不持锁）
		st, err := loadNodeDesiredStateLocked(pa.node.ID, store, ibStore)
		if err != nil {
			result.Errors = append(result.Errors, pa.node.ID+": load state: "+err.Error())
			continue
		}
		nodeInbounds, nodeAccesses, applyMap := st.inbounds, st.accesses, st.userMap

		// 非故障恢复场景：优先用 AddUser/RemoveUser 热更新，避免全量重启断流。
		// 若 delta 成功则跳过 ApplyNodeUsers；若失败则回退到全量重启（兜底）。
		if !pa.recover && len(changedUsers) > 0 {
			if tryDeltaUsers(ctx, pa.client, nodeInbounds, nodeAccesses, applyMap, changedUsers) {
				result.NodesReloaded++
				continue
			}
		}

		status, _, err := ApplyNodeUsers(ctx, pa.client, nodeInbounds, nodeAccesses, applyMap, ibStore, outboundStore, applyOpts, pa.node)
		if err != nil {
			result.Errors = append(result.Errors, pa.node.ID+": apply: "+err.Error())
			continue
		}
		if pa.recover {
			if status.Running {
				result.NodesReloaded++
			} else {
				result.NodesStopped++
			}
		} else if status.Running {
			result.NodesReloaded++
		} else {
			result.NodesStopped++
		}
	}

	return result, nil
}

// syncUserDelta 是单节点单用户（按真实用户名聚合多个 inbound）的本轮增量。
type syncUserDelta struct {
	upload      int64
	download    int64
	rawUpload   int64
	rawDownload int64
	connections int
	devices     int                 // 节点直接回报的设备数，当 sourceIPs 缺失时作为 fallback
	sourceIPs   map[string]struct{} // 跨节点/inbound 全局去重
	hasTraffic  bool
}

// aggregateNodeUsage 把节点上报的 V2Ray Stats（复合用户名 username@tag）按真实用户名聚合，
// 并返回节点总增量。
//
// 实际流量按服务器网卡承载口径统计：每份用户流量进出节点各计一次（转发放大），
// 再加上 TCP 头/重传/TLS 开销，统一按 ×2.2 放大（ss 实测 2.2，tls/中转略高）。
// 计费流量同样按 ×2.2 后的实际计算（计费 = 实际 × 节点倍率）。
func aggregateNodeUsage(usage nodes.UsageStats, ibRateByTag map[string]float64) (map[string]*syncUserDelta, int64, int64) {
	amp := func(v int64) int64 { return v * 22 / 10 }
	deltaByUser := make(map[string]*syncUserDelta, len(usage.Users))
	nodeUp := amp(usage.UploadTotal)
	nodeDown := amp(usage.DownloadTotal)
	for _, item := range usage.Users {
		realUser, ibTag := parseCompositeUser(item.User)
		rate := 1.0
		if ibTag != "" {
			if r, ok := ibRateByTag[ibTag]; ok {
				rate = r
			}
		}
		d, ok := deltaByUser[realUser]
		if !ok {
			d = &syncUserDelta{}
			deltaByUser[realUser] = d
		}
		d.rawUpload += amp(item.UploadTotal)
		d.rawDownload += amp(item.DownloadTotal)
		d.upload += amp(applyRate(item.UploadTotal, rate))
		d.download += amp(applyRate(item.DownloadTotal, rate))
		d.connections += item.Connections
		d.devices += item.Devices
		for _, ip := range item.SourceIPs {
			if d.sourceIPs == nil {
				d.sourceIPs = make(map[string]struct{}, len(item.SourceIPs))
			}
			d.sourceIPs[ip] = struct{}{}
		}
		if item.UploadTotal > 0 || item.DownloadTotal > 0 {
			d.hasTraffic = true
		}
	}
	if nodeUp == 0 && nodeDown == 0 {
		for _, item := range usage.Users {
			nodeUp += amp(item.UploadTotal)
			nodeDown += amp(item.DownloadTotal)
		}
	}
	return deltaByUser, nodeUp, nodeDown
}

// requeueSyncPush 在 push 路径落库失败时回填 buffer，避免 ack 已发、delta 静默丢失。
// containsChangedUser 报告 uids 中是否有本轮状态翻转的用户。
func containsChangedUser(uids []string, changedUsers map[string]bool) bool {
	for _, uid := range uids {
		if _, ok := changedUsers[uid]; ok {
			return true
		}
	}
	return false
}

func requeueSyncPush(buf *nodes.UsageBuffer, fromPush bool, nodeID string, usage nodes.UsageStats) {
	if fromPush && buf != nil {
		buf.Requeue(nodeID, usage)
	}
}

// tryDeltaUsers 通过 AddUser/RemoveUser 对节点做增量用户变更，避免全量重启。
// 返回 true 表示本节点实际执行了至少一次变更且全部成功；
// 返回 false 时调用方应回退到全量 Restart（含「无需变更」——避免空成功短路恢复下发）。
func tryDeltaUsers(
	ctx context.Context,
	client *nodes.Client,
	nodeInbounds []inbounds.Inbound,
	nodeAccesses []users.UserInbound,
	userMap map[string]users.User,
	changedUsers map[string]bool,
) bool {
	// 构建 inboundID → inbound 查找表
	ibByID := make(map[string]inbounds.Inbound, len(nodeInbounds))
	for _, ib := range nodeInbounds {
		ibByID[ib.ID] = ib
	}

	ops := 0
	// 同一用户可能同时有直接分配和组分配，在同一 inbound 上对应两条记录。
	// 必须按 (inbound, user) 去重，与 proxycfg.Build 保持一致：否则第二次
	// RemoveUser 报 not found / AddUser 报 already exists，触发整节点重启断流。
	seen := make(map[[2]string]struct{}, len(nodeAccesses))
	for _, acc := range nodeAccesses {
		newEnabled, changed := changedUsers[acc.UserID]
		if !changed {
			continue
		}
		key := [2]string{acc.InboundID, acc.UserID}
		if _, dup := seen[key]; dup {
			continue
		}
		seen[key] = struct{}{}
		u, ok := userMap[acc.UserID]
		if !ok {
			continue
		}
		ib, ok := ibByID[acc.InboundID]
		if !ok {
			continue
		}

		tag := ib.Tag
		if tag == "" {
			tag = fmt.Sprintf("%s-%d", ib.Protocol, ib.Port)
		}
		email := u.Username + proxycfg.UserInboundSep + tag

		if newEnabled {
			flow := ""
			if ib.Protocol == "vless" && ib.Security == "reality" {
				flow = "xtls-rprx-vision"
			}
			uuid := u.UUID
			if uuid == "" {
				uuid = acc.UUID
			}
			secret := u.Secret
			if secret == "" {
				secret = acc.Secret
			}
			password := secret
			if ib.Protocol == "shadowsocks" {
				method := ib.Method
				if method == "" || !strings.HasPrefix(method, "2022-") {
					method = "2022-blake3-aes-128-gcm"
				}
				password = proxycfg.SSUserPassword(secret, method)
			}
			if err := client.AddUser(ctx, nodes.UserChangeRequest{
				InboundTag: tag,
				Protocol:   ib.Protocol,
				Email:      email,
				UUID:       uuid,
				Password:   password,
				Flow:       flow,
			}); err != nil {
				log.Printf("warn: delta AddUser %s on %s: %v — falling back to restart", email, tag, err)
				return false
			}
			ops++
		} else {
			if err := client.RemoveUser(ctx, tag, email); err != nil {
				log.Printf("warn: delta RemoveUser %s on %s: %v — falling back to restart", email, tag, err)
				return false
			}
			// 热删只拦得住新连接：鉴权仅在建链时做一次，存量连接不会被回查，
			// 会一直跑到自己结束——超限用户曾借此把 100 GB 额度跑到 128 GB。
			// 再踢一次存量连接才能真正止住流量；断连精确到该用户，不波及他人。
			// 此处失败不阻断流程，由 reconcile-config 的兜底重试。
			if n, err := client.KickUsers(ctx, []string{email}); err != nil {
				log.Printf("warn: KickUsers %s: %v — 存量连接可能仍在跑，等待对账兜底", email, err)
			} else if n > 0 {
				log.Printf("已断开 %s 的 %d 条存量连接", email, n)
			}
			ops++
		}
	}
	return ops > 0
}

// ─── ActivateExpiredOnHold ────────────────────────────────────────────────────

// ActivateExpiredOnHold 将 on_hold_expire_at 已到期的 on_hold 用户状态改为 active，
// 并对涉及的节点重新下发配置。
func ActivateExpiredOnHold(ctx context.Context, store users.Store, nodeStore nodes.Store, ibStore inbounds.InboundStore, dial NodeDialer, applyOpts ApplyOptions, outboundStore outbounds.Store) error {
	now := time.Now().UTC()
	dirtySet := make(map[string]struct{})

	// ── DB 段（持锁） ─────────────────────────────────────────────────────────
	unlock := lockUsers()
	defer unlock()
	allUsers, err := store.ListUsers()
	if err != nil {
		return err
	}
	for _, u := range allUsers {
		if u.Status != users.StatusOnHold {
			continue
		}
		if u.OnHoldExpireAt == nil || u.OnHoldExpireAt.IsZero() || now.Before(*u.OnHoldExpireAt) {
			continue
		}
		u.Status = users.StatusActive
		u.OnHoldExpireAt = nil
		if _, err := store.UpsertUser(u); err != nil {
			log.Printf("ActivateExpiredOnHold: 激活用户 %s (%s) 失败: %v", u.Username, u.ID, err)
			continue
		}
		log.Printf("ActivateExpiredOnHold: 用户 %s (%s) 已激活", u.Username, u.ID)
		accesses, _ := store.ListUserInboundsByUser(u.ID)
		for _, acc := range accesses {
			dirtySet[acc.NodeID] = struct{}{}
		}
	}
	unlock()

	// ── 下发配置（网络 IO，不持锁） ───────────────────────────────────────────
	for nodeID := range dirtySet {
		client, err := dial(nodeID)
		if err != nil {
			continue
		}
		st, err := loadNodeDesiredStateLocked(nodeID, store, ibStore)
		if err != nil {
			continue
		}
		node, _ := nodeStore.Get(nodeID)

		ApplyNodeUsers(ctx, client, st.inbounds, st.accesses, st.userMap, ibStore, outboundStore, applyOpts, node) //nolint:errcheck
	}

	return nil
}

// ─── ResetTraffic ─────────────────────────────────────────────────────────────

// ResetTrafficResult 记录一次流量重置的结果摘要。
type ResetTrafficResult struct {
	UsersReset    int      `json:"users_reset"`
	NodesReloaded int      `json:"nodes_reloaded"`
	Errors        []string `json:"errors"`
}

// ResetTraffic 检查所有用户的流量重置策略，到期则清零并重新下发节点配置。
func ResetTraffic(ctx context.Context, store users.Store, nodeStore nodes.Store, ibStore inbounds.InboundStore, dial NodeDialer, applyOpts ApplyOptions, outboundStore outbounds.Store) (ResetTrafficResult, error) {
	result := ResetTrafficResult{Errors: make([]string, 0)}
	now := time.Now().UTC()
	dirtySet := make(map[string]struct{})

	// ── DB 段（持锁） ─────────────────────────────────────────────────────────
	unlock := lockUsers()
	defer unlock()
	allUsers, err := store.ListUsers()
	if err != nil {
		return result, err
	}
	for _, user := range allUsers {
		if !ShouldResetTraffic(user.DataLimitResetStrategy, user.CreatedAt, user.LastTrafficResetAt, now) {
			continue
		}
		user.UploadBytes = 0
		user.DownloadBytes = 0
		user.UsedBytes = 0
		user.RawUploadBytes = 0
		user.RawDownloadBytes = 0
		// 有套餐基础额度时还原，消除叠加量；0 表示无限或未设置，保持不变
		if user.PlanTrafficLimit > 0 {
			user.TrafficLimit = user.PlanTrafficLimit
		}
		user.LastTrafficResetAt = &now
		if _, err := store.UpsertUser(user); err != nil {
			result.Errors = append(result.Errors, user.ID+": "+err.Error())
			continue
		}
		if err := store.ClearUserNodeDailyUsage(user.ID); err != nil {
			result.Errors = append(result.Errors, user.ID+": clear node usage: "+err.Error())
		}
		userAccesses, err := store.ListUserInboundsByUser(user.ID)
		if err != nil {
			result.Errors = append(result.Errors, user.ID+": list accesses: "+err.Error())
			continue
		}
		for _, acc := range userAccesses {
			dirtySet[acc.NodeID] = struct{}{}
		}
		result.UsersReset++
	}
	unlock()

	if len(dirtySet) == 0 {
		return result, nil
	}

	// ── 下发配置（网络 IO，不持锁） ───────────────────────────────────────────
	for nodeID := range dirtySet {
		client, err := dial(nodeID)
		if err != nil {
			result.Errors = append(result.Errors, nodeID+": "+err.Error())
			continue
		}
		st, err := loadNodeDesiredStateLocked(nodeID, store, ibStore)
		if err != nil {
			result.Errors = append(result.Errors, nodeID+": load state: "+err.Error())
			continue
		}
		node, _ := nodeStore.Get(nodeID)

		status, _, err := ApplyNodeUsers(ctx, client, st.inbounds, st.accesses, st.userMap, ibStore, outboundStore, applyOpts, node)
		if err != nil {
			result.Errors = append(result.Errors, nodeID+": reload: "+err.Error())
			continue
		}
		if status.Running {
			result.NodesReloaded++
		}
	}

	return result, nil
}

// ─── ShouldResetTraffic ───────────────────────────────────────────────────────

// ShouldResetTraffic 判断是否应按策略重置用户流量（纯函数，便于测试）。
func ShouldResetTraffic(strategy string, createdAt time.Time, lastResetAt *time.Time, now time.Time) bool {
	if strategy == users.ResetStrategyNoReset || strategy == "" {
		return false
	}

	ref := createdAt
	if lastResetAt != nil && !lastResetAt.IsZero() {
		ref = *lastResetAt
	}

	var next time.Time
	switch strategy {
	case users.ResetStrategyDay:
		next = ref.Add(24 * time.Hour)
	case users.ResetStrategyWeek:
		next = ref.AddDate(0, 0, 7)
	case users.ResetStrategyMonth:
		next = ref.AddDate(0, 1, 0)
	case users.ResetStrategyYear:
		next = ref.AddDate(1, 0, 0)
	default:
		return false
	}

	return !now.Before(next)
}

// ─── ApplyNode ────────────────────────────────────────────────────────────────

// ApplyNode 根据节点 ID 从各 Store 汇集数据后调用 ApplyNodeUsers，
// 适合在 inbound 变更（新增/修改/删除）后立即调用。
func ApplyNode(ctx context.Context, nodeID string, nodeStore nodes.Store, userStore users.Store, ibStore inbounds.InboundStore, outboundStore outbounds.Store, dial NodeDialer, opts ApplyOptions) error {
	node, err := nodeStore.Get(nodeID)
	if err != nil {
		return err
	}
	if node.Disabled {
		return nil // 禁用节点跳过配置下发
	}
	client, err := dial(nodeID)
	if err != nil {
		return err
	}
	nodeInbounds, err := ibStore.ListInboundsByNode(nodeID)
	if err != nil {
		return err
	}
	userAccesses, err := userStore.ListUserInboundsByNode(nodeID)
	if err != nil {
		return err
	}
	userMap, err := userStore.GetUsersByIDs(collectUserIDs(userAccesses))
	if err != nil {
		return err
	}
	_, _, err = ApplyNodeUsers(ctx, client, nodeInbounds, userAccesses, userMap, ibStore, outboundStore, opts, node)
	return err
}

// ─── ApplyNodeUsers ───────────────────────────────────────────────────────────

// Alerter 告警发送接口，nil 表示不发送。
type Alerter interface {
	Send(ctx context.Context, title, body string) error
}

// SettingGetter 用于读取系统配置项（如 CF Token）。
type SettingGetter interface {
	GetSetting(key string) (string, bool)
}

// getCFToken 读取 Cloudflare API Token。
func getCFToken(s SettingGetter) string {
	if s == nil {
		return ""
	}
	tok, _ := s.GetSetting("cf_token")
	return tok
}

// ApplyOptions 控制 ApplyNodeUsers 的行为。
type ApplyOptions struct {
	Alerter        Alerter          // nil 时不发送告警
	RouteRuleStore routerules.Store // nil 时不应用全局分流规则
	// UserStore 和 NodeStore 用于将节点 inbound 作为分流出口（nodeib: 前缀）时查找凭据和地址。
	// nil 时跳过节点 inbound 出口构建。
	UserStore users.Store
	NodeStore nodes.Store
	Settings  SettingGetter // nil 时跳过 CF Token 等系统配置读取
	PanelPort int           // 0 时 NodeGate 不配置 panel 反代端口
}

// ApplyNodeUsers 根据节点 inbound 配置和用户凭据生成配置并下发到节点。
// nodeInbounds 是节点 inbound 定义，userAccesses 是用户凭据列表（每用户一条）。
func ApplyNodeUsers(ctx context.Context, client *nodes.Client, nodeInbounds []inbounds.Inbound, userAccesses []users.UserInbound, userMap map[string]users.User, ibStore inbounds.InboundStore, outboundStore outbounds.Store, applyOpts ApplyOptions, node nodes.Node) (nodes.Status, string, error) {
	// 过滤出已启用用户
	activeAccesses := filterEnabled(userAccesses, userMap)
	if len(activeAccesses) == 0 || len(nodeInbounds) == 0 {
		// 没有活跃用户或 Inbound 时，用最小配置保持核心进程存活
		idleCfg := proxycfg.BuildIdleFor()
		status, err := client.Restart(ctx, nodes.ConfigRequest{Config: idleCfg})
		if err == nil {
			// 空配置下发给 sniproxy 让它停止代理
			if syncErr := client.SyncSNIProxy(ctx, nodes.SNIProxySyncRequest{}); syncErr != nil {
				log.Printf("warn: sniproxy sync (idle): %v", syncErr)
			}
		}
		return status, idleCfg, err
	}

	// 加载出口 map
	outboundMap := make(map[string]outbounds.Outbound)
	if outboundStore != nil {
		list, _ := outboundStore.List()
		for _, ob := range list {
			outboundMap[ob.ID] = ob
		}
	}

	// 加载全局分流规则
	var globalRouteRules []routerules.RouteRule
	if applyOpts.RouteRuleStore != nil {
		globalRouteRules, _ = applyOpts.RouteRuleStore.List()
	}

	// 加载所有节点 inbound 出口所需数据（用于 nodeib: 前缀出口）
	allInboundMap := make(map[string]inbounds.Inbound)
	allNodeMap := make(map[string]nodes.Node)
	userInboundMap := make(map[string]users.UserInbound)
	if applyOpts.UserStore != nil && applyOpts.NodeStore != nil && ibStore != nil {
		if allIbs, err := ibStore.ListInbounds(); err == nil {
			for _, ib := range allIbs {
				allInboundMap[ib.ID] = ib
			}
		}
		// 只取 nodeib: 出口实际引用到的凭据。原先对全系统每个 inbound 各查一次
		// user_inbounds，每次下发都是「inbound 数」次往返外加整表数据。
		for _, uibID := range referencedNodeInboundCreds(nodeInbounds, globalRouteRules) {
			if acc, err := applyOpts.UserStore.GetUserInbound(uibID); err == nil {
				userInboundMap[acc.ID] = acc
			}
		}
		if allNodes, err := applyOpts.NodeStore.List(); err == nil {
			for _, n := range allNodes {
				allNodeMap[n.ID] = n
			}
		}
	}

	// 1) 先同步 NodeGate（注册 hy2 SNI 到 CertDomains，触发 ACME 申请）。
	//    必须在 build xray 之前，否则 hy2 inbound 的证书路径不存在 → xray 启动失败 → 整个
	//    apply 报错回滚 → certmgr 永远收不到 sync → 死循环。
	if ibStore != nil {
		cfToken := ""
		if applyOpts.Settings != nil {
			cfToken = getCFToken(applyOpts.Settings)
		}
		sniReq := BuildSNIProxySyncReq(node, nodeInbounds, ibStore, allNodeMap, cfToken, applyOpts.PanelPort)
		if syncErr := client.SyncSNIProxy(ctx, sniReq); syncErr != nil {
			log.Printf("warn: sniproxy sync: %v", syncErr)
		}
	}

	// 2) 若有 hy2 inbound，轮询节点等待证书就绪（最多 60s）。
	//    超时未就绪的 hy2 inbound 会被本次 build 跳过（仅 warning），下次 apply 自动加回。
	knownReadyCerts := make(map[string]bool)
	hy2Domains := collectHy2SNIs(nodeInbounds)
	if len(hy2Domains) > 0 {
		waitCtx, cancel := context.WithTimeout(ctx, 60*time.Second)
		ticker := time.NewTicker(3 * time.Second)
	pollLoop:
		for {
			ready, err := client.SNIProxyCertReady(waitCtx)
			if err == nil {
				for _, d := range ready {
					knownReadyCerts[d] = true
				}
				allReady := true
				for _, d := range hy2Domains {
					if !knownReadyCerts[d] {
						allReady = false
						break
					}
				}
				if allReady {
					break pollLoop
				}
			}
			select {
			case <-waitCtx.Done():
				break pollLoop
			case <-ticker.C:
			}
		}
		ticker.Stop()
		cancel()
		for _, d := range hy2Domains {
			if !knownReadyCerts[d] {
				log.Printf("warn: hy2 cert not ready for %s, skipping inbound this round", d)
			}
		}
	}

	cfg, err := proxycfg.Build(nodeInbounds, userAccesses, userMap, proxycfg.BuildOptions{
		OutboundMap:     outboundMap,
		RouteRules:      globalRouteRules,
		NodeID:          node.ID,
		AllInboundMap:   allInboundMap,
		AllNodeMap:      allNodeMap,
		UserInboundMap:  userInboundMap,
		CertPathFor:     nodeCertPath,
		KnownReadyCerts: knownReadyCerts,
	})
	if err != nil {
		return nodes.Status{}, "", err
	}

	status, err := client.Restart(ctx, nodes.ConfigRequest{Config: cfg})
	if err != nil {
		return status, cfg, err
	}

	return status, cfg, nil
}

// referencedNodeInboundCreds 收集 proxycfg.Build 解析 "nodeib:<ibID>:<userInboundID>"
// 出口时会用到的 userInboundID（来源与 Build 中 ensureOutbound 的调用点一致：
// 全局分流规则与本节点 inbound 的出口绑定）。
func referencedNodeInboundCreds(nodeInbounds []inbounds.Inbound, rules []routerules.RouteRule) []string {
	seen := make(map[string]struct{})
	var out []string
	add := func(obID string) {
		rest, ok := strings.CutPrefix(obID, proxycfg.NodeInboundPrefix)
		if !ok {
			return
		}
		sep := strings.LastIndex(rest, ":")
		if sep < 0 {
			return
		}
		id := rest[sep+1:]
		if _, dup := seen[id]; dup || id == "" {
			return
		}
		seen[id] = struct{}{}
		out = append(out, id)
	}
	for _, rr := range rules {
		add(rr.OutboundID)
	}
	for _, ib := range nodeInbounds {
		add(ib.OutboundID)
	}
	return out
}

func filterEnabled(accesses []users.UserInbound, userMap map[string]users.User) []users.UserInbound {
	out := make([]users.UserInbound, 0, len(accesses))
	for _, acc := range accesses {
		u, ok := userMap[acc.UserID]
		if ok && u.EffectiveEnabled() {
			out = append(out, acc)
		}
	}
	return out
}

// collectUserIDs 从 userAccesses 列表中提取去重后的 UserID。
func collectUserIDs(accesses []users.UserInbound) []string {
	seen := make(map[string]struct{})
	out := make([]string, 0)
	for _, acc := range accesses {
		if _, ok := seen[acc.UserID]; !ok {
			seen[acc.UserID] = struct{}{}
			out = append(out, acc.UserID)
		}
	}
	return out
}

// sendAlert 在后台 goroutine 中发送告警，不阻塞主流程。a 为 nil 时静默跳过。
func sendAlert(ctx context.Context, a Alerter, title, body string) {
	if a == nil {
		return
	}
	go func() {
		alertCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := a.Send(alertCtx, title, body); err != nil {
			log.Printf("alert send error: %v", err)
		}
	}()
}

// nodeOfflineAlert 记录节点连续失败次数，返回 true 表示应发送告警。
// 启动宽限期内或连续失败未达阈值时静默，避免冷启动误报。
func nodeOfflineAlert(nodeID string) bool {
	if time.Since(serverStartTime) < alertStartupGrace {
		return false
	}
	nodeFailMu.Lock()
	defer nodeFailMu.Unlock()
	nodeFailCount[nodeID]++
	return nodeFailCount[nodeID] == alertThreshold
}

// nodeResetFail 节点恢复在线后清零连续失败计数。
func nodeResetFail(nodeID string) {
	nodeFailMu.Lock()
	delete(nodeFailCount, nodeID)
	nodeFailMu.Unlock()
}

// usageHasBytes 判断 usage 快照是否包含可记账字节（用户或节点总量）。
func usageHasBytes(u nodes.UsageStats) bool {
	if u.UploadTotal > 0 || u.DownloadTotal > 0 {
		return true
	}
	for _, item := range u.Users {
		if item.UploadTotal > 0 || item.DownloadTotal > 0 {
			return true
		}
	}
	return false
}

// applyRate 将 delta 乘以倍率并防止 int64 溢出。
// delta 理论上不会为负（V2Ray Stats reset=true 返回的是增量），
// 但节点重启或计数器跳变时可能出现异常负值，直接截断为 0 避免流量统计写入负数。
func applyRate(delta int64, rate float64) int64 {
	if delta <= 0 {
		return 0
	}
	// float64(1<<63 - 1) 在 float64 中向上取整为 2^63 = 9.223372036854776e+18，
	// 任何 >= 该值的 float64 转换为 int64 都会溢出，因此用它作为上界。
	const maxInt64Float = float64(1<<63 - 1)
	scaled := float64(delta) * rate
	if scaled >= maxInt64Float {
		return 1<<63 - 1 // math.MaxInt64
	}
	return int64(scaled)
}

// parseCompositeUser 解析 V2Ray Stats 中的复合用户名 "username@@@tag"。
// 若不含分隔符（向后兼容旧节点），返回原始用户名和空 tag。
func parseCompositeUser(composite string) (username, ibTag string) {
	if idx := strings.LastIndex(composite, proxycfg.UserInboundSep); idx >= 0 {
		return composite[:idx], composite[idx+len(proxycfg.UserInboundSep):]
	}
	return composite, ""
}

// CleanupLogsWithRetention 按指定保留天数清理历史数据。
func CleanupLogsWithRetention(_ context.Context, nodeStore nodes.Store, uptimeDays, dailyDays int) error {
	if err := nodeStore.CleanupOldDailyUsage(dailyDays); err != nil {
		return fmt.Errorf("cleanup daily usage: %w", err)
	}
	if err := nodeStore.CleanupOldNodeUptime(uptimeDays); err != nil {
		return fmt.Errorf("cleanup node uptime: %w", err)
	}
	return nil
}

// BuildNodeIPMap 从节点 map 构建节点 ID → IP 的映射。
// 优先使用 IPOverride，否则从 BaseURL 解析 hostname。
func BuildNodeIPMap(allNodeMap map[string]nodes.Node) map[string]string {
	m := make(map[string]string, len(allNodeMap))
	for _, n := range allNodeMap {
		ip := n.IPOverride
		if ip == "" {
			if u, err := url.Parse(n.BaseURL); err == nil {
				ip = u.Hostname()
			}
		}
		m[n.ID] = ip
	}
	return m
}

// PortforwardTargetPort 根据入站协议决定前置节点应转发到的目标端口。
// AnyTLS/Trojan 经 NodeGate 终止 TLS，默认 443，可通过 httpsPort 覆盖。
func PortforwardTargetPort(ib inbounds.Inbound, httpsPort int) int {
	switch ib.Protocol {
	case "anytls", "trojan":
		if httpsPort > 0 {
			return httpsPort
		}
		return 443
	default:
		return ib.Port
	}
}
