package jobs

import (
	"context"
	"log"
	"runtime/debug"
	"sync"
	"time"
)

// Job 描述一个定时任务。
type Job struct {
	Name     string
	Interval time.Duration
	Fn       func(ctx context.Context) error
	// InitialDelay 推迟首次执行。零值表示 Start 时立即执行一次。
	// 用于需要等系统进入稳态才有意义的任务（如配置对账要等节点完成重连）。
	InitialDelay time.Duration
}

// Scheduler 管理一组定时任务，每个任务在独立 goroutine 中运行。
// 任务间的数据一致性由 jobs.go 中的 mu 在各 job 函数内部保护，
// 不在调度层持锁，避免网络 IO 期间阻塞其他任务。
type Scheduler struct {
	jobs   []Job
	logger *log.Logger
	wg     sync.WaitGroup
}

// NewScheduler 创建调度器；logger 为 nil 时使用默认 log 包。
func NewScheduler(logger *log.Logger) *Scheduler {
	if logger == nil {
		logger = log.Default()
	}
	return &Scheduler{logger: logger}
}

// Add 注册一个任务，必须在 Start 前调用。
func (s *Scheduler) Add(job Job) {
	s.jobs = append(s.jobs, job)
}

// Start 启动所有任务，随 ctx 取消而停止。
// 每个任务启动时立即执行一次，之后按 Interval 周期重复。
func (s *Scheduler) Start(ctx context.Context) {
	for _, job := range s.jobs {
		s.wg.Add(1)
		go func(job Job) {
			defer s.wg.Done()
			s.run(ctx, job)
		}(job)
	}
}

// Wait 等待所有任务 goroutine 退出（ctx 取消后，正在执行的那一轮跑完即退出），
// 最多等 timeout；返回 false 表示超时仍有任务在跑。
func (s *Scheduler) Wait(timeout time.Duration) bool {
	done := make(chan struct{})
	go func() {
		s.wg.Wait()
		close(done)
	}()
	select {
	case <-done:
		return true
	case <-time.After(timeout):
		return false
	}
}

func (s *Scheduler) run(ctx context.Context, job Job) {
	if job.InitialDelay > 0 {
		timer := time.NewTimer(job.InitialDelay)
		select {
		case <-ctx.Done():
			timer.Stop()
			return
		case <-timer.C:
		}
	}
	s.execute(ctx, job)

	ticker := time.NewTicker(job.Interval)
	defer ticker.Stop()

	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			s.execute(ctx, job)
		}
	}
}

func (s *Scheduler) execute(ctx context.Context, job Job) {
	// 单个任务的 bug 不能拖垮整个进程：panic 会连带丢掉 push 缓冲里已 ack 的流量，
	// 并让面板与节点 hub 一起重启。任务内的全局锁都经 lockUsers/defer 释放，recover 后
	// 下一轮可以照常执行。
	defer func() {
		if r := recover(); r != nil {
			s.logger.Printf("[jobs] %s panic: %v\n%s", job.Name, r, debug.Stack())
		}
	}()
	if err := job.Fn(ctx); err != nil {
		s.logger.Printf("[jobs] %s error: %v", job.Name, err)
	}
}
