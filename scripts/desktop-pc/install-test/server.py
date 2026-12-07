"""Stands in for GitHub: serves a folder on 127.0.0.1, its port written to a file. Under /cut/ a
file's first half is sent, and the connection closed there."""
import http.server, os, pathlib, sys

root, port = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2])


class Files(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.lstrip("/")
        cut = path.startswith("cut/")
        file = (root / path.removeprefix("cut/")).resolve()
        with open(root / "asked", "a") as asked:
            asked.write(self.path + "\n")
        if not file.is_relative_to(root) or not file.is_file():
            return self.send_error(404)
        data = file.read_bytes()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        try:
            self.wfile.write(data[: len(data) // 2] if cut else data)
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
