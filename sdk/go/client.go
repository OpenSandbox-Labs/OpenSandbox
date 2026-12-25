// Package opensandbox connects to a local gateway or a remote HTTPS gateway.
package opensandbox

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"regexp"
	"strings"
	"time"
)

type Client struct {
	origin, key string
	http        *http.Client
}
type Sandbox struct {
	ID     string
	token  string
	client *Client
}
type Output struct {
	PID, ExitCode  int
	Stdout, Stderr []byte
}

var sid = regexp.MustCompile("^rl-[a-zA-Z0-9_-]+$")

func FromEnv() (*Client, error) {
	u, e := url.Parse(os.Getenv("OPENSANDBOX_URL"))
	key := os.Getenv("E2B_API_KEY")
	if e != nil || key == "" || u.Hostname() == "" || u.User != nil || u.RawQuery != "" || u.Fragment != "" || u.Path != "" && u.Path != "/" || !(u.Scheme == "https" || u.Scheme == "http" && (u.Hostname() == "127.0.0.1" || u.Hostname() == "::1")) {
		return nil, errors.New("expected HTTPS or loopback HTTP origin and E2B_API_KEY")
	}
	return &Client{u.Scheme + "://" + u.Host, key, &http.Client{Timeout: 120 * time.Second, Transport: &http.Transport{}, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}}, nil
}
func (c *Client) request(method, path string, data []byte, headers map[string]string) ([]byte, error) {
	req, e := http.NewRequest(method, c.origin+path, bytes.NewReader(data))
	if e != nil {
		return nil, e
	}
	// 控制面和数据面分别使用工作区密钥和短期令牌。
	if headers == nil {
		req.Header.Set("x-api-key", c.key)
		req.Header.Set("content-type", "application/json")
	}
	for k, v := range headers {
		req.Header.Set(k, v)
	}
	res, e := c.http.Do(req)
	if e != nil {
		return nil, e
	}
	defer res.Body.Close()
	if res.StatusCode/100 != 2 {
		return nil, fmt.Errorf("HTTP %d, request %s", res.StatusCode, res.Header.Get("x-request-id"))
	}
	return io.ReadAll(res.Body)
}
func (c *Client) post(path string, input, out any) error {
	var body []byte
	var e error
	if input != nil {
		body, e = json.Marshal(input)
		if e != nil {
			return e
		}
	}
	b, e := c.request("POST", path, body, nil)
	if e != nil {
		return e
	}
	return json.Unmarshal(b, out)
}
func (c *Client) BuildTemplate(team, name string, config map[string]any) (string, error) {
	var out struct{ TemplateID string }
	e := c.post("/pop/2026-08-20/templates", map[string]any{"teamID": team, "name": name, "runtimeConfig": config}, &out)
	return out.TemplateID, e
}
func (c *Client) open(path string, input any) (*Sandbox, error) {
	var out struct{ SandboxID, EnvdAccessToken string }
	if e := c.post(path, input, &out); e != nil {
		return nil, e
	}
	if !sid.MatchString(out.SandboxID) || out.EnvdAccessToken == "" {
		return nil, errors.New("invalid session")
	}
	return &Sandbox{out.SandboxID, out.EnvdAccessToken, c}, nil
}
func (c *Client) Create(template string, seconds int) (*Sandbox, error) {
	return c.CreateWithNetwork(template, seconds, nil)
}

// CreateWithNetwork 仅在调用方明确指定时传递出口策略，默认沿用服务端隔离。
func (c *Client) CreateWithNetwork(template string, seconds int, network map[string]any) (*Sandbox, error) {
	body := map[string]any{"templateID": template, "timeout": seconds}
	if network != nil {
		body["network"] = network
	}
	return c.open("/sandboxes", body)
}
func (c *Client) Resume(id string) (*Sandbox, error) {
	if !sid.MatchString(id) {
		return nil, errors.New("invalid sandbox ID")
	}
	return c.open("/sandboxes/"+id+"/connect", nil)
}
func (s *Sandbox) Pause() error {
	_, e := s.client.request("POST", "/sandboxes/"+s.ID+"/pause", nil, nil)
	return e
}
func (s *Sandbox) Destroy() error {
	_, e := s.client.request("DELETE", "/sandboxes/"+s.ID, nil, nil)
	return e
}
func (s *Sandbox) headers() map[string]string {
	return map[string]string{"e2b-sandbox-id": s.ID, "x-access-token": s.token}
}
func (s *Sandbox) Write(path string, data []byte) error {
	h := s.headers()
	h["content-type"] = "application/octet-stream"
	_, e := s.client.request("POST", "/files?path="+url.QueryEscape(path), data, h)
	return e
}
func (s *Sandbox) Read(path string) ([]byte, error) {
	return s.client.request("GET", "/files?path="+url.QueryEscape(path), nil, s.headers())
}
func (s *Sandbox) Run(argv ...string) (Output, error) {
	if len(argv) == 0 {
		return Output{}, errors.New("missing command")
	}
	body, _ := json.Marshal(map[string]any{"process": map[string]any{"cmd": argv[0], "args": argv[1:]}})
	h := s.headers()
	h["content-type"] = "application/connect+json"
	h["connect-protocol-version"] = "1"
	h["connect-timeout-ms"] = "30000"
	frame := binary.BigEndian.AppendUint32([]byte{0}, uint32(len(body)))
	stream, e := s.client.request("POST", "/process.Process/Start", append(frame, body...), h)
	if e != nil {
		return Output{}, e
	}
	var out Output
	var exit *int
	// 退出事件和尾帧都到达后，才向调用者返回退出码。
	for len(stream) >= 5 {
		flag := stream[0]
		n := int64(binary.BigEndian.Uint32(stream[1:])) + 5
		if n > int64(len(stream)) {
			break
		}
		var packet struct {
			Error any
			Event struct {
				Start *struct{ PID int }
				Data  struct{ Stdout, Stderr []byte }
				End   struct{ ExitCode *int }
			}
		}
		if e = json.Unmarshal(stream[5:n], &packet); e != nil {
			return Output{}, e
		}
		stream = stream[n:]
		if flag == 2 && packet.Error == nil && len(stream) == 0 && exit != nil && out.PID > 0 {
			out.ExitCode = *exit
			return out, nil
		}
		if flag != 0 || exit != nil {
			break
		}
		event := packet.Event
		if event.Start != nil {
			out.PID = event.Start.PID
		}
		exit = event.End.ExitCode
		out.Stdout = append(out.Stdout, event.Data.Stdout...)
		out.Stderr = append(out.Stderr, event.Data.Stderr...)
	}
	return Output{}, errors.New("incomplete command stream")
}

