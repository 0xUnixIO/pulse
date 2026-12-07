package postgres

import (
	"context"
	"errors"
	"fmt"
	"sort"
	"time"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"
	"pulse/internal/store/postgres/sqlcgen"
	"pulse/internal/users"
)

type UserStore struct {
	db *pgxpool.Pool
}

// ─── User CRUD ────────────────────────────────────────────────────────────────

func (s *UserStore) UpsertUser(user users.User) (users.User, error) {
	if user.CreatedAt.IsZero() {
		user.CreatedAt = time.Now().UTC()
	}
	if user.Status == "" {
		user.Status = users.StatusActive
	}
	if user.DataLimitResetStrategy == "" {
		user.DataLimitResetStrategy = users.ResetStrategyNoReset
	}
	user.UsedBytes = user.UploadBytes + user.DownloadBytes

	err := sqlcgen.New(s.db).UpsertUser(context.Background(), sqlcgen.UpsertUserParams{
		ID:                     user.ID,
		Username:               user.Username,
		Status:                 string(user.Status),
		Note:                   user.Note,
		ExpireAt:               formatTimePtr(user.ExpireAt),
		DataLimitResetStrategy: string(user.DataLimitResetStrategy),
		TrafficLimitBytes:      user.TrafficLimit,
		UploadBytes:            user.UploadBytes,
		DownloadBytes:          user.DownloadBytes,
		UsedBytes:              user.UsedBytes,
		RawUploadBytes:         user.RawUploadBytes,
		RawDownloadBytes:       user.RawDownloadBytes,
		OnHoldExpireAt:         formatTimePtr(user.OnHoldExpireAt),
		LastTrafficResetAt:     formatTimePtr(user.LastTrafficResetAt),
		OnlineAt:               formatTimePtr(user.OnlineAt),
		Connections:            int64(user.Connections),
		Devices:                int64(user.Devices),
		CreatedAt:              user.CreatedAt.Format(time.RFC3339Nano),
		SubToken:               user.SubToken,
		StripeCustomerID:       user.StripeCustomerID,
		CurrentPlanID:          user.CurrentPlanID,
		Email:                  user.Email,
		Uuid:                   user.UUID,
		Secret:                 user.Secret,
		PlanTrafficLimitBytes:  user.PlanTrafficLimit,
	})
	if err != nil {
		var pgErr *pgconn.PgError
		if errors.As(err, &pgErr) && pgErr.Code == "23505" {
			return users.User{}, users.ErrUsernameTaken
		}
		return users.User{}, fmt.Errorf("upsert user: %w", err)
	}
	return user, nil
}

// ResetTrafficForValidity 的 WHERE 条件需与 users.User.CheckTrafficReset 保持一致。
func (s *UserStore) ResetTrafficForValidity(userID string, now time.Time, validityCostDays int) (users.User, error) {
	tag, err := s.db.Exec(context.Background(), `
		UPDATE users
		SET upload_bytes = 0,
		    download_bytes = 0,
		    used_bytes = 0,
		    raw_upload_bytes = 0,
		    raw_download_bytes = 0,
		    last_traffic_reset_at = to_char(
		        $2::timestamptz AT TIME ZONE 'UTC',
		        'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'
		    ),
		    expire_at = to_char(
		        (expire_at::timestamptz - make_interval(days => $3)) AT TIME ZONE 'UTC',
		        'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'
		    )
		WHERE id = $1
		  AND status IN ('active', 'limited')
		  AND upload_bytes + download_bytes > 0
		  AND expire_at IS NOT NULL
		  AND expire_at::timestamptz > $2::timestamptz + make_interval(days => $3)
	`, userID, now, validityCostDays)
	if err != nil {
		return users.User{}, fmt.Errorf("reset traffic for validity: %w", err)
	}
	if tag.RowsAffected() == 0 {
		u, err := s.GetUser(userID)
		if err != nil {
			return users.User{}, err
		}
		// 尽量给出具体原因（条件与 User.CheckTrafficReset 一致）
		if reason := u.CheckTrafficReset(now, validityCostDays); reason != nil {
			return users.User{}, reason
		}
		return users.User{}, users.ErrTrafficResetNotAllowed
	}
	return s.GetUser(userID)
}

func (s *UserStore) SetAutoTrafficReset(userID string, enabled bool) error {
	tag, err := sqlcgen.New(s.db).SetUserAutoTrafficReset(context.Background(), sqlcgen.SetUserAutoTrafficResetParams{
		ID:               userID,
		AutoTrafficReset: enabled,
	})
	if err != nil {
		return fmt.Errorf("set auto traffic reset: %w", err)
	}
	if tag.RowsAffected() == 0 {
		return users.ErrUserNotFound
	}
	return nil
}

