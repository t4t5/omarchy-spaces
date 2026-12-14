#!/usr/bin/env python3
"""Minimal pure-Python Wayland client for zwlr_virtual_pointer_v1.

Moves and clicks a real virtual pointer ONLY inside the Wayland compositor
pointed to by $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY (never touches the host mouse).
"""
import math
import os
import socket
import struct
import time

BTN_LEFT = 272
BTN_RIGHT = 273


def _pad_str(s: str) -> bytes:
    raw = s.encode("utf-8")
    b = raw + b"\x00"
    rem = len(b) % 4
    if rem:
        b += b"\x00" * (4 - rem)
    return struct.pack("<I", len(raw) + 1) + b


class VirtualPointer:
    def __init__(self, width: int = 720, height: int = 405):
        self.w = width
        self.h = height
        rt = os.environ["XDG_RUNTIME_DIR"]
        disp = os.environ["WAYLAND_DISPLAY"]
        path = disp if disp.startswith("/") else os.path.join(rt, disp)
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.next_id = 2
        self.t0 = time.monotonic()
        self.cur = [width / 2.0, height / 2.0]
        self.ptr_id = self._setup()

    def _ms(self) -> int:
        return int((time.monotonic() - self.t0) * 1000) & 0xFFFFFFFF

    def _send(self, obj: int, op: int, payload: bytes = b""):
        size = 8 + len(payload)
        self.sock.sendall(struct.pack("<II", obj, (size << 16) | op) + payload)

    def _alloc(self) -> int:
        oid = self.next_id
        self.next_id += 1
        return oid

    def _setup(self) -> int:
        reg_id = self._alloc()
        cb_id = self._alloc()
        # wl_display::get_registry(reg_id), wl_display::sync(cb_id)
        self._send(1, 1, struct.pack("<I", reg_id))
        self._send(1, 0, struct.pack("<I", cb_id))

        mgr_global = None
        buf = b""
        done = False
        while not done:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("Wayland socket closed during setup")
            buf += chunk
            while len(buf) >= 8:
                obj, word = struct.unpack_from("<II", buf, 0)
                op = word & 0xFFFF
                size = word >> 16
                if len(buf) < size:
                    break
                payload = buf[8:size]
                buf = buf[size:]
                if obj == reg_id and op == 0:
                    name, slen = struct.unpack_from("<II", payload, 0)
                    iface = payload[8 : 8 + slen - 1].decode("utf-8", "replace")
                    off = 8 + ((slen + 3) & ~3)
                    ver = struct.unpack_from("<I", payload, off)[0]
                    if iface == "zwlr_virtual_pointer_manager_v1":
                        mgr_global = (name, min(ver, 1))
                elif obj == cb_id and op == 0:
                    done = True

        if mgr_global is None:
            raise RuntimeError("Compositor does not expose zwlr_virtual_pointer_manager_v1")

        mgr_id = self._alloc()
        name, ver = mgr_global
        # wl_registry::bind(name, iface, ver, new_id)
        self._send(
            reg_id,
            0,
            struct.pack("<I", name)
            + _pad_str("zwlr_virtual_pointer_manager_v1")
            + struct.pack("<II", ver, mgr_id),
        )
        ptr_id = self._alloc()
        # zwlr_virtual_pointer_manager_v1::create_virtual_pointer(seat=0, id=ptr_id)
        self._send(mgr_id, 0, struct.pack("<II", 0, ptr_id))
        cb2 = self._alloc()
        self._send(1, 0, struct.pack("<I", cb2))
        self._drain_until(cb2)
        return ptr_id

    def _drain_until(self, cb_id: int):
        buf = b""
        while True:
            chunk = self.sock.recv(4096)
            if not chunk:
                return
            buf += chunk
            while len(buf) >= 8:
                obj, word = struct.unpack_from("<II", buf, 0)
                op = word & 0xFFFF
                size = word >> 16
                if len(buf) < size:
                    break
                buf = buf[size:]
                if obj == cb_id and op == 0:
                    return

    def move(self, x: float, y: float):
        self.cur[0], self.cur[1] = x, y
        xi = max(0, min(self.w, int(round(x))))
        yi = max(0, min(self.h, int(round(y))))
        # zwlr_virtual_pointer_v1::motion_absolute (op 1) + frame (op 4)
        self._send(self.ptr_id, 1, struct.pack("<IIIII", self._ms(), xi, yi, self.w, self.h))
        self._send(self.ptr_id, 4)

    def glide(self, tx: float, ty: float, dur: float = 0.48, arc: float = 0.0):
        sx, sy = self.cur[0], self.cur[1]
        dx, dy = tx - sx, ty - sy
        dist = math.hypot(dx, dy) or 1.0
        px, py = -dy / dist, dx / dist
        steps = max(14, int(dur * 60))
        t0 = time.monotonic()
        for i in range(1, steps + 1):
            u = i / steps
            e = 3 * u * u - 2 * u * u * u
            bend = math.sin(math.pi * u) * arc
            self.move(sx + dx * e + px * bend, sy + dy * e + py * bend)
            rem = t0 + (i / steps) * dur - time.monotonic()
            if rem > 0:
                time.sleep(rem)

    def click(self, button: int = BTN_LEFT, hold: float = 0.06):
        self._send(self.ptr_id, 2, struct.pack("<III", self._ms(), button, 1))
        self._send(self.ptr_id, 4)
        time.sleep(hold)
        self._send(self.ptr_id, 2, struct.pack("<III", self._ms(), button, 0))
        self._send(self.ptr_id, 4)

    def right_click(self, hold: float = 0.06):
        self.click(button=BTN_RIGHT, hold=hold)

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass
