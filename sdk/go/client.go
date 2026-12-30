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

type FirstCommand struct {
	Output
	ExitCause string
	Truncated bool
	Error     *struct {
		Code   int
		Reason string
	}
}

// CreateAndRun 创建成功后即使首命令失败也返回句柄，旧版本忽略该字段时不重试。
func (c *Client) CreateAndRun(template string, seconds, timeoutMs int, argv ...string) (*Sandbox, *FirstCommand, error) {
	if len(argv) == 0 {
		return nil, nil, errors.New("missing command")
	}
	var out struct {
		SandboxID, EnvdAccessToken string
		FirstCommand               *FirstCommand
	}
	body := map[string]any{"templateID": template, "timeout": seconds,
		"firstCommand": map[string]any{"cmd": argv[0], "args": argv[1:], "timeoutMs": timeoutMs}}
	if err := c.post("/sandboxes", body, &out); err != nil {
		return nil, nil, err
	}
	if !sid.MatchString(out.SandboxID) || out.EnvdAccessToken == "" {
		return nil, nil, errors.New("invalid session")
	}
	box := &Sandbox{out.SandboxID, out.EnvdAccessToken, c}
	if out.FirstCommand == nil {
		return box, nil, errors.New("firstCommand unsupported")
	}
	return box, out.FirstCommand, nil
}

func (c *Client) Create(template string, seconds int) (*Sandbox, error) {
	return c.CreateWithOptions(template, seconds, nil)
}

// CreateWithNetwork 仅在调用方明确指定时传递出口策略，默认沿用服务端隔离。
func (c *Client) CreateWithNetwork(template string, seconds int, network map[string]any) (*Sandbox, error) {
	if network == nil {
		return c.Create(template, seconds)
	}
	return c.CreateWithOptions(template, seconds, map[string]any{"network": network})
}