func (s *UserStore) GetUser(id string) (users.User, error) {
	row, err := sqlcgen.New(s.db).GetUserByID(context.Background(), id)
	if errors.Is(err, pgx.ErrNoRows) {
		return users.User{}, users.ErrUserNotFound
	}
	if err != nil {
		return users.User{}, fmt.Errorf("get user: %w", err)
	}
	return toUser(row)
}

func (s *UserStore) GetUserBySubToken(token string) (users.User, error) {
	row, err := sqlcgen.New(s.db).GetUserBySubToken(context.Background(), token)
	if errors.Is(err, pgx.ErrNoRows) {
		return users.User{}, users.ErrUserNotFound
	}
	if err != nil {
		return users.User{}, fmt.Errorf("get user by sub token: %w", err)
	}
	return toUser(row)
}

func (s *UserStore) GetUserByStripeCustomerID(customerID string) (users.User, error) {
	row, err := sqlcgen.New(s.db).GetUserByStripeCustomerID(context.Background(), customerID)
	if errors.Is(err, pgx.ErrNoRows) {
		return users.User{}, users.ErrUserNotFound
	}
	if err != nil {
		return users.User{}, fmt.Errorf("get user by stripe customer id: %w", err)
	}
	return toUser(row)
}

func (s *UserStore) ListUsers() ([]users.User, error) {
	rows, err := sqlcgen.New(s.db).ListUsers(context.Background())
	if err != nil {
		return nil, fmt.Errorf("list users: %w", err)
	}
	return toUsers(rows)
}

func (s *UserStore) DeleteUser(id string) error {
	ctx := context.Background()
	tx, err := s.db.Begin(ctx)
	if err != nil {
		return fmt.Errorf("delete user begin tx: %w", err)
	}
	defer tx.Rollback(ctx) //nolint:errcheck

	q := sqlcgen.New(tx)
	result, err := q.DeleteUserByID(ctx, id)
	if err != nil {
		return fmt.Errorf("delete user: %w", err)
	}
	if result.RowsAffected() == 0 {
		return users.ErrUserNotFound
	}
	if err := q.DeleteUserInboundsByUserID(ctx, id); err != nil {
		return fmt.Errorf("delete user inbounds: %w", err)
	}
	if err := q.DeleteSubAccessLogsByUserID(ctx, id); err != nil {
		return fmt.Errorf("delete sub access logs: %w", err)
	}
	if err := q.DeleteUserNodeDailyUsageByUserID(ctx, id); err != nil {
		return fmt.Errorf("delete user node usage: %w", err)
	}
	return tx.Commit(ctx)
}

func (s *UserStore) SetCredentials(userID, uuid, secret string) error {
	err := sqlcgen.New(s.db).SetUserCredentials(context.Background(), sqlcgen.SetUserCredentialsParams{
		ID:     userID,
		Uuid:   uuid,
		Secret: secret,
	})
	if err != nil {
		return fmt.Errorf("set user credentials: %w", err)
	}
	return nil
}

func (s *UserStore) GetUsersByIDs(ids []string) (map[string]users.User, error) {
	if len(ids) == 0 {
		return map[string]users.User{}, nil
	}
	rows, err := sqlcgen.New(s.db).GetUsersByIDs(context.Background(), ids)
	if err != nil {
		return nil, fmt.Errorf("get users by ids: %w", err)
	}
	out := make(map[string]users.User, len(rows))
	for _, row := range rows {
		u, err := toUser(row)
		if err != nil {
			return nil, err
		}
		out[u.ID] = u
	}
	return out, nil
}

// ─── UserInbound CRUD ─────────────────────────────────────────────────────────

func (s *UserStore) UpsertUserInbound(acc users.UserInbound) (users.UserInbound, error) {
	if acc.CreatedAt.IsZero() {
		acc.CreatedAt = time.Now().UTC()
	}
	err := sqlcgen.New(s.db).UpsertUserInbound(context.Background(), sqlcgen.UpsertUserInboundParams{
		ID:        acc.ID,
		UserID:    acc.UserID,
		InboundID: acc.InboundID,
		NodeID:    acc.NodeID,
		Uuid:      acc.UUID,
		Secret:    acc.Secret,
		CreatedAt: acc.CreatedAt.Format(time.RFC3339Nano),
		GroupID:   acc.GroupID,
	})
	if err != nil {
		return users.UserInbound{}, fmt.Errorf("upsert user inbound: %w", err)
	}
	return acc, nil
}