// Git 在当前沙箱内执行，网络访问沿用沙箱的出口策略。
type Git struct{ s *Sandbox }

func (s *Sandbox) Git() Git { return Git{s} }
func (g Git) command(args ...string) ([]byte, error) {
	o, e := g.s.Run(args...)
	if e != nil {
		return nil, e
	}
	if o.ExitCode != 0 {
		return nil, fmt.Errorf("%s exited %d: %s", args[0], o.ExitCode, o.Stderr)
	}
	return o.Stdout, nil
}
func (g Git) Clone(remote, dir string) error {
	u, e := url.Parse(remote)
	if e != nil || !strings.HasPrefix(remote, "https://") || u.Hostname() == "" || u.User != nil || strings.ContainsAny(remote, "?#\\ \r\n\t") {
		return errors.New("expected HTTPS repository URL without credentials")
	}
	_, e = g.command("git", "clone", "--", remote, dir)
	return e
}
func (g Git) Diff(dir string) ([]byte, error) {
	// 对比 HEAD，同时包含暂存和未暂存的已跟踪文件。
	return g.command("git", "-C", dir, "diff", "--binary", "HEAD", "--")
}
func (g Git) Apply(patch []byte, dir string) (err error) {
	// 文件接口相对工作目录寻址，git -C 切换目录后需要绝对路径。
	b, e := g.command("/bin/busybox", "mktemp", ".git-patch.XXXXXX")
	if e != nil {
		return e
	}
	path := strings.TrimSuffix(string(b), "\n")
	defer func() { _, cleanup := g.command("rm", "-f", "--", path); err = errors.Join(err, cleanup) }()
	if e = g.s.Write(path, patch); e != nil {
		return e
	}
	abs, e := g.command("realpath", path)
	if e != nil {
		return e
	}
	_, e = g.command("git", "-C", dir, "apply", "--", strings.TrimSuffix(string(abs), "\n"))
	return e
}
func (g Git) Branch(name, dir string) error {
	_, e := g.command("git", "-C", dir, "switch", "-c", name)
	return e
}
func (g Git) Checkout(name, dir string) error {
	_, e := g.command("git", "-C", dir, "switch", "--", name)
	return e
}
func (g Git) Branches(dir string) ([]string, error) {
	b, e := g.command("git", "-C", dir, "branch", "--format=%(refname:short)")
	return strings.Fields(string(b)), e
}
func (g Git) Log(dir string, limit int) (string, error) {
	if limit < 1 {
		return "", errors.New("expected positive log limit")
	}
	b, e := g.command("git", "-C", dir, "log", "--oneline", fmt.Sprintf("--max-count=%d", limit))
	return string(b), e
}
func (g Git) Commit(message, dir string) error {
	if _, e := g.command("git", "-C", dir, "add", "-A"); e != nil {
		return e
	}
	// 仅对本次提交补齐缺失身份，保留已有的仓库和用户配置。
	args := []string{"git", "-C", dir}
	for _, kv := range []string{"user.name=OpenSandbox", "user.email=sandbox@localhost"} {
		key, _, _ := strings.Cut(kv, "=")
		o, e := g.s.Run("git", "-C", dir, "config", "--get", key)
		if e != nil {
			return e
		}
		if o.ExitCode == 1 {
			args = append(args, "-c", kv)
		} else if o.ExitCode != 0 {
			return fmt.Errorf("git config: %s", o.Stderr)
		}
	}
	_, e := g.command(append(args, "commit", "-m", message)...)
	return e
}
