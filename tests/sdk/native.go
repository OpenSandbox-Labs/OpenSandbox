package main

import (
	"bytes"
	osb "github.com/OpenSandbox-Labs/OpenSandbox/sdk/go"
)

func check(e error) {
	if e != nil {
		panic(e)
	}
}
func main() {
	c, e := osb.FromEnv()
	check(e)
	s, e := c.Create("base", 300)
	check(e)
	defer func() { check(s.Destroy()) }()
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