func (s *UserStore) GetUserInbound(id string) (users.UserInbound, error) {
	row, err := sqlcgen.New(s.db).GetUserInboundByID(context.Background(), id)
	if errors.Is(err, pgx.ErrNoRows) {
		return users.UserInbound{}, users.ErrUserInboundNotFound
	}
	if err != nil {
		return users.UserInbound{}, fmt.Errorf("get user inbound: %w", err)
	}
	return toUserInbound(row)
}

func (s *UserStore) ListUserInboundsByUser(userID string) ([]users.UserInbound, error) {
	rows, err := sqlcgen.New(s.db).ListUserInboundsByUser(context.Background(), userID)
	if err != nil {
		return nil, fmt.Errorf("list user inbounds by user: %w", err)
	}
	return toUserInbounds(rows)
}

func (s *UserStore) ListActiveUserInboundsByUser(userID string) ([]users.UserInbound, error) {
	rows, err := sqlcgen.New(s.db).ListActiveUserInboundsByUser(context.Background(), userID)
	if err != nil {
		return nil, fmt.Errorf("list active user inbounds by user: %w", err)
	}
	return toUserInbounds(rows)
}

func (s *UserStore) ListUserInboundsByNode(nodeID string) ([]users.UserInbound, error) {
	rows, err := sqlcgen.New(s.db).ListUserInboundsByNode(context.Background(), nodeID)
	if err != nil {
		return nil, fmt.Errorf("list user inbounds by node: %w", err)
	}
	return toUserInbounds(rows)
}

func (s *UserStore) ListUserInboundsByInbound(inboundID string) ([]users.UserInbound, error) {
	rows, err := sqlcgen.New(s.db).ListUserInboundsByInbound(context.Background(), inboundID)
	if err != nil {
		return nil, fmt.Errorf("list user inbounds by inbound: %w", err)
	}
	return toUserInbounds(rows)
}

func (s *UserStore) CountUsersByInbound() (map[string]int, error) {
	rows, err := sqlcgen.New(s.db).CountUsersByInbound(context.Background())
	if err != nil {
		return nil, fmt.Errorf("count users by inbound: %w", err)
	}
	result := make(map[string]int, len(rows))
	for _, r := range rows {
		result[r.InboundID] = int(r.Count)
	}
	return result, nil
}

func (s *UserStore) DeleteUserInbound(id string) error {
	result, err := sqlcgen.New(s.db).DeleteUserInboundByID(context.Background(), id)
	if err != nil {
		return fmt.Errorf("delete user inbound: %w", err)
	}
	if result.RowsAffected() == 0 {
		return users.ErrUserInboundNotFound
	}
	return nil
}

func (s *UserStore) DeleteUserInboundsByUser(userID string) error {
	if err := sqlcgen.New(s.db).DeleteUserInboundsByUserID(context.Background(), userID); err != nil {
		return fmt.Errorf("delete user inbounds by user: %w", err)
	}
	return nil
}

func (s *UserStore) UpdateUserInboundsNode(inboundID, newNodeID string) error {
	err := sqlcgen.New(s.db).UpdateUserInboundsNodeID(context.Background(), sqlcgen.UpdateUserInboundsNodeIDParams{
		NodeID:    newNodeID,
		InboundID: inboundID,
	})
	if err != nil {
		return fmt.Errorf("update user_inbounds node: %w", err)
	}
	return nil
}

// ─── 订阅访问日志 ─────────────────────────────────────────────────────────────

func (s *UserStore) LogSubAccess(userID, ip, userAgent string) error {
	q := sqlcgen.New(s.db)
	ctx := context.Background()
	if err := q.InsertSubAccessLog(ctx, sqlcgen.InsertSubAccessLogParams{
		UserID:     userID,
		Ip:         ip,
		UserAgent:  userAgent,
		AccessedAt: time.Now().UTC().Format(time.RFC3339),
	}); err != nil {
		return fmt.Errorf("log sub access: %w", err)
	}
	// 每次写入后截断，每个用户最多保留 50 条
	_ = q.TrimSubAccessLogsByUser(ctx, sqlcgen.TrimSubAccessLogsByUserParams{
		UserID: userID,
		Limit:  50,
	})
	return nil
}

