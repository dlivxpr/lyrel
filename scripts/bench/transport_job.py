#!/usr/bin/env python3
"""PTY fixture for the M2 native network gate."""

import os
import select
import time
import tty


tty.setraw(0)
os.write(1, b"\x1b[2J\x1b[?25l")
period = 1 / 60
next_draw = time.monotonic()
frame = 0
pending = bytearray()

while True:
    delay = max(0, next_draw - time.monotonic())
    if select.select([0], [], [], delay)[0]:
        data = os.read(0, 4096)
        if not data:
            break
        pending.extend(data.replace(b"\r", b"\n"))
        while b"\n" in pending:
            line, _, pending = pending.partition(b"\n")
            if line.isdigit():
                os.write(1, b"\x1b[2;1H\x1b[2KECHO:" + line)
    if time.monotonic() >= next_draw:
        frame += 1
        os.write(1, f"\x1b[1;1HFRAME:{frame:08d}".encode())
        next_draw = max(next_draw + period, time.monotonic())
