package spa

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"testing/fstest"
)

func TestSecurityHeaders(t *testing.T) {
	h, err := New(fstest.MapFS{
		"index.html": {Data: []byte("<html></html>")},
		"main.js":    {Data: []byte("console.log(1)")},
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, p := range []string{"/", "/tickets", "/main.js"} {
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, p, nil))
		csp := rec.Header().Get("Content-Security-Policy")
		if !strings.Contains(csp, "script-src 'self'") || !strings.Contains(csp, "frame-ancestors 'none'") {
			t.Errorf("%s: CSP=%q", p, csp)
		}
		if rec.Header().Get("X-Content-Type-Options") != "nosniff" {
			t.Errorf("%s: 缺少 nosniff", p)
		}
	}
}