func (s *UserStore) ListSubAccessLogs(userID string, limit int) ([]users.SubAccessLog, error) {
	if limit <= 0 {
		limit = 50
	}
	rows, err := sqlcgen.New(s.db).ListSubAccessLogs(context.Background(), sqlcgen.ListSubAccessLogsParams{
		UserID: userID,
		Limit:  int32(limit),
	})
	if err != nil {
		return nil, fmt.Errorf("list sub access logs: %w", err)
	}
	out := make([]users.SubAccessLog, 0, len(rows))
	for _, r := range rows {
		l := users.SubAccessLog{
			ID:        r.ID,
			UserID:    r.UserID,
			IP:        r.Ip,
			UserAgent: r.UserAgent,
		}
		if r.AccessedAt != "" {
			t, err := time.Parse(time.RFC3339, r.AccessedAt)
			if err == nil {
				l.AccessedAt = t
			}
		}
		out = append(out, l)
	}
	return out, nil
}

// ─── 用户节点流量统计 ──────────────────────────────────────────────────────────

func (s *UserStore) AddUserNodeTraffic(userID, nodeID, date string, upload, download, rawUpload, rawDownload int64) error {
	err := sqlcgen.New(s.db).UpsertUserNodeTraffic(context.Background(), sqlcgen.UpsertUserNodeTrafficParams{
		UserID:           userID,
		NodeID:           nodeID,
		Date:             date,
		UploadBytes:      upload,
		DownloadBytes:    download,
		RawUploadBytes:   rawUpload,
		RawDownloadBytes: rawDownload,
	})
	if err != nil {
		return fmt.Errorf("add user node traffic: %w", err)
	}
	return nil
}

// ApplyUsage 用两条集合语句（而非逐用户往返）在一个事务里写入一轮流量同步结果。
func (s *UserStore) ApplyUsage(updates []users.UsageUpdate, nodeTraffic []users.UserNodeTraffic) error {
	if len(updates) == 0 && len(nodeTraffic) == 0 {
		return nil
	}
	ctx := context.Background()
	tx, err := s.db.Begin(ctx)
	if err != nil {
		return fmt.Errorf("apply usage begin tx: %w", err)
	}
	defer tx.Rollback(ctx) //nolint:errcheck

	if len(updates) > 0 {
		sorted := append([]users.UsageUpdate(nil), updates...)
		sort.Slice(sorted, func(i, j int) bool { return sorted[i].UserID < sorted[j].UserID })
		n := len(sorted)
		ids := make([]string, n)
		up := make([]int64, n)
		down := make([]int64, n)
		rawUp := make([]int64, n)
		rawDown := make([]int64, n)
		conns := make([]int32, n)
		devices := make([]int32, n)
		onlineAt := make([]*string, n)
		for i, u := range sorted {
			ids[i] = u.UserID
			up[i] = u.UploadDelta
			down[i] = u.DownloadDelta
			rawUp[i] = u.RawUploadDelta
			rawDown[i] = u.RawDownloadDelta
			conns[i] = int32(u.Connections)
			devices[i] = int32(u.Devices)
			onlineAt[i] = formatTimePtr(u.OnlineAt)
		}
		// SET 右侧引用的 u.* 均为更新前的值，used_bytes 因此与两列新值保持一致。
		if _, err := tx.Exec(ctx, `
			UPDATE users AS u SET
			    upload_bytes       = u.upload_bytes + d.up,
			    download_bytes     = u.download_bytes + d.down,
			    used_bytes         = u.upload_bytes + d.up + u.download_bytes + d.down,
			    raw_upload_bytes   = u.raw_upload_bytes + d.raw_up,
			    raw_download_bytes = u.raw_download_bytes + d.raw_down,
			    connections        = d.conns,
			    devices            = d.devices,
			    online_at          = COALESCE(d.online_at, u.online_at)
			FROM unnest($1::text[], $2::bigint[], $3::bigint[], $4::bigint[], $5::bigint[], $6::int4[], $7::int4[], $8::text[])
			     AS d(id, up, down, raw_up, raw_down, conns, devices, online_at)
			WHERE u.id = d.id`,
			ids, up, down, rawUp, rawDown, conns, devices, onlineAt,
		); err != nil {
			return fmt.Errorf("apply usage users: %w", err)
		}
	}

	if len(nodeTraffic) > 0 {
		// 同一 (user,node,date) 在一条 INSERT ... ON CONFLICT 里出现两次会报错，先合并。
		type key struct{ user, node, date string }
		merged := make(map[key]*users.UserNodeTraffic, len(nodeTraffic))
		keys := make([]key, 0, len(nodeTraffic))
		for _, t := range nodeTraffic {
			k := key{t.UserID, t.NodeID, t.Date}
			if m, ok := merged[k]; ok {
				m.Upload += t.Upload
				m.Download += t.Download
				m.RawUpload += t.RawUpload
				m.RawDownload += t.RawDownload
				continue
			}
			cp := t
			merged[k] = &cp
			keys = append(keys, k)
		}
		sort.Slice(keys, func(i, j int) bool {
			a, b := keys[i], keys[j]
			if a.user != b.user {
				return a.user < b.user
			}
			if a.node != b.node {
				return a.node < b.node
			}
			return a.date < b.date
		})
		n := len(keys)
		uids := make([]string, n)
		nids := make([]string, n)
		dates := make([]string, n)
		up := make([]int64, n)
		down := make([]int64, n)
		rawUp := make([]int64, n)
		rawDown := make([]int64, n)
		for i, k := range keys {
			m := merged[k]
			uids[i], nids[i], dates[i] = k.user, k.node, k.date
			up[i], down[i], rawUp[i], rawDown[i] = m.Upload, m.Download, m.RawUpload, m.RawDownload
		}
		if _, err := tx.Exec(ctx, `
			INSERT INTO user_node_daily_usage (user_id, node_id, date, upload_bytes, download_bytes, raw_upload_bytes, raw_download_bytes)
			SELECT * FROM unnest($1::text[], $2::text[], $3::text[], $4::bigint[], $5::bigint[], $6::bigint[], $7::bigint[])
			ON CONFLICT (user_id, node_id, date) DO UPDATE SET
			    upload_bytes       = user_node_daily_usage.upload_bytes       + excluded.upload_bytes,
			    download_bytes     = user_node_daily_usage.download_bytes     + excluded.download_bytes,
			    raw_upload_bytes   = user_node_daily_usage.raw_upload_bytes   + excluded.raw_upload_bytes,
			    raw_download_bytes = user_node_daily_usage.raw_download_bytes + excluded.raw_download_bytes`,
			uids, nids, dates, up, down, rawUp, rawDown,
		); err != nil {
			return fmt.Errorf("apply usage user node traffic: %w", err)
		}
	}

	if err := tx.Commit(ctx); err != nil {
		return fmt.Errorf("apply usage commit: %w", err)
	}
	return nil
}

