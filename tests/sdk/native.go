package main

import (
	"bytes"
	osb "github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2"
	"os"
	"time"
)

func check(e error) {
	if e != nil {
		panic(e)
	}
}
func main() {
	c, e := osb.FromEnv()
	check(e)
	if path := os.Getenv("OPENSANDBOX_TEST_ARCHIVE"); path != "" {
		data, err := os.ReadFile(path)
		check(err)
		job, err := c.UploadImage("go-import", data, nil)
		check(err)
		ready, err := c.WaitImport(job.ID, 5*time.Minute)
		check(err)
		if ready.TemplateID == "" {
			panic("missing template")
		}
	}
	if os.Getenv("OPENSANDBOX_IMPORT_CONTRACT") == "1" {
		job, err := c.ImportImage("py", "python:3.12-slim", map[string]any{"prewarm": 1})
		check(err)
		ready, err := c.WaitImport(job.ID, time.Minute)
		check(err)
		local, err := c.UploadImage("local", []byte{0, 255}, nil)
		check(err)
		if ready.TemplateID != "tpl-one" || local.ID != "imp-two" {
			panic("template import mismatch")
		}
		parts, err := c.UploadImage("parts", []byte{0, 255, 128}, map[string]any{"prewarm": 1})
		check(err)
		if parts.ID != "imp-three" {
			panic("multipart import mismatch")
		}
		if _, err := c.UploadImage("parts", []byte{0, 255, 128}, map[string]any{"prewarm": 1}); err == nil {
			panic("redirect accepted")
		}
	}
	s, first, e := c.CreateAndRun("base", 300, 30000, "/bin/sh", "-c", "printf ready; exit 3")
	if s != nil {
		defer func() { check(s.Destroy()) }()
	}
	check(e)
	if first.Error != nil || first.ExitCode != 3 || string(first.Stdout) != "ready" {
		panic("first command mismatch")
	}
	data := []byte{0, 255, 1, 128}
	check(s.Write("sdk.bin", data))
	out, e := s.Run("/bin/sh", "-c", "cat sdk.bin; printf diagnostic >&2; exit 7")
	check(e)
	if out.ExitCode != 7 || !bytes.Equal(out.Stdout, data) || string(out.Stderr) != "diagnostic" {
		panic("command mismatch")
	}
	check(s.Pause())
	r, e := c.Resume(s.ID)
	check(e)
	got, e := r.Read("sdk.bin")
	check(e)
	if !bytes.Equal(got, data) {
		panic("read mismatch")
	}
}
