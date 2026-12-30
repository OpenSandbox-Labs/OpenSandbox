package opensandbox

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"reflect"
	"testing"
)

func TestCreateOptions(t *testing.T) {
	requests := make(chan map[string]any, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.URL.Path != "/sandboxes" {
			t.Errorf("unexpected request %s %s", r.Method, r.URL.Path)
		}
		var body map[string]any
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		requests <- body
		w.Write([]byte(`{"sandboxID":"rl-test","envdAccessToken":"token"}`))
	}))
	defer server.Close()
	client := &Client{origin: server.URL, key: "test", http: server.Client()}
	mounts := []any{
		map[string]any{"name": "proj", "path": "/home/user"},
		map[string]any{"name": "data", "path": "/mnt/docs", "subPath": "docs", "readOnly": true},
	}
	for _, options := range []map[string]any{nil, {"volumeMounts": mounts}, {"keepWorkspace": true}, {"volumeMounts": []any{}, "keepWorkspace": false}} {
		if _, err := client.CreateWithOptions("base", 300, options); err != nil {
			t.Fatal(err)
		}
		want := map[string]any{"templateID": "base", "timeout": float64(300)}
		for key, value := range options {
			want[key] = value
		}
		if got := <-requests; !reflect.DeepEqual(got, want) {
			t.Fatalf("got %v, want %v", got, want)
		}
	}
}