func (s *UserStore) ListUserDailyUsage(userID string, days int) ([]users.UserDailyUsage, error) {
	if days <= 0 {
		days = 7
	}
	since := time.Now().UTC().AddDate(0, 0, -(days - 1)).Format("2006-01-02")
	rows, err := sqlcgen.New(s.db).ListUserDailyUsage(context.Background(), sqlcgen.ListUserDailyUsageParams{
		UserID: userID,
		Date:   since,
	})
	if err != nil {
		return nil, fmt.Errorf("list user daily usage: %w", err)
	}
	out := make([]users.UserDailyUsage, 0, len(rows))
	for _, r := range rows {
		out = append(out, users.UserDailyUsage{
			Date:             r.Date,
			UploadBytes:      r.UploadBytes,
			DownloadBytes:    r.DownloadBytes,
			RawUploadBytes:   r.RawUploadBytes,
			RawDownloadBytes: r.RawDownloadBytes,
		})
	}
	return out, nil
}

func (s *UserStore) ClearUserNodeDailyUsage(userID string) error {
	return sqlcgen.New(s.db).DeleteUserNodeDailyUsageByUserID(context.Background(), userID)
}

func (s *UserStore) ListUserNodeUsage(userID string) ([]users.UserNodeUsage, error) {
	rows, err := sqlcgen.New(s.db).ListUserNodeUsage(context.Background(), userID)
	if err != nil {
		return nil, fmt.Errorf("list user node usage: %w", err)
	}
	out := make([]users.UserNodeUsage, 0, len(rows))
	for _, r := range rows {
		out = append(out, users.UserNodeUsage{
			NodeID:           r.NodeID,
			UploadBytes:      r.UploadBytes,
			DownloadBytes:    r.DownloadBytes,
			RawUploadBytes:   r.RawUploadBytes,
			RawDownloadBytes: r.RawDownloadBytes,
		})
	}
	return out, nil
}

