package main

import (
	"bytes"
	"net/url"
	"os"
	"slices"
	"strings"

	osb "github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2"
)

func must(err error) {
	if err != nil {
		panic(err)
	}
}

func main() {
	c, err := osb.FromEnv()
	must(err)
	remote := os.Getenv("OPENSANDBOX_GIT_CLONE_URL")
	var network map[string]any
	if remote != "" {
		u, e := url.Parse(remote)
		if e != nil || u.Scheme != "https" || u.Hostname() == "" || u.User != nil || strings.ContainsAny(remote, "?#*") {
			panic("invalid clone URL")
		}
		network = map[string]any{"allowOut": []string{u.Hostname()}}
	}
	s, err := c.CreateWithNetwork("base", 300, network)
	must(err)
	defer func() { must(s.Destroy()) }()
	g := s.Git()
	init, err := s.Run("git", "init", "-b", "main", "repo")
	must(err)
	if init.ExitCode != 0 {
		panic(string(init.Stderr))
	}
	const path = "repo/data.bin"
	base := []byte("base")
	must(s.Write(path, base))
	must(g.Commit("initial", "repo"))
	must(g.Branch("feature", "repo"))
	branches, err := g.Branches("repo")
	must(err)
	slices.Sort(branches)
	if !slices.Equal(branches, []string{"feature", "main"}) {
		panic("unexpected branches")
	}
	data := []byte{0, 255}
	must(s.Write(path, data))
	patch, err := g.Diff("repo")
	must(err)
	must(s.Write(path, base))
	must(g.Apply(patch, "repo"))
	got, err := s.Read(path)
	must(err)
	if !bytes.Equal(got, data) {
		panic("binary patch mismatch")
	}
	must(g.Commit("binary change", "repo"))
	diff, err := g.Diff("repo")
	must(err)
	log, err := g.Log("repo", 2)
	must(err)
	lines := strings.Split(strings.TrimSpace(log), "\n")
	if len(diff) != 0 || len(lines) != 2 || !strings.HasSuffix(lines[0], " binary change") || !strings.HasSuffix(lines[1], " initial") {
		panic("unexpected commit state")
	}
	must(g.Checkout("main", "repo"))
	got, err = s.Read(path)
	must(err)
	if !bytes.Equal(got, base) {
		panic("checkout mismatch")
	}
	if g.Checkout("missing", "repo") == nil || g.Apply([]byte("invalid patch"), "repo") == nil {
		panic("invalid operation accepted")
	}
	if remote != "" {
		must(g.Clone(remote, "remote"))
		log, err := g.Log("remote", 1)
		must(err)
		if log == "" {
			panic("empty clone")
		}
	}
}
