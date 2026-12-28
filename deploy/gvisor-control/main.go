// 复用 gVisor 官方容器库，仅替代 pause/resume 两次 CLI 冷启动。状态锁、
// 内核暂停和状态文件仍由 runsc 管理，Rust Worker 保留全部生命周期决策。
package main

import (
	"bufio"
	"os"
	"regexp"

	"gvisor.dev/gvisor/runsc/container"
)

var request = regexp.MustCompile(`^(pause|resume) (rl-[a-f0-9]{20})$`)

func transition(root, action, id string) error {
	// 每次重读，不能把同一 ID 上恢复的新代次误当成旧进程，或按前缀匹配其他实例。
	c, err := container.Load(root, container.FullID{SandboxID: id, ContainerID: id}, container.LoadOpts{Exact: true, RootContainer: true})
	if err != nil {
		return err
	}
	if action == "pause" {
		return c.Pause()
	}
	return c.Resume()
}

func main() {
	if len(os.Args) != 2 {
		os.Exit(2)
	}
	// 只读 Worker 私有管道。不接受路径、配置、用户命令或任何网络请求。
	s := bufio.NewScanner(os.Stdin)
	s.Buffer(make([]byte, 64), 64)
	for s.Scan() {
		args := request.FindStringSubmatch(s.Text())
		if args == nil {
			return
		}
		var status byte
		if transition(os.Args[1], args[1], args[2]) == nil {
			status = 1
		}
		if _, err := os.Stdout.Write([]byte{status}); err != nil {
			return
		}
	}
}