// ListTodayUserStats 返回今日有流量的用户统计（跨节点合并），按总流量降序。
func (s *UserStore) ListTodayUserStats(limit int) ([]users.TodayUserStat, error) {
	today := time.Now().UTC().Format("2006-01-02")
	rows, err := sqlcgen.New(s.db).ListTodayUserStats(context.Background(), sqlcgen.ListTodayUserStatsParams{
		Date:  today,
		Limit: int32(limit),
	})
	if err != nil {
		return nil, fmt.Errorf("list today user stats: %w", err)
	}
	out := make([]users.TodayUserStat, 0, len(rows))
	for _, r := range rows {
		out = append(out, users.TodayUserStat{
			Username:         r.Username,
			UploadBytes:      r.UploadBytes,
			DownloadBytes:    r.DownloadBytes,
			RawUploadBytes:   r.RawUploadBytes,
			RawDownloadBytes: r.RawDownloadBytes,
			TotalBytes:       r.UploadBytes + r.DownloadBytes,
			RawTotalBytes:    r.RawUploadBytes + r.RawDownloadBytes,
		})
	}
	return out, nil
}

// ListTodayNodeUserStats 返回今日指定节点有流量的用户统计，按总流量降序。
func (s *UserStore) ListTodayNodeUserStats(nodeID string, limit int) ([]users.TodayUserStat, error) {
	today := time.Now().UTC().Format("2006-01-02")
	rows, err := sqlcgen.New(s.db).ListTodayNodeUserStats(context.Background(), sqlcgen.ListTodayNodeUserStatsParams{
		Date:   today,
		NodeID: nodeID,
		Limit:  int32(limit),
	})
	if err != nil {
		return nil, fmt.Errorf("list today node user stats: %w", err)
	}
	out := make([]users.TodayUserStat, 0, len(rows))
	for _, r := range rows {
		out = append(out, users.TodayUserStat{
			Username:         r.Username,
			UploadBytes:      r.UploadBytes,
			DownloadBytes:    r.DownloadBytes,
			RawUploadBytes:   r.RawUploadBytes,
			RawDownloadBytes: r.RawDownloadBytes,
			TotalBytes:       r.UploadBytes + r.DownloadBytes,
			RawTotalBytes:    r.RawUploadBytes + r.RawDownloadBytes,
		})
	}
	return out, nil
}

// ListTodayUserNodeStats 返回今日指定用户在各节点的流量分布。
func (s *UserStore) ListTodayUserNodeStats(username string) ([]users.TodayNodeStat, error) {
	today := time.Now().UTC().Format("2006-01-02")
	rows, err := sqlcgen.New(s.db).ListTodayUserNodeStats(context.Background(), sqlcgen.ListTodayUserNodeStatsParams{
		Date:     today,
		Username: username,
	})
	if err != nil {
		return nil, fmt.Errorf("list today user node stats: %w", err)
	}
	out := make([]users.TodayNodeStat, 0, len(rows))
	for _, r := range rows {
		out = append(out, users.TodayNodeStat{
			NodeID:           r.NodeID,
			NodeName:         r.NodeName,
			UploadBytes:      r.UploadBytes,
			DownloadBytes:    r.DownloadBytes,
			RawUploadBytes:   r.RawUploadBytes,
			RawDownloadBytes: r.RawDownloadBytes,
			TotalBytes:       r.UploadBytes + r.DownloadBytes,
			RawTotalBytes:    r.RawUploadBytes + r.RawDownloadBytes,
		})
	}
	return out, nil
}

// ─── 类型转换辅助 ─────────────────────────────────────────────────────────────

