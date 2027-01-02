package main

import (
	"mime"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strconv"
	"strings"
)

// compressed sends the files of a folder compressed with Brotli to whoever
// says it can read that, and leaves every other request to next. The files
// were compressed when they were built (examples/pack): app.wasm.br is
// app.wasm made smaller. WebAssembly is what matters here: an app, and what
// shows it in other browsers, is a third of its size or less.
func compressed(folder string, next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// Said of every answer, so that nothing in between gives one
		// browser what was made for another.
		w.Header().Add("Vary", "Accept-Encoding")
		name := filepath.Join(folder, filepath.FromSlash(path.Clean("/"+r.URL.Path)))
		wanted := (r.Method == http.MethodGet || r.Method == http.MethodHead) &&
			readsBrotli(r.Header.Get("Accept-Encoding")) &&
			// A part of a file is a part of the file, not of its Brotli.
			r.Header.Get("Range") == ""
		if !wanted {
			next.ServeHTTP(w, r)
			return
		}
		whole, err := os.Stat(name)
		if err != nil || whole.IsDir() {
			next.ServeHTTP(w, r)
			return
		}
		small, err := os.Open(name + ".br")
		if err != nil {
			next.ServeHTTP(w, r)
			return
		}
		defer small.Close()
		about, err := small.Stat()
		// A file built again and not compressed again is sent as it is.
		if err != nil || about.ModTime().Before(whole.ModTime()) {
			next.ServeHTTP(w, r)
			return
		}
		w.Header().Set("Content-Encoding", "br")
		// ServeContent leaves the length out of what is compressed.
		w.Header().Set("Content-Length", strconv.FormatInt(about.Size(), 10))
		if w.Header().Get("Content-Type") == "" {
			// Told from the name: what is sent no longer looks like it.
			kind := mime.TypeByExtension(filepath.Ext(name))
			if kind == "" {
				kind = "application/octet-stream"
			}
			w.Header().Set("Content-Type", kind)
		}
		// ServeContent answers a browser that only asks whether its copy is
		// still good, and sends no body to HEAD.
		http.ServeContent(w, r, "", whole.ModTime(), small)
	})
}

// readsBrotli is whether an Accept-Encoding header names Brotli, and does
// not name it to refuse it.
func readsBrotli(accepted string) bool {
	for _, one := range strings.Split(accepted, ",") {
		name, weight, _ := strings.Cut(one, ";")
		if strings.EqualFold(strings.TrimSpace(name), "br") {
			_, value, given := strings.Cut(weight, "=")
			q, err := strconv.ParseFloat(strings.TrimSpace(value), 64)
			return !given || (err == nil && q > 0)
		}
	}
	return false
}
