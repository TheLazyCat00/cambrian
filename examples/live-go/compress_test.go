package main

import (
	"bytes"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestFilesAreSentSmallerToWhoeverCanReadThat(t *testing.T) {
	files := t.TempDir()
	app := bytes.Repeat([]byte("\x00asm and a great deal more of the same. "), 400)
	os.WriteFile(filepath.Join(files, "app.wasm"), app, 0o644)
	os.WriteFile(filepath.Join(files, "photo.png"), app, 0o644)
	site := httptest.NewServer(server(files))
	t.Cleanup(site.Close)

	// Asked by hand, so that what came down the wire is what is read.
	ask := func(name string, headers ...string) (*http.Response, []byte) {
		request, _ := http.NewRequest(http.MethodGet, site.URL+name, nil)
		for at := 0; at < len(headers); at += 2 {
			request.Header.Set(headers[at], headers[at+1])
		}
		transport := &http.Transport{DisableCompression: true}
		answer, err := transport.RoundTrip(request)
		if err != nil {
			t.Fatal(err)
		}
		defer answer.Body.Close()
		body, _ := io.ReadAll(answer.Body)
		return answer, body
	}

	// What is sent is the file beside it, whatever is in that.
	small := []byte("the app, smaller")
	pack := func(name string) { os.WriteFile(filepath.Join(files, name+".br"), small, 0o644) }
	pack("app.wasm")
	answer, body := ask("/app.wasm", "Accept-Encoding", "gzip, deflate, br;q=0.9")
	if answer.Header.Get("Content-Encoding") != "br" || answer.Header.Get("Content-Type") != "application/wasm" {
		t.Fatalf("an app was answered with %v", answer.Header)
	}
	if !bytes.Equal(body, small) || answer.ContentLength != int64(len(small)) {
		t.Errorf("%q was sent, said to be %d bytes", body, answer.ContentLength)
	}

	os.WriteFile(filepath.Join(files, "page.js"), app, 0o644)
	pack("page.js")
	if script, _ := ask("/page.js", "Accept-Encoding", "br"); !strings.HasPrefix(script.Header.Get("Content-Type"), "text/javascript") || script.Header.Get("Content-Encoding") != "br" {
		t.Errorf("a script was answered with %v", script.Header)
	}

	// A browser whose copy is still good is told so, and sent nothing.
	again, _ := ask("/app.wasm", "Accept-Encoding", "br", "If-Modified-Since", answer.Header.Get("Last-Modified"))
	if again.StatusCode != http.StatusNotModified {
		t.Errorf("a browser with a good copy was answered %d", again.StatusCode)
	}

	// Whoever cannot read it, asks for a part, or asks for what was not
	// compressed, is sent the file as it is.
	plain := func(name string, headers ...string) {
		t.Helper()
		answer, body := ask(name, headers...)
		if answer.Header.Get("Content-Encoding") != "" || !bytes.HasPrefix(app, body) || len(body) == 0 {
			t.Errorf("%s with %v was not sent as it is", name, headers)
		}
	}
	plain("/app.wasm")
	plain("/app.wasm", "Accept-Encoding", "gzip")
	plain("/app.wasm", "Accept-Encoding", "gzip, br;q=0")
	plain("/app.wasm", "Accept-Encoding", "br", "Range", "bytes=0-9")
	plain("/photo.png", "Accept-Encoding", "br")

	// So is one that was built again and not compressed again.
	old := time.Now().Add(-time.Hour)
	os.Chtimes(filepath.Join(files, "app.wasm.br"), old, old)
	plain("/app.wasm", "Accept-Encoding", "br")
}