func toUser(r sqlcgen.User) (users.User, error) {
	u := users.User{
		ID:                     r.ID,
		Username:               r.Username,
		Status:                 r.Status,
		Note:                   r.Note,
		DataLimitResetStrategy: r.DataLimitResetStrategy,
		TrafficLimit:           r.TrafficLimitBytes,
		PlanTrafficLimit:       r.PlanTrafficLimitBytes,
		UploadBytes:            r.UploadBytes,
		DownloadBytes:          r.DownloadBytes,
		UsedBytes:              r.UsedBytes,
		RawUploadBytes:         r.RawUploadBytes,
		RawDownloadBytes:       r.RawDownloadBytes,
		Connections:            int(r.Connections),
		Devices:                int(r.Devices),
		SubToken:               r.SubToken,
		StripeCustomerID:       r.StripeCustomerID,
		CurrentPlanID:          r.CurrentPlanID,
		Email:                  r.Email,
		UUID:                   r.Uuid,
		Secret:                 r.Secret,
		AutoTrafficReset:       r.AutoTrafficReset,
	}
	if u.UsedBytes == 0 {
		u.UsedBytes = u.UploadBytes + u.DownloadBytes
	}
	if u.Status == "" {
		u.Status = users.StatusActive
	}
	if u.DataLimitResetStrategy == "" {
		u.DataLimitResetStrategy = users.ResetStrategyNoReset
	}
	if r.CreatedAt != "" {
		t, err := parseStoredTime(r.CreatedAt)
		if err != nil {
			return users.User{}, fmt.Errorf("parse user created_at: %w", err)
		}
		u.CreatedAt = t
	}
	if r.ExpireAt != nil && *r.ExpireAt != "" {
		t, err := parseStoredTime(*r.ExpireAt)
		if err != nil {
			return users.User{}, fmt.Errorf("parse user expire_at: %w", err)
		}
		u.ExpireAt = &t
	}
	if r.OnHoldExpireAt != nil && *r.OnHoldExpireAt != "" {
		t, err := parseStoredTime(*r.OnHoldExpireAt)
		if err != nil {
			return users.User{}, fmt.Errorf("parse user on_hold_expire_at: %w", err)
		}
		u.OnHoldExpireAt = &t
	}
	if r.LastTrafficResetAt != nil && *r.LastTrafficResetAt != "" {
		t, err := parseStoredTime(*r.LastTrafficResetAt)
		if err != nil {
			return users.User{}, fmt.Errorf("parse user last_traffic_reset_at: %w", err)
		}
		u.LastTrafficResetAt = &t
	}
	if r.OnlineAt != nil && *r.OnlineAt != "" {
		t, err := parseStoredTime(*r.OnlineAt)
		if err != nil {
			return users.User{}, fmt.Errorf("parse user online_at: %w", err)
		}
		u.OnlineAt = &t
	}
	return u, nil
}

func toUsers(rows []sqlcgen.User) ([]users.User, error) {
	out := make([]users.User, 0, len(rows))
	for _, r := range rows {
		u, err := toUser(r)
		if err != nil {
			return nil, err
		}
		out = append(out, u)
	}
	return out, nil
}

func parseStoredTime(value string) (time.Time, error) {
	layouts := [...]string{
		time.RFC3339Nano,
		"2006-01-02 15:04:05.999999999-07",
		"2006-01-02 15:04:05.999999999-07:00",
	}
	var err error
	for _, layout := range layouts {
		var parsed time.Time
		parsed, err = time.Parse(layout, value)
		if err == nil {
			return parsed, nil
		}
	}
	return time.Time{}, err
}

func toUserInbound(r sqlcgen.UserInbound) (users.UserInbound, error) {
	acc := users.UserInbound{
		ID:        r.ID,
		UserID:    r.UserID,
		InboundID: r.InboundID,
		NodeID:    r.NodeID,
		UUID:      r.Uuid,
		Secret:    r.Secret,
		GroupID:   r.GroupID,
	}
	if r.CreatedAt != "" {
		t, err := time.Parse(time.RFC3339Nano, r.CreatedAt)
		if err != nil {
			return users.UserInbound{}, fmt.Errorf("parse inbound created_at: %w", err)
		}
		acc.CreatedAt = t
	}
	return acc, nil
}

func toUserInbounds(rows []sqlcgen.UserInbound) ([]users.UserInbound, error) {
	out := make([]users.UserInbound, 0, len(rows))
	for _, r := range rows {
		acc, err := toUserInbound(r)
		if err != nil {
			return nil, err
		}
		out = append(out, acc)
	}
	return out, nil
}

func formatTimePtr(value *time.Time) *string {
	if value == nil || value.IsZero() {
		return nil
	}
	s := value.Format(time.RFC3339Nano)
	return &s
}

// ─── Host 排除 ────────────────────────────────────────────────────────────────

func (s *UserStore) ListHostExclusionsByUser(userID string) ([]string, error) {
	rows, err := sqlcgen.New(s.db).ListHostExclusionsByUser(context.Background(), userID)
	if err != nil {
		return nil, fmt.Errorf("list host exclusions: %w", err)
	}
	return rows, nil
}

func (s *UserStore) SetHostExclusion(userID, hostID string) error {
	return sqlcgen.New(s.db).SetHostExclusion(context.Background(), sqlcgen.SetHostExclusionParams{
		UserID: userID,
		HostID: hostID,
	})
}

func (s *UserStore) ClearHostExclusion(userID, hostID string) error {
	return sqlcgen.New(s.db).ClearHostExclusion(context.Background(), sqlcgen.ClearHostExclusionParams{
		UserID: userID,
		HostID: hostID,
	})
}

// ─── 用户组 inbound 相关 ──────────────────────────────────────────────────────