// CreateWithOptions 支持 volumeMounts、keepWorkspace 和 network。显式空挂载列表可覆盖模板绑定。
func (c *Client) CreateWithOptions(template string, seconds int, options map[string]any) (*Sandbox, error) {
	body := map[string]any{}
	for key, value := range options {
		body[key] = value
	}
	body["templateID"], body["timeout"] = template, seconds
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

// ImportJob records the template revision and the source image accepted by the worker.
type ImportJob struct {
	SnapshotID, Revision                                                             string
	AutoUpdate                                                                       bool
	ID, Status, Stage, TemplateID, ImageDigest, SourceDigest, PublishedDigest, Error string
	Logs                                                                             []string
}

var importID = regexp.MustCompile("^[a-zA-Z0-9_-]+$")

func (c *Client) Imports() (map[string]any, error) {
	var out map[string]any
	b, e := c.request("GET", "/template-imports", nil, nil)
	if e == nil {
		e = json.Unmarshal(b, &out)
	}
	return out, e
}
func (c *Client) ImportImage(name, image string, options map[string]any) (ImportJob, error) {
	var job ImportJob
	input := map[string]any{}
	for k, v := range options {
		input[k] = v
	}
	input["name"], input["image"] = name, image
	e := c.post("/template-imports", input, &job)
	return job, e
}
func (c *Client) UploadImage(name string, archive []byte, options map[string]any) (ImportJob, error) {
	var job ImportJob
	if len(archive) == 0 {
		return job, errors.New("expected a nonempty Docker archive")
	}
	input := map[string]any{"name": name, "size": len(archive)}
	q := url.Values{"name": {name}}
	// 只把非敏感的规格参数加入 URL。
	for key, value := range options {
		switch key {
		case "cpuCount", "memoryMB", "diskSizeMB", "prewarm", "snapshot", "description":
			input[key] = value
			q.Set(key, fmt.Sprint(value))
		default:
			return job, errors.New("unsupported archive option")
		}
	}
	info, e := c.Imports()
	if e != nil {
		return job, e
	}
	if info["multipart"] == true {
		return c.multipart(archive, input)
	}
	if len(archive) > 256<<20 {
		return job, errors.New("gateway archive limit is 256 MiB")
	}
	b, e := c.request("POST", "/template-imports/upload?"+q.Encode(), archive, map[string]string{"x-api-key": c.key, "content-type": "application/octet-stream"})
	if e == nil {
		e = json.Unmarshal(b, &job)
	}
	return job, e
}
func (c *Client) multipart(archive []byte, input map[string]any) (job ImportJob, err error) {
	var plan struct {
		ID       string
		PartSize int
		URLs     []string
	}
	if err = c.post("/template-imports/uploads", input, &plan); err != nil {
		return job, err
	}
	if !importID.MatchString(plan.ID) {
		return job, errors.New("invalid upload ID")
	}
	path := "/template-imports/uploads/" + plan.ID
	defer func() {
		if err != nil {
			_, _ = c.request("DELETE", path, nil, nil)
		}
	}()
	if plan.PartSize <= 0 || len(plan.URLs) != 1+(len(archive)-1)/plan.PartSize {
		return job, errors.New("invalid upload plan")
	}
	tags := make([]string, len(plan.URLs))
	for i, target := range plan.URLs {
		// 跳过网关认证，拒绝重定向，错误中不暴露签名 URL。
		n := min(len(archive), plan.PartSize)
		req, e := http.NewRequest("PUT", target, bytes.NewReader(archive[:n]))
		if e != nil || req.URL.User != nil {
			return job, errors.New("invalid upload URL")
		}
		res, e := c.http.Do(req)
		if e != nil {
			return job, errors.New("part upload failed")
		}
		res.Body.Close()
		tags[i] = res.Header.Get("ETag")
		if res.StatusCode/100 != 2 || tags[i] == "" {
			return job, errors.New("part upload failed")
		}
		archive = archive[n:]
	}
	err = c.post(path+"/complete", map[string]any{"etags": tags}, &job)
	return job, err
}

func (c *Client) ImportJob(id string) (ImportJob, error) {
	var job ImportJob
	if !importID.MatchString(id) {
		return job, errors.New("invalid import ID")
	}
	b, e := c.request("GET", "/template-imports/"+id, nil, nil)
	if e == nil {
		e = json.Unmarshal(b, &job)
	}
	return job, e
}
func (c *Client) ImportMemory(id string) (map[string]any, error) {
	var out map[string]any
	if !importID.MatchString(id) {
		return nil, errors.New("invalid import ID")
	}
	b, e := c.request("GET", "/template-imports/"+id+"/memory", nil, nil)
	if e == nil {
		e = json.Unmarshal(b, &out)
	}
	return out, e
}
func (c *Client) ImportAction(id, action string) (ImportJob, error) {
	var job ImportJob
	if !importID.MatchString(id) || (action != "retry" && action != "check" && action != "stop") {
		return job, errors.New("invalid import action or ID")
	}
	e := c.post("/template-imports/"+id+"/"+action, struct{}{}, &job)
	return job, e
}
func (c *Client) WaitImport(id string, timeout time.Duration) (ImportJob, error) {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		job, e := c.ImportJob(id)
		if e != nil || job.Status == "ready" {
			return job, e
		}
		if job.Status == "failed" {
			return job, fmt.Errorf("image import failed: %s", job.Error)
		}
		time.Sleep(min(time.Second, time.Until(deadline)))
	}
	return ImportJob{}, errors.New("image import still pending")
}
func (c *Client) AddRegistry(name, registry, username, password string) (string, error) {
	var out struct{ ID string }
	e := c.post("/template-imports/credentials", map[string]string{"name": name, "registry": registry, "username": username, "password": password}, &out)
	return out.ID, e
}
func (c *Client) RemoveRegistry(id string) error {
	if !importID.MatchString(id) {
		return errors.New("invalid credential ID")
	}
	_, e := c.request("DELETE", "/template-imports/credentials/"+id, nil, nil)
	return e
}
