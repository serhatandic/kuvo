"""Stands in for GitHub: serves a folder on 127.0.0.1, its port written to a file. Under /cut/ a
file's first half is sent, and the connection closed there; under /slow/ the rest comes 20 seconds later."""
import http.server, os, pathlib, sys, time

root, port = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2])


class Files(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.lstrip("/")
        cut, slow = path.startswith("cut/"), path.startswith("slow/")
        file = (root / path.removeprefix("cut/").removeprefix("slow/")).resolve()
        with open(root / "asked", "a") as asked:
            asked.write(self.path + "\n")
        if not file.is_relative_to(root) or not file.is_file():
            return self.send_error(404)
        data = file.read_bytes()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        try:
            self.wfile.write(data[: len(data) // 2] if cut or slow else data)
            if slow:
                self.wfile.flush()
                time.sleep(20)
                self.wfile.write(data[len(data) // 2 :])
        except OSError:
            pass
        if cut:
            self.close_connection = True

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Files)
port.with_suffix(".new").write_text(str(server.server_port))
os.replace(port.with_suffix(".new"), port)
server.serve_forever()