func (s *UserStore) ListDirectUserInboundsByUser(userID string) ([]users.UserInbound, error) {
	rows, err := sqlcgen.New(s.db).ListDirectUserInboundsByUser(context.Background(), userID)
	if err != nil {
		return nil, fmt.Errorf("list direct user inbounds by user: %w", err)
	}
	return toUserInbounds(rows)
}

func (s *UserStore) DeleteGroupUserInbounds(userID, groupID string) error {
	err := sqlcgen.New(s.db).DeleteGroupUserInbounds(context.Background(), sqlcgen.DeleteGroupUserInboundsParams{
		UserID:  userID,
		GroupID: groupID,
	})
	if err != nil {
		return fmt.Errorf("delete group user inbounds: %w", err)
	}
	return nil
}

func (s *UserStore) DeleteAllInboundsForGroup(groupID string) error {
	if err := sqlcgen.New(s.db).DeleteAllInboundsForGroup(context.Background(), groupID); err != nil {
		return fmt.Errorf("delete all inbounds for group: %w", err)
	}
	return nil
}

func (s *UserStore) UpsertGroupUserInbound(acc users.UserInbound) (users.UserInbound, error) {
	if acc.CreatedAt.IsZero() {
		acc.CreatedAt = time.Now().UTC()
	}
	err := sqlcgen.New(s.db).UpsertGroupUserInbound(context.Background(), sqlcgen.UpsertGroupUserInboundParams{
		ID:        acc.ID,
		UserID:    acc.UserID,
		InboundID: acc.InboundID,
		NodeID:    acc.NodeID,
		Uuid:      acc.UUID,
		Secret:    acc.Secret,
		GroupID:   acc.GroupID,
		CreatedAt: acc.CreatedAt.Format(time.RFC3339Nano),
	})
	if err != nil {
		return users.UserInbound{}, fmt.Errorf("upsert group user inbound: %w", err)
	}
	return acc, nil
}

func (s *UserStore) ListUserGroupsByUser(userID string) ([]string, error) {
	rows, err := sqlcgen.New(s.db).ListUserGroupsByUser(context.Background(), userID)
	if err != nil {
		return nil, fmt.Errorf("list user groups by user: %w", err)
	}
	return rows, nil
}

func (s *UserStore) SetPassword(userID, hash string) error {
	tag, err := s.db.Exec(context.Background(),
		`UPDATE users SET password = $1 WHERE id = $2`, hash, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return users.ErrUserNotFound
	}
	return nil
}

func (s *UserStore) GetPasswordBySubToken(subToken string) (string, string, error) {
	var userID, hash string
	err := s.db.QueryRow(context.Background(),
		`SELECT id, password FROM users WHERE sub_token = $1`, subToken,
	).Scan(&userID, &hash)
	if errors.Is(err, pgx.ErrNoRows) {
		return "", "", users.ErrUserNotFound
	}
	return userID, hash, err
}

func (s *UserStore) GetPasswordByUsername(username string) (string, string, string, error) {
	var userID, hash, subToken string
	err := s.db.QueryRow(context.Background(),
		`SELECT id, password, sub_token FROM users WHERE username = $1 AND is_admin = FALSE`, username,
	).Scan(&userID, &hash, &subToken)
	if errors.Is(err, pgx.ErrNoRows) {
		return "", "", "", users.ErrUserNotFound
	}
	return userID, hash, subToken, err
}

// GetAdminUser 返回第一个 is_admin=true 的用户。
func (s *UserStore) GetAdminUser() (users.User, error) {
	var id, username, password string
	err := s.db.QueryRow(context.Background(),
		`SELECT id, username, password FROM users WHERE is_admin = TRUE LIMIT 1`,
	).Scan(&id, &username, &password)
	if errors.Is(err, pgx.ErrNoRows) {
		return users.User{}, users.ErrUserNotFound
	}
	if err != nil {
		return users.User{}, err
	}
	return users.User{ID: id, Username: username, Password: password, IsAdmin: true}, nil
}

// SetIsAdmin 设置指定用户的管理员标记。
func (s *UserStore) SetIsAdmin(userID string, isAdmin bool) error {
	tag, err := s.db.Exec(context.Background(),
		`UPDATE users SET is_admin = $1 WHERE id = $2`, isAdmin, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return users.ErrUserNotFound
	}
	return nil
}

// UpdateUsername 只更新用户名，不影响其他字段。
func (s *UserStore) UpdateUsername(userID, username string) error {
	tag, err := s.db.Exec(context.Background(),
		`UPDATE users SET username = $1 WHERE id = $2`, username, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return users.ErrUserNotFound
	}
	return nil
}
