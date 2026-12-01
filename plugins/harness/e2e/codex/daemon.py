"""A second client of Codex's app-server daemon, as the Codex app or another tool would be: WebSocket text frames of
JSON-RPC over its control socket. Part of Fleetlayer (Apache-2.0); used by check.py."""
import base64, json, os, socket, struct, threading, time


class Daemon:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(path)
        key = base64.b64encode(os.urandom(16)).decode()
        self.sock.sendall(("GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                           "Sec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n" % key).encode())
        hs = b""
        while b"\r\n\r\n" not in hs:
            hs += self.sock.recv(1)
        self.answers, self.nid, self.wlock = {}, 0, threading.Lock()
        threading.Thread(target=self._read, daemon=True).start()
        self.call("initialize", {"clientInfo": {"name": "fleetlayer-e2e-app", "version": "0"},
                                 "capabilities": {"experimentalApi": True}})
        self._send(json.dumps({"jsonrpc": "2.0", "method": "initialized"}))

    def _send(self, text):
        data, mask = text.encode(), os.urandom(4)
        n = len(data)
        head = bytes([0x81, 0x80 | n]) if n < 126 else (
            bytes([0x81, 0x80 | 126]) + struct.pack(">H", n) if n < 65536 else bytes([0x81, 0x80 | 127]) + struct.pack(">Q", n))
        with self.wlock:
            self.sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def _exact(self, n):
        b = b""
        while len(b) < n:
            c = self.sock.recv(n - len(b))
            if not c:
                raise EOFError
            b += c
        return b

    def _read(self):
        buf = b""
        try:
            while True:
                h = self._exact(2)
                op, n = h[0] & 0x0F, h[1] & 0x7F
                if n == 126: n = struct.unpack(">H", self._exact(2))[0]
                elif n == 127: n = struct.unpack(">Q", self._exact(8))[0]
                payload = self._exact(n)
                if op == 9:  # ping
                    with self.wlock:
                        self.sock.sendall(bytes([0x8A, 0x80]) + os.urandom(4))
                    continue
                if op == 8:
                    return
                buf += payload
                if h[0] & 0x80:
                    try:
                        m = json.loads(buf)
                    except ValueError:
                        m = {}
                    buf = b""
                    if "id" in m and ("result" in m or "error" in m):
                        self.answers[m["id"]] = m
        except (EOFError, OSError):
            return

    def call(self, method, params, wait=10):
        self.nid += 1
        i = self.nid
        self._send(json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}))
        end = time.time() + wait
        while time.time() < end and i not in self.answers:
            time.sleep(0.05)
        return self.answers.get(i, {"error": {"message": "no answer"}})
